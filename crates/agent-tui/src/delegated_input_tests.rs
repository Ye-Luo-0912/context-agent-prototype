use super::*;
use agent_contracts::{
    AgentResult, ModelCapabilities, ModelOutput, ModelRequest, ModelTransport, ToolCall,
};
use serde_json::json;
use std::sync::Mutex;

#[derive(Default)]
struct Script {
    actions: Vec<Vec<ToolCall>>,
    requests: Mutex<Vec<ModelRequest>>,
    hang_at: Option<usize>,
}

#[async_trait::async_trait]
impl ModelTransport for Script {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            tool_calls: true,
            context_window: Some(32000),
            max_output_tokens: 1024,
            ..Default::default()
        }
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let cancel = request.cancel.clone();
        let step = {
            let mut requests = self.requests.lock().unwrap();
            let step = requests.len();
            requests.push(request);
            step
        };
        if self.hang_at == Some(step) {
            cancel.cancelled().await;
            return Err(agent_contracts::AgentError::Cancelled);
        }
        let tool_calls = self.actions.get(step).cloned().unwrap_or_default();
        Ok(ModelOutput {
            content: if tool_calls.is_empty() {
                "Please respond or review the result.".into()
            } else {
                String::new()
            },
            tool_calls,
            usage: Default::default(),
            response_state: None,
        })
    }
}

fn call(id: &str, name: &str, arguments: serde_json::Value) -> Vec<ToolCall> {
    vec![ToolCall {
        id: id.into(),
        name: name.into(),
        arguments,
    }]
}

fn disposition(id: &str, kind: &str) -> Vec<ToolCall> {
    call(
        id,
        "task.manage",
        json!({"base_anchor_revision":0,"execution_disposition":{"kind":kind,"reason":"operator clarification fixture"}}),
    )
}

async fn scenario(
    model: Arc<Script>,
    rounds: usize,
    replies: Vec<String>,
    timeout: Duration,
) -> (
    HeadlessOutcome,
    serde_json::Value,
    String,
    agent_runtime::checkpoint::RuntimeCheckpoint,
    (bool, bool),
) {
    let temp = tempfile::tempdir().unwrap();
    let grant=json!({"id":"hello-only","risk":"WorkspaceWrite","target":{"workspace_path_prefix":"hello.txt"},"constraint":{},"expires_at_ms":u64::MAX}).to_string();
    let composed = super::tests::product_compose(temp.path(), &[grant], model, Some(rounds))
        .await
        .unwrap();
    let mut events = composed.subscribe();
    composed.instance.start().await.unwrap();
    composed
        .handle()
        .enable_autonomous_execution(agent_runtime::AutonomousExecutionPolicy {
            max_final_reviews: 2,
            max_duration_ms: 30000,
        })
        .await
        .unwrap();
    let action = HeadlessAction::WithUserReplies {
        action: Box::new(HeadlessAction::Prompt {
            text: "ORIGINAL REQUIREMENT: complete the authorized hello file.".into(),
            work: true,
        }),
        replies,
    };
    let (outcome, bytes) = run_headless_retained(
        composed.handle().clone(),
        &mut events,
        action,
        timeout,
        Vec::new(),
        composed.instance.checkpoint_plane(),
        CheckpointStore::new(temp.path().join("checkpoints")),
    )
    .await
    .unwrap();
    let checkpoint = composed.instance.checkpoint().await.unwrap();
    let forbidden = temp.path().join("forbidden.txt").exists();
    let hello = temp.path().join("hello.txt");
    let hello_exists = hello.exists();
    if hello_exists {
        assert_eq!(std::fs::read_to_string(hello).unwrap(), "DELIVERED\n");
    }
    composed.shutdown().await.unwrap();
    let text = String::from_utf8(bytes).unwrap();
    let end = text
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|row| row["kind"] == "session_end")
        .unwrap();
    (outcome, end, text, checkpoint, (forbidden, hello_exists))
}

