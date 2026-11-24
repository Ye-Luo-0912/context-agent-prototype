//! Explicit retirement must settle its own checkpoint before continuation.
use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use agent_contracts::{
    AgentError, AgentResult, ContextEngine, ContextMaintenanceTrigger, ModelCapabilities,
    ModelMessage, ModelOutput, ModelRequest, ModelRole, ModelTransport, RuntimeEvent,
    RuntimeEventEnvelope,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{AuthorityRecoveryServices, ModuleHost, RuntimeInstance, RuntimeServices};
use agent_storage::FileOperationJournal;
use agent_workspace::Workspace;

#[derive(Default)]
struct RecordingModel(Mutex<Vec<Vec<ModelMessage>>>);

#[async_trait::async_trait]
impl ModelTransport for RecordingModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(32_000),
            max_output_tokens: 256,
            ..Default::default()
        }
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        self.0.lock().unwrap().push(request.messages);
        Ok(ModelOutput {
            content: "segment finished; task remains active".into(),
            tool_calls: Vec::new(),
            usage: Default::default(),
            response_state: None,
        })
    }
}

async fn fixture(dir: &Path, model: Arc<RecordingModel>) -> RuntimeInstance {
    fixture_with_context(
        dir,
        model,
        Arc::new(super::harness::TestContextEngine),
        true,
    )
    .await
}

async fn fixture_with_context(
    dir: &Path,
    model: Arc<RecordingModel>,
    context: Arc<dyn ContextEngine>,
    with_store: bool,
) -> RuntimeInstance {
    let workspace = Arc::new(Workspace::open(dir).await.unwrap());
    let mut services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        context,
        model,
        Arc::new(super::harness::TestToolDispatcher),
        Arc::new(PolicyApprovalGate::permissive()),
        None,
        AuthorityRecoveryServices::new(
            Arc::new(
                FileOperationJournal::open(dir.join("retirement-operations.jsonl"))
                    .unwrap()
                    .0,
            ),
            None,
        ),
    )
    .unwrap();
    if with_store {
        services = services.with_artifact_workspace(workspace);
    }
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    runtime
}

async fn prepare_retirement(
    runtime: &RuntimeInstance,
    durable_admission: bool,
) -> (
    agent_runtime::TaskUserDirections,
    agent_contracts::RuntimeInputId,
) {
    let handle = runtime.handle();
    if durable_admission {
        handle.enable_durable_turn_admission().await.unwrap();
    }
    handle
        .set_focus("neutral release task".into())
        .await
        .unwrap();
    let mut events = handle.subscribe();
    for text in ["Retire this old source.", "Keep the public API stable."] {
        handle.user_message(text.into()).await.unwrap();
        finish(&mut events).await;
    }
    let before = handle.user_directions().await.unwrap().unwrap();
    let retired = before.prior[0].input_id.unwrap();
    (before, retired)
}

async fn finish(events: &mut tokio::sync::broadcast::Receiver<RuntimeEventEnvelope>) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::TurnCompleted => return,
                RuntimeEvent::TurnCommitFailed { .. } => panic!("turn commit failed"),
                _ => {}
            }
        }
    })
    .await
    .expect("bounded turn must settle");
}

#[tokio::test]
async fn tb158_retirement_settles_before_direct_continue_without_manual_checkpoint() {
    for durable_admission in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(RecordingModel::default());
        let runtime = fixture(dir.path(), model.clone()).await;
        let (before, retired) = prepare_retirement(&runtime, durable_admission).await;
        let handle = runtime.handle();
        let mut events = handle.subscribe();
        let revision = handle
            .forget_user_directions(before.task_id, before.revision, vec![retired])
            .await
            .unwrap();
        assert_eq!(revision, before.revision + 1);
        let mut durable_artifact = None;
        while let Ok(event) = events.try_recv() {
            if let RuntimeEvent::CheckpointDurable { artifact, .. } = event.event {
                durable_artifact = Some(artifact);
            }
        }
        let artifact = durable_artifact.expect("edit reply must follow its durable checkpoint");
        let stored =
            agent_runtime::CheckpointStore::new(dir.path().join(".focus-agent/checkpoints"))
                .load_verified(&artifact)
                .await
                .unwrap();
        let snapshot: agent_runtime::RuntimeCheckpoint = serde_json::from_slice(&stored).unwrap();
        assert!(snapshot.tasks.tasks[0].directive_history.prior.is_empty());
        handle.continue_active_task().await.unwrap();
        finish(&mut events).await;
        {
            let requests = model.0.lock().unwrap();
            assert_eq!(requests.len(), 3);
            let last = requests.last().unwrap();
            assert!(last.iter().any(|m| {
                m.role == ModelRole::User && m.content.contains("Keep the public API stable.")
            }));
            assert!(
                !last
                    .iter()
                    .any(|m| m.content.contains("Retire this old source."))
            );
        }
        runtime.shutdown().await.unwrap();
        let restored = fixture(dir.path(), model.clone()).await;
        restored.restore(snapshot).await.unwrap();
        let mut events = restored.handle().subscribe();
        restored.handle().continue_active_task().await.unwrap();
        finish(&mut events).await;
        assert_eq!(model.0.lock().unwrap().len(), 4);
        restored.shutdown().await.unwrap();
    }
}

