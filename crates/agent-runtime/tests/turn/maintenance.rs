//! W04: each turn maintenance phase runs as a cancellable operation.
//! A blocked maintenance pass must not keep the actor from answering
//! cancel_turn, and aborting the pass must be the engine's safe failure.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::Duration;

use agent_contracts::{
    AgentError, AgentResult, ContextDiagnostics, ContextEngine, ContextGcReport, ContextIngress,
    ContextItemSummary, ContextMaintenanceReport, ContextMaintenanceTrigger, ContextQuery,
    ContextStateTransition, MaterializedContext, ModelCapabilities, ModelOutput, ModelRequest,
    ModelTransport, RuntimeEvent, ScopeId, ScopeKind,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{RuntimeServices, spawn_runtime};

/// Engine that gates the BeforeModel maintenance pass. Dropping the gated
/// future marks `aborted`, proving cancellation killed the in-flight pass
/// instead of waiting it out.
#[derive(Debug)]
struct GatedMaintenanceEngine {
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    aborted: Arc<AtomicBool>,
    trigger: ContextMaintenanceTrigger,
    enabled: AtomicBool,
    fail_restore: AtomicBool,
    bodies: Mutex<Vec<String>>,
    focus: Mutex<Option<agent_contracts::FocusState>>,
    restores: AtomicUsize,
    gc_calls: AtomicUsize,
    projection_gate: AtomicBool,
    projection_fail: AtomicBool,
    gc_gate: AtomicBool,
    gc_recovery: AtomicBool,
    storage_gc_calls: AtomicUsize,
    restore_gate: AtomicBool,
    panic_restore: AtomicBool,
}

impl GatedMaintenanceEngine {
    fn new(trigger: ContextMaintenanceTrigger) -> Self {
        Self {
            entered: Arc::new(tokio::sync::Notify::new()),
            release: Arc::new(tokio::sync::Notify::new()),
            aborted: Arc::new(AtomicBool::new(false)),
            trigger,
            enabled: AtomicBool::new(true),
            fail_restore: AtomicBool::new(false),
            bodies: Mutex::new(Vec::new()),
            focus: Mutex::new(None),
            restores: AtomicUsize::new(0),
            gc_calls: AtomicUsize::new(0),
            projection_gate: AtomicBool::new(false),
            projection_fail: AtomicBool::new(false),
            gc_gate: AtomicBool::new(false),
            gc_recovery: AtomicBool::new(false),
            storage_gc_calls: AtomicUsize::new(0),
            restore_gate: AtomicBool::new(false),
            panic_restore: AtomicBool::new(false),
        }
    }

    async fn wait_entered(&self) {
        tokio::time::timeout(Duration::from_secs(2), self.entered.notified())
            .await
            .expect("maintenance did not enter its gate");
    }
}

struct AbortGuard {
    aborted: Arc<AtomicBool>,
    completed: bool,
}
impl Drop for AbortGuard {
    fn drop(&mut self) {
        if !self.completed {
            self.aborted.store(true, Ordering::SeqCst);
        }
    }
}

#[async_trait::async_trait]
impl ContextEngine for GatedMaintenanceEngine {
    async fn ingest(&self, ingress: ContextIngress) -> AgentResult<()> {
        if matches!(
            &ingress,
            ContextIngress::ContextDirective {
                action: agent_contracts::ContextAction::CheckedFiles { .. }
            }
        ) {
            if self.projection_fail.load(Ordering::SeqCst) {
                self.bodies
                    .lock()
                    .unwrap()
                    .push("projection:mutated".into());
                return Err(AgentError::Context(
                    "injected GC root projection failure".into(),
                ));
            }
            if self.projection_gate.swap(false, Ordering::SeqCst) {
                self.bodies
                    .lock()
                    .unwrap()
                    .push("projection:mutated".into());
                let mut guard = AbortGuard {
                    aborted: self.aborted.clone(),
                    completed: false,
                };
                self.entered.notify_one();
                self.release.notified().await;
                guard.completed = true;
            }
        }
        let body = match ingress {
            ContextIngress::UserMessage { content } => Some(format!("user:{content}")),
            ContextIngress::AssistantMessage { content } => Some(format!("assistant:{content}")),
            ContextIngress::ToolObservation { output, .. } => {
                Some(format!("tool:{}", output.call_id))
            }
            ContextIngress::FocusChanged { focus } => {
                *self.focus.lock().unwrap() = Some(focus);
                None
            }
            ContextIngress::FocusCleared => {
                *self.focus.lock().unwrap() = None;
                None
            }
            _ => None,
        };
        if let Some(body) = body {
            self.bodies.lock().unwrap().push(body);
        }
        Ok(())
    }
    async fn maintain(
        &self,
        trigger: ContextMaintenanceTrigger,
    ) -> AgentResult<ContextMaintenanceReport> {
        if trigger == self.trigger && self.enabled.load(Ordering::SeqCst) {
            let mut guard = AbortGuard {
                aborted: self.aborted.clone(),
                completed: false,
            };
            self.entered.notify_one();
            self.release.notified().await;
            guard.completed = true;
        }
        Ok(ContextMaintenanceReport::default())
    }
    async fn materialize(&self, _query: ContextQuery) -> AgentResult<MaterializedContext> {
        Ok(MaterializedContext {
            materialization_id: 0,
            focus: None,
            task: None,
            items: Vec::new(),
            external: Default::default(),
            selected: Vec::new(),
            approx_tokens: 0,
            foreground: Vec::new(),
            required_item_ids: Vec::new(),
            required_misses: Default::default(),
            optional_misses: Default::default(),
            diagnostics: ContextDiagnostics::default(),
        })
    }
    async fn open_scope(&self, _kind: ScopeKind, _parent: Option<ScopeId>) -> AgentResult<ScopeId> {
        Ok(ScopeId::new())
    }
    async fn close_scope(&self, _scope_id: ScopeId) -> AgentResult<Vec<ContextStateTransition>> {
        Ok(Vec::new())
    }
    async fn diagnostics(&self) -> AgentResult<ContextDiagnostics> {
        Ok(ContextDiagnostics {
            focus_task_id: self
                .focus
                .lock()
                .unwrap()
                .as_ref()
                .map(|focus| focus.task_id),
            ..Default::default()
        })
    }
    async fn inspect(&self, _limit: usize) -> AgentResult<Vec<ContextItemSummary>> {
        Ok(Vec::new())
    }
    async fn checkpoint(&self) -> AgentResult<serde_json::Value> {
        Ok(serde_json::json!({
            "bodies":*self.bodies.lock().unwrap(),
            "focus":*self.focus.lock().unwrap(),
        }))
    }
    async fn restore(&self, data: serde_json::Value) -> AgentResult<()> {
        self.restores.fetch_add(1, Ordering::SeqCst);
        assert!(
            !self.panic_restore.load(Ordering::SeqCst),
            "injected restore panic"
        );
        if self.restore_gate.swap(false, Ordering::SeqCst) {
            self.entered.notify_one();
            self.release.notified().await;
        }
        if self.fail_restore.load(Ordering::SeqCst) {
            return Err(AgentError::Context("injected rollback failure".into()));
        }
        *self.bodies.lock().unwrap() = serde_json::from_value(data["bodies"].clone()).unwrap();
        *self.focus.lock().unwrap() = serde_json::from_value(data["focus"].clone()).unwrap();
        Ok(())
    }
    async fn gc(&self) -> AgentResult<ContextGcReport> {
        self.gc_calls.fetch_add(1, Ordering::SeqCst);
        if self.gc_recovery.load(Ordering::SeqCst) {
            return Err(AgentError::RecoveryRequired(
                "injected unknown GC state".into(),
            ));
        }
        if self.gc_gate.swap(false, Ordering::SeqCst) {
            self.entered.notify_one();
            self.release.notified().await;
        }
        Ok(ContextGcReport::default())
    }
    async fn storage_gc_protecting(
        &self,
        _: &[agent_contracts::ContextItemId],
        _: bool,
    ) -> AgentResult<agent_contracts::StorageGcReport> {
        self.storage_gc_calls.fetch_add(1, Ordering::SeqCst);
        Ok(agent_contracts::StorageGcReport::default())
    }
}

/// Records every model call; the cancelled turn must never reach it.
#[derive(Debug, Default)]
struct RecordingModel {
    calls: AtomicUsize,
    requests: Mutex<Vec<ModelRequest>>,
    budget_feedback: Mutex<Option<agent_contracts::CumulativeBudgetFeedback>>,
}

#[async_trait::async_trait]
impl ModelTransport for RecordingModel {
    fn cumulative_budget_feedback(&self) -> Option<agent_contracts::CumulativeBudgetFeedback> {
        self.budget_feedback.lock().unwrap().clone()
    }
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            tool_calls: true,
            ..Default::default()
        }
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        self.requests.lock().unwrap().push(request);
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ModelOutput {
            content: "should never happen".into(),
            tool_calls: Vec::new(),
            usage: Default::default(),
            response_state: None,
        })
    }
}

