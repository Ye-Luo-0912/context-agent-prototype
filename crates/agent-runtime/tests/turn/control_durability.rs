//! A control-only chat is not permission to bypass a failed resume snapshot.
use agent_contracts::{
    AgentError, AgentResult, ContextEngine, ContextIngress, ContextMaintenanceTrigger,
    ModelCapabilities, ModelMessage, ModelOutput, ModelRequest, ModelRole, ModelTransport,
    RuntimeEvent, RuntimeEventEnvelope,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{
    AuthorityRecoveryServices, CheckpointStore, ModuleHost, RuntimeInstance, RuntimeServices,
};
use agent_storage::FileOperationJournal;
use agent_workspace::Workspace;
use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

#[derive(Default)]
struct RecordingModel(Mutex<Vec<Vec<ModelMessage>>>);
#[async_trait::async_trait]
impl ModelTransport for RecordingModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(32_000),
            max_output_tokens: 128,
            ..Default::default()
        }
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        self.0.lock().unwrap().push(request.messages);
        Ok(ModelOutput {
            content: "segment ended; operator closure remains separate".into(),
            tool_calls: vec![],
            usage: Default::default(),
            response_state: None,
        })
    }
}

#[derive(Default)]
struct CheckpointFault {
    fail_checkpoint: AtomicBool,
    user_ingests: AtomicUsize,
    checkpoint_captures: AtomicUsize,
}
#[async_trait::async_trait]
impl ContextEngine for CheckpointFault {
    async fn ingest(&self, ingress: ContextIngress) -> AgentResult<()> {
        if matches!(ingress, ContextIngress::UserMessage { .. }) {
            self.user_ingests.fetch_add(1, Ordering::SeqCst);
        }
        super::harness::TestContextEngine.ingest(ingress).await
    }
    async fn maintain(
        &self,
        trigger: ContextMaintenanceTrigger,
    ) -> AgentResult<agent_contracts::ContextMaintenanceReport> {
        if trigger == ContextMaintenanceTrigger::Checkpoint
            && self.fail_checkpoint.load(Ordering::SeqCst)
        {
            return Err(AgentError::Context(
                "injected checkpoint-only failure".into(),
            ));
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
        Ok(vec![])
    }
    async fn checkpoint(&self) -> AgentResult<serde_json::Value> {
        self.checkpoint_captures.fetch_add(1, Ordering::SeqCst);
        Ok(serde_json::Value::Null)
    }
    async fn restore(&self, _: serde_json::Value) -> AgentResult<()> {
        Ok(())
    }
}

async fn fixture(
    dir: &Path,
    model: Arc<RecordingModel>,
    context: Arc<CheckpointFault>,
) -> RuntimeInstance {
    let workspace = Arc::new(Workspace::open(dir).await.unwrap());
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        context,
        model,
        Arc::new(super::harness::TestToolDispatcher),
        Arc::new(PolicyApprovalGate::permissive()),
        None,
        AuthorityRecoveryServices::new(
            Arc::new(
                FileOperationJournal::open(dir.join("control-durability-operations.jsonl"))
                    .unwrap()
                    .0,
            ),
            None,
        ),
    )
    .unwrap()
    .with_artifact_workspace(workspace);
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    runtime
}

async fn finish_events(
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEventEnvelope>,
) -> Vec<RuntimeEvent> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut seen = Vec::new();
        loop {
            let event = events.recv().await.unwrap().event;
            assert!(
                !matches!(event, RuntimeEvent::TurnCommitFailed { .. }),
                "unexpected control turn commit failure"
            );
            let completed = matches!(event, RuntimeEvent::TurnCompleted);
            seen.push(event);
            if completed {
                return seen;
            }
        }
    })
    .await
    .expect("bounded turn settles")
}

async fn finish(events: &mut tokio::sync::broadcast::Receiver<RuntimeEventEnvelope>) {
    let _ = finish_events(events).await;
}

#[derive(Clone, Copy, Debug)]
enum Failure {
    Maintain,
    AtomicWrite,
}