#[derive(Default)]
struct CheckpointControl {
    fail: AtomicBool,
    gate: AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl ContextEngine for CheckpointControl {
    async fn ingest(&self, ingress: agent_contracts::ContextIngress) -> AgentResult<()> {
        super::harness::TestContextEngine.ingest(ingress).await
    }
    async fn maintain(
        &self,
        trigger: ContextMaintenanceTrigger,
    ) -> AgentResult<agent_contracts::ContextMaintenanceReport> {
        if trigger == ContextMaintenanceTrigger::Checkpoint {
            if self.fail.load(Ordering::SeqCst) {
                return Err(AgentError::Context(
                    "injected retirement checkpoint failure".into(),
                ));
            }
            if self.gate.swap(false, Ordering::SeqCst) {
                self.entered.notify_one();
                self.release.notified().await;
            }
        }
        Ok(Default::default())
    }
    async fn materialize(
        &self,
        query: agent_contracts::ContextQuery,
    ) -> AgentResult<agent_contracts::MaterializedContext> {
        super::harness::TestContextEngine.materialize(query).await
    }
    async fn open_scope(
        &self,
        kind: agent_contracts::ScopeKind,
        parent: Option<agent_contracts::ScopeId>,
    ) -> AgentResult<agent_contracts::ScopeId> {
        super::harness::TestContextEngine
            .open_scope(kind, parent)
            .await
    }
    async fn close_scope(
        &self,
        scope: agent_contracts::ScopeId,
    ) -> AgentResult<Vec<agent_contracts::ContextStateTransition>> {
        super::harness::TestContextEngine.close_scope(scope).await
    }
    async fn diagnostics(&self) -> AgentResult<agent_contracts::ContextDiagnostics> {
        Ok(Default::default())
    }
    async fn inspect(&self, _: usize) -> AgentResult<Vec<agent_contracts::ContextItemSummary>> {
        Ok(Vec::new())
    }
    async fn checkpoint(&self) -> AgentResult<serde_json::Value> {
        Ok(serde_json::Value::Null)
    }
    async fn restore(&self, _: serde_json::Value) -> AgentResult<()> {
        Ok(())
    }
}

#[tokio::test]
async fn tb158_retirement_without_store_keeps_memory_only_continuation_available() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(RecordingModel::default());
    let runtime = fixture_with_context(
        dir.path(),
        model.clone(),
        Arc::new(super::harness::TestContextEngine),
        false,
    )
    .await;
    let (before, retired) = prepare_retirement(&runtime, false).await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();
    let mut audit = handle.subscribe();
    handle
        .forget_user_directions(before.task_id, before.revision, vec![retired])
        .await
        .unwrap();
    handle.continue_active_task().await.unwrap();
    finish(&mut events).await;
    while let Ok(event) = audit.try_recv() {
        assert!(!matches!(
            event.event,
            RuntimeEvent::CheckpointDurable { .. } | RuntimeEvent::TaskResumeCommitted { .. }
        ));
    }
    assert_eq!(model.0.lock().unwrap().len(), 3);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn tb158_retirement_checkpoint_failure_preserves_fence_and_starts_no_model() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(RecordingModel::default());
    let context = Arc::new(CheckpointControl::default());
    let runtime = fixture_with_context(dir.path(), model.clone(), context.clone(), true).await;
    let (before, retired) = prepare_retirement(&runtime, true).await;
    context.fail.store(true, Ordering::SeqCst);
    let handle = runtime.handle();
    let mut events = handle.subscribe();
    assert!(
        handle
            .forget_user_directions(before.task_id, before.revision, vec![retired])
            .await
            .is_err()
    );
    assert!(handle.continue_active_task().await.is_err());
    assert_eq!(model.0.lock().unwrap().len(), 2);
    let after = handle.user_directions().await.unwrap().unwrap();
    assert!(
        after.prior.is_empty(),
        "applied retirement must not be silently replayed or undone"
    );
    let mut failed = false;
    while let Ok(event) = events.try_recv() {
        failed |= matches!(event.event, RuntimeEvent::CheckpointWriteFailed { .. });
        assert!(!matches!(
            event.event,
            RuntimeEvent::CheckpointDurable { .. }
        ));
    }
    assert!(failed);
    let _ = runtime.shutdown().await;
}

