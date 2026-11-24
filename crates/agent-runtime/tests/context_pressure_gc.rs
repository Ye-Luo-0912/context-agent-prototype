//! Real Actor + SimpleContext pressure maintenance and its cancellation
//! boundary. Scripted transport only: this does not prove model skill.
use agent_contracts::{
    AgentResult, ContextConsumptionAck, ContextDiagnostics, ContextEngine, ContextGcReport,
    ContextIngress, ContextItemSummary, ContextMaintenanceReport, ContextMaintenanceTrigger,
    ContextQuery, ContextStateTransition, MaterializedContext, ModelCapabilities, ModelOutput,
    ModelRequest, ModelTransport, RuntimeEvent, RuntimeEventEnvelope, ScopeId, ScopeKind, ToolCall,
    ToolOutput, TurnCancelAck,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{
    AuthorityRecoveryServices, ContextPressurePolicy, ModuleHost, RuntimeInstance, RuntimeServices,
};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::sync::{Notify, broadcast};

const EFFECT_CONTENT: &str = "ONE SETTLED WORKSPACE EFFECT\n";
const DIRECTIVE: &str = "inspect large.txt and retain PRESSURE_REQUIRED_CONSTRAINT";

struct GateEngine {
    inner: Arc<SimpleContextEngine>,
    armed: AtomicBool,
    entered: Notify,
    release: Notify,
    aborted: AtomicBool,
    reject_restore: AtomicBool,
    last_checkpoint: Mutex<Option<Value>>,
    gc_basis: Mutex<Option<Value>>,
    restored: Mutex<Vec<Value>>,
}
struct PendingGc<'a> {
    engine: &'a GateEngine,
    completed: bool,
}
impl Drop for PendingGc<'_> {
    fn drop(&mut self) {
        if !self.completed {
            self.engine.aborted.store(true, Ordering::SeqCst);
        }
    }
}
#[async_trait::async_trait]
impl ContextEngine for GateEngine {
    async fn ingest(&self, ingress: ContextIngress) -> AgentResult<()> {
        self.inner.ingest(ingress).await
    }
    async fn maintain(
        &self,
        trigger: ContextMaintenanceTrigger,
    ) -> AgentResult<ContextMaintenanceReport> {
        self.inner.maintain(trigger).await
    }
    async fn gc(&self) -> AgentResult<ContextGcReport> {
        if self.armed.swap(false, Ordering::SeqCst) {
            *self.gc_basis.lock().unwrap() = self.last_checkpoint.lock().unwrap().clone();
            let mut pending = PendingGc {
                engine: self,
                completed: false,
            };
            // A real GC mutation precedes the gate, so abort alone cannot
            // certify cleanup: the Actor must join and restore its basis.
            let report = self.inner.gc().await?;
            self.entered.notify_one();
            self.release.notified().await;
            pending.completed = true;
            Ok(report)
        } else {
            self.inner.gc().await
        }
    }
    async fn materialize(&self, query: ContextQuery) -> AgentResult<MaterializedContext> {
        self.inner.materialize(query).await
    }
    async fn acknowledge_consumption(&self, ack: ContextConsumptionAck) -> AgentResult<()> {
        self.inner.acknowledge_consumption(ack).await
    }
    async fn open_scope(&self, kind: ScopeKind, parent: Option<ScopeId>) -> AgentResult<ScopeId> {
        self.inner.open_scope(kind, parent).await
    }
    async fn close_scope(&self, scope_id: ScopeId) -> AgentResult<Vec<ContextStateTransition>> {
        self.inner.close_scope(scope_id).await
    }
    async fn diagnostics(&self) -> AgentResult<ContextDiagnostics> {
        self.inner.diagnostics().await
    }
    async fn inspect(&self, limit: usize) -> AgentResult<Vec<ContextItemSummary>> {
        self.inner.inspect(limit).await
    }
    async fn checkpoint(&self) -> AgentResult<Value> {
        let value = self.inner.checkpoint().await?;
        if self.armed.load(Ordering::SeqCst) {
            *self.last_checkpoint.lock().unwrap() = Some(value.clone());
        }
        Ok(value)
    }
    async fn restore(&self, value: Value) -> AgentResult<()> {
        if self.reject_restore.load(Ordering::SeqCst) {
            return Err(agent_contracts::AgentError::Storage(
                "fixture rejected complete pressure GC rollback".into(),
            ));
        }
        self.inner.restore(value.clone()).await?;
        self.restored.lock().unwrap().push(value);
        Ok(())
    }
}

