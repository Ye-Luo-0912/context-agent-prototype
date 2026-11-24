//! Reuse exact returned text while preserving explicit reads and stale guards.
use agent_contracts::{
    AgentResult, ContentDigest, ModelCapabilities, ModelOutput, ModelRequest, ModelRole,
    ModelTransport, RuntimeEvent, ToolCall, ToolFailureClass,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Model {
    workspace: PathBuf,
    requests: Mutex<Vec<ModelRequest>>,
}
fn result<'a>(request: &'a ModelRequest, id: &str) -> &'a str {
    &request
        .messages
        .iter()
        .find(|m| m.role == ModelRole::Tool && m.tool_call_id.as_deref() == Some(id))
        .unwrap()
        .content
}
fn full_texts(body: &str) -> Vec<String> {
    body.lines()
        .filter_map(|line| line.strip_prefix("full_text_utf8="))
        .map(|value| serde_json::from_str(value).unwrap())
        .collect()
}
fn call(id: &str, name: &str, arguments: serde_json::Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        arguments,
    }
}
fn file_patch(path: &str, current: &str, next: &str) -> serde_json::Value {
    json!({"path":path,"base_revision":ContentDigest::sha256_bytes(current.as_bytes()).to_string(),
        "hunks":[{"op":"replace","old":current,"new":next}]})
}

#[async_trait::async_trait]
impl ModelTransport for Model {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let round = {
            let mut requests = self.requests.lock().unwrap();
            let round = requests.len();
            requests.push(request.clone());
            round
        };
        let tools = match round {
            0 => {
                for name in ["fs.read", "edit.patch"] {
                    assert!(request.tools.iter().any(|tool| tool.name == name));
                }
                assert!(request.messages.iter().any(|message| {
                    message.role == ModelRole::System
                        && message
                            .content
                            .contains("Use current tool schemas directly")
                }));
                assert!(request.messages.iter().all(|message| {
                    message.name.as_deref() != Some(agent_contracts::TOOL_CATALOG_MESSAGE_NAME)
                }));
                vec![
                    call("a-read", "fs.read", json!({"path":"a.txt"})),
                    call("b-read", "fs.read", json!({"path":"b.txt"})),
                ]
            }
            1 => vec![call(
                "bad-anchor",
                "edit.patch",
                json!({"files":[{
                "path":"a.txt","base_revision":ContentDigest::sha256_bytes(b"head\nvalue").to_string(),
                    "hunks":[{"op":"replace","old":"head\nvalue\n","new":"head\nready\n"}]}]}),
            )],
            2 => {
                let body = result(&request, "bad-anchor");
                let texts = full_texts(body);
                assert_eq!(texts, ["head\nvalue"], "{body}");
                assert!(body.contains("no_exact_match"));
                assert!(request.messages.iter().any(|message| {
                    message.content.starts_with("DECISION OBSERVATIONS")
                        && message.content.contains("choose a concrete repair")
                }));
                vec![call(
                    "apply",
                    "edit.patch",
                    json!({"files":[file_patch("a.txt",&texts[0],"head\nready\n"),file_patch("b.txt","head\nvalue\n","head\nready\n")]}),
                )]
            }
            3 => {
                assert_eq!(
                    full_texts(result(&request, "apply")),
                    ["head\nready\n", "head\nready\n"]
                );
                let advice = request
                    .messages
                    .iter()
                    .find(|message| message.content.starts_with("DECISION OBSERVATIONS"))
                    .unwrap();
                assert!(
                    !advice.content.contains("choose a concrete repair"),
                    "{}",
                    advice.content
                );
                // An independent writer changes the file after that receipt.
                // Old exact text must never disable the normal stale fence.
                std::fs::write(self.workspace.join("b.txt"), b"external\n").unwrap();
                vec![call(
                    "stale",
                    "edit.patch",
                    json!({"files":[file_patch("b.txt","head\nready\n","must-not-land\n")]}),
                )]
            }
            4 => {
                assert!(result(&request, "stale").contains("stale_revision"));
                assert_eq!(
                    std::fs::read(self.workspace.join("b.txt")).unwrap(),
                    b"external\n"
                );
                // Explicit revalidation remains executable even though the
                // refusal also contains an exact current snapshot.
                vec![call("explicit-recheck", "fs.read", json!({"path":"b.txt"}))]
            }
            5 => {
                assert!(result(&request, "explicit-recheck").contains("1 | external"));
                vec![call(
                    "repair-external",
                    "edit.patch",
                    json!({"files":[file_patch("b.txt","external\n","head\nready\n")]}),
                )]
            }
            _ => {
                assert_eq!(
                    full_texts(result(&request, "repair-external")),
                    ["head\nready\n"]
                );
                Vec::new()
            }
        };
        Ok(ModelOutput {
            content: if tools.is_empty() {
                "Requested text is present; ordinary final leaves operator review.".into()
            } else {
                String::new()
            },
            tool_calls: tools,
            usage: Default::default(),
            response_state: None,
        })
    }
}

#[tokio::test]
async fn complete_snapshots_remove_false_recheck_debt_without_suppressing_real_reads_or_stale_errors()
 {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), b"head\nvalue").unwrap();
    std::fs::write(dir.path().join("b.txt"), b"head\nvalue\n").unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let model = Arc::new(Model {
        workspace: dir.path().to_path_buf(),
        requests: Mutex::new(Vec::new()),
    });
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig {
            max_tool_rounds: 12,
            ..Default::default()
        },
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        model.clone(),
        Arc::new(tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap()),
        Arc::new(PolicyApprovalGate::permissive()),
        None,
        agent_runtime::AuthorityRecoveryServices::new(
            Arc::new(
                agent_storage::FileOperationJournal::open(dir.path().join("operations.jsonl"))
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
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    runtime
        .handle()
        .set_focus("Set both files to exact requested text and preserve stale-file guards".into())
        .await
        .unwrap();
    let mut events = runtime.handle().subscribe();
    runtime.handle().user_message("Set a.txt and b.txt to head\\nready\\n; explicitly recheck b.txt after the fixture reports an external change.".into()).await.unwrap();
    let mut outputs = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } => outputs.push(output),
                RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed { class, .. } => panic!("fixture failed: {class:?}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let checkpoint = runtime.checkpoint().await.unwrap();
    runtime.shutdown().await.unwrap();
    assert_eq!(model.requests.lock().unwrap().len(), 7);
    assert_eq!(outputs.len(), 7);
    assert_eq!(
        outputs.iter().filter(|o| o.tool_name == "fs.read").count(),
        3
    );
    assert_eq!(
        outputs
            .iter()
            .filter(|o| !o.ok)
            .map(|o| o.failure_class().unwrap())
            .collect::<Vec<_>>(),
        [
            ToolFailureClass::NoExactMatch,
            ToolFailureClass::StaleRevision
        ]
    );
    assert!(
        outputs
            .iter()
            .find(|o| o.call_id == "explicit-recheck")
            .unwrap()
            .ok
    );
    for name in ["a.txt", "b.txt"] {
        assert_eq!(
            std::fs::read(dir.path().join(name)).unwrap(),
            b"head\nready\n"
        );
    }
    assert!(checkpoint.tasks.completed.is_empty());
    assert!(checkpoint.tasks.tasks[0].resume.verifications.is_empty());
}
