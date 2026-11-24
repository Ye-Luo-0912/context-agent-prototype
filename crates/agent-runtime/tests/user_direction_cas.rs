//! Explicit user-source edits must not accept a stale view after live restore.
use std::{sync::Arc, time::Duration};

use agent_contracts::{
    AgentError, AgentResult, ModelCapabilities, ModelOutput, ModelRequest, ModelTransport,
    RuntimeEvent, RuntimeEventEnvelope, ToolDispatcher, ToolExecutionRequest, ToolOutcome,
    ToolSpec,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeHandle, RuntimeInstance, RuntimeServices};
use context_baselines::RollingSummaryEngine;

struct FinalModel;
#[async_trait::async_trait]
impl ModelTransport for FinalModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(32_000),
            max_output_tokens: 256,
            ..Default::default()
        }
    }
    async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
        Ok(ModelOutput {
            content: "segment complete; task remains active".into(),
            tool_calls: Vec::new(),
            usage: Default::default(),
            response_state: None,
        })
    }
}

struct NoTools;
#[async_trait::async_trait]
impl ToolDispatcher for NoTools {
    fn specs(&self) -> Vec<ToolSpec> {
        Vec::new()
    }
    async fn execute(&self, _request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        Err(AgentError::Tool("no tools configured".into()))
    }
}

async fn runtime() -> RuntimeInstance {
    let services = RuntimeServices::new(
        CoreAuthorityConfig::default(),
        Arc::new(RollingSummaryEngine::new()),
        Arc::new(FinalModel),
        Arc::new(NoTools),
        Arc::new(PolicyApprovalGate::permissive()),
        None,
    );
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    runtime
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
    .expect("turn must settle");
}

async fn input(
    handle: &RuntimeHandle,
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEventEnvelope>,
    content: &str,
) {
    handle.user_message(content.into()).await.unwrap();
    finish(events).await;
}

#[tokio::test]
async fn live_restore_rejects_user_direction_view_from_a_diverged_branch() {
    let runtime = runtime().await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();
    handle
        .set_focus("release a bounded change".into())
        .await
        .unwrap();
    input(handle, &mut events, "Keep API v1.").await;
    input(handle, &mut events, "Keep retry count at 2.").await;
    let checkpoint = runtime.checkpoint().await.unwrap();

    input(handle, &mut events, "Permit API v2 for the export module.").await;
    let stale = handle.user_directions().await.unwrap().unwrap();
    let stale_prior = stale.prior[0].input_id.unwrap();
    runtime.restore(checkpoint).await.unwrap();
    input(handle, &mut events, "Keep API v1 for every module.").await;
    let current = handle.user_directions().await.unwrap().unwrap();
    assert_eq!(current.task_id, stale.task_id);
    assert!(current.revision > stale.revision);
    assert!(
        handle
            .forget_user_directions(stale.task_id, stale.revision, vec![stale_prior])
            .await
            .is_err(),
        "a pre-restore source-retirement view must not pass CAS either"
    );
    let result = handle
        .replace_user_directions(
            stale.task_id,
            stale.revision,
            "Replace all from a stale view.".into(),
        )
        .await;
    assert!(
        result.is_err(),
        "a pre-restore view must not pass CAS on a different branch"
    );
    assert_eq!(
        serde_json::to_value(handle.user_directions().await.unwrap()).unwrap(),
        serde_json::to_value(Some(&current)).unwrap(),
        "a refused stale replacement must not modify retained sources"
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn management_cas_survives_a_restore_that_temporarily_removes_the_task() {
    let runtime = runtime().await;
    let handle = runtime.handle();
    let empty = runtime.checkpoint().await.unwrap();
    let mut events = handle.subscribe();
    input(handle, &mut events, "Keep API v1.").await;
    let original = runtime.checkpoint().await.unwrap();
    let original_execution_revision = original.tasks.tasks[0].resume.directive_revision;
    input(handle, &mut events, "Use retry count 4.").await;
    let stale = handle.user_directions().await.unwrap().unwrap();

    runtime.restore(empty).await.unwrap();
    assert!(handle.user_directions().await.unwrap().is_none());
    runtime.restore(original.clone()).await.unwrap();
    let restored = handle.user_directions().await.unwrap().unwrap();
    assert!(restored.revision > stale.revision);
    assert_eq!(
        runtime.checkpoint().await.unwrap().tasks.tasks[0]
            .resume
            .directive_revision,
        original_execution_revision,
        "CAS rebase must not rewrite the execution evidence revision"
    );
    assert!(
        handle
            .replace_user_directions(stale.task_id, stale.revision, "stale replacement".into())
            .await
            .is_err()
    );

    runtime.restore(original).await.unwrap();
    let restored_again = handle.user_directions().await.unwrap().unwrap();
    assert!(restored_again.revision > restored.revision);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn exhausted_management_revision_refuses_input_and_restore_before_mutation() {
    let runtime = runtime().await;
    let handle = runtime.handle();
    let mut events = handle.subscribe();
    input(handle, &mut events, "Keep API v1.").await;
    let mut checkpoint = runtime.checkpoint().await.unwrap();
    checkpoint.tasks.tasks[0]
        .directive_history
        .management_revision = u64::MAX;
    runtime.restore(checkpoint.clone()).await.unwrap();
    let before = handle.user_directions().await.unwrap().unwrap();
    assert!(
        handle
            .user_message("Do not silently reuse an exhausted CAS value.".into())
            .await
            .unwrap_err()
            .to_string()
            .contains("management revision exhausted")
    );
    assert!(runtime.restore(checkpoint).await.is_err());
    assert_eq!(
        serde_json::to_value(handle.user_directions().await.unwrap()).unwrap(),
        serde_json::to_value(Some(&before)).unwrap()
    );
    runtime.shutdown().await.unwrap();
}