#[tokio::test]
async fn tb158_retirement_atomic_write_failure_keeps_the_applied_edit_fenced() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(RecordingModel::default());
    let runtime = fixture(dir.path(), model.clone()).await;
    let (before, retired) = prepare_retirement(&runtime, true).await;
    let checkpoint_path = dir.path().join(".focus-agent/checkpoints");
    std::fs::rename(
        &checkpoint_path,
        dir.path().join(".focus-agent/previous-checkpoints"),
    )
    .unwrap();
    std::fs::write(&checkpoint_path, b"blocked checkpoint directory").unwrap();
    let handle = runtime.handle();
    let mut audit = handle.subscribe();
    assert!(
        handle
            .forget_user_directions(before.task_id, before.revision, vec![retired])
            .await
            .is_err()
    );
    assert!(handle.continue_active_task().await.is_err());
    assert_eq!(model.0.lock().unwrap().len(), 2);
    assert!(
        handle
            .user_directions()
            .await
            .unwrap()
            .unwrap()
            .prior
            .is_empty()
    );
    let mut failed = false;
    while let Ok(event) = audit.try_recv() {
        failed |= matches!(event.event, RuntimeEvent::CheckpointWriteFailed { .. });
        assert!(!matches!(
            event.event,
            RuntimeEvent::CheckpointDurable { .. }
        ));
    }
    assert!(failed);
    let _ = runtime.shutdown().await;
}

#[tokio::test]
async fn tb158_slow_retirement_checkpoint_keeps_status_live_and_mutations_fenced() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(RecordingModel::default());
    let context = Arc::new(CheckpointControl::default());
    let runtime = fixture_with_context(dir.path(), model.clone(), context.clone(), true).await;
    let (before, retired) = prepare_retirement(&runtime, true).await;
    context.gate.store(true, Ordering::SeqCst);
    let handle = runtime.handle();
    let edit_handle = handle.clone();
    let edit = tokio::spawn(async move {
        edit_handle
            .forget_user_directions(before.task_id, before.revision, vec![retired])
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), context.entered.notified())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_millis(500), handle.status_snapshot())
        .await
        .unwrap()
        .unwrap();
    assert!(!edit.is_finished());
    assert!(handle.continue_active_task().await.is_err());
    assert_eq!(model.0.lock().unwrap().len(), 2);
    context.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), edit)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let mut events = handle.subscribe();
    handle.continue_active_task().await.unwrap();
    finish(&mut events).await;
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn tb158_retirement_waits_for_the_existing_idle_checkpoint_owner() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(RecordingModel::default());
    let context = Arc::new(CheckpointControl::default());
    let runtime =
        Arc::new(fixture_with_context(dir.path(), model.clone(), context.clone(), true).await);
    let (before, retired) = prepare_retirement(&runtime, true).await;
    context.gate.store(true, Ordering::SeqCst);
    let capture_runtime = runtime.clone();
    let capture = tokio::spawn(async move { capture_runtime.checkpoint().await });
    tokio::time::timeout(Duration::from_secs(5), context.entered.notified())
        .await
        .unwrap();
    let handle = runtime.handle();
    let edit_handle = handle.clone();
    let edit = tokio::spawn(async move {
        edit_handle
            .forget_user_directions(before.task_id, before.revision, vec![retired])
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if handle
                .user_directions()
                .await
                .unwrap()
                .unwrap()
                .prior
                .is_empty()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(!edit.is_finished());
    tokio::time::timeout(Duration::from_millis(500), handle.status_snapshot())
        .await
        .unwrap()
        .unwrap();
    context.release.notify_one();
    capture.await.unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(5), edit)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let mut events = handle.subscribe();
    handle.continue_active_task().await.unwrap();
    finish(&mut events).await;
    Arc::try_unwrap(runtime)
        .ok()
        .expect("capture released its runtime owner")
        .shutdown()
        .await
        .unwrap();
}
