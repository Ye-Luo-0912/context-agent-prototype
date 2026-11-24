//! Real Core policy refusal -> bounded advisory -> a fresh host grant.
//! The model never controls approval, and no refusal becomes a negative lease.
use agent_contracts::{
    AgentResult, ApprovalRefusalKind, ContentDigest, GrantConstraint, GrantTarget,
    ModelCapabilities, ModelOutput, ModelRequest, ModelRole, ModelTransport, RuntimeEvent,
    StandingGrant, ToolCall, ToolRisk,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate, TaskApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

struct Model {
    requests: Mutex<Vec<ModelRequest>>,
    grant_requested: Arc<Notify>,
    grant_installed: Arc<Notify>,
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
            let advice = request
                .messages
                .iter()
                .find_map(|m| {
                    serde_json::from_str::<Value>(&m.content)
                        .ok()
                        .filter(|v| {
                            v["recent_work_observations"]["kind"] == "repeated_policy_refusal"
                        })
                        .map(|v| (m, v))
                })
                .expect("cross-tool refusal feedback must reach the decision");
            assert_eq!(advice.0.role, ModelRole::User);
            assert!(advice.0.content.chars().count() <= 1024);
            assert_eq!(advice.1["recent_work_observations"]["historical"], true);
            assert_eq!(
                advice.1["recent_work_observations"]["write_target"],
                "protected.txt"
            );
            self.grant_requested.notify_one();
            self.grant_installed.notified().await;
        }
        if round >= 3 {
            assert!(
                !request
                    .messages
                    .iter()
                    .any(|m| m.role != ModelRole::Tool
                        && m.content.contains("repeated_policy_refusal")),
                "accepted work must retire the optional pressure"
            );
        }
        let action = match round {
            0 | 2 => Some((
                "fs.write",
                json!({"path":"protected.txt","content":"after\n"}),
            )),
            1 => Some((
                "edit.patch",
                json!({"files":[{"path":"protected.txt","base_revision":ContentDigest::sha256_bytes(b"before\n").to_string(),"hunks":[{"op":"replace","old":"before\n","new":"after\n"}]}]}),
            )),
            3 => Some(("fs.read", json!({"path":"protected.txt"}))),
            _ => None,
        };
        Ok(ModelOutput {
            content: if action.is_none() {
                "Ready for operator review".into()
            } else {
                String::new()
            },
            tool_calls: action
                .into_iter()
                .map(|(name, arguments)| ToolCall {
                    id: format!("grant-{round}"),
                    name: name.into(),
                    arguments,
                })
                .collect(),
            usage: Default::default(),
            response_state: None,
        })
    }
}

#[tokio::test]
async fn cross_tool_refusal_advice_preserves_authority_and_a_new_grant_still_allows_execution() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("protected.txt"), "before\n").unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let policies = Arc::new(tool_runtime::BuiltinToolPolicies);
    let gate = Arc::new(
        TaskApprovalGate::new(Arc::new(PolicyApprovalGate::read_only()))
            .with_host_policies(policies.clone()),
    );
    let requested = Arc::new(Notify::new());
    let installed = Arc::new(Notify::new());
    let model = Arc::new(Model {
        requests: Mutex::new(Vec::new()),
        grant_requested: requested.clone(),
        grant_installed: installed.clone(),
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
        .set_focus("Change the protected file only within current host grants".into())
        .await
        .unwrap();
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message("Exercise the host-controlled permission transition".into())
        .await
        .unwrap();
    let path = dir.path().join("protected.txt");
    let host_control = tokio::spawn(async move {
        tokio::time::timeout(Duration::from_secs(15), requested.notified())
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "before\n",
            "neither refused tool may write"
        );
        gate.grant(StandingGrant {
            id: "new-host-grant".into(),
            risk: ToolRisk::WorkspaceWrite,
            target: GrantTarget {
                workspace_path_prefix: Some("protected.txt".into()),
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
        installed.notify_one();
    });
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
    host_control.await.unwrap();
    let checkpoint = runtime.checkpoint().await.unwrap();
    runtime.shutdown().await.unwrap();
    assert_eq!(outputs.len(), 4);
    for output in &outputs[..2] {
        assert!(!output.ok);
        assert_eq!(output.metadata["executed"], false);
        let facts = output
            .native_execution_facts()
            .expect("Core observation must survive the builtin channel");
        assert_eq!(
            facts.approval_refusal().unwrap().kind,
            ApprovalRefusalKind::PolicyDenied
        );
        assert_eq!(
            facts.approval_refusal().unwrap().write_target.as_deref(),
            Some("protected.txt")
        );
        assert!(facts.resource_touches().is_empty());
        assert!(
            output
                .model_content
                .contains("Changing tools does not grant permission")
        );
    }
    assert!(outputs[2].ok && outputs[3].ok);
    assert!(outputs[3].model_content.contains("after"));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("protected.txt")).unwrap(),
        "after\n"
    );
    assert!(checkpoint.tasks.completed.is_empty());
    assert_eq!(model.requests.lock().unwrap().len(), 5);
}
