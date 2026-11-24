//! Real Runtime + Core + SimpleContext; only the read-only dependency is gated.
//! No provider and no replay of the settled process effect.
use agent_contracts::{
    AgentResult, ModelCapabilities, ModelOutput, ModelRequest, ModelTransport,
    ResourceVersionOracle, RuntimeEvent, RuntimeEventEnvelope, ToolCall, TurnCancelAck,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::sync::{Notify, broadcast};

const DIRECTIVE: &str =
    "Read source.txt, perform the one requested effect, then finish; preserve this directive.";
struct Oracle {
    workspace: Arc<agent_workspace::Workspace>,
    entered: Notify,
    release: Notify,
    armed: AtomicBool,
    dropped: AtomicBool,
    panic_on_enter: bool,
}
struct Awaiting<'a>(&'a AtomicBool);
impl Drop for Awaiting<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}
#[async_trait::async_trait]
impl ResourceVersionOracle for Oracle {
    async fn revision(&self, path: &str) -> AgentResult<Option<String>> {
        if self.armed.swap(false, Ordering::SeqCst) {
            let _awaiting = Awaiting(&self.dropped);
            self.entered.notify_one();
            assert!(!self.panic_on_enter, "controlled version oracle panic");
            self.release.notified().await;
        }
        self.workspace.revision(path).await
    }
}
#[derive(Default)]
struct Model {
    calls: AtomicUsize,
    requests: Mutex<Vec<ModelRequest>>,
}
#[async_trait::async_trait]
impl ModelTransport for Model {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        self.requests.lock().unwrap().push(request);
        let calls = self.calls.fetch_add(1, Ordering::SeqCst);
        let tool_calls = match calls {
            0 => vec![ToolCall {
                id: "read".into(),
                name: "fs.read".into(),
                arguments: json!({"path":"source.txt"}),
            }],
            1 => {
                let argv = if cfg!(windows) {
                    vec!["cmd.exe", "/C", "echo effect>>effect.txt"]
                } else {
                    vec!["/bin/sh", "-c", "echo effect>>effect.txt"]
                };
                vec![ToolCall {
                    id: "one-effect".into(),
                    name: "process.run".into(),
                    arguments: json!({"argv":argv}),
                }]
            }
            _ => vec![],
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
    root: &std::path::Path,
    oracle: Arc<Oracle>,
    model: Arc<Model>,
) -> RuntimeInstance {
    let mut surface = tool_runtime::ToolLifecycleConfig::default();
    surface.always_loaded.push("process.run".into());
    let services = RuntimeServices::new(
        CoreAuthorityConfig::default(),
        Arc::new(SimpleContextEngine::new(SimpleContextConfig {
            context_store_dir: Some(root.join("context")),
            ..Default::default()
        })),
        model,
        Arc::new(
            tool_runtime::BuiltinToolDispatcher::with_config((*oracle.workspace).clone(), surface)
                .unwrap(),
        ),
        Arc::new(PolicyApprovalGate::permissive()),
        None,
    )
    .with_artifact_workspace(oracle.workspace.clone())
    .with_resource_version_oracle(oracle);
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    runtime
}
async fn terminal(events: &mut broadcast::Receiver<RuntimeEventEnvelope>) -> Vec<RuntimeEvent> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut seen = Vec::new();
        loop {
            let event = events.recv().await.unwrap().event;
            let done = matches!(
                event,
                RuntimeEvent::TurnCompleted | RuntimeEvent::RecoveryRequired
            );
            seen.push(event);
            if done {
                return seen;
            }
        }
    })
    .await
    .unwrap()
}
#[tokio::test]
async fn gated_resource_revalidation_keeps_status_and_cancel_live_then_explicitly_continues() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("source.txt"), "source body\n").unwrap();
    let oracle = Arc::new(Oracle {
        workspace: Arc::new(agent_workspace::Workspace::open(root.path()).await.unwrap()),
        entered: Notify::new(),
        release: Notify::new(),
        armed: AtomicBool::new(true),
        dropped: AtomicBool::new(false),
        panic_on_enter: false,
    });
    let model = Arc::new(Model::default());
    let runtime = instance(root.path(), oracle.clone(), model.clone()).await;
    runtime
        .handle()
        .set_focus("one task, one settled effect".into())
        .await
        .unwrap();
    let task = runtime.checkpoint().await.unwrap().current_task_id;
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    if tokio::time::timeout(Duration::from_secs(10), oracle.entered.notified())
        .await
        .is_err()
    {
        while let Ok(event) = events.try_recv() {
            if matches!(
                event.event,
                RuntimeEvent::ToolFinished { .. }
                    | RuntimeEvent::TurnFailed { .. }
                    | RuntimeEvent::RecoveryRequired
                    | RuntimeEvent::Error { .. }
            ) {
                eprintln!("{:?}", event.event);
            }
        }
        panic!(
            "real tool sequence must reach the gated version oracle, calls={}",
            model.calls.load(Ordering::SeqCst)
        );
    }
    assert_eq!(model.calls.load(Ordering::SeqCst), 2);
    let status = tokio::time::timeout(
        Duration::from_millis(750),
        runtime.handle().status_snapshot(),
    )
    .await;
    if status.is_err() {
        // Clean up the RED run before failing, instead of leaking an actor.
        oracle.release.notify_one();
        terminal(&mut events).await;
        runtime.shutdown().await.unwrap();
        panic!("status_snapshot blocked behind resource revalidation");
    }
    status.unwrap().unwrap();
    let ack = tokio::time::timeout(Duration::from_secs(2), runtime.handle().cancel_turn())
        .await
        .expect("cancel must not await the oracle gate")
        .unwrap();
    assert!(matches!(ack, TurnCancelAck::Cancelled { .. }));
    assert!(oracle.dropped.load(Ordering::SeqCst));
    assert_eq!(runtime.checkpoint().await.unwrap().current_task_id, task);
    runtime.handle().continue_active_task().await.unwrap();
    let seen = terminal(&mut events).await;
    assert_eq!(model.calls.load(Ordering::SeqCst), 3);
    assert_eq!(
        std::fs::read_to_string(root.path().join("effect.txt"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert!(
        model.requests.lock().unwrap()[2]
            .messages
            .iter()
            .any(|m| m.content.contains(DIRECTIVE))
    );
    assert!(
        !seen
            .iter()
            .any(|event| matches!(event, RuntimeEvent::RecoveryRequired))
    );
    assert_eq!(runtime.checkpoint().await.unwrap().current_task_id, task);
    runtime.shutdown().await.unwrap();
}

use agent_contracts::{
    ContextConsumptionAck, ContextDiagnostics, ContextEngine, ContextGcReport, ContextIngress,
    ContextItemSummary, ContextMaintenanceReport, ContextMaintenanceTrigger, ContextQuery,
    ContextStateTransition, MaterializedContext, ScopeId, ScopeKind,
};
use serde_json::Value;
struct PanicEngine {
    inner: Arc<SimpleContextEngine>,
    armed: AtomicBool,
    materialize: bool,
    reject_restore: bool,
    user_input: bool,
    restore_mode: u8,
    gate: Option<Arc<Notify>>,
    entered: Notify,
    restored: Mutex<Vec<Value>>,
    block_checkpoint: AtomicBool,
}
#[async_trait::async_trait]
impl ContextEngine for PanicEngine {
    async fn ingest(&self, ingress: ContextIngress) -> AgentResult<()> {
        self.inner.ingest(ingress).await
    }
    async fn maintain(
        &self,
        trigger: ContextMaintenanceTrigger,
    ) -> AgentResult<ContextMaintenanceReport> {
        if trigger
            == if self.user_input {
                ContextMaintenanceTrigger::UserInput
            } else {
                ContextMaintenanceTrigger::BeforeModel
            }
            && !self.materialize
            && self.armed.swap(false, Ordering::SeqCst)
        {
            self.inner
                .ingest(ContextIngress::Pin {
                    content: "PANIC_PARTIAL_MUTATION".into(),
                    kind: agent_contracts::ContextKind::Constraint,
                })
                .await?;
            self.entered.notify_one();
            if let Some(gate) = &self.gate {
                gate.notified().await;
            } else {
                panic!("controlled context maintenance dependency panic");
            }
        }
        self.inner.maintain(trigger).await
    }
    async fn gc(&self) -> AgentResult<ContextGcReport> {
        self.inner.gc().await
    }
    async fn materialize(&self, query: ContextQuery) -> AgentResult<MaterializedContext> {
        let preview = self.inner.materialize(query).await?;
        if self.materialize && self.armed.swap(false, Ordering::SeqCst) {
            self.entered.notify_one();
            if let Some(gate) = &self.gate {
                gate.notified().await;
            } else {
                panic!("controlled materialization panic");
            }
        }
        Ok(preview)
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
        if self.block_checkpoint.swap(false, Ordering::SeqCst) {
            self.entered.notify_one();
            std::future::pending::<()>().await;
        }
        self.inner.checkpoint().await
    }
    async fn restore(&self, value: Value) -> AgentResult<()> {
        if self.restore_mode == 2 {
            panic!("controlled rollback panic");
        }
        if self.restore_mode == 3 {
            std::future::pending::<()>().await;
        }
        if self.reject_restore {
            return Err(agent_contracts::AgentError::Storage(
                "controlled rollback rejection".into(),
            ));
        }
        self.inner.restore(value.clone()).await?;
        self.restored.lock().unwrap().push(value);
        Ok(())
    }
}

async fn preparation_panic_is_observable_and_fenced(
    materialize: bool,
    reject_restore: bool,
    preview_timeout: bool,
) {
    let root = tempfile::tempdir().unwrap();
    let inner = Arc::new(SimpleContextEngine::new(SimpleContextConfig {
        context_store_dir: Some(root.path().join("context")),
        ..Default::default()
    }));
    let engine = Arc::new(PanicEngine {
        inner: inner.clone(),
        armed: AtomicBool::new(true),
        materialize,
        reject_restore,
        user_input: false,
        restore_mode: 0,
        gate: preview_timeout.then(|| Arc::new(Notify::new())),
        entered: Notify::new(),
        restored: Mutex::new(vec![]),
        block_checkpoint: AtomicBool::new(false),
    });
    let workspace = Arc::new(agent_workspace::Workspace::open(root.path()).await.unwrap());
    let model = Arc::new(Model::default());
    let services = RuntimeServices::new(
        CoreAuthorityConfig::default(),
        engine.clone(),
        model.clone(),
        Arc::new(tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap()),
        Arc::new(PolicyApprovalGate::permissive()),
        None,
    )
    .with_artifact_workspace(workspace);
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    if preview_timeout {
        tokio::time::timeout(Duration::from_secs(3), engine.entered.notified())
            .await
            .unwrap();
        tokio::time::timeout(
            Duration::from_millis(750),
            runtime.handle().status_snapshot(),
        )
        .await
        .unwrap()
        .unwrap();
    }
    let observed = tokio::time::timeout(
        Duration::from_secs(if preview_timeout { 35 } else { 2 }),
        async {
            let mut unknown_rows = 0;
            loop {
                let event = events.recv().await.unwrap().event;
                if matches!(
                    event,
                    RuntimeEvent::ModelUsed {
                        role: agent_contracts::ModelCallRole::Maintenance,
                        ..
                    }
                ) {
                    unknown_rows += 1;
                }
                if matches!(event, RuntimeEvent::RecoveryRequired) {
                    break unknown_rows;
                }
            }
        },
    )
    .await;
    // Keep the red run bounded even if its spawned panic lost the completion.
    if observed.is_err() {
        let _ = runtime.handle().cancel_turn().await;
        let _ = runtime.shutdown().await;
        panic!("spawned preparation panic lost its completion");
    }
    assert_eq!(
        observed.unwrap(),
        usize::from(!materialize),
        "lost maintenance report keeps one unknown usage row, materialization is pure preview"
    );
    runtime.handle().status_snapshot().await.unwrap();
    assert!(matches!(
        runtime.handle().continue_active_task().await.unwrap_err(),
        agent_contracts::AgentError::RecoveryRequired(_)
    ));
    assert_eq!(model.calls.load(Ordering::SeqCst), 0);
    if !materialize && !reject_restore {
        assert!(
            !engine.restored.lock().unwrap().is_empty(),
            "panic must roll back the pre-maintenance checkpoint"
        );
        assert!(
            !inner
                .checkpoint()
                .await
                .unwrap()
                .to_string()
                .contains("PANIC_PARTIAL_MUTATION")
        );
    }
    if reject_restore {
        assert!(engine.restored.lock().unwrap().is_empty());
        assert!(
            inner
                .checkpoint()
                .await
                .unwrap()
                .to_string()
                .contains("PANIC_PARTIAL_MUTATION")
        );
    }
    runtime.shutdown().await.unwrap();
}
#[tokio::test]
async fn spawned_materialization_panic_emits_failure_instead_of_parking_the_turn_forever() {
    preparation_panic_is_observable_and_fenced(true, false, false).await;
}
#[tokio::test]
async fn spawned_maintenance_panic_rolls_back_and_emits_recovery_boundary() {
    preparation_panic_is_observable_and_fenced(false, false, false).await;
}

#[tokio::test]
async fn maintenance_panic_with_failed_rollback_cannot_resume_or_call_the_model() {
    preparation_panic_is_observable_and_fenced(false, true, false).await;
}

async fn oracle_failure_retains_unconfirmed_freshness(panic_on_enter: bool) {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("source.txt"), "source body\n").unwrap();
    let oracle = Arc::new(Oracle {
        workspace: Arc::new(agent_workspace::Workspace::open(root.path()).await.unwrap()),
        entered: Notify::new(),
        release: Notify::new(),
        armed: AtomicBool::new(true),
        dropped: AtomicBool::new(false),
        panic_on_enter,
    });
    let model = Arc::new(Model::default());
    let runtime = instance(root.path(), oracle.clone(), model.clone()).await;
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), oracle.entered.notified())
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_millis(750),
        runtime.handle().status_snapshot(),
    )
    .await
    .expect("read-only dependency must not monopolize command lane")
    .unwrap();
    let seen = terminal(&mut events).await;
    let expected = if panic_on_enter {
        "revalidation panicked"
    } else {
        "revalidation exceeded"
    };
    assert!(
        seen.iter().any(
            |event| matches!(event,RuntimeEvent::Warning{message} if message.contains(expected))
        )
    );
    assert!(
        !seen
            .iter()
            .any(|event| matches!(event, RuntimeEvent::RecoveryRequired))
    );
    assert!(
        !seen.iter().any(|event| matches!(
            event,
            RuntimeEvent::ModelUsed {
                role: agent_contracts::ModelCallRole::Maintenance,
                ..
            }
        )),
        "local hash failure is not provider cost"
    );
    assert_eq!(model.calls.load(Ordering::SeqCst), 3);
    assert!(oracle.dropped.load(Ordering::SeqCst));
    let checkpoint = runtime.checkpoint().await.unwrap();
    let fact = checkpoint.tasks.tasks[0]
        .resume
        .checked_files
        .iter()
        .find(|fact| fact.path == "source.txt")
        .unwrap();
    assert_eq!(
        fact.freshness,
        agent_contracts::ResourceFreshness::NeedsRevalidation
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("effect.txt"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    runtime.shutdown().await.unwrap();
}
#[tokio::test]
async fn resource_revalidation_deadline_is_bounded_and_does_not_promote_freshness() {
    oracle_failure_retains_unconfirmed_freshness(false).await;
}
#[tokio::test]
async fn resource_revalidation_panic_is_observable_and_does_not_promote_freshness() {
    oracle_failure_retains_unconfirmed_freshness(true).await;
}

async fn user_input_rollback_failure_is_bounded_and_fenced(
    cancel: bool,
    restore_mode: u8,
    user_input: bool,
) {
    let root = tempfile::tempdir().unwrap();
    let engine = Arc::new(PanicEngine {
        inner: Arc::new(SimpleContextEngine::new(SimpleContextConfig {
            context_store_dir: Some(root.path().join("context")),
            ..Default::default()
        })),
        armed: AtomicBool::new(true),
        materialize: false,
        reject_restore: false,
        user_input,
        restore_mode,
        gate: cancel.then(|| Arc::new(Notify::new())),
        entered: Notify::new(),
        restored: Mutex::new(vec![]),
        block_checkpoint: AtomicBool::new(false),
    });
    let workspace = Arc::new(agent_workspace::Workspace::open(root.path()).await.unwrap());
    let model = Arc::new(Model::default());
    let services = RuntimeServices::new(
        CoreAuthorityConfig::default(),
        engine.clone(),
        model.clone(),
        Arc::new(tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap()),
        Arc::new(PolicyApprovalGate::permissive()),
        None,
    )
    .with_artifact_workspace(workspace);
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    let handle = runtime.handle().clone();
    let input = tokio::spawn(async move { handle.user_message(DIRECTIVE.into()).await });
    tokio::time::timeout(Duration::from_secs(3), engine.entered.notified())
        .await
        .unwrap();
    if cancel {
        let result = tokio::time::timeout(Duration::from_secs(7), runtime.handle().cancel_turn())
            .await
            .expect("cancel rollback must be bounded");
        assert!(matches!(
            result,
            Err(agent_contracts::AgentError::RecoveryRequired(_))
        ));
    }
    let result = tokio::time::timeout(Duration::from_secs(7), input)
        .await
        .expect("input rollback must be bounded")
        .unwrap();
    if user_input {
        assert!(
            matches!(
                result,
                Err(agent_contracts::AgentError::RecoveryRequired(_))
            ),
            "{result:?}"
        );
    } else {
        result.unwrap();
    }
    tokio::time::timeout(Duration::from_secs(1), runtime.handle().status_snapshot())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        runtime.handle().continue_active_task().await,
        Err(agent_contracts::AgentError::RecoveryRequired(_))
    ));
    assert!(engine.restored.lock().unwrap().is_empty());
    assert_eq!(model.calls.load(Ordering::SeqCst), 0);
    runtime.shutdown().await.unwrap();
}
#[tokio::test]
async fn failed_user_input_rollback_panic_and_timeout_leave_actor_alive_and_fenced() {
    for mode in [2, 3] {
        user_input_rollback_failure_is_bounded_and_fenced(false, mode, true).await;
    }
}

