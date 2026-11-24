//! A pending idle source edit owns its commit boundary until it settles.
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::Duration;

use agent_contracts::{
    AgentError, AgentResult, ContextEngine, ContextIngress, ContextMaintenanceTrigger,
    ModelCapabilities, ModelOutput, ModelRequest, ModelTransport, RuntimeEvent,
    RuntimeEventEnvelope,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use agent_workspace::Workspace;

#[derive(Default)]
struct FinalModel(AtomicUsize);
#[async_trait::async_trait]
impl ModelTransport for FinalModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(32_000),
            max_output_tokens: 256,
            ..Default::default()
        }
    }
    async fn complete(&self, _: ModelRequest) -> AgentResult<ModelOutput> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(ModelOutput {
            content: "segment finished; task remains active".into(),
            tool_calls: Vec::new(),
            usage: Default::default(),
            response_state: None,
        })
    }
}

#[derive(Default)]
struct GatedCheckpoint {
    gate: AtomicBool,
    user_ingests: AtomicUsize,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
#[async_trait::async_trait]
impl ContextEngine for GatedCheckpoint {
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
            && self.gate.swap(false, Ordering::SeqCst)
        {
            self.entered.notify_one();
            self.release.notified().await;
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

async fn fixture(
    directory: &std::path::Path,
    context: Arc<GatedCheckpoint>,
    model: Arc<FinalModel>,
) -> (RuntimeInstance, agent_runtime::TaskUserDirections) {
    let workspace = Arc::new(Workspace::open(directory).await.unwrap());
    let services = RuntimeServices::new(
        CoreAuthorityConfig::default(),
        context,
        model,
        Arc::new(super::harness::TestToolDispatcher),
        Arc::new(PolicyApprovalGate::permissive()),
        None,
    )
    .with_artifact_workspace(workspace);
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    let handle = runtime.handle();
    handle
        .set_focus("bounded release task".into())
        .await
        .unwrap();
    let mut events = handle.subscribe();
    for text in ["An old source to retire.", "Keep the public API stable."] {
        handle.user_message(text.into()).await.unwrap();
        finish(&mut events).await;
    }
    let before = handle.user_directions().await.unwrap().unwrap();
    (runtime, before)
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
    .unwrap();
}

#[tokio::test]
async fn tb158_retirement_checkpoint_rejects_new_chat_before_ingest() {
    let directory = tempfile::tempdir().unwrap();
    let context = Arc::new(GatedCheckpoint::default());
    let model = Arc::new(FinalModel::default());
    let (runtime, before) = fixture(directory.path(), context.clone(), model.clone()).await;
    context.gate.store(true, Ordering::SeqCst);
    let handle = runtime.handle();
    let edit_handle = handle.clone();
    let edit = tokio::spawn(async move {
        edit_handle
            .forget_user_directions(
                before.task_id,
                before.revision,
                vec![before.prior[0].input_id.unwrap()],
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), context.entered.notified())
        .await
        .unwrap();
    let result = handle
        .user_message("A new chat must wait for the applied retirement.".into())
        .await;
    assert!(
        result.is_err(),
        "new chat must not overlap an idle source-edit commit"
    );
    assert!(
        handle
            .steer_active_task("An in-task correction must wait as well.".into(), None)
            .await
            .is_err()
    );
    assert_eq!(context.user_ingests.load(Ordering::SeqCst), 2);
    assert_eq!(model.0.load(Ordering::SeqCst), 2);
    assert!(!edit.is_finished());
    context.release.notify_one();
    edit.await.unwrap().unwrap();
    let mut events = handle.subscribe();
    handle.continue_active_task().await.unwrap();
    finish(&mut events).await;
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn tb158_shutdown_deadline_answers_applied_retirement_with_recovery_required() {
    for attach_to_existing_owner in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let context = Arc::new(GatedCheckpoint::default());
        let model = Arc::new(FinalModel::default());
        let (runtime, before) = fixture(directory.path(), context.clone(), model).await;
        context.gate.store(true, Ordering::SeqCst);
        let capture = if attach_to_existing_owner {
            let plane = runtime.checkpoint_plane();
            Some(tokio::spawn(async move { plane.capture().await }))
        } else {
            None
        };
        if attach_to_existing_owner {
            tokio::time::timeout(Duration::from_secs(5), context.entered.notified())
                .await
                .unwrap();
        }
        let handle = runtime.handle().clone();
        let edit_handle = handle.clone();
        let edit = tokio::spawn(async move {
            edit_handle
                .forget_user_directions(
                    before.task_id,
                    before.revision,
                    vec![before.prior[0].input_id.unwrap()],
                )
                .await
        });
        if attach_to_existing_owner {
            tokio::time::timeout(Duration::from_secs(5), async {
                while !handle
                    .user_directions()
                    .await
                    .unwrap()
                    .unwrap()
                    .prior
                    .is_empty()
                {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        } else {
            tokio::time::timeout(Duration::from_secs(5), context.entered.notified())
                .await
                .unwrap();
        }
        let shutdown = tokio::spawn(async move { runtime.shutdown().await });
        let result = tokio::time::timeout(Duration::from_secs(12), edit)
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(result, Err(AgentError::RecoveryRequired(_))),
            "an applied edit without a confirmed durable checkpoint needs a typed reply: {result:?}"
        );
        assert!(shutdown.await.unwrap().is_err());
        context.release.notify_one();
        if let Some(capture) = capture {
            let _ = capture.await;
        }
    }
}
