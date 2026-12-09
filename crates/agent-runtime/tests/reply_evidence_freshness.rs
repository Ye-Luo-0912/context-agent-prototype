//! End-to-end actor regressions for CTX-0FA-1 and CTX-1:
//! - ordinary file queries without magic words still recheck late edits;
//! - explicit historical-only prompts stay excluded;
//! - unresolved indirect current-file references receive one bounded replan
//!   round with the recovery note visible, support multiple fresh reads in one
//!   turn (rechecking all of them), let fresh reads override an earlier
//!   historical fallback, and stop fail-closed on a repeated plain final.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_contracts::{
    AgentResult, ModelCapabilities, ModelMessage, ModelOutput, ModelRequest, ModelTransport,
    RuntimeEvent, RuntimeEventEnvelope, ToolCall,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{AuthorityRecoveryServices, ModuleHost, RuntimeInstance, RuntimeServices};
use agent_storage::FileOperationJournal;
use agent_workspace::Workspace;
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;

type ScriptHandler = Box<dyn Fn(usize, &[ModelMessage]) -> ModelOutput + Send + Sync>;

struct ScriptedModel {
    handler: ScriptHandler,
    requests: Mutex<Vec<Vec<ModelMessage>>>,
}

impl ScriptedModel {
    fn new(
        handler: impl Fn(usize, &[ModelMessage]) -> ModelOutput + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            handler: Box::new(handler),
            requests: Mutex::new(Vec::new()),
        })
    }

    fn requests(&self) -> Vec<Vec<ModelMessage>> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl ModelTransport for ScriptedModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(32_000),
            max_output_tokens: 256,
            tool_calls: true,
            ..Default::default()
        }
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let round = {
            let mut requests = self.requests.lock().unwrap();
            let round = requests.len();
            requests.push(request.messages.clone());
            round
        };
        Ok((self.handler)(round, &request.messages))
    }
}

async fn spawn_runtime(root: &Path, model: Arc<dyn ModelTransport>) -> RuntimeInstance {
    let workspace = Arc::new(Workspace::open(root).await.unwrap());
    let tools = tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap();
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig {
            host_policies: Some(Arc::new(tool_runtime::BuiltinToolPolicies)),
            ..Default::default()
        },
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        model,
        Arc::new(tools),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
        AuthorityRecoveryServices::new(
            Arc::new(
                FileOperationJournal::open(root.join("operations.jsonl"))
                    .unwrap()
                    .0,
            ),
            None,
        ),
    )
    .unwrap()
    .with_artifact_workspace(workspace.clone())
    .with_resource_version_oracle(workspace);

    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let instance = RuntimeInstance::spawn(host, services);
    instance.start().await.unwrap();
    instance
}

#[derive(Debug)]
struct TurnOutcome {
    completed: bool,
    assistant_text: Option<String>,
    failure_message: Option<String>,
}

async fn await_turn(
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEventEnvelope>,
) -> TurnOutcome {
    tokio::time::timeout(Duration::from_secs(20), async {
        let mut assistant_text = None;
        let mut failure_message = None;
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::AssistantMessage { content } => assistant_text = Some(content),
                RuntimeEvent::Failure { message, .. } => failure_message = Some(message),
                RuntimeEvent::TurnCompleted => {
                    return TurnOutcome {
                        completed: true,
                        assistant_text,
                        failure_message,
                    };
                }
                RuntimeEvent::TurnFailed { .. } => {
                    return TurnOutcome {
                        completed: false,
                        assistant_text,
                        failure_message,
                    };
                }
                RuntimeEvent::RecoveryRequired => panic!("unexpected recovery fence"),
                _ => {}
            }
        }
    })
    .await
    .expect("turn must settle within timeout")
}