#[tokio::test]
async fn a_slow_input_checkpoint_keeps_status_and_cancellation_serviceable() {
    let root = tempfile::tempdir().unwrap();
    let engine = Arc::new(PanicEngine {
        inner: Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        armed: AtomicBool::new(false),
        materialize: false,
        reject_restore: false,
        user_input: false,
        restore_mode: 0,
        gate: None,
        entered: Notify::new(),
        restored: Mutex::new(vec![]),
        block_checkpoint: AtomicBool::new(false),
    });
    let workspace = Arc::new(agent_workspace::Workspace::open(root.path()).await.unwrap());
    let model = Arc::new(Model::default());
    let services = RuntimeServices::new(
        CoreAuthorityConfig::default(),
        engine.clone(),
        model.clone(),
        Arc::new(tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap()),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    )
    .with_artifact_workspace(workspace);
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    runtime
        .handle()
        .set_focus("operator exercises a slow input checkpoint".into())
        .await
        .unwrap();
    engine.block_checkpoint.store(true, Ordering::SeqCst);
    let handle = runtime.handle().clone();
    let input = tokio::spawn(async move { handle.user_message(DIRECTIVE.into()).await });
    tokio::time::timeout(Duration::from_secs(2), engine.entered.notified())
        .await
        .unwrap();
    let status = tokio::time::timeout(
        Duration::from_millis(750),
        runtime.handle().status_snapshot(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(status.active_turn_id.is_some());
    let ack = tokio::time::timeout(Duration::from_secs(2), runtime.handle().cancel_turn())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        ack,
        agent_contracts::TurnCancelAck::Cancelled { .. }
    ));
    assert!(matches!(
        input.await.unwrap(),
        Err(agent_contracts::AgentError::Cancelled)
    ));
    assert_eq!(model.calls.load(Ordering::SeqCst), 0);
    runtime.shutdown().await.unwrap();
}
#[tokio::test]
async fn cancelled_user_input_rollback_panic_and_timeout_never_acknowledge_success() {
    for mode in [2, 3] {
        user_input_rollback_failure_is_bounded_and_fenced(true, mode, true).await;
    }
}

#[tokio::test]
async fn materialization_preview_deadline_emits_recovery_instead_of_waiting_for_host_timeout() {
    preparation_panic_is_observable_and_fenced(true, false, true).await;
}

#[tokio::test]
async fn cancelled_before_model_rollback_panic_and_timeout_never_acknowledge_success() {
    for mode in [2, 3] {
        user_input_rollback_failure_is_bounded_and_fenced(true, mode, false).await;
    }
}
