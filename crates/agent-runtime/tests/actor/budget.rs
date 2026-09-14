use std::sync::Arc;

use agent_contracts::tokens::approx_tokens;
use agent_contracts::{FocusState, ModelMessage, TaskAnchorView, ToolDispatcher};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{
    ModelBudget, RuntimeServices, approx_layer_tokens, engine_pack_window, focus_frame_tokens,
    spawn_runtime,
};
use agent_workspace::capture_host_runtime_facts;

use crate::harness::*;

struct LargeOutputModel;

#[async_trait::async_trait]
impl agent_contracts::ModelTransport for LargeOutputModel {
    fn capabilities(&self) -> agent_contracts::ModelCapabilities {
        agent_contracts::ModelCapabilities {
            max_output_tokens: 32_000,
            context_window: Some(128_000),
            ..Default::default()
        }
    }

    async fn complete(
        &self,
        _request: agent_contracts::ModelRequest,
    ) -> agent_contracts::AgentResult<agent_contracts::ModelOutput> {
        Ok(agent_contracts::ModelOutput {
            content: "done".into(),
            tool_calls: Vec::new(),
            usage: Default::default(),
        })
    }
}

#[tokio::test]
async fn a_large_response_reserve_does_not_erase_the_working_set_budget() {
    let context = Arc::new(RecordingContextEngine::default());
    let services = Arc::new(RuntimeServices::new(
        CoreAuthorityConfig::default(),
        context.clone(),
        Arc::new(LargeOutputModel),
        Arc::new(OneToolDispatcher),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    ));
    let (handle, _task) = spawn_runtime(services);
    handle.start().await.unwrap();
    let mut events = handle.subscribe();
    handle
        .user_message("keep the existing evidence available".into())
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while let Ok(envelope) = events.recv().await {
            if matches!(envelope.event, agent_contracts::RuntimeEvent::TurnCompleted) {
                break;
            }
        }
    })
    .await
    .unwrap();
    handle.stop().await.unwrap();
    let queries = context.queries.lock().unwrap();
    assert!(!queries.is_empty());
    assert!(
        queries[0].budget_tokens > 0,
        "32k output reserve fits in the 128k provider window; it must not consume the separate 24k working-set cap"
    );
    assert!(queries[0].budget_tokens <= 24_000);
}

#[tokio::test]
async fn engine_receives_only_the_context_frame_budget() {
    let context = Arc::new(RecordingContextEngine::default());
    let config = CoreAuthorityConfig::default();
    let system_tokens = approx_tokens(&config.system_prompt)
        + approx_tokens(&capture_host_runtime_facts().render());
    let tool_specs = OneToolDispatcher.specs();
    let tools_tokens = approx_layer_tokens(&tool_specs);
    let kernel = Arc::new(RuntimeServices::new(
        config,
        context.clone(),
        Arc::new(BudgetModel),
        Arc::new(OneToolDispatcher),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    ));
    let (handle, _task) = spawn_runtime(kernel.clone());
    handle.start().await.unwrap();
    handle.user_message("hello".into()).await.unwrap();

    let tasks = handle.list_tasks().await.unwrap();
    let task = &tasks[0];
    let mut focus = FocusState::for_task(task.id, task.goal.clone());
    focus.current_query = "hello".into();
    let task_view = TaskAnchorView {
        revision: task.anchor_revision,
        original_goal: task.goal.clone(),
        ..TaskAnchorView::default()
    };
    let focus_tokens = focus_frame_tokens(Some(&focus), Some(&task_view), None);

    // The turn is a single model round; the engine query is recorded before
    // the actor replies, so the budget is observable immediately.
    let turn_tokens = approx_layer_tokens(&[ModelMessage::user("hello")]);
    let pack_window = engine_pack_window(Some(30_000), 24_000 + 2_000);
    let expected = ModelBudget::compute(
        pack_window,
        2_000,
        system_tokens,
        focus_tokens,
        turn_tokens,
        tools_tokens,
    )
    .context_frame_budget;

    {
        let queries = context.queries.lock().unwrap();
        assert_eq!(queries.len(), 1, "one model round -> one materialization");
        assert_eq!(
            queries[0].budget_tokens, expected,
            "the engine must receive the kernel input cap minus system/focus/turn/tools, with output reserved against the provider window"
        );
        assert!(
            pack_window < 30_000,
            "the effective total pack window must stay below the provider send window"
        );
    }

    handle.stop().await.unwrap();
}