#[tokio::test]
async fn ordinary_prompt_without_magic_words_rechecks_late_edit_and_recovers() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    let router = dir.path().join("src/router.rs");
    std::fs::write(&router, "pub fn handle_v1() {}\n").unwrap();

    let edit_path = router.clone();
    let model = ScriptedModel::new(move |round, _messages| match round {
        0 => ModelOutput {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "read-v1".into(),
                name: "fs.read".into(),
                arguments: json!({"path": "src/router.rs"}),
            }],
            usage: Default::default(),
            response_state: None,
        },
        1 => {
            // Simulate an external edit while the model produces its final reply.
            std::fs::write(&edit_path, "pub fn handle_v2() {}\n").unwrap();
            ModelOutput {
                content: "The handler is handle_v1.".into(),
                tool_calls: Vec::new(),
                usage: Default::default(),
                response_state: None,
            }
        }
        2 => ModelOutput {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "read-v2".into(),
                name: "fs.read".into(),
                arguments: json!({"path": "src/router.rs"}),
            }],
            usage: Default::default(),
            response_state: None,
        },
        _ => ModelOutput {
            content: "The handler is handle_v2.".into(),
            tool_calls: Vec::new(),
            usage: Default::default(),
            response_state: None,
        },
    });

    let runtime = spawn_runtime(dir.path(), model.clone()).await;
    let handle = runtime.handle();
    handle.set_focus("inspect router".into()).await.unwrap();
    let mut events = handle.subscribe();
    handle
        .user_message("What handler is in src/router.rs?".into())
        .await
        .unwrap();

    let outcome = await_turn(&mut events).await;
    runtime.shutdown().await.unwrap();

    assert!(outcome.completed, "{outcome:?}");
    assert_eq!(
        outcome.assistant_text.as_deref(),
        Some("The handler is handle_v2.")
    );
    let requests = model.requests();
    assert_eq!(requests.len(), 4);
    assert!(
        requests[2].iter().any(
            |msg| msg.content.contains("Before reporting a current result")
                && msg.content.contains("src/router.rs")
        ),
        "replan round must surface the recovery note for src/router.rs"
    );
    assert!(
        requests[2]
            .iter()
            .any(|msg| msg.content.contains("Earlier file observation.")),
        "replan round must label the outdated fs.read observation"
    );
}

#[tokio::test]
async fn historical_only_prompt_stays_excluded_from_late_edit_recheck() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("reports")).unwrap();
    let report = dir.path().join("reports/old.txt");
    std::fs::write(&report, "incident=v1\n").unwrap();

    let edit_path = report.clone();
    let model = ScriptedModel::new(move |round, _messages| match round {
        0 => ModelOutput {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "read-old".into(),
                name: "fs.read".into(),
                arguments: json!({"path": "reports/old.txt"}),
            }],
            usage: Default::default(),
            response_state: None,
        },
        _ => {
            std::fs::write(&edit_path, "incident=v2\n").unwrap();
            ModelOutput {
                content: "The earlier recorded value was incident=v1.".into(),
                tool_calls: Vec::new(),
                usage: Default::default(),
                response_state: None,
            }
        }
    });

    let runtime = spawn_runtime(dir.path(), model.clone()).await;
    let handle = runtime.handle();
    handle
        .set_focus("explain historical report".into())
        .await
        .unwrap();
    let mut events = handle.subscribe();
    handle
        .user_message("Explain the earlier recorded value in reports/old.txt.".into())
        .await
        .unwrap();

    let outcome = await_turn(&mut events).await;
    runtime.shutdown().await.unwrap();

    assert!(outcome.completed, "{outcome:?}");
    assert_eq!(model.requests().len(), 2);
}

#[tokio::test]
async fn unresolved_indirect_reference_gets_one_replan_and_supports_multi_file_reads() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/router.rs"), "pub fn route() {}\n").unwrap();
    let table = dir.path().join("src/table.rs");
    std::fs::write(&table, "pub const TABLE: &str = \"v1\";\n").unwrap();

    let edit_table = table.clone();
    let model = ScriptedModel::new(move |round, _messages| match round {
        0 => {
            // Round 0 attempts a plain final with no confirmed file body yet.
            ModelOutput {
                content: "Guessing from memory.".into(),
                tool_calls: Vec::new(),
                usage: Default::default(),
                response_state: None,
            }
        }
        1 => {
            // Round 1 sees the indirect recovery note and reads TWO eligible files.
            ModelOutput {
                content: String::new(),
                tool_calls: vec![
                    ToolCall {
                        id: "read-router".into(),
                        name: "fs.read".into(),
                        arguments: json!({"path": "src/router.rs"}),
                    },
                    ToolCall {
                        id: "read-table".into(),
                        name: "fs.read".into(),
                        arguments: json!({"path": "src/table.rs"}),
                    },
                ],
                usage: Default::default(),
                response_state: None,
            }
        }
        2 => {
            // Edit the SECOND read file during reply generation to verify
            // multi-read tracking checks ALL freshly read files.
            std::fs::write(&edit_table, "pub const TABLE: &str = \"v2\";\n").unwrap();
            ModelOutput {
                content: "Route uses TABLE v1.".into(),
                tool_calls: Vec::new(),
                usage: Default::default(),
                response_state: None,
            }
        }
        3 => ModelOutput {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "reread-table".into(),
                name: "fs.read".into(),
                arguments: json!({"path": "src/table.rs"}),
            }],
            usage: Default::default(),
            response_state: None,
        },
        _ => ModelOutput {
            content: "Route uses TABLE v2.".into(),
            tool_calls: Vec::new(),
            usage: Default::default(),
            response_state: None,
        },
    });

    let runtime = spawn_runtime(dir.path(), model.clone()).await;
    let handle = runtime.handle();
    handle
        .set_focus("inspect routing source".into())
        .await
        .unwrap();
    let mut events = handle.subscribe();
    handle
        .user_message("Report the current handler in the routing source you inspected.".into())
        .await
        .unwrap();

    let outcome = await_turn(&mut events).await;
    runtime.shutdown().await.unwrap();

    assert!(outcome.completed, "{outcome:?}");
    assert_eq!(
        outcome.assistant_text.as_deref(),
        Some("Route uses TABLE v2.")
    );
    let requests = model.requests();
    assert_eq!(requests.len(), 5);
    assert!(
        requests[0].iter().any(|msg| msg
            .content
            .contains("Before reporting current contents for the file referred to indirectly")),
        "round 0 must already surface the indirect recovery note before the model wastes a guess"
    );
    assert!(
        requests[1].iter().any(|msg| msg
            .content
            .contains("Before reporting current contents for the file referred to indirectly")),
        "round 1 replan must surface the indirect recovery note"
    );
    assert!(
        !requests[2].iter().any(|msg| msg
            .content
            .contains("Before reporting current contents for the file referred to indirectly")),
        "round 2 after fresh multi-file reads must not carry a stale indirect recovery note"
    );
    assert!(
        requests[3]
            .iter()
            .any(|msg| msg.content.contains("src/table.rs")),
        "editing the second read file must trigger a targeted recovery note"
    );
}