#[tokio::test]
async fn cancel_turn_answers_while_before_model_maintenance_is_blocked() {
    let engine = Arc::new(GatedMaintenanceEngine::new(
        ContextMaintenanceTrigger::BeforeModel,
    ));
    let entered = engine.entered.clone();
    let aborted = engine.aborted.clone();
    let model = Arc::new(RecordingModel::default());
    let services = Arc::new(RuntimeServices::new(
        CoreAuthorityConfig::default(),
        engine,
        model.clone() as Arc<dyn ModelTransport>,
        Arc::new(super::harness::TestToolDispatcher),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    ));
    let (handle, _task) = spawn_runtime(services);
    handle.start().await.unwrap();
    handle
        .set_focus("cancel during maintenance".into())
        .await
        .unwrap();

    let mut events = handle.subscribe();
    handle
        .user_message("long running maintenance first".into())
        .await
        .unwrap();

    // The spawned maintenance pass is in flight and gated: the round has
    // not reached the model.
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .expect("before-model maintenance did not start");

    // The acceptance: the cancel receipt arrives while the pass is still
    // blocked — the actor loop was never held by the maintenance await.
    let ack = tokio::time::timeout(Duration::from_secs(2), handle.cancel_turn())
        .await
        .expect("cancel_turn was stuck behind the blocked maintenance pass")
        .unwrap();
    assert!(matches!(
        ack,
        agent_contracts::TurnCancelAck::Cancelled { .. }
    ));

    // Aborting the spawned pass is the engine's safe failure: the gated
    // future was dropped at its await point.
    assert!(
        aborted.load(Ordering::SeqCst),
        "cancel acknowledgement must follow future drop"
    );
    assert_eq!(
        model.calls.load(Ordering::SeqCst),
        0,
        "a cancelled turn must never reach the model"
    );

    // The turn terminal is the typed cancellation, not a model round.
    let mut saw_cancelled = false;
    let mut saw_model_started = false;
    while let Ok(envelope) = events.try_recv() {
        match envelope.event {
            RuntimeEvent::TurnCancelled { .. } => saw_cancelled = true,
            RuntimeEvent::ModelStarted { .. } => saw_model_started = true,
            _ => {}
        }
    }
    assert!(saw_cancelled, "the turn must finalize as cancelled");
    assert!(!saw_model_started, "no model round may start after cancel");
    handle.stop().await.unwrap();
}

async fn input_runtime(
    engine: Arc<GatedMaintenanceEngine>,
    model: Arc<RecordingModel>,
) -> agent_runtime::RuntimeHandle {
    let (handle, _) = spawn_runtime(Arc::new(RuntimeServices::new(
        CoreAuthorityConfig::default(),
        engine,
        model,
        Arc::new(super::harness::TestToolDispatcher),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    )));
    handle.start().await.unwrap();
    handle
        .set_focus("maintenance admission".into())
        .await
        .unwrap();
    handle
}

#[tokio::test]
async fn gc_projection_does_not_block_cancel_and_is_rolled_back_before_ack() {
    let engine = Arc::new(GatedMaintenanceEngine::new(
        ContextMaintenanceTrigger::BeforeModel,
    ));
    engine.enabled.store(false, Ordering::SeqCst);
    engine.projection_gate.store(true, Ordering::SeqCst);
    let model = Arc::new(RecordingModel::default());
    let handle = input_runtime(engine.clone(), model.clone()).await;
    let before = handle.list_tasks().await.unwrap();
    handle
        .user_message("preserve the active task through GC projection cancellation".into())
        .await
        .unwrap();
    engine.wait_entered().await;
    let ack = tokio::time::timeout(Duration::from_millis(500), handle.cancel_turn()).await;
    let responsive = ack.is_ok();
    if !responsive {
        engine.release.notify_waiters();
    }
    // Cleanup also on the old red path; never leave the actor parked.
    let _ = handle.stop().await;
    assert!(responsive, "GC projection held the actor command lane");
    assert!(
        engine.aborted.load(Ordering::SeqCst),
        "cancel must join the projection future"
    );
    assert!(
        !engine
            .bodies
            .lock()
            .unwrap()
            .iter()
            .any(|body| body == "projection:mutated"),
        "cancel must restore the projection checkpoint"
    );
    assert_eq!(engine.gc_calls.load(Ordering::SeqCst), 0);
    assert_eq!(model.calls.load(Ordering::SeqCst), 1);
    assert_eq!(before.len(), 1);
}

