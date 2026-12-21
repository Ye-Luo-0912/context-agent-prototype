//! Exercise a real file edit and verification with one tool decision left.
use super::*;

#[derive(Default, Clone, Copy, PartialEq)]
enum Response {
    #[default]
    Read,
    ReadInParts,
    Ignore,
}

#[derive(Default)]
struct Model {
    requests: Mutex<Vec<ModelRequest>>,
    response: Response,
}

fn window(request: &ModelRequest) -> Option<Value> {
    let message = request
        .messages
        .iter()
        .find(|m| m.name.as_deref() == Some("delivery_window"))?;
    assert_eq!(message.role, ModelRole::User);
    assert!(message.content.len() <= 768);
    Some(serde_json::from_str(&message.content).unwrap())
}

#[async_trait::async_trait]
impl ModelTransport for Model {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            tool_calls: true,
            context_window: Some(32_000),
            max_output_tokens: 512,
            ..Default::default()
        }
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let mut requests = self.requests.lock().unwrap();
        let tool_calls = match requests.len() {
            0 => INITIAL
                .iter()
                .enumerate()
                .flat_map(|(i, (path, _))| {
                    call("fs.read", &format!("source-{i}"), json!({"path":path}))
                })
                .collect(),
            1 => GOOD
                .iter()
                .enumerate()
                .flat_map(|(i, (path, body))| {
                    call(
                        "fs.write",
                        &format!("edit-{i}"),
                        json!({"path":path,"content":body}),
                    )
                })
                .collect(),
            2 => call(
                "verify.run",
                "tested",
                json!({"recipe_id":"rollup.baseline"}),
            ),
            3 | 4 if self.response != Response::Ignore => window(&request)
                .and_then(|w| w["readback_paths"].as_array().cloned())
                .unwrap_or_default()
                .into_iter()
                .enumerate()
                .flat_map(|(i, path)| {
                    let mut args = json!({"path":path});
                    if self.response == Response::ReadInParts && requests.len() == 3 && i == 0 {
                        args["start_line"] = json!(1);
                        args["end_line"] = json!(1);
                    }
                    call("fs.read", &format!("confirm-{}-{i}", requests.len()), args)
                })
                .collect(),
            _ => vec![],
        };
        requests.push(request);
        Ok(ModelOutput {
            content: if tool_calls.is_empty() {
                "Phase one report.".into()
            } else {
                String::new()
            },
            tool_calls,
            usage: Default::default(),
            response_state: None,
        })
    }
}

async fn run(prompt: &str, response: Response) -> (Vec<ModelRequest>, Vec<RuntimeEvent>) {
    let dir = tempfile::tempdir().unwrap();
    let setup = setup(dir.path()).await;
    let model = Arc::new(Model {
        response,
        ..Default::default()
    });
    let limit = if response == Response::ReadInParts {
        6
    } else {
        5
    };
    let runtime = task_notes::open_with_model(&setup, model.clone(), limit).await;
    let mut events = runtime.subscribe();
    runtime.handle().user_message(prompt.into()).await.unwrap();
    let rows = tokio::time::timeout(Duration::from_secs(30), async {
        let mut rows = Vec::new();
        loop {
            let event = events.recv().await.unwrap().event;
            let terminal = matches!(
                event,
                RuntimeEvent::TurnCompleted
                    | RuntimeEvent::TurnFailed { .. }
                    | RuntimeEvent::RecoveryRequired
            );
            rows.push(event);
            if terminal {
                break rows;
            }
        }
    })
    .await
    .unwrap();
    assert!(
        runtime
            .checkpoint()
            .await
            .unwrap()
            .tasks
            .completed
            .is_empty()
    );
    runtime.shutdown().await.unwrap();
    let requests = std::mem::take(&mut *model.requests.lock().unwrap());
    (requests, rows)
}

const CURRENT: &str =
    "Repair the parser, report and CLI. Verify the implementation and report the current contents.";

#[tokio::test]
async fn delivery_window_exposes_the_remaining_readbacks_before_the_last_tool_decision() {
    let (requests, rows) = run(CURRENT, Response::Read).await;
    assert!(task_notes::output(&rows, "tested").ok);
    let info = window(&requests[3]).expect("missing pre-answer readback evidence");
    assert_eq!(
        info["readback_paths"],
        json!(["rollup/__main__.py", "rollup/parse.py", "rollup/report.py"])
    );
    assert_eq!(info["current_checks"], json!(["rollup.baseline"]));
    assert_eq!(info["decisions_after_this"], 1);
    assert_eq!(info["task_closure"], "operator_closure_only");
    assert_eq!(requests.len(), 5);
    assert!(requests[4].tools.is_empty() && window(&requests[4]).is_none());
    assert_eq!(task_notes::count(&rows, "fs.read"), 6);
    assert_eq!(task_notes::count(&rows, "verify.run"), 1);
    assert!(matches!(rows.last(), Some(RuntimeEvent::TurnCompleted)));
    assert!(rows.iter().any(|event| matches!(event,RuntimeEvent::AssistantMessage{content} if content=="Phase one report.")));
}

#[tokio::test]
async fn delivery_window_neither_forces_readback_nor_waives_current_source_checks() {
    let (requests, rows) = run(CURRENT, Response::Ignore).await;
    assert!(window(&requests[3]).is_some());
    assert_eq!(task_notes::count(&rows, "fs.read"), 3);
    assert!(
        !rows
            .iter()
            .any(|event| matches!(event, RuntimeEvent::AssistantMessage { .. }))
    );
    assert!(matches!(rows.last(), Some(RuntimeEvent::TurnFailed { .. })));
    let (requests, rows) = run(
        "Repair the implementation and report the operations performed.",
        Response::Read,
    )
    .await;
    assert!(requests.iter().all(|request| window(request).is_none()));
    assert_eq!(task_notes::count(&rows, "fs.read"), 3);
    assert!(matches!(rows.last(), Some(RuntimeEvent::TurnCompleted)));
}

#[tokio::test]
async fn delivery_window_keeps_only_the_uncovered_file_after_a_partial_read() {
    let (requests, rows) = run(CURRENT, Response::ReadInParts).await;
    assert_eq!(requests.len(), 6);
    let first = window(&requests[3]).unwrap();
    assert_eq!(first["readback_paths"].as_array().unwrap().len(), 3);
    let second = window(&requests[4]).unwrap();
    assert_eq!(second["readback_paths"], json!(["rollup/__main__.py"]));
    assert_eq!(second["decisions_after_this"], 1);
    assert_eq!(task_notes::count(&rows, "fs.read"), 7);
    assert_eq!(task_notes::count(&rows, "verify.run"), 1);
    assert!(matches!(rows.last(), Some(RuntimeEvent::TurnCompleted)));
}
