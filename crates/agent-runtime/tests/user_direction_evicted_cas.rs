//! A completed task can leave the hot catalog before an older active
//! checkpoint is restored. Its pre-restore management view must stay stale.
use agent_contracts::{
    AgentError, AgentResult, ModelCapabilities, ModelOutput, ModelRequest, ModelTransport,
    RuntimeEvent, RuntimeEventEnvelope, ToolDispatcher, ToolExecutionRequest, ToolOutcome,
    ToolSpec,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{AuthorityRecoveryServices, ModuleHost, RuntimeInstance, RuntimeServices};
use agent_storage::FileOperationJournal;
use agent_workspace::Workspace;
use context_baselines::RollingSummaryEngine;
use std::{sync::Arc, time::Duration};

struct FinalModel;
#[async_trait::async_trait]
impl ModelTransport for FinalModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(32_000),
            max_output_tokens: 128,
            ..Default::default()
        }
    }
    async fn complete(&self, _: ModelRequest) -> AgentResult<ModelOutput> {
        Ok(ModelOutput {
            content: "segment complete; task remains active".into(),
            tool_calls: vec![],
            usage: Default::default(),
            response_state: None,
        })
    }
}
struct NoTools;
#[async_trait::async_trait]
impl ToolDispatcher for NoTools {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![]
    }
    async fn execute(&self, _: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        Err(AgentError::Tool("no tools expected".into()))
    }
}
async fn fixture(dir: &std::path::Path) -> RuntimeInstance {
    let workspace = Arc::new(Workspace::open(dir).await.unwrap());
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        Arc::new(RollingSummaryEngine::new()),
        Arc::new(FinalModel),
        Arc::new(NoTools),
        Arc::new(PolicyApprovalGate::permissive()),
        None,
        AuthorityRecoveryServices::new(
            Arc::new(
                FileOperationJournal::open(dir.join("operations.jsonl"))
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
async fn input(
    runtime: &RuntimeInstance,
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEventEnvelope>,
    text: &str,
) {
    runtime.handle().user_message(text.into()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::TurnCompleted => return,
                RuntimeEvent::TurnCommitFailed { .. } => panic!("input must commit"),
                _ => {}
            }
        }
    })
    .await
    .expect("input must settle");
}