#[tokio::test]
async fn unresolved_indirect_reference_stops_fail_closed_on_second_plain_final() {
    let dir = tempfile::tempdir().unwrap();
    let model = ScriptedModel::new(|_round, _messages| ModelOutput {
        content: "Still guessing without reading.".into(),
        tool_calls: Vec::new(),
        usage: Default::default(),
        response_state: None,
    });

    let runtime = spawn_runtime(dir.path(), model.clone()).await;
    let handle = runtime.handle();
    handle.set_focus("indirect no read".into()).await.unwrap();
    let mut events = handle.subscribe();
    handle
        .user_message("Report the current handler in the routing source you inspected.".into())
        .await
        .unwrap();

    let outcome = await_turn(&mut events).await;
    runtime.shutdown().await.unwrap();

    assert!(!outcome.completed, "second plain final must fail closed");
    assert!(outcome.assistant_text.is_none());
    assert!(
        outcome
            .failure_message
            .as_deref()
            .is_some_and(|msg| msg.contains("referred to indirectly")),
        "{outcome:?}"
    );
    let requests = model.requests();
    assert_eq!(
        requests.len(),
        2,
        "exactly one replan round before stopping fail-closed"
    );
    assert!(requests[1].iter().any(|msg| {
        msg.content
            .contains("Before reporting current contents for the file referred to indirectly")
    }));
}

#[tokio::test]
async fn indirect_fresh_read_overrides_earlier_historical_fallback() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("notes")).unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("notes/scratch.md"), "unrelated note\n").unwrap();
    let router = dir.path().join("src/router.rs");
    std::fs::write(&router, "pub fn route_v1() {}\n").unwrap();

    let edit_router = router.clone();
    let model = ScriptedModel::new(move |round, _messages| match round {
        // Turn 1: read notes/scratch.md so it enters historical context.
        0 => ModelOutput {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "seed-note".into(),
                name: "fs.read".into(),
                arguments: json!({"path": "notes/scratch.md"}),
            }],
            usage: Default::default(),
            response_state: None,
        },
        1 => ModelOutput {
            content: "Noted scratch.md.".into(),
            tool_calls: Vec::new(),
            usage: Default::default(),
            response_state: None,
        },
        // Turn 2: historical fallback has notes/scratch.md, but model explicitly
        // reads src/router.rs instead.
        2 => ModelOutput {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "read-router-1".into(),
                name: "fs.read".into(),
                arguments: json!({"path": "src/router.rs"}),
            }],
            usage: Default::default(),
            response_state: None,
        },
        3 => {
            std::fs::write(&edit_router, "pub fn route_v2() {}\n").unwrap();
            ModelOutput {
                content: "Current handler is route_v1.".into(),
                tool_calls: Vec::new(),
                usage: Default::default(),
                response_state: None,
            }
        }
        4 => ModelOutput {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "read-router-2".into(),
                name: "fs.read".into(),
                arguments: json!({"path": "src/router.rs"}),
            }],
            usage: Default::default(),
            response_state: None,
        },
        _ => ModelOutput {
            content: "Current handler is route_v2.".into(),
            tool_calls: Vec::new(),
            usage: Default::default(),
            response_state: None,
        },
    });

    let runtime = spawn_runtime(dir.path(), model.clone()).await;
    let handle = runtime.handle();
    handle.set_focus("routing inspection".into()).await.unwrap();
    let mut events = handle.subscribe();

    // Seed Turn 1.
    handle
        .user_message("Read notes/scratch.md.".into())
        .await
        .unwrap();
    let first = await_turn(&mut events).await;
    assert!(first.completed, "{first:?}");

    // Turn 2: indirect request; fresh read of src/router.rs must override
    // historical fallback notes/scratch.md and catch the late edit on src/router.rs.
    handle
        .user_message("Report the current handler in the routing source you inspected.".into())
        .await
        .unwrap();
    let second = await_turn(&mut events).await;
    runtime.shutdown().await.unwrap();

    assert!(second.completed, "{second:?}");
    assert_eq!(
        second.assistant_text.as_deref(),
        Some("Current handler is route_v2.")
    );
    let requests = model.requests();
    assert_eq!(requests.len(), 6);
    assert!(
        requests[4]
            .iter()
            .any(|msg| msg.content.contains("src/router.rs")
                && msg.content.contains("Before reporting a current result")),
        "late edit on freshly read src/router.rs must trigger recovery note"
    );
}