struct PressureModel {
    context: Arc<SimpleContextEngine>,
    calls: AtomicUsize,
    mutation_then_read: bool,
    probe_first: bool,
    requests: Mutex<Vec<ModelRequest>>,
    first_resident: AtomicUsize,
    latest_resident: AtomicUsize,
}
#[async_trait::async_trait]
impl ModelTransport for PressureModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let round = self.calls.fetch_add(1, Ordering::SeqCst);
        if round == 0 {
            self.first_resident.store(
                self.context.diagnostics().await?.resident_items,
                Ordering::SeqCst,
            );
        }
        self.latest_resident.store(
            self.context.diagnostics().await?.resident_items,
            Ordering::SeqCst,
        );
        self.requests.lock().unwrap().push(request);
        let tool_calls = if self.mutation_then_read && round == 0 {
            vec![ToolCall {
                id: "settled-write".into(),
                name: "fs.write".into(),
                arguments: json!({"path":"effect.txt", "content":EFFECT_CONTENT}),
            }]
        } else if (self.mutation_then_read && round == 1) || (self.probe_first && round == 0) {
            vec![ToolCall {
                id: "settled-read".into(),
                name: "fs.read".into(),
                arguments: json!({"path":"large.txt", "start_line":1, "end_line":300}),
            }]
        } else {
            vec![]
        };
        Ok(ModelOutput {
            content: if tool_calls.is_empty() {
                "Ready for operator review.".into()
            } else {
                String::new()
            },
            tool_calls,
            usage: Default::default(),
            response_state: None,
        })
    }
}

async fn instance(
    dir: &std::path::Path,
    context: Arc<dyn ContextEngine>,
    model: Arc<PressureModel>,
    policy: ContextPressurePolicy,
) -> RuntimeInstance {
    let workspace = Arc::new(agent_workspace::Workspace::open(dir).await.unwrap());
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        context,
        model,
        Arc::new(tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap()),
        Arc::new(PolicyApprovalGate::permissive()),
        Some(Arc::new(
            agent_storage::FileEventJournal::open(workspace.state_dir().join("traces"))
                .await
                .unwrap(),
        )),
        AuthorityRecoveryServices::new(
            Arc::new(
                agent_storage::FileOperationJournal::open(dir.join("operations.jsonl"))
                    .unwrap()
                    .0,
            ),
            None,
        ),
    )
    .unwrap()
    .with_artifact_workspace(workspace)
    .with_context_pressure_policy(policy)
    .unwrap();
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    runtime
}
fn policy(bytes: u64) -> ContextPressurePolicy {
    ContextPressurePolicy {
        resident_item_limit: 256,
        resident_byte_limit: bytes,
        min_model_round_interval: 1,
        max_passes_per_turn: 2,
    }
}
async fn terminal(events: &mut broadcast::Receiver<RuntimeEventEnvelope>) -> Vec<RuntimeEvent> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut seen = Vec::new();
        loop {
            let event = events.recv().await.unwrap().event;
            if matches!(event, RuntimeEvent::TurnFailed { .. }) {
                panic!("unexpected failed turn: {event:?}");
            }
            let done = matches!(event, RuntimeEvent::TurnCompleted);
            seen.push(event);
            if done {
                return seen;
            }
        }
    })
    .await
    .unwrap()
}
fn model(context: Arc<SimpleContextEngine>, mutation_then_read: bool) -> Arc<PressureModel> {
    Arc::new(PressureModel {
        context,
        calls: AtomicUsize::new(0),
        mutation_then_read,
        probe_first: !mutation_then_read,
        requests: Mutex::new(vec![]),
        first_resident: AtomicUsize::new(0),
        latest_resident: AtomicUsize::new(0),
    })
}