#[tokio::test]
async fn failed_gc_projection_prevents_gc_and_a_successful_turn_commit() {
    let engine = Arc::new(GatedMaintenanceEngine::new(
        ContextMaintenanceTrigger::BeforeModel,
    ));
    engine.enabled.store(false, Ordering::SeqCst);
    engine.projection_fail.store(true, Ordering::SeqCst);
    let handle = input_runtime(engine.clone(), Arc::new(RecordingModel::default())).await;
    let mut events = handle.subscribe();
    handle
        .user_message("fail safely before collecting required evidence".into())
        .await
        .unwrap();
    let completed = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::TurnCompleted => break true,
                RuntimeEvent::TurnCommitFailed { .. } | RuntimeEvent::TurnFailed { .. } => {
                    break false;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let _ = handle.stop().await;
    assert!(
        !completed,
        "a failed projection cannot certify a complete turn"
    );
    assert_eq!(
        engine.gc_calls.load(Ordering::SeqCst),
        0,
        "GC must not run using stale roots"
    );
    assert!(
        !engine
            .bodies
            .lock()
            .unwrap()
            .iter()
            .any(|body| body == "projection:mutated")
    );
}

#[tokio::test]
async fn failed_gc_projection_rollback_fences_without_an_automatic_restore_retry() {
    let engine = Arc::new(GatedMaintenanceEngine::new(
        ContextMaintenanceTrigger::BeforeModel,
    ));
    engine.enabled.store(false, Ordering::SeqCst);
    engine.projection_gate.store(true, Ordering::SeqCst);
    let model = Arc::new(RecordingModel::default());
    let handle = input_runtime(engine.clone(), model.clone()).await;
    handle
        .user_message("retain the unknown projection owner".into())
        .await
        .unwrap();
    engine.wait_entered().await;
    engine.fail_restore.store(true, Ordering::SeqCst);
    let outcome = tokio::time::timeout(Duration::from_secs(2), handle.cancel_turn())
        .await
        .unwrap();
    assert!(matches!(outcome, Err(AgentError::RecoveryRequired(_))));
    let restores = engine.restores.load(Ordering::SeqCst);
    assert!(restores > 0);
    assert!(matches!(
        handle.cancel_turn().await,
        Err(AgentError::RecoveryRequired(_))
    ));
    assert!(
        handle
            .user_message("must not start another model".into())
            .await
            .is_err()
    );
    let _ = handle.stop().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        engine.restores.load(Ordering::SeqCst),
        restores,
        "an uncertain restore cannot be retried automatically"
    );
    assert_eq!(model.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn shutdown_reports_unknown_rollback_after_the_gc_worker_has_stopped() {
    let engine = Arc::new(GatedMaintenanceEngine::new(
        ContextMaintenanceTrigger::BeforeModel,
    ));
    engine.enabled.store(false, Ordering::SeqCst);
    engine.projection_gate.store(true, Ordering::SeqCst);
    let services = RuntimeServices::new(
        CoreAuthorityConfig::default(),
        engine.clone(),
        Arc::new(RecordingModel::default()),
        Arc::new(super::harness::TestToolDispatcher),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    );
    let mut modules = agent_runtime::ModuleHost::new();
    modules.start().await.unwrap();
    let runtime = agent_runtime::RuntimeInstance::spawn(modules, services);
    runtime.start().await.unwrap();
    let handle = runtime.handle();
    handle.set_focus("unknown rollback".into()).await.unwrap();
    handle
        .user_message("stop after the worker joins".into())
        .await
        .unwrap();
    engine.wait_entered().await;
    engine.fail_restore.store(true, Ordering::SeqCst);
    assert!(matches!(
        handle.cancel_turn().await,
        Err(AgentError::RecoveryRequired(_))
    ));
    let restores = engine.restores.load(Ordering::SeqCst);
    let result = tokio::time::timeout(Duration::from_secs(2), runtime.shutdown()).await;
    assert!(
        matches!(result, Ok(Err(_))),
        "shutdown lost its bounded failure: {result:?}"
    );
    assert_eq!(engine.restores.load(Ordering::SeqCst), restores);
}

#[tokio::test]
async fn interrupted_worker_rollback_is_not_replayed_by_cancel_or_stop() {
    let engine = Arc::new(GatedMaintenanceEngine::new(
        ContextMaintenanceTrigger::BeforeModel,
    ));
    engine.enabled.store(false, Ordering::SeqCst);
    engine.projection_fail.store(true, Ordering::SeqCst);
    engine.restore_gate.store(true, Ordering::SeqCst);
    let handle = input_runtime(engine.clone(), Arc::new(RecordingModel::default())).await;
    handle
        .user_message("cancel while rollback is in flight".into())
        .await
        .unwrap();
    engine.wait_entered().await;
    let result = tokio::time::timeout(Duration::from_secs(2), handle.cancel_turn())
        .await
        .unwrap();
    assert!(matches!(result, Err(AgentError::RecoveryRequired(_))));
    assert_eq!(engine.restores.load(Ordering::SeqCst), 1);
    assert!(matches!(
        handle.cancel_turn().await,
        Err(AgentError::RecoveryRequired(_))
    ));
    let _ = handle.stop().await;
    assert_eq!(engine.restores.load(Ordering::SeqCst), 1);
    assert_eq!(engine.gc_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn gc_rollback_panic_keeps_inspection_live_and_does_not_retry_restore() {
    let engine = Arc::new(GatedMaintenanceEngine::new(
        ContextMaintenanceTrigger::BeforeModel,
    ));
    engine.enabled.store(false, Ordering::SeqCst);
    engine.projection_gate.store(true, Ordering::SeqCst);
    let handle = input_runtime(engine.clone(), Arc::new(RecordingModel::default())).await;
    handle
        .user_message("cancel before a panicking rollback".into())
        .await
        .unwrap();
    engine.wait_entered().await;
    engine.panic_restore.store(true, Ordering::SeqCst);
    let result = tokio::time::timeout(Duration::from_secs(2), handle.cancel_turn())
        .await
        .unwrap();
    assert!(matches!(result, Err(AgentError::RecoveryRequired(_))));
    tokio::time::timeout(Duration::from_millis(500), handle.status_snapshot())
        .await
        .expect("a rollback panic must not kill the actor")
        .unwrap();
    assert!(
        handle
            .user_message("no mutation after the panic".into())
            .await
            .is_err()
    );
    let _ = handle.stop().await;
    assert_eq!(engine.restores.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn cancel_discards_a_turn_gc_waiting_behind_an_older_idle_owner() {
    let engine = Arc::new(GatedMaintenanceEngine::new(
        ContextMaintenanceTrigger::BeforeModel,
    ));
    engine.enabled.store(false, Ordering::SeqCst);
    let model = Arc::new(RecordingModel::default());
    let handle = input_runtime(engine.clone(), model.clone()).await;
    let mut events = handle.subscribe();
    handle.user_message("first task".into()).await.unwrap();
    completed(&mut events).await;
    engine.gc_gate.store(true, Ordering::SeqCst);
    handle
        .complete_current_task("close the first task".into())
        .await
        .unwrap();
    engine.wait_entered().await;
    handle
        .user_message("retain this next directive".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if matches!(
                events.recv().await.unwrap().event,
                RuntimeEvent::ContextMaintained {
                    trigger: ContextMaintenanceTrigger::AfterModel,
                    ..
                }
            ) {
                break;
            }
        }
    })
    .await
    .expect("the next turn must reach its deferred GC");
    let task = handle.status_snapshot().await.unwrap().focus_task_id;
    assert_eq!(engine.gc_calls.load(Ordering::SeqCst), 2);
    let cancelled = tokio::time::timeout(Duration::from_secs(2), handle.cancel_turn())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        cancelled,
        agent_contracts::TurnCancelAck::Cancelled { .. }
    ));
    engine.release.notify_one();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        engine.gc_calls.load(Ordering::SeqCst),
        2,
        "cancelled queued GC must never dispatch"
    );
    handle.continue_active_task().await.unwrap();
    completed(&mut events).await;
    assert_eq!(handle.status_snapshot().await.unwrap().focus_task_id, task);
    assert_eq!(model.calls.load(Ordering::SeqCst), 3);
    assert_eq!(
        engine
            .bodies
            .lock()
            .unwrap()
            .iter()
            .filter(|body| body.as_str() == "user:retain this next directive")
            .count(),
        1
    );
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn concurrent_captures_wait_behind_maintenance_without_blocking_the_actor() {
    let engine = Arc::new(GatedMaintenanceEngine::new(
        ContextMaintenanceTrigger::Checkpoint,
    ));
    let services = RuntimeServices::new(
        CoreAuthorityConfig::default(),
        engine.clone(),
        Arc::new(RecordingModel::default()),
        Arc::new(super::harness::TestToolDispatcher),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    );
    let mut modules = agent_runtime::ModuleHost::new();
    modules.start().await.unwrap();
    let runtime = Arc::new(agent_runtime::RuntimeInstance::spawn(modules, services));
    runtime.start().await.unwrap();
    let handle = runtime.handle().clone();
    handle
        .set_focus("concurrent checkpoint captures".into())
        .await
        .unwrap();
    let first_runtime = runtime.clone();
    let first_capture = tokio::spawn(async move { first_runtime.checkpoint().await });
    engine.wait_entered().await;
    let capture_handle = runtime.clone();
    let capture = tokio::spawn(async move { capture_handle.checkpoint().await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    let responsive = tokio::time::timeout(Duration::from_millis(500), handle.status_snapshot())
        .await
        .is_ok();
    engine.enabled.store(false, Ordering::SeqCst);
    engine.release.notify_waiters();
    let checkpoint = tokio::time::timeout(Duration::from_secs(3), capture)
        .await
        .unwrap()
        .unwrap();
    let first = tokio::time::timeout(Duration::from_secs(3), first_capture)
        .await
        .unwrap()
        .unwrap();
    assert!(first.is_ok(), "{first:?}");
    let runtime = Arc::try_unwrap(runtime)
        .ok()
        .expect("capture task must release its runtime owner");
    let _ = runtime.shutdown().await;
    assert!(
        responsive,
        "concurrent checkpoint maintenance blocked the actor command lane"
    );
    assert!(checkpoint.is_ok(), "{checkpoint:?}");
}

#[tokio::test]
async fn completion_gc_projection_serializes_new_context_mutation_until_it_settles() {
    let engine = Arc::new(GatedMaintenanceEngine::new(
        ContextMaintenanceTrigger::BeforeModel,
    ));
    engine.enabled.store(false, Ordering::SeqCst);
    let model = Arc::new(RecordingModel::default());
    let handle = input_runtime(engine.clone(), model).await;
    let mut events = handle.subscribe();
    handle
        .user_message("finish this task".into())
        .await
        .unwrap();
    completed(&mut events).await;
    engine.projection_gate.store(true, Ordering::SeqCst);
    let closing_handle = handle.clone();
    let closing = tokio::spawn(async move {
        closing_handle
            .complete_current_task("operator closure".into())
            .await
    });
    engine.wait_entered().await;
    let before = engine
        .focus
        .lock()
        .unwrap()
        .as_ref()
        .map(|focus| focus.task_id);
    let mutation = tokio::time::timeout(
        Duration::from_millis(500),
        handle.set_focus("cannot interleave with a rollback basis".into()),
    )
    .await
    .expect("the actor must stay responsive during a root projection");
    assert!(
        mutation.is_err(),
        "context mutation crossed the GC transaction"
    );
    assert_eq!(
        engine
            .focus
            .lock()
            .unwrap()
            .as_ref()
            .map(|focus| focus.task_id),
        before
    );
    assert!(
        !closing.is_finished(),
        "completion receipt must retain its boundary sequencing"
    );
    engine.release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), closing)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    handle.set_focus("the next task".into()).await.unwrap();
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn completion_storage_gc_cannot_follow_a_recovery_required_pass() {
    let engine = Arc::new(GatedMaintenanceEngine::new(
        ContextMaintenanceTrigger::BeforeModel,
    ));
    engine.enabled.store(false, Ordering::SeqCst);
    let handle = input_runtime(engine.clone(), Arc::new(RecordingModel::default())).await;
    let mut events = handle.subscribe();
    handle
        .user_message("finish before the unknown pass".into())
        .await
        .unwrap();
    completed(&mut events).await;
    engine.gc_recovery.store(true, Ordering::SeqCst);
    handle
        .complete_current_task("operator closure".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !matches!(
            events.recv().await.unwrap().event,
            RuntimeEvent::RecoveryRequired
        ) {}
    })
    .await
    .expect("unknown GC state must be fenced");
    assert_eq!(engine.storage_gc_calls.load(Ordering::SeqCst), 0);
    assert!(
        handle
            .set_focus("cannot resume normally".into())
            .await
            .is_err()
    );
    let _ = handle.stop().await;
}

async fn completed(
    events: &mut tokio::sync::broadcast::Receiver<agent_contracts::RuntimeEventEnvelope>,
) {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if matches!(
                events.recv().await.unwrap().event,
                RuntimeEvent::TurnCompleted
            ) {
                break;
            }
        }
    })
    .await
    .expect("turn did not complete");
}

