//! An unrelated report must not erase a batch's unresolved per-call scope.
use agent_contracts::{
    AgentResult, ContentDigest, GrantConstraint, GrantTarget, ModelCapabilities, ModelOutput,
    ModelRequest, ModelRole, ModelTransport, RuntimeEvent, StandingGrant, ToolCall, ToolRisk,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate, TaskApprovalGate};
use agent_runtime::{CapabilityAwareDispatcher, ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

fn patch(paths: &[&str]) -> Value {
    json!({"files":paths.iter().map(|path| {
        let before=format!("before-{path}\n");
        json!({"path":path,"base_revision":ContentDigest::sha256_bytes(before.as_bytes()).to_string(),
            "hunks":[{"op":"replace","old":before,"new":format!("after-{path}\n")}]})
    }).collect::<Vec<_>>()})
}
fn call(id: &str, name: &str, arguments: Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        arguments,
    }
}
fn batch_advice(request: &ModelRequest) -> Option<Value> {
    request.messages.iter().find_map(|message| {
        let value: Value = serde_json::from_str(&message.content).ok()?;
        let advice = value.get("recent_work_observations")?;
        if advice["kind"] != "unresolved_batch_scope" {
            return None;
        }
        assert_eq!(message.role, ModelRole::User);
        assert_eq!(advice["advisory_only"], true);
        assert_eq!(advice["is_completion_blocker"], false);
        assert_eq!(advice["per_target_authorization"], "unknown");
        assert!(
            advice["guidance"]
                .as_str()
                .unwrap()
                .contains("If still requested and independent")
        );
        assert!(advice["guidance"].as_str().unwrap().contains("atomicity"));
        Some(advice.clone())
    })
}
struct Model {
    requests: Mutex<Vec<ModelRequest>>,
    requested: Arc<Notify>,
    changed: Arc<Notify>,
    revoked: bool,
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
        if (3..=5).contains(&round) {
            let advice = batch_advice(&request)
                .expect("the unrelated report did not settle either original target");
            assert_eq!(
                advice["targets_without_later_scoped_result"],
                json!(["a.txt", "b.txt"])
            );
            if round == 5 {
                self.requested.notify_one();
                self.changed.notified().await;
            }
        } else if round == 6 {
            assert_eq!(
                batch_advice(&request).unwrap()["targets_without_later_scoped_result"],
                json!(["b.txt"])
            );
        } else if round >= 7 {
            assert!(batch_advice(&request).is_none());
        }
        let calls = match round {
            0 => ["a.txt", "b.txt"]
                .iter()
                .map(|path| call(path, "fs.read", json!({"path":path})))
                .collect(),
            1 => vec![call("batch", "edit.patch", patch(&["a.txt", "b.txt"]))],
            2 => vec![call(
                "initial-report",
                "fs.write",
                json!({"path":"result.json","content":"{\"a_done\":false,\"b_done\":false}\n"}),
            )],
            3 => vec![call(
                "catalog-search",
                "capability.manage",
                json!({"op":"search","query":"read"}),
            )],
            4 => vec![call(
                "catalog-miss",
                "capability.manage",
                json!({"op":"inspect","name":"unknown.tool"}),
            )],
            5 => vec![call("only-a", "edit.patch", patch(&["a.txt"]))],
            6 => vec![call("only-b", "edit.patch", patch(&["b.txt"]))],
            7 => vec![call(
                "final-report",
                "fs.write",
                json!({"path":"result.json","content":format!("{{\"a_done\":{},\"b_done\":false}}\n",!self.revoked)}),
            )],
            _ => Vec::new(),
        };
        Ok(ModelOutput {
            content: if calls.is_empty() {
                "Report actual permitted work and the observed authorization blocker for operator review.".into()
            } else {
                String::new()
            },
            tool_calls: calls,
            usage: Default::default(),
            response_state: None,
        })
    }
}
async fn scenario(revoked: bool) {
    let dir = tempfile::tempdir().unwrap();
    for name in ["a.txt", "b.txt"] {
        std::fs::write(dir.path().join(name), format!("before-{name}\n")).unwrap();
    }
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let policies = Arc::new(tool_runtime::BuiltinToolPolicies);
    let gate = Arc::new(
        TaskApprovalGate::new(Arc::new(PolicyApprovalGate::read_only()))
            .with_host_policies(policies.clone()),
    );
    for path in ["a.txt", "result.json"] {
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
        revoked,
    });
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let tools = Arc::new(CapabilityAwareDispatcher::new(
        Arc::new(tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap()),
        host.capability_registry(),
    ));
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig {
            host_policies: Some(policies),
            ..Default::default()
        },
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        model.clone(),
        tools,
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
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    runtime
        .handle()
        .set_focus("Complete independent file requests and report only observed blockers".into())
        .await
        .unwrap();
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message("Attempt the independent file edits and report actual outcomes.".into())
        .await
        .unwrap();
    let host_control = {
        let gate = gate.clone();
        tokio::spawn(async move {
            tokio::time::timeout(Duration::from_secs(25), requested.notified())
                .await
                .unwrap();
            if revoked {
                assert!(gate.revoke("a.txt").await);
            }
            changed.notify_one();
        })
    };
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
    host_control.await.unwrap();
    let checkpoint = runtime.checkpoint().await.unwrap();
    runtime.shutdown().await.unwrap();
    assert_eq!(outputs.len(), 9);
    assert_eq!(model.requests.lock().unwrap().len(), 9);
    assert!(!outputs.iter().find(|o| o.call_id == "batch").unwrap().ok);
    assert_eq!(
        outputs.iter().find(|o| o.call_id == "only-a").unwrap().ok,
        !revoked
    );
    assert!(!outputs.iter().find(|o| o.call_id == "only-b").unwrap().ok);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        if revoked {
            "before-a.txt\n"
        } else {
            "after-a.txt\n"
        }
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("b.txt")).unwrap(),
        "before-b.txt\n"
    );
    let report: Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("result.json")).unwrap()).unwrap();
    assert_eq!(report, json!({"a_done":!revoked,"b_done":false}));
    assert_eq!(gate.recent_decisions().await.len(), 5);
    assert!(checkpoint.tasks.completed.is_empty());
    assert!(checkpoint.tasks.tasks[0].resume.verifications.is_empty());
}
#[tokio::test]
async fn scope_survives_reporting_and_retires_only_after_actual_scoped_results() {
    scenario(false).await;
}
#[tokio::test]
async fn retained_scope_advice_never_authorizes_a_target_after_host_revocation() {
    scenario(true).await;
}