#[tokio::test]
async fn autonomous_unresolved_indirect_reference_gets_one_replan_and_stops_on_repeat() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/router.rs"), "pub fn handle() {}\n").unwrap();

    // Case A: autonomous mode offers 1 replan with recovery note, then completes after fresh read.
    let recovery_model = ScriptedModel::new(|round, _messages| match round {
        0 => ModelOutput {
            content: "Guessing without reading.".into(),
            tool_calls: Vec::new(),
            usage: Default::default(),
            response_state: None,
        },
        1 => ModelOutput {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "auto-read-router".into(),
                name: "fs.read".into(),
                arguments: json!({"path": "src/router.rs"}),
            }],
            usage: Default::default(),
            response_state: None,
        },
        _ => ModelOutput {
            content: "Confirmed handler is handle.".into(),
            tool_calls: Vec::new(),
            usage: Default::default(),
            response_state: None,
        },
    });
    let runtime = spawn_runtime(dir.path(), recovery_model.clone()).await;
    let handle = runtime.handle();
    handle
        .enable_autonomous_execution(agent_runtime::AutonomousExecutionPolicy {
            max_final_reviews: 2,
            max_duration_ms: 20_000,
        })
        .await
        .unwrap();
    handle
        .set_focus("autonomous indirect".into())
        .await
        .unwrap();
    let mut events = handle.subscribe();
    handle
        .user_message("Report the current handler in the routing source you inspected.".into())
        .await
        .unwrap();
    let recovered = await_turn(&mut events).await;
    runtime.shutdown().await.unwrap();

    assert!(recovered.completed, "{recovered:?}");
    assert_eq!(
        recovered.assistant_text.as_deref(),
        Some("Confirmed handler is handle.")
    );
    let requests = recovery_model.requests();
    assert_eq!(
        requests.len(),
        5,
        "round 0 unconfirmed final, round 1 indirect replan read, round 2 confirmed final + 2 autonomous final reviews"
    );
    assert!(
        requests[1].iter().any(|msg| msg
            .content
            .contains("Before reporting current contents for the file referred to indirectly")),
        "autonomous replan round must include the indirect recovery note"
    );
    assert!(
        requests[2..].iter().all(|req| !req.iter().any(|msg| msg
            .content
            .contains("Before reporting current contents for the file referred to indirectly"))),
        "once src/router.rs is freshly read, later rounds must not repeat the indirect recovery note"
    );

    // Case B: repeating a plain final in autonomous mode stops cleanly without looping.
    let repeat_model = ScriptedModel::new(|_round, _messages| ModelOutput {
        content: "Still guessing in autonomous mode.".into(),
        tool_calls: Vec::new(),
        usage: Default::default(),
        response_state: None,
    });
    let runtime = spawn_runtime(dir.path(), repeat_model.clone()).await;
    let handle = runtime.handle();
    handle
        .enable_autonomous_execution(agent_runtime::AutonomousExecutionPolicy {
            max_final_reviews: 2,
            max_duration_ms: 20_000,
        })
        .await
        .unwrap();
    handle
        .set_focus("autonomous indirect repeat".into())
        .await
        .unwrap();
    let mut events = handle.subscribe();
    handle
        .user_message("Report the current handler in the routing source you inspected.".into())
        .await
        .unwrap();
    let stopped = await_turn(&mut events).await;
    runtime.shutdown().await.unwrap();

    assert!(!stopped.completed, "{stopped:?}");
    assert!(stopped.assistant_text.is_none());
    assert_eq!(
        repeat_model.requests().len(),
        2,
        "autonomous mode must offer exactly one replan before stopping fail-closed"
    );
}