#[tokio::test]
async fn user_input_cancel_rolls_back_before_admitting_queued_input() {
    let engine = Arc::new(GatedMaintenanceEngine::new(
        ContextMaintenanceTrigger::UserInput,
    ));
    let model = Arc::new(RecordingModel::default());
    let handle = input_runtime(engine.clone(), model.clone()).await;
    let mut events = handle.subscribe();
    let waiting = tokio::spawn({
        let handle = handle.clone();
        async move { handle.user_message("cancelled body".into()).await }
    });
    engine.wait_entered().await;
    assert!(
        !waiting.is_finished(),
        "input must await its transaction receipt"
    );
    handle.user_message("queued body".into()).await.unwrap();
    engine.enabled.store(false, Ordering::SeqCst);
    let ack = tokio::time::timeout(Duration::from_secs(2), handle.cancel_turn())
        .await
        .expect("cancel waited on UserInput")
        .unwrap();
    assert!(matches!(
        ack,
        agent_contracts::TurnCancelAck::Cancelled { .. }
    ));
    assert!(engine.aborted.load(Ordering::SeqCst));
    assert!(matches!(waiting.await.unwrap(), Err(AgentError::Cancelled)));
    completed(&mut events).await;
    let bodies = engine.bodies.lock().unwrap().clone();
    assert!(!bodies.iter().any(|body| body.contains("cancelled body")));
    assert_eq!(
        bodies
            .iter()
            .filter(|body| body.as_str() == "user:queued body")
            .count(),
        1
    );
    assert_eq!(model.calls.load(Ordering::SeqCst), 1);
    assert_eq!(engine.restores.load(Ordering::SeqCst), 1);
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn user_input_cancel_rollback_failure_is_recovery_required() {
    let engine = Arc::new(GatedMaintenanceEngine::new(
        ContextMaintenanceTrigger::UserInput,
    ));
    engine.fail_restore.store(true, Ordering::SeqCst);
    let model = Arc::new(RecordingModel::default());
    let handle = input_runtime(engine.clone(), model.clone()).await;
    let mut events = handle.subscribe();
    let waiting = tokio::spawn({
        let handle = handle.clone();
        async move { handle.user_message("unrestorable body".into()).await }
    });
    engine.wait_entered().await;
    let error = tokio::time::timeout(Duration::from_secs(2), handle.cancel_turn())
        .await
        .unwrap()
        .unwrap_err();
    assert!(matches!(error, AgentError::RecoveryRequired(_)));
    assert!(matches!(
        waiting.await.unwrap(),
        Err(AgentError::RecoveryRequired(_))
    ));
    assert!(engine.aborted.load(Ordering::SeqCst));
    assert!(matches!(
        handle.user_message("must be refused".into()).await,
        Err(AgentError::RecoveryRequired(_))
    ));
    assert_eq!(model.calls.load(Ordering::SeqCst), 0);
    let mut observed = Vec::new();
    while let Ok(envelope) = events.try_recv() {
        observed.push(envelope.event);
    }
    let unknown = observed
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            RuntimeEvent::ModelUsed {
                role: agent_contracts::ModelCallRole::Maintenance,
                usage_identity: agent_contracts::UsageIdentity::Unknown,
                ..
            } => Some(index),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        unknown.len(),
        1,
        "interrupted maintenance must retain unknown usage"
    );
    let recovery = observed
        .iter()
        .position(|event| matches!(event, RuntimeEvent::RecoveryRequired))
        .unwrap();
    assert!(unknown[0] < recovery);
    handle.stop().await.unwrap();
}

