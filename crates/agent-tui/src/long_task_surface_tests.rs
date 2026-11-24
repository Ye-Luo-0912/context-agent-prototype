//! Real product composition: task planning is exposed without granting effects
//! or changing the ordinary-final / durable-task completion boundary.
use super::{HeadlessAction, attach_required_task_tools, run_headless, tests::product_compose};
use agent_contracts::{
    AgentResult, ModelCapabilities, ModelOutput, ModelRequest, ModelRole, ModelTransport, ToolCall,
};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Default)]
struct PlanningModel(Mutex<Vec<Vec<String>>>);
#[async_trait::async_trait]
impl ModelTransport for PlanningModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(65536),
            max_output_tokens: 16384,
            tool_calls: true,
            ..Default::default()
        }
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let tools = request
            .tools
            .iter()
            .map(|t| t.name.clone())
            .collect::<Vec<_>>();
        let has_management = tools.iter().any(|n| n == "task.manage");
        self.0.lock().unwrap().push(tools);
        let has_result = request.messages.iter().any(|m| m.role == ModelRole::Tool);
        Ok(if has_management && !has_result {
            ModelOutput {
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: "record-plan".into(),
                    name: "task.manage".into(),
                    arguments: json!({"base_anchor_revision":0,"plan_progress":["[x] inspect sources","[ ] finish implementation"],"open_loops":["implementation remains"],"next_action":"continue implementation"}),
                }],
                usage: Default::default(),
                response_state: None,
            }
        } else {
            ModelOutput {
                content: "The work remains incomplete; operator review retained.".into(),
                tool_calls: vec![],
                usage: Default::default(),
                response_state: None,
            }
        })
    }
}

#[tokio::test]
async fn explicit_goal_preserves_process_demand_and_exposes_task_management() {
    for names in [vec![], vec!["process.run".into(), "process.session".into()]] {
        let temp = tempfile::tempdir().unwrap();
        let model = Arc::new(PlanningModel::default());
        let runtime = product_compose(temp.path(), &[], model.clone(), None)
            .await
            .unwrap();
        let mut events = runtime.subscribe();
        runtime.instance.start().await.unwrap();
        runtime
            .handle()
            .set_focus("complete a multi-step task".into())
            .await
            .unwrap();
        attach_required_task_tools(runtime.handle(), &names)
            .await
            .unwrap();
        let (outcome, _) = run_headless(
            runtime.handle().clone(),
            &mut events,
            HeadlessAction::Prompt {
                text: "Inspect, implement, and verify the requested feature.".into(),
                work: false,
            },
            Duration::from_secs(30),
            Vec::new(),
        )
        .await
        .unwrap();
        let requests = model.0.lock().unwrap().clone();
        let plan = runtime.handle().task_plan_view().await.unwrap().unwrap();
        runtime.shutdown().await.unwrap();
        assert!(
            requests[0].iter().any(|name| name == "task.manage"),
            "explicit --task-goal entry omitted task management: {:?}",
            requests[0]
        );
        assert!(names.iter().all(|name| requests[0].contains(name)));
        assert!(
            plan.plan_progress
                .iter()
                .any(|s| s == "[ ] finish implementation")
        );
        assert_eq!(plan.open_loops, vec!["implementation remains"]);
        assert_eq!(outcome.exit, super::EXIT_OK);
        assert!(
            !outcome.task_completed,
            "a recorded plan and ordinary final are not durable completion"
        );
    }
}

#[tokio::test]
async fn explicit_goal_preserves_full_operator_demand_without_adding_a_slot() {
    for includes_management in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let runtime = product_compose(temp.path(), &[], Arc::new(PlanningModel::default()), None)
            .await
            .unwrap();
        runtime.instance.start().await.unwrap();
        runtime
            .handle()
            .set_focus("bounded explicit task".into())
            .await
            .unwrap();
        let mut names = (0..agent_contracts::MAX_TASK_TOOL_REQUIREMENTS)
            .map(|i| format!("custom.tool_{i}"))
            .collect::<Vec<_>>();
        if includes_management {
            names[0] = "task.manage".into();
        }
        attach_required_task_tools(runtime.handle(), &names)
            .await
            .unwrap();
        let task = runtime.handle().list_tasks().await.unwrap().remove(0);
        assert_eq!(task.tool_requirement_count, names.len());
        let exact = names
            .into_iter()
            .map(|name| agent_contracts::ToolSurfaceRequirement {
                tool_name: name,
                demand: agent_contracts::ToolSurfaceDemand::MustSurface,
                reason: "operator-declared tool for this task".into(),
            })
            .collect();
        assert_eq!(
            runtime
                .handle()
                .replace_task_tool_requirements(task.id, task.tool_requirement_revision, exact)
                .await
                .unwrap(),
            task.tool_requirement_revision
        );
        runtime.shutdown().await.unwrap();
    }
}