#[tokio::test]
async fn completed_hot_eviction_cannot_revalidate_a_pre_restore_management_view() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = fixture(dir.path()).await;
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .set_focus("original task".into())
        .await
        .unwrap();
    input(&runtime, &mut events, "Preserve API v1.").await;
    let old = runtime.checkpoint().await.unwrap();
    let execution_revision = old.tasks.tasks[0].resume.directive_revision;
    input(&runtime, &mut events, "Allow retry four.").await;
    let stale = runtime.handle().user_directions().await.unwrap().unwrap();
    let stale_prior = stale.prior[0].input_id.unwrap();
    runtime
        .handle()
        .complete_current_task("original task completed".into())
        .await
        .unwrap();
    for i in 0..65 {
        runtime
            .handle()
            .set_focus(format!("completed helper {i}"))
            .await
            .unwrap();
        runtime
            .handle()
            .complete_current_task(format!("helper {i} complete"))
            .await
            .unwrap();
    }
    let after_eviction = runtime.checkpoint().await.unwrap();
    assert!(
        !after_eviction
            .tasks
            .tasks
            .iter()
            .any(|task| task.id == stale.task_id),
        "the old task really left the hot catalog"
    );
    runtime
        .restore(old)
        .await
        .expect("the prior active snapshot remains an allowed explicit restore");
    let restored = runtime.handle().user_directions().await.unwrap().unwrap();
    assert_eq!(
        runtime.checkpoint().await.unwrap().tasks.tasks[0]
            .resume
            .directive_revision,
        execution_revision,
        "management rebase must not rewrite execution evidence"
    );
    input(&runtime, &mut events, "Keep retry two on this new branch.").await;
    let before = runtime.handle().user_directions().await.unwrap().unwrap();
    assert!(
        runtime
            .handle()
            .forget_user_directions(stale.task_id, stale.revision, vec![stale_prior])
            .await
            .is_err(),
        "a view from the evicted pre-restore branch must not retire a source on the new branch"
    );
    assert!(
        runtime
            .handle()
            .replace_user_directions(stale.task_id, stale.revision, "stale replacement".into())
            .await
            .is_err()
    );
    assert_eq!(
        serde_json::to_value(runtime.handle().user_directions().await.unwrap()).unwrap(),
        serde_json::to_value(Some(before)).unwrap()
    );
    assert!(
        restored.revision > stale.revision,
        "restore after hot eviction must not reuse the old management basis"
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn source_retirement_revision_survives_hot_eviction_without_a_task_history_map() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = fixture(dir.path()).await;
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .set_focus("retirement task".into())
        .await
        .unwrap();
    input(&runtime, &mut events, "Preserve API v1.").await;
    let old = runtime.checkpoint().await.unwrap();
    input(&runtime, &mut events, "Use retry four.").await;
    input(&runtime, &mut events, "Keep audit logging.").await;
    let before = runtime.handle().user_directions().await.unwrap().unwrap();
    runtime
        .handle()
        .forget_user_directions(
            before.task_id,
            before.revision,
            vec![before.prior[0].input_id.unwrap()],
        )
        .await
        .unwrap();
    let stale = runtime.handle().user_directions().await.unwrap().unwrap();
    assert_eq!(stale.revision, before.revision + 1);
    runtime
        .handle()
        .complete_current_task("retirement task complete".into())
        .await
        .unwrap();
    for i in 0..65 {
        runtime
            .handle()
            .set_focus(format!("retirement helper {i}"))
            .await
            .unwrap();
        runtime
            .handle()
            .complete_current_task(format!("retirement helper {i} complete"))
            .await
            .unwrap();
    }
    assert!(
        !runtime
            .checkpoint()
            .await
            .unwrap()
            .tasks
            .tasks
            .iter()
            .any(|task| task.id == stale.task_id)
    );
    runtime.restore(old).await.unwrap();
    let fresh = runtime.handle().user_directions().await.unwrap().unwrap();
    assert!(
        fresh.revision > stale.revision,
        "the retirement's version must be included in the process floor"
    );
    assert!(
        runtime
            .handle()
            .replace_user_directions(
                stale.task_id,
                stale.revision,
                "stale after retirement".into()
            )
            .await
            .is_err()
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn exhausted_process_floor_rejects_restore_without_rewriting_execution_or_debt() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = fixture(dir.path()).await;
    let mut events = runtime.handle().subscribe();
    input(&runtime, &mut events, "Preserve the original API.").await;
    let old = runtime.checkpoint().await.unwrap();
    let mut exhausted = old.clone();
    exhausted.tasks.tasks[0]
        .directive_history
        .management_revision = u64::MAX;
    runtime.restore(exhausted).await.unwrap();
    let before = runtime.checkpoint().await.unwrap();
    let before_view = runtime.handle().user_directions().await.unwrap().unwrap();
    assert!(
        runtime
            .restore(old)
            .await
            .unwrap_err()
            .to_string()
            .contains("management revision is exhausted")
    );
    let after = runtime.checkpoint().await.unwrap();
    assert_eq!(
        serde_json::to_value(&after.tasks.tasks[0].resume).unwrap(),
        serde_json::to_value(&before.tasks.tasks[0].resume).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&after.unresolved_ack_debts).unwrap(),
        serde_json::to_value(&before.unresolved_ack_debts).unwrap()
    );
    assert_eq!(
        serde_json::to_value(runtime.handle().user_directions().await.unwrap()).unwrap(),
        serde_json::to_value(Some(before_view)).unwrap()
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn fresh_cold_actor_preserves_the_saved_management_revision() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = fixture(dir.path()).await;
    let mut events = runtime.handle().subscribe();
    input(&runtime, &mut events, "Keep API v1.").await;
    input(&runtime, &mut events, "Keep audit logs.").await;
    let saved = runtime.checkpoint().await.unwrap();
    let source = runtime.handle().user_directions().await.unwrap().unwrap();
    runtime.shutdown().await.unwrap();
    let fresh = fixture(dir.path()).await;
    fresh.restore(saved).await.unwrap();
    assert_eq!(
        serde_json::to_value(fresh.handle().user_directions().await.unwrap()).unwrap(),
        serde_json::to_value(Some(source)).unwrap()
    );
    fresh.shutdown().await.unwrap();
}