struct RejectUsageJournal;
#[async_trait::async_trait]
impl agent_contracts::EventJournal for RejectUsageJournal {
    async fn append(&self, event: &agent_contracts::RuntimeEventEnvelope) -> AgentResult<()> {
        if matches!(event.event, RuntimeEvent::ModelUsed { .. }) {
            return Err(AgentError::Storage(
                "fixture maintenance usage audit failure".into(),
            ));
        }
        Ok(())
    }
}

#[tokio::test]
async fn cancelled_maintenance_joins_and_rolls_back_when_usage_audit_fails() {
    let engine = Arc::new(GatedMaintenanceEngine::new(
        ContextMaintenanceTrigger::UserInput,
    ));
    let model = Arc::new(RecordingModel::default());
    let (handle, _task) = spawn_runtime(Arc::new(RuntimeServices::new(
        CoreAuthorityConfig::default(),
        engine.clone(),
        model.clone(),
        Arc::new(super::harness::TestToolDispatcher),
        Arc::new(PolicyApprovalGate::read_only()),
        Some(Arc::new(RejectUsageJournal)),
    )));
    handle.start().await.unwrap();
    handle
        .set_focus("audit failure cleanup".into())
        .await
        .unwrap();
    let waiting = tokio::spawn({
        let handle = handle.clone();
        async move { handle.user_message("cancelled body".into()).await }
    });
    engine.wait_entered().await;
    handle
        .user_message("queued correction".into())
        .await
        .unwrap();
    let cancelled = handle.cancel_turn().await;
    let input_result = waiting.await.unwrap();
    assert!(matches!(cancelled, Err(AgentError::RecoveryRequired(_))));
    assert!(matches!(input_result, Err(AgentError::Cancelled)));
    assert!(engine.aborted.load(Ordering::SeqCst));
    assert_eq!(engine.restores.load(Ordering::SeqCst), 1);
    assert!(engine.bodies.lock().unwrap().is_empty());
    assert_eq!(model.calls.load(Ordering::SeqCst), 0);
    assert!(matches!(
        handle.user_message("must stay fenced".into()).await,
        Err(AgentError::RecoveryRequired(_))
    ));
    handle.stop().await.unwrap();
}

