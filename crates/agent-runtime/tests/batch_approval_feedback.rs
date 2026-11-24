//! Call-level refusal facts must survive the real Core/Runtime path, while
//! each narrower operation is independently authorized against current grants.
use agent_contracts::{
    AgentResult, ContentDigest, GrantConstraint, GrantTarget, ModelCapabilities, ModelOutput,
    ModelRequest, ModelRole, ModelTransport, RuntimeEvent, StandingGrant, ToolCall, ToolRisk,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate, TaskApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

#[derive(Clone, Copy)]
enum Mode {
    Mixed,
    SeparateGrants,
    Revoked,
}

fn patch(paths: &[&str]) -> Value {
    json!({"files":paths.iter().map(|path| {
        let before = format!("before-{path}\n");
        json!({"path":path,"base_revision":ContentDigest::sha256_bytes(before.as_bytes()).to_string(),
            "hunks":[{"op":"replace","old":before,"new":format!("after-{path}\n")}]})
    }).collect::<Vec<_>>()})
}

struct Model {
    requests: Mutex<Vec<ModelRequest>>,
    requested: Arc<Notify>,
    changed: Arc<Notify>,
}
#[async_trait::async_trait]
impl ModelTransport for Model {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let round = {
            let mut requests = self.requests.lock().unwrap();
            let n = requests.len();
            requests.push(request.clone());
            n
        };
        if round == 2 {
            let message = request
                .messages
                .iter()
                .find(|m| m.role == ModelRole::Tool && m.tool_call_id.as_deref() == Some("batch"))
                .unwrap();
            assert!(
                message
                    .content
                    .contains("\"decision_scope\":\"entire_call\""),
                "{}",
                message.content
            );
            assert!(
                message
                    .content
                    .contains("\"per_target_authorization\":\"not_provided\"")
            );
            assert!(message.content.contains("Preserve required atomicity"));
            assert!(!message.content.contains("all targets denied"));
            self.requested.notify_one();
            self.changed.notified().await;
        }
        let calls = match round {
            0 | 4 => ["a.txt", "b.txt"]
                .iter()
                .map(|path| ToolCall {
                    id: format!("read-{round}-{path}"),
                    name: "fs.read".into(),
                    arguments: json!({"path":path}),
                })
                .collect(),
            1 => vec![ToolCall {
                id: "batch".into(),
                name: "edit.patch".into(),
                arguments: patch(&["a.txt", "b.txt"]),
            }],
            2 => vec![ToolCall {
                id: "only-a".into(),
                name: "edit.patch".into(),
                arguments: patch(&["a.txt"]),
            }],
            3 => vec![ToolCall {
                id: "only-b".into(),
                name: "edit.patch".into(),
                arguments: patch(&["b.txt"]),
            }],
            _ => Vec::new(),
        };
        Ok(ModelOutput {
            content: if round == 5 {
                "Report actual outcomes for operator review.".into()
            } else {
                String::new()
            },
            tool_calls: calls,
            usage: Default::default(),
            response_state: None,
        })
    }
}

async fn run(mode: Mode) {
    let dir = tempfile::tempdir().unwrap();
    for path in ["a.txt", "b.txt"] {
        std::fs::write(dir.path().join(path), format!("before-{path}\n")).unwrap();
    }
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let policies = Arc::new(tool_runtime::BuiltinToolPolicies);
    let gate = Arc::new(
        TaskApprovalGate::new(Arc::new(PolicyApprovalGate::read_only()))
            .with_host_policies(policies.clone()),
    );
    for path in if matches!(mode, Mode::SeparateGrants) {
        vec!["a.txt", "b.txt"]
    } else {
        vec!["a.txt"]
    } {
        gate.grant(StandingGrant {
            id: path.into(),
            risk: ToolRisk::WorkspaceWrite,
            target: GrantTarget {
                workspace_path_prefix: Some(path.into()),
                ..Default::default()
            },
            constraint: GrantConstraint {
                max_content_bytes: Some(1024),
                ..Default::default()
            },
            expires_at_ms: u64::MAX,
        })
        .await
        .unwrap();
    }
    let requested = Arc::new(Notify::new());
    let changed = Arc::new(Notify::new());
    let model = Arc::new(Model {
        requests: Mutex::new(Vec::new()),
        requested: requested.clone(),
        changed: changed.clone(),
    });
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig {
            host_policies: Some(policies),
            ..Default::default()
        },
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        model.clone(),
        Arc::new(tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap()),
        gate.clone(),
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
        .set_focus("Independent requested edits to a.txt and b.txt".into())
        .await
        .unwrap();
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message(
            "Attempt the batch, then evaluate independent work under current host grants.".into(),
        )
        .await
        .unwrap();
    let host_control = {
        let gate = gate.clone();
        let root = dir.path().to_path_buf();
        tokio::spawn(async move {
            tokio::time::timeout(Duration::from_secs(15), requested.notified())
                .await
                .unwrap();
            for path in ["a.txt", "b.txt"] {
                assert_eq!(
                    std::fs::read_to_string(root.join(path)).unwrap(),
                    format!("before-{path}\n")
                );
            }
            if matches!(mode, Mode::Revoked) {
                assert!(gate.revoke("a.txt").await);
            }
            changed.notify_one();
        })
    };
    let mut outputs = Vec::new();
    tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } => {
                    if output.call_id == "batch" {
                        assert!(!output.ok && output.metadata["executed"] == false);
                        let facts = output.native_execution_facts().unwrap();
                        let refusal =
                            serde_json::to_value(facts.approval_refusal().unwrap()).unwrap();
                        assert_eq!(refusal["write_batch"]["write_count"], 2);
                        assert!(refusal["write_target"].is_null());
                        assert!(facts.resource_touches().is_empty());
                    }
                    outputs.push(output);
                }
                RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed { class, .. } => panic!("fixture failed: {class:?}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    host_control.await.unwrap();
    let checkpoint = runtime.checkpoint().await.unwrap();
    runtime.shutdown().await.unwrap();
    assert!(checkpoint.tasks.completed.is_empty());
    assert_eq!(outputs.len(), 7);
    for (path, id, allowed) in [
        ("a.txt", "only-a", !matches!(mode, Mode::Revoked)),
        ("b.txt", "only-b", matches!(mode, Mode::SeparateGrants)),
    ] {
        assert_eq!(
            outputs.iter().find(|o| o.call_id == id).unwrap().ok,
            allowed
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join(path)).unwrap(),
            format!("{}-{path}\n", if allowed { "after" } else { "before" })
        );
    }
    assert_eq!(gate.recent_decisions().await.len(), 3);
    assert_eq!(model.requests.lock().unwrap().len(), 6);
}

#[tokio::test]
async fn mixed_batch_refusal_does_not_deny_an_independently_authorized_target() {
    run(Mode::Mixed).await;
}
#[tokio::test]
async fn separate_grants_allow_new_individual_calls_without_union_authorizing_the_batch() {
    run(Mode::SeparateGrants).await;
}
#[tokio::test]
async fn historical_batch_feedback_cannot_survive_as_permission_after_revocation() {
    run(Mode::Revoked).await;
}