async fn failed_edit_then_control(durable_admission: bool, failure: Failure) {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(RecordingModel::default());
    let context = Arc::new(CheckpointFault::default());
    let runtime = fixture(dir.path(), model.clone(), context.clone()).await;
    let handle = runtime.handle().clone();
    if durable_admission {
        handle.enable_durable_turn_admission().await.unwrap();
    }
    handle
        .set_focus("stable release task".into())
        .await
        .unwrap();
    let mut events = handle.subscribe();
    for text in [
        "Retire this original constraint.",
        "Preserve the public API.",
    ] {
        handle.user_message(text.into()).await.unwrap();
        finish(&mut events).await;
    }
    let before = handle.user_directions().await.unwrap().unwrap();
    let retired = before.prior[0].input_id.unwrap();
    let path = dir.path().join(".focus-agent/checkpoints");
    let backup = dir.path().join(".focus-agent/checkpoints-before-fault");
    let had_store = path.is_dir();
    match failure {
        Failure::Maintain => context.fail_checkpoint.store(true, Ordering::SeqCst),
        Failure::AtomicWrite => {
            assert!(path.starts_with(dir.path()) && backup.starts_with(dir.path()));
            if had_store {
                std::fs::rename(&path, &backup).unwrap();
            }
            std::fs::write(&path, b"checkpoint directory blocked by a regular file").unwrap();
        }
    }
    assert!(
        handle
            .forget_user_directions(before.task_id, before.revision, vec![retired])
            .await
            .is_err()
    );
    assert!(
        handle.continue_active_task().await.is_err(),
        "typed continuation is already fenced"
    );
    let applied = serde_json::to_value(handle.user_directions().await.unwrap()).unwrap();
    assert_eq!(context.user_ingests.load(Ordering::SeqCst), 2);
    let raw = "  go on.  ";
    let captures_before = context.checkpoint_captures.load(Ordering::SeqCst);
    let result = handle.user_message(raw.into()).await;
    if result.is_ok() {
        finish(&mut events).await;
    }
    println!(
        "TB160_CONTROL_DURABILITY={}",
        serde_json::json!({"durable_admission":durable_admission,"fault":format!("{failure:?}"),"ordinary_control_rejected":result.is_err(),"user_ingests":context.user_ingests.load(Ordering::SeqCst),"model_calls":model.0.lock().unwrap().len(),"supplier_calls":0})
    );
    assert!(
        matches!(result, Err(AgentError::RecoveryRequired(_))),
        "ordinary control must honor the same resume fence: {result:?}"
    );
    assert_eq!(
        context.user_ingests.load(Ordering::SeqCst),
        2,
        "rejected control must not ingest"
    );
    assert_eq!(
        model.0.lock().unwrap().len(),
        2,
        "unconfirmed source edit must not reach the model"
    );
    assert_eq!(
        context.checkpoint_captures.load(Ordering::SeqCst),
        captures_before,
        "control must be fenced before user-input checkpoint preparation"
    );
    assert_eq!(
        serde_json::to_value(handle.user_directions().await.unwrap()).unwrap(),
        applied
    );
    while let Ok(row) = events.try_recv() {
        if let RuntimeEvent::UserMessageAccepted { input } = row.event {
            assert_ne!(input.preview, raw, "failed control was not applied");
        }
    }

    // Explicitly persist and load a full recovery checkpoint after the store
    // fault is fixed. Capture alone does not claim to settle live write debt.
    match failure {
        Failure::Maintain => context.fail_checkpoint.store(false, Ordering::SeqCst),
        Failure::AtomicWrite => {
            assert!(path.starts_with(dir.path()) && path.is_file());
            std::fs::remove_file(&path).unwrap();
            if had_store {
                std::fs::rename(&backup, &path).unwrap();
            } else {
                std::fs::create_dir_all(&path).unwrap();
            }
        }
    }
    let snapshot = runtime.checkpoint().await.unwrap();
    assert!(
        handle.continue_active_task().await.is_err(),
        "capture is not a durable acknowledgement"
    );
    let store = CheckpointStore::new(path);
    let stored = store
        .write_atomic(&serde_json::to_vec(&snapshot).unwrap())
        .await
        .unwrap();
    let decoded =
        serde_json::from_slice(&store.load_verified(&stored.artifact).await.unwrap()).unwrap();
    runtime.shutdown().await.unwrap();
    drop(handle);
    let fresh_context = Arc::new(CheckpointFault::default());
    let recovered = fixture(dir.path(), model.clone(), fresh_context.clone()).await;
    recovered.restore(decoded).await.unwrap();
    let handle = recovered.handle();
    if durable_admission {
        handle.enable_durable_turn_admission().await.unwrap();
    }
    let source_before = serde_json::to_value(handle.user_directions().await.unwrap()).unwrap();
    let execution_before = recovered.checkpoint().await.unwrap().tasks.tasks[0]
        .resume
        .directive_revision;
    let mut events = handle.subscribe();
    handle.user_message(raw.into()).await.unwrap();
    let accepted = finish_events(&mut events).await;
    assert!(accepted.iter().any(|event|matches!(event,RuntimeEvent::UserMessageAccepted{input}
        if input.kind==agent_contracts::InputKind::Dialogue && input.lifecycle==agent_contracts::InputLifecycle::Applied
            && input.preview==raw && input.bytes==raw.len() as u64 && input.body_ref.is_some())));
    assert!(
        !accepted
            .iter()
            .any(|event| matches!(event, RuntimeEvent::TaskContinuationStarted { .. })),
        "ordinary dialogue retains its event classification"
    );
    assert_eq!(
        serde_json::to_value(handle.user_directions().await.unwrap()).unwrap(),
        source_before
    );
    assert_eq!(
        recovered.checkpoint().await.unwrap().tasks.tasks[0]
            .resume
            .directive_revision,
        execution_before
    );
    assert_eq!(fresh_context.user_ingests.load(Ordering::SeqCst), 1);
    assert_eq!(model.0.lock().unwrap().len(), 3);
    {
        let requests = model.0.lock().unwrap();
        let last = requests.last().unwrap();
        assert!(
            last.iter()
                .any(|m| m.role == ModelRole::User && m.content == raw)
        );
        assert!(
            last.iter().any(
                |m| m.role == ModelRole::User && m.content.contains("Preserve the public API.")
            )
        );
        assert!(
            !last
                .iter()
                .any(|m| m.content.contains("Retire this original constraint."))
        );
    }
    recovered.shutdown().await.unwrap();
}

fn check_failed_management_then_control(failure: Failure) {
    // The fixture restores complete actor checkpoints on the test thread.
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    for durable in [false, true] {
                        failed_edit_then_control(durable, failure).await;
                    }
                });
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn tb160_ordinary_control_obeys_failed_management_checkpoint_maintenance() {
    check_failed_management_then_control(Failure::Maintain);
}

#[test]
fn tb160_ordinary_control_obeys_failed_management_atomic_write() {
    check_failed_management_then_control(Failure::AtomicWrite);
}