fn live_budget_feedback() -> agent_contracts::CumulativeBudgetFeedback {
    serde_json::from_value(serde_json::json!({"state":"current","snapshot":{
        "schema":agent_contracts::CUMULATIVE_BUDGET_SCHEMA,"scope":"b".repeat(32),"sequence":4,
        "request_limit":20,"requests_used":3,"input_limit":1000,"output_limit":2000,
        "input_committed":400,"output_committed":50,"input_reserved":300,"output_reserved":100,
        "unknown_input_reserved":300,"unknown_output_reserved":100,"unknown_requests":1,
        "observed_input_reservation_peak":300,"observed_output_reservation_peak":100,"admission_closed":false
    }})).unwrap()
}

async fn autonomous_input_runtime(
    engine: Arc<GatedMaintenanceEngine>,
    model: Arc<RecordingModel>,
) -> (agent_runtime::RuntimeInstance, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let workspace = Arc::new(
        agent_workspace::Workspace::open(directory.path())
            .await
            .unwrap(),
    );
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig {
            max_tool_rounds: 5,
            ..Default::default()
        },
        engine,
        model,
        Arc::new(tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap()),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
        agent_runtime::AuthorityRecoveryServices::new(
            Arc::new(
                agent_storage::FileOperationJournal::open(
                    directory.path().join("operations.jsonl"),
                )
                .unwrap()
                .0,
            ),
            None,
        ),
    )
    .unwrap()
    .with_artifact_workspace(workspace);
    let mut modules = agent_runtime::ModuleHost::new();
    modules.start().await.unwrap();
    let runtime = agent_runtime::RuntimeInstance::spawn(modules, services);
    runtime.start().await.unwrap();
    runtime
        .handle()
        .enable_autonomous_execution(agent_runtime::AutonomousExecutionPolicy {
            max_final_reviews: 2,
            max_duration_ms: 60_000,
        })
        .await
        .unwrap();
    runtime
        .handle()
        .set_focus("bounded correction".into())
        .await
        .unwrap();
    (runtime, directory)
}

async fn settled_events(
    events: &mut tokio::sync::broadcast::Receiver<agent_contracts::RuntimeEventEnvelope>,
    expect_budget_stop: bool,
) -> Vec<RuntimeEvent> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut rows = Vec::new();
        loop {
            let event = events.recv().await.unwrap().event;
            let terminal = matches!(
                event,
                RuntimeEvent::TurnCompleted
                    | RuntimeEvent::TurnFailed { .. }
                    | RuntimeEvent::RecoveryRequired
            );
            if terminal {
                if expect_budget_stop {
                    assert!(
                        matches!(
                            event,
                            RuntimeEvent::TurnFailed {
                                class: agent_contracts::RuntimeFailureClass::RunBudget,
                                retryable: false,
                                ..
                            }
                        ),
                        "unexpected budget terminal: {event:?}, {rows:#?}"
                    );
                    assert!(
                        !rows
                            .iter()
                            .any(|row| matches!(row, RuntimeEvent::AssistantMessage { .. }))
                    );
                } else {
                    assert!(
                        matches!(event, RuntimeEvent::TurnCompleted),
                        "{event:?}, {rows:#?}"
                    );
                }
            }
            rows.push(event);
            if terminal {
                return rows;
            }
        }
    })
    .await
    .expect("bounded corrected turn")
}

