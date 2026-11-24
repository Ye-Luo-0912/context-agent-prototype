//! Exact EOF structure and explicitly partial previews through the real Core.
use agent_contracts::{
    AgentResult, ContentDigest, ModelCapabilities, ModelOutput, ModelRequest, ModelRole,
    ModelTransport, RuntimeEvent, ToolCall,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct Model(Mutex<Vec<ModelRequest>>);

fn body<'a>(request: &'a ModelRequest, call: &str) -> &'a str {
    &request
        .messages
        .iter()
        .find(|m| m.role == ModelRole::Tool && m.tool_call_id.as_deref() == Some(call))
        .unwrap()
        .content
}
fn revision_from_patch(text: &str) -> &str {
    text.lines()
        .find_map(|line| line.strip_prefix("revisions_in_files_order=0:"))
        .unwrap()
}
fn call(id: &str, name: &str, arguments: serde_json::Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        arguments,
    }
}

#[async_trait::async_trait]
impl ModelTransport for Model {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let round = {
            let mut rows = self.0.lock().unwrap();
            let n = rows.len();
            rows.push(request.clone());
            n
        };
        let calls = match round {
            0 => vec![
                call(
                    "load-replace",
                    "capability.manage",
                    json!({"op":"load","name":"edit.replace"}),
                ),
                call("initial", "fs.read", json!({"path":"source.txt"})),
                call("long-initial", "fs.read", json!({"path":"long.txt"})),
            ],
            1 => {
                assert!(body(&request, "initial").contains("eof=lf trailing_newlines=1"));
                vec![call(
                    "bad-patch",
                    "edit.patch",
                    json!({"files":[{"path":"source.txt","base_revision":ContentDigest::sha256_bytes(b"before-a.txt\n").to_string(),
                    "hunks":[{"op":"replace","old":"before-a.txt","new":"after-a.txt\n"}]}]}),
                )]
            }
            2 => {
                let receipt = body(&request, "bad-patch");
                assert!(receipt.contains("0:13/2/lf/2"), "{receipt}");
                assert!(
                    receipt.contains("content_coverage=complete_utf8")
                        && !receipt.contains("no re-read needed")
                );
                vec![call(
                    "correction",
                    "edit.patch",
                    json!({"files":[{"path":"source.txt","base_revision":revision_from_patch(receipt),
                    "hunks":[{"op":"replace","old":"after-a.txt\n\n","new":"after-a.txt\n"}]}]}),
                )]
            }
            3 => {
                assert!(body(&request, "correction").contains("0:12/1/lf/1"));
                vec![call(
                    "write-eof",
                    "fs.write",
                    json!({"path":"eof.txt","content":"first\nlast"}),
                )]
            }
            4 => {
                assert!(
                    body(&request, "write-eof")
                        .contains("text_bytes=10 eof=none trailing_newlines=0")
                );
                let original = format!("{}OLD\n", "p".repeat(3000));
                vec![call(
                    "replace-tail",
                    "edit.replace",
                    json!({"path":"long.txt","old":"OLD","new":"NEW",
                    "base_revision":ContentDigest::sha256_bytes(original.as_bytes()).to_string()}),
                )]
            }
            5 => {
                let receipt = body(&request, "replace-tail");
                assert!(
                    receipt.contains("NEW") && receipt.contains("line middle omitted"),
                    "{receipt}"
                );
                assert!(receipt.contains("eof=lf trailing_newlines=1"));
                vec![call(
                    "partial",
                    "fs.read",
                    json!({"path":"eof.txt","start_line":1,"end_line":1}),
                )]
            }
            _ => {
                let partial = body(&request, "partial");
                assert!(partial.contains("lines=1-1/2") && partial.contains("eof=none"));
                assert!(!partial.contains("2 | last"));
                Vec::new()
            }
        };
        Ok(ModelOutput {
            content: if calls.is_empty() {
                "Report the observed file state for operator review.".into()
            } else {
                String::new()
            },
            tool_calls: calls,
            usage: Default::default(),
            response_state: None,
        })
    }
}

#[tokio::test]
async fn actual_requests_show_eof_error_and_allow_an_exact_correction_without_false_pass() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("source.txt"), b"before-a.txt\n").unwrap();
    std::fs::write(
        dir.path().join("long.txt"),
        format!("{}OLD\n", "p".repeat(3000)),
    )
    .unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let model = Arc::new(Model::default());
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
        .set_focus("Correct the exact text of source.txt and inspect long.txt and eof.txt".into())
        .await
        .unwrap();
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message(
            "Check exact file bytes through the available file tools and report the outcome."
                .into(),
        )
        .await
        .unwrap();
    let mut outputs = Vec::new();
    tokio::time::timeout(Duration::from_secs(25), async {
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
    assert_eq!(outputs.len(), 8);
    assert!(outputs.iter().all(|o| o.ok), "{outputs:?}");
    assert_eq!(
        outputs
            .iter()
            .find(|o| o.call_id == "partial")
            .unwrap()
            .metadata["covers_file"],
        false
    );
    assert_eq!(
        std::fs::read(dir.path().join("source.txt")).unwrap(),
        b"after-a.txt\n"
    );
    assert_eq!(
        std::fs::read(dir.path().join("eof.txt")).unwrap(),
        b"first\nlast"
    );
    assert_eq!(
        std::fs::read(dir.path().join("long.txt")).unwrap(),
        format!("{}NEW\n", "p".repeat(3000)).as_bytes()
    );
    assert!(checkpoint.tasks.completed.is_empty());
    assert!(checkpoint.tasks.tasks[0].resume.verifications.is_empty());
    assert_eq!(model.0.lock().unwrap().len(), 7);
}