#[tokio::test]
async fn pressure_gc_runs_before_the_next_model_and_keeps_required_error_evidence() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("large.txt"), "first probe source\n").unwrap();
    let context = Arc::new(SimpleContextEngine::new(SimpleContextConfig {
        context_store_dir: Some(dir.path().join("store")),
        ..Default::default()
    }));
    let model = model(context.clone(), false);
    let runtime = instance(
        dir.path(),
        context.clone(),
        model.clone(),
        policy(512 * 1024),
    )
    .await;
    runtime
        .handle()
        .set_focus("retain required evidence while exploring".into())
        .await
        .unwrap();
    let task_id = runtime.checkpoint().await.unwrap().current_task_id;
    context
        .ingest(ContextIngress::Pin {
            content: "PRESSURE_REQUIRED_CONSTRAINT".into(),
            kind: agent_contracts::ContextKind::Constraint,
        })
        .await
        .unwrap();
    for n in 0..600 {
        let scope_id = context.open_scope(ScopeKind::Tool, None).await.unwrap();
        context
            .ingest(ContextIngress::ToolObservation {
                facts: None,
                scope_id: Some(scope_id),
                output: ToolOutput {
                    call_id: format!("history-{n}"),
                    tool_name: "shell.exec".into(),
                    ok: true,
                    summary: "settled".into(),
                    model_content: format!(
                        "settled historical result {n} {}",
                        "detail ".repeat(150)
                    ),
                    artifact_ref: None,
                    metadata: json!({}),
                },
            })
            .await
            .unwrap();
        context.close_scope(scope_id).await.unwrap();
        context
            .maintain(ContextMaintenanceTrigger::AfterModel)
            .await
            .unwrap();
    }
    context
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            scope_id: None,
            output: ToolOutput {
                call_id: "fault".into(),
                tool_name: "verify.run".into(),
                ok: false,
                summary: "unresolved".into(),
                model_content: "PRESSURE_UNRESOLVED_ERROR".into(),
                artifact_ref: None,
                metadata: json!({}),
            },
        })
        .await
        .unwrap();
    let before = context.diagnostics().await.unwrap();
    assert!(before.resident_items >= 600);
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    let seen = terminal(&mut events).await;
    assert!(
        model.latest_resident.load(Ordering::SeqCst) < 20,
        "pressure collection must occur before transport, not only at final tail"
    );
    assert!(
        model.first_resident.load(Ordering::SeqCst) >= 600,
        "the configured model-round cooldown applies to the initial decision"
    );
    let request = model.requests.lock().unwrap()[1].clone();
    let body = request
        .messages
        .iter()
        .map(|message| message.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        body.contains("PRESSURE_REQUIRED_CONSTRAINT") && body.contains("PRESSURE_UNRESOLVED_ERROR")
    );
    assert!(
        seen.iter().any(
            |event| matches!(event, RuntimeEvent::ContextGc { report } if report.evicted >= 590)
        )
    );
    assert!(
        !seen
            .iter()
            .any(|event| matches!(event, RuntimeEvent::StorageGc { .. }))
    );
    let after = runtime.checkpoint().await.unwrap();
    assert_eq!(after.current_task_id, task_id);
    assert!(after.tasks.completed.is_empty());
    assert_eq!(
        context
            .diagnostics()
            .await
            .unwrap()
            .gc_storage_deleted_total,
        0
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn gated_pressure_gc_cancel_joins_rolls_back_and_continues_without_replaying_settled_effect()
{
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("large.txt"),
        (1..=300)
            .map(|n| format!("line {n:04} source body with bounded detail\n"))
            .collect::<String>(),
    )
    .unwrap();
    let inner = Arc::new(SimpleContextEngine::new(SimpleContextConfig {
        context_store_dir: Some(dir.path().join("store")),
        ..Default::default()
    }));
    let engine = Arc::new(GateEngine {
        inner: inner.clone(),
        armed: AtomicBool::new(true),
        entered: Notify::new(),
        release: Notify::new(),
        aborted: AtomicBool::new(false),
        reject_restore: AtomicBool::new(false),
        last_checkpoint: Mutex::new(None),
        gc_basis: Mutex::new(None),
        restored: Mutex::new(vec![]),
    });
    let model = model(inner.clone(), true);
    let runtime = instance(dir.path(), engine.clone(), model.clone(), policy(5_000)).await;
    runtime
        .handle()
        .set_focus("write the effect once, inspect source and finish".into())
        .await
        .unwrap();
    let task_id = runtime.checkpoint().await.unwrap().current_task_id;
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), engine.entered.notified())
        .await
        .expect("the real pressure GC did not enter its blocked boundary");
    assert_eq!(
        model.calls.load(Ordering::SeqCst),
        2,
        "the pressure pass must follow settled write/read and precede decision three"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("effect.txt")).unwrap(),
        EFFECT_CONTENT
    );
    tokio::time::timeout(Duration::from_secs(2), runtime.handle().status_snapshot())
        .await
        .expect("status must remain responsive while GC waits")
        .unwrap();
    let ack = tokio::time::timeout(Duration::from_secs(2), runtime.handle().cancel_turn())
        .await
        .expect("cancel must not wait for GC gate")
        .unwrap();
    assert!(matches!(ack, TurnCancelAck::Cancelled { .. }));
    assert!(
        engine.aborted.load(Ordering::SeqCst),
        "cancel acknowledgement follows dropped GC future"
    );
    let basis = engine
        .gc_basis
        .lock()
        .unwrap()
        .clone()
        .expect("pressure GC must have a rollback basis");
    assert_eq!(
        engine.restored.lock().unwrap().last(),
        Some(&basis),
        "the complete pre-maintenance state is restored after abort/join"
    );
    let cancelled = runtime.checkpoint().await.unwrap();
    assert_eq!(cancelled.current_task_id, task_id);
    assert!(cancelled.tasks.completed.is_empty());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("effect.txt")).unwrap(),
        EFFECT_CONTENT,
        "Context rollback must not undo a settled Core effect"
    );
    runtime.handle().continue_active_task().await.unwrap();
    let seen = terminal(&mut events).await;
    let writes = seen.iter().filter(|event| matches!(event, RuntimeEvent::ToolFinished { output, .. } if output.tool_name == "fs.write" && output.ok)).count();
    assert_eq!(
        writes, 1,
        "settled workspace effect is observed once and never replayed by pressure cancellation or continuation"
    );
    assert_eq!(model.calls.load(Ordering::SeqCst), 3);
    assert_eq!(runtime.checkpoint().await.unwrap().current_task_id, task_id);
    let resumed = model.requests.lock().unwrap()[2].clone();
    assert!(
        resumed
            .messages
            .iter()
            .any(|message| message.content.contains(DIRECTIVE))
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn rejected_pressure_gc_rollback_requires_recovery_and_does_not_replay_effect() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("large.txt"),
        (1..=300)
            .map(|n| format!("line {n:04} source body with bounded detail\n"))
            .collect::<String>(),
    )
    .unwrap();
    let inner = Arc::new(SimpleContextEngine::new(SimpleContextConfig {
        context_store_dir: Some(dir.path().join("store")),
        ..Default::default()
    }));
    let engine = Arc::new(GateEngine {
        inner: inner.clone(),
        armed: AtomicBool::new(true),
        entered: Notify::new(),
        release: Notify::new(),
        aborted: AtomicBool::new(false),
        reject_restore: AtomicBool::new(false),
        last_checkpoint: Mutex::new(None),
        gc_basis: Mutex::new(None),
        restored: Mutex::new(vec![]),
    });
    let model = model(inner, true);
    let runtime = instance(dir.path(), engine.clone(), model.clone(), policy(5_000)).await;
    runtime
        .handle()
        .set_focus("settle once and retain recovery fencing".into())
        .await
        .unwrap();
    runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), engine.entered.notified())
        .await
        .unwrap();
    assert_eq!(model.calls.load(Ordering::SeqCst), 2);
    engine.reject_restore.store(true, Ordering::SeqCst);
    let error = tokio::time::timeout(Duration::from_secs(2), runtime.handle().cancel_turn())
        .await
        .unwrap()
        .unwrap_err();
    assert!(
        matches!(error, agent_contracts::AgentError::RecoveryRequired(_)),
        "a failed complete rollback cannot emit trustworthy Cancelled: {error}"
    );
    assert!(engine.aborted.load(Ordering::SeqCst));
    assert!(engine.restored.lock().unwrap().is_empty());
    let error = runtime.handle().continue_active_task().await.unwrap_err();
    assert!(
        matches!(error, agent_contracts::AgentError::RecoveryRequired(_)),
        "unknown Context state fences continuation: {error}"
    );
    assert_eq!(
        model.calls.load(Ordering::SeqCst),
        2,
        "recovery fencing must not call the model or replay effects"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("effect.txt")).unwrap(),
        EFFECT_CONTENT
    );
    runtime.shutdown().await.unwrap();
}