#[tokio::test]
async fn autonomous_maintenance_cancel_preserves_correction_budget_and_recovery_fence() {
    for rollback_fails in [false, true] {
        let engine = Arc::new(GatedMaintenanceEngine::new(
            ContextMaintenanceTrigger::BeforeModel,
        ));
        let model = Arc::new(RecordingModel::default());
        *model.budget_feedback.lock().unwrap() = Some(live_budget_feedback());
        let (runtime, _directory) = autonomous_input_runtime(engine.clone(), model.clone()).await;
        let original = runtime.checkpoint().await.unwrap();
        let task_id = original.tasks.tasks[0].id;
        let deadline = original.tasks.tasks[0]
            .resume
            .autonomous_budget
            .as_ref()
            .unwrap()
            .deadline_ms;
        let handle = runtime.handle();
        let mut events = handle.subscribe();
        handle
            .user_message("original directive".into())
            .await
            .unwrap();
        engine.wait_entered().await;
        let correction = handle
            .steer_active_task("CORRECTED bounded directive".into(), Some(task_id))
            .await
            .unwrap();
        assert_eq!(
            correction,
            agent_runtime::SteeringOutcome::Accepted {
                disposition: agent_runtime::SteeringDisposition::Queued,
                task_id,
            }
        );
        // The trusted source advances independently of Context rollback.
        let mut exhausted = live_budget_feedback();
        let snapshot = exhausted.snapshot.as_mut().unwrap();
        snapshot.sequence += 1;
        snapshot.input_committed = 700;
        *model.budget_feedback.lock().unwrap() = Some(exhausted.clone());
        engine.enabled.store(false, Ordering::SeqCst);
        engine.fail_restore.store(rollback_fails, Ordering::SeqCst);
        let cancelled = tokio::time::timeout(Duration::from_secs(3), handle.cancel_turn())
            .await
            .unwrap();
        assert!(engine.aborted.load(Ordering::SeqCst));
        assert_eq!(model.calls.load(Ordering::SeqCst), 0);
        if rollback_fails {
            assert!(matches!(cancelled, Err(AgentError::RecoveryRequired(_))));
            assert!(matches!(
                handle.user_message("must remain fenced".into()).await,
                Err(AgentError::RecoveryRequired(_))
            ));
            assert!(
                !engine
                    .bodies
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|body| body.contains("CORRECTED"))
            );
            let mut observed = Vec::new();
            while let Ok(envelope) = events.try_recv() {
                observed.push(envelope.event);
            }
            assert_eq!(
                observed
                    .iter()
                    .filter(|event| matches!(
                        event,
                        RuntimeEvent::ModelUsed {
                            role: agent_contracts::ModelCallRole::Maintenance,
                            usage_identity: agent_contracts::UsageIdentity::Unknown,
                            ..
                        }
                    ))
                    .count(),
                1
            );
            assert!(
                !observed
                    .iter()
                    .any(|event| matches!(event, RuntimeEvent::TurnCompleted))
            );
        } else {
            assert!(matches!(
                cancelled.unwrap(),
                agent_contracts::TurnCancelAck::Cancelled { .. }
            ));
            let observed = settled_events(&mut events, true).await;
            assert!(observed.iter().any(|event| matches!(
                event,
                RuntimeEvent::AutonomousExecutionStopped {
                    reason: agent_contracts::AutonomousStopReason::CumulativeBudget,
                    ..
                }
            )));
            assert_eq!(
                engine
                    .bodies
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|body| body.as_str() == "user:CORRECTED bounded directive")
                    .count(),
                1
            );
            let checkpoint = runtime.checkpoint().await.unwrap();
            assert_eq!(checkpoint.tasks.tasks.len(), 1);
            assert_eq!(checkpoint.tasks.tasks[0].id, task_id);
            assert_eq!(
                checkpoint.tasks.tasks[0].turn_intent,
                "CORRECTED bounded directive"
            );
            let budget = checkpoint.tasks.tasks[0]
                .resume
                .autonomous_budget
                .as_ref()
                .unwrap();
            assert_eq!(budget.decisions_used, 1);
            assert_eq!(budget.deadline_ms, deadline);
            runtime.restore(original).await.unwrap();
            handle
                .user_message("after old checkpoint restore".into())
                .await
                .unwrap();
            settled_events(&mut events, true).await;
            let checkpoint = runtime.checkpoint().await.unwrap();
            let budget = checkpoint.tasks.tasks[0]
                .resume
                .autonomous_budget
                .as_ref()
                .unwrap();
            assert_eq!(budget.decisions_used, 1);
            assert_eq!(budget.deadline_ms, deadline);
            assert_eq!(model.calls.load(Ordering::SeqCst), 0);
        }
        assert_eq!(model.cumulative_budget_feedback(), Some(exhausted));
        runtime.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn autonomous_correction_continues_after_cancel_and_restore_without_budget_refund() {
    for unavailable in [false, true] {
        let engine = Arc::new(GatedMaintenanceEngine::new(
            ContextMaintenanceTrigger::BeforeModel,
        ));
        let model = Arc::new(RecordingModel::default());
        *model.budget_feedback.lock().unwrap() = Some(live_budget_feedback());
        let (runtime, _directory) = autonomous_input_runtime(engine.clone(), model.clone()).await;
        let original = runtime.checkpoint().await.unwrap();
        let task_id = original.tasks.tasks[0].id;
        let deadline = original.tasks.tasks[0]
            .resume
            .autonomous_budget
            .as_ref()
            .unwrap()
            .deadline_ms;
        let handle = runtime.handle();
        let mut events = handle.subscribe();
        handle
            .user_message("original directive".into())
            .await
            .unwrap();
        engine.wait_entered().await;
        handle
            .steer_active_task("CORRECTED retained directive".into(), Some(task_id))
            .await
            .unwrap();
        let mut latest = live_budget_feedback();
        latest.snapshot.as_mut().unwrap().sequence += 1;
        latest.snapshot.as_mut().unwrap().input_committed = 550;
        if unavailable {
            latest.state = agent_contracts::CumulativeBudgetState::Unavailable;
        }
        *model.budget_feedback.lock().unwrap() = Some(latest.clone());
        engine.enabled.store(false, Ordering::SeqCst);
        handle.cancel_turn().await.unwrap();
        settled_events(&mut events, false).await;
        {
            let requests = model.requests.lock().unwrap();
            assert_eq!(requests.len(), 3);
            let data = requests[0]
                .messages
                .iter()
                .find(|message| message.content.contains("AUTONOMOUS RUN"))
                .expect("the request must carry current autonomous state");
            assert_eq!(data.role, agent_contracts::ModelRole::User);
            assert!(data.content.contains(if unavailable {
                "input_remaining=unknown"
            } else {
                "input_remaining=150"
            }));
            assert!(data.content.contains("unknown_input_retained=300"));
            assert!(
                requests[0]
                    .messages
                    .iter()
                    .any(|message| message.content.contains("CORRECTED retained directive"))
            );
        }
        let checkpoint = runtime.checkpoint().await.unwrap();
        assert_eq!(checkpoint.tasks.tasks[0].id, task_id);
        assert!(checkpoint.tasks.completed.is_empty());
        assert_eq!(
            checkpoint.tasks.tasks[0]
                .resume
                .autonomous_budget
                .as_ref()
                .unwrap()
                .decisions_used,
            4
        );
        runtime.restore(original).await.unwrap();
        handle
            .user_message("after old checkpoint restore".into())
            .await
            .unwrap();
        let observed = settled_events(&mut events, false).await;
        assert!(observed.iter().any(|event| matches!(
            event,
            RuntimeEvent::AutonomousExecutionStopped {
                reason: agent_contracts::AutonomousStopReason::DecisionBudget,
                ..
            }
        )));
        let checkpoint = runtime.checkpoint().await.unwrap();
        let budget = checkpoint.tasks.tasks[0]
            .resume
            .autonomous_budget
            .as_ref()
            .unwrap();
        assert_eq!(budget.decisions_used, 5);
        assert_eq!(budget.reviews_used, 2);
        assert_eq!(budget.deadline_ms, deadline);
        assert_eq!(model.calls.load(Ordering::SeqCst), 4);
        assert_eq!(model.cumulative_budget_feedback(), Some(latest));
        runtime.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn stop_during_user_input_joins_maintenance_and_restores_the_body() {
    let engine = Arc::new(GatedMaintenanceEngine::new(
        ContextMaintenanceTrigger::UserInput,
    ));
    let handle = input_runtime(engine.clone(), Arc::new(RecordingModel::default())).await;
    let waiting = tokio::spawn({
        let handle = handle.clone();
        async move { handle.user_message("abandoned input".into()).await }
    });
    engine.wait_entered().await;
    tokio::time::timeout(Duration::from_secs(2), handle.stop())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(waiting.await.unwrap(), Err(AgentError::Cancelled)));
    assert!(engine.aborted.load(Ordering::SeqCst));
    assert!(engine.bodies.lock().unwrap().is_empty());
}

#[tokio::test]
async fn continuation_cancel_does_not_reingest_or_replace_the_directive() {
    let engine = Arc::new(GatedMaintenanceEngine::new(
        ContextMaintenanceTrigger::UserInput,
    ));
    engine.enabled.store(false, Ordering::SeqCst);
    let handle = input_runtime(engine.clone(), Arc::new(RecordingModel::default())).await;
    let mut events = handle.subscribe();
    handle
        .user_message("original directive".into())
        .await
        .unwrap();
    completed(&mut events).await;
    let before = engine.bodies.lock().unwrap().clone();
    engine.enabled.store(true, Ordering::SeqCst);
    let waiting = tokio::spawn({
        let handle = handle.clone();
        async move { handle.continue_active_task().await }
    });
    engine.wait_entered().await;
    tokio::time::timeout(Duration::from_secs(2), handle.cancel_turn())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(waiting.await.unwrap(), Err(AgentError::Cancelled)));
    assert_eq!(*engine.bodies.lock().unwrap(), before);
    assert_eq!(engine.restores.load(Ordering::SeqCst), 0);
    engine.enabled.store(false, Ordering::SeqCst);
    handle.continue_active_task().await.unwrap();
    completed(&mut events).await;
    assert_eq!(
        engine
            .bodies
            .lock()
            .unwrap()
            .iter()
            .filter(|b| b.as_str() == "user:original directive")
            .count(),
        1
    );
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn cancelled_work_submission_has_no_success_receipt_and_can_retry() {
    let engine = Arc::new(GatedMaintenanceEngine::new(
        ContextMaintenanceTrigger::UserInput,
    ));
    let handle = input_runtime(engine.clone(), Arc::new(RecordingModel::default())).await;
    let mut events = handle.subscribe();
    let waiting = tokio::spawn({
        let handle = handle.clone();
        async move {
            handle
                .start_work("bounded work".into(), "request-1".into())
                .await
        }
    });
    engine.wait_entered().await;
    assert!(!waiting.is_finished());
    tokio::time::timeout(Duration::from_secs(2), handle.cancel_turn())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(waiting.await.unwrap(), Err(AgentError::Cancelled)));
    engine.enabled.store(false, Ordering::SeqCst);
    let receipt = handle
        .start_work("bounded work".into(), "request-1".into())
        .await
        .unwrap();
    assert_eq!(
        receipt.disposition,
        agent_runtime::WorkSubmissionDisposition::Accepted
    );
    completed(&mut events).await;
    let repeated = handle
        .start_work("bounded work".into(), "request-1".into())
        .await
        .unwrap();
    assert_eq!(
        repeated.disposition,
        agent_runtime::WorkSubmissionDisposition::AlreadyAccepted
    );
    assert_eq!(
        engine
            .bodies
            .lock()
            .unwrap()
            .iter()
            .filter(|b| b.as_str() == "user:bounded work")
            .count(),
        1
    );
    handle.stop().await.unwrap();
}