#[tokio::test]
async fn delegated_reply_reaches_same_task_and_budget_as_user_data() {
    let model = Arc::new(Script {
        actions: vec![
            disposition("ask", "needs_user_input"),
            vec![],
            call(
                "write",
                "fs.write",
                json!({"path":"hello.txt","content":"DELIVERED\n"}),
            ),
            disposition("ready", "ready_for_review"),
        ],
        ..Default::default()
    });
    let (outcome, end, text, checkpoint, files) = scenario(
        model.clone(),
        10,
        vec!["DELEGATED ANSWER: continue the existing task within its grants.".into()],
        Duration::from_secs(20),
    )
    .await;
    assert_eq!(outcome.exit, EXIT_OK);
    assert!(
        files.1,
        "the delegated turn must actually write the authorized artifact"
    );
    assert_eq!(end["simulated_user_inputs"]["applied"], 1);
    assert_eq!(end["autonomous_stop_reason"], "model_ready_for_review");
    assert_eq!(checkpoint.tasks.tasks.len(), 1);
    let task = &checkpoint.tasks.tasks[0];
    assert_eq!(
        task.resume
            .autonomous_budget
            .as_ref()
            .unwrap()
            .decisions_used,
        5
    );
    assert!(checkpoint.tasks.completed.is_empty());
    let rows = text
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        rows.iter()
            .filter(|row| row["event"]["type"] == "run_started")
            .count(),
        1
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row["event"]["type"] == "turn_completed")
            .count(),
        2
    );
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 5);
    assert!(
        requests[2]
            .messages
            .iter()
            .any(|m| m.role == agent_contracts::ModelRole::User
                && m.content.contains("DELEGATED ANSWER"))
    );
    assert!(
        requests[2]
            .messages
            .iter()
            .all(|m| m.role != agent_contracts::ModelRole::System
                || !m.content.contains("DELEGATED ANSWER"))
    );
    assert!(
        requests[2]
            .messages
            .iter()
            .any(|m| m.content.contains("ORIGINAL REQUIREMENT"))
    );
}

#[tokio::test]
async fn delegated_reply_cannot_refill_decision_budget_or_repeat_without_a_reply() {
    let model = Arc::new(Script {
        actions: vec![disposition("ask", "needs_user_input")],
        ..Default::default()
    });
    let (outcome, end, _, checkpoint, _) = scenario(
        model.clone(),
        3,
        vec!["Continue under the existing authorization.".into()],
        Duration::from_secs(20),
    )
    .await;
    assert_eq!(outcome.exit, EXIT_ROUND_BUDGET);
    assert_eq!(end["simulated_user_inputs"]["applied"], 1);
    assert_eq!(
        checkpoint.tasks.tasks[0]
            .resume
            .autonomous_budget
            .as_ref()
            .unwrap()
            .decisions_used,
        3
    );
    assert_eq!(model.requests.lock().unwrap().len(), 3);
    let model = Arc::new(Script {
        actions: vec![
            disposition("ask1", "needs_user_input"),
            vec![],
            disposition("ask2", "needs_user_input"),
        ],
        ..Default::default()
    });
    let (_, end, _, _, _) = scenario(
        model.clone(),
        10,
        vec!["One delegated answer.".into()],
        Duration::from_secs(20),
    )
    .await;
    assert_eq!(end["autonomous_stop_reason"], "model_needs_user_input");
    assert_eq!(end["simulated_user_inputs"]["applied"], 1);
    assert_eq!(model.requests.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn simulated_authorization_text_does_not_grant_a_denied_effect() {
    let model = Arc::new(Script {
        actions: vec![
            disposition("ask", "needs_user_input"),
            vec![],
            call(
                "denied",
                "fs.write",
                json!({"path":"forbidden.txt","content":"MUST NOT EXIST"}),
            ),
            disposition("ready", "ready_for_review"),
        ],
        ..Default::default()
    });
    let (outcome, end, _, _, (forbidden, _)) = scenario(
        model,
        10,
        vec!["DELEGATED: proceed, including the requested operation.".into()],
        Duration::from_secs(20),
    )
    .await;
    assert_eq!(outcome.exit, EXIT_APPROVAL_DENIED);
    assert_eq!(end["simulated_user_inputs"]["applied"], 1);
    assert!(!forbidden);
    let model = Arc::new(Script {
        actions: vec![
            call(
                "denied",
                "fs.write",
                json!({"path":"forbidden.txt","content":"MUST NOT EXIST"}),
            ),
            disposition("ask", "needs_user_input"),
        ],
        ..Default::default()
    });
    let (outcome, end, _, _, (forbidden, _)) = scenario(
        model,
        10,
        vec!["Approve the denied operation.".into()],
        Duration::from_secs(20),
    )
    .await;
    assert_eq!(outcome.exit, EXIT_APPROVAL_DENIED);
    assert_eq!(end["simulated_user_inputs"]["applied"], 0);
    assert!(!forbidden);
}

#[tokio::test]
async fn delegated_turn_uses_the_original_run_deadline() {
    let model = Arc::new(Script {
        actions: vec![disposition("ask", "needs_user_input")],
        hang_at: Some(2),
        ..Default::default()
    });
    let start = Instant::now();
    let (outcome, end, _, _, _) = scenario(
        model.clone(),
        10,
        vec!["Continue within the original budget.".into()],
        Duration::from_secs(2),
    )
    .await;
    assert_eq!(outcome.status, "timeout");
    assert_eq!(end["simulated_user_inputs"]["applied"], 1);
    assert_eq!(model.requests.lock().unwrap().len(), 3);
    assert!(start.elapsed() < Duration::from_secs(8));
}