#[derive(Default)]
struct CommitJournal {
    pending: Mutex<Vec<RuntimeEvent>>,
    durable: Mutex<Vec<RuntimeEvent>>,
}

#[async_trait::async_trait]
impl agent_contracts::EventJournal for CommitJournal {
    async fn append(&self, envelope: &agent_contracts::RuntimeEventEnvelope) -> AgentResult<()> {
        self.pending.lock().unwrap().push(envelope.event.clone());
        Ok(())
    }
    async fn flush(&self) -> AgentResult<()> {
        self.durable
            .lock()
            .unwrap()
            .extend(self.pending.lock().unwrap().drain(..));
        Ok(())
    }
}

async fn cancel_committing_maintenance(trigger: ContextMaintenanceTrigger, expected_phase: &str) {
    let engine = Arc::new(GatedMaintenanceEngine::new(trigger));
    let committed = Arc::new(AtomicUsize::new(0));
    let rolled_back = Arc::new(AtomicUsize::new(0));
    let model = Arc::new(super::harness::TwoRoundToolModel::default());
    let journal = Arc::new(CommitJournal::default());
    let services = Arc::new(RuntimeServices::new(
        CoreAuthorityConfig::default(),
        engine.clone(),
        model.clone(),
        Arc::new(super::effects::EffectToolDispatcher {
            committed: committed.clone(),
            rolled_back: rolled_back.clone(),
            release: None,
        }),
        Arc::new(PolicyApprovalGate::permissive()),
        Some(journal.clone()),
    ));
    let (handle, _) = spawn_runtime(services);
    handle.start().await.unwrap();
    handle.user_message("apply once".into()).await.unwrap();
    engine.wait_entered().await;
    assert_eq!(committed.load(Ordering::SeqCst), 1);
    let before = engine.bodies.lock().unwrap().clone();
    let error = tokio::time::timeout(Duration::from_secs(2), handle.cancel_turn())
        .await
        .expect("cancel waited on commit maintenance")
        .unwrap_err();
    assert!(matches!(error, AgentError::RecoveryRequired(_)));
    assert!(error.to_string().contains(expected_phase), "{error}");
    assert!(
        engine.aborted.load(Ordering::SeqCst),
        "receipt precedes engine future drop"
    );
    assert_eq!(*engine.bodies.lock().unwrap(), before);
    assert_eq!(
        engine.restores.load(Ordering::SeqCst),
        0,
        "post-effect state must never roll back"
    );
    assert_eq!(
        engine.gc_calls.load(Ordering::SeqCst),
        0,
        "later commit phases must stop"
    );
    let durable = journal.durable.lock().unwrap().clone();
    assert!(durable.iter().any(|event| matches!(event, RuntimeEvent::TurnCommitFailed { phase, .. } if phase == expected_phase)));
    assert!(
        durable
            .iter()
            .any(|event| matches!(event, RuntimeEvent::RecoveryRequired))
    );
    assert!(!durable.iter().any(|event| matches!(
        event,
        RuntimeEvent::TurnCompleted | RuntimeEvent::TurnCancelled { .. }
    )));
    let operation_id = durable
        .iter()
        .find_map(|event| match event {
            RuntimeEvent::OperationAccepted { snapshot } => Some(snapshot.identity.operation_id),
            _ => None,
        })
        .expect("Core admitted the effect operation");
    let agent_contracts::OperationQueryResult::Found { snapshot } =
        handle.query_operation(operation_id).await.unwrap()
    else {
        panic!("missing effect truth")
    };
    assert!(matches!(
        snapshot.state,
        agent_contracts::OperationState::Terminal {
            terminal: agent_contracts::OperationTerminal::Applied { .. },
            ..
        }
    ));
    engine.enabled.store(false, Ordering::SeqCst);
    engine.release.notify_one();
    assert!(matches!(
        handle.user_message("do not replay".into()).await,
        Err(AgentError::RecoveryRequired(_))
    ));
    assert_eq!(model.rounds.load(Ordering::SeqCst), 2);
    assert_eq!(committed.load(Ordering::SeqCst), 1);
    assert_eq!(rolled_back.load(Ordering::SeqCst), 0);
    handle.stop().await.unwrap();
}

#[tokio::test]
async fn after_tool_cancel_fences_commit_and_preserves_applied_effect() {
    cancel_committing_maintenance(ContextMaintenanceTrigger::AfterTool, "after_tool_maintain")
        .await;
}

#[tokio::test]
async fn after_model_cancel_fences_commit_and_preserves_applied_effect() {
    cancel_committing_maintenance(
        ContextMaintenanceTrigger::AfterModel,
        "after_model_maintain",
    )
    .await;
}
