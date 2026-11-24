//! Scripted decisions, real Core approval/effect settlement and JSON nodes.
use agent_compose::{ComposeConfig, HostToolPolicyRegistry, compose_with_prompt_layout};
use agent_contracts::*;
use agent_core::PolicyApprovalGate;
use agent_workspace::{Workspace, WorkspaceOutputBroker};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

struct Model {
    round: AtomicUsize,
    revision: String,
}

struct DuplicateModel {
    round: AtomicUsize,
    revision: String,
}
#[async_trait::async_trait]
impl ModelTransport for DuplicateModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            tool_calls: true,
            context_window: Some(32000),
            max_output_tokens: 1024,
            ..Default::default()
        }
    }
    async fn complete(&self, _: ModelRequest) -> AgentResult<ModelOutput> {
        let step = self.round.fetch_add(1, Ordering::SeqCst);
        let call = match step {
            0 | 1 => Some(ToolCall {
                id: format!("bad-{step}"),
                name: "edit.replace".into(),
                arguments: json!({"path":"data.json","old":"definitely-missing","new":"unused"}),
            }),
            2 => Some(ToolCall {
                id: "fix-json".into(),
                name: "edit.json".into(),
                arguments: json!({"path":"data.json","base_revision":self.revision,"hunks":[{"pointer":"/refs","new":"[\"valid-id\"]"}]}),
            }),
            _ => None,
        };
        Ok(ModelOutput {
            content: if call.is_none() {
                "done; normal operator policy remains".into()
            } else {
                String::new()
            },
            tool_calls: call.into_iter().collect(),
            usage: Default::default(),
            response_state: None,
        })
    }
}
#[async_trait::async_trait]
impl ModelTransport for Model {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            tool_calls: true,
            context_window: Some(32000),
            max_output_tokens: 1024,
            ..Default::default()
        }
    }
    async fn complete(&self, _: ModelRequest) -> AgentResult<ModelOutput> {
        let first = self.round.fetch_add(1, Ordering::SeqCst) == 0;
        Ok(ModelOutput {
            content: if first {
                String::new()
            } else {
                "plain final; Task remains operator-owned".into()
            },
            tool_calls: if first {
                vec![ToolCall {
                    id: "json-node-edit".into(),
                    name: "edit.json".into(),
                    arguments: json!({"path":"data.json","base_revision":self.revision,"hunks":[{"pointer":"/refs","new":"[\"valid-id\"]"}]}),
                }]
            } else {
                vec![]
            },
            usage: Default::default(),
            response_state: None,
        })
    }
}

#[tokio::test]
async fn json_edit_uses_real_core_approval_and_commits_only_after_allow() {
    for allow in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("data.json");
        let original = b"{\"refs\":[\"missing-id\"],\"unchanged\":42}\n";
        std::fs::write(&path, original).unwrap();
        let workspace = Workspace::open(directory.path()).await.unwrap();
        let tools = Arc::new(tool_runtime::BuiltinToolDispatcher::new(workspace.clone()).unwrap());
        tools.load("edit.json").unwrap();
        let mut config = ComposeConfig::product_baseline(
            workspace.clone(),
            Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
            Arc::new(Model {
                round: AtomicUsize::new(0),
                revision: ContentDigest::sha256_bytes(original).to_string(),
            }),
            Arc::new(if allow {
                PolicyApprovalGate::permissive()
            } else {
                PolicyApprovalGate::read_only()
            }),
            tools,
        );
        config.capability_aware = false;
        config.host_death_watchdog = false;
        config.max_tool_rounds = Some(4);
        config.host_policies = Some(Arc::new(
            HostToolPolicyRegistry::with_builtins_and_verification(
                &tool_runtime::VerificationRecipes::default(),
            )
            .unwrap(),
        ));
        config.output_broker = Some(Arc::new(WorkspaceOutputBroker::new(Arc::new(
            workspace.clone(),
        ))));
        config.artifact_store = Some(Arc::new(workspace));
        let runtime = compose_with_prompt_layout(config, PromptLayout::ProtocolBeforeContext)
            .await
            .unwrap();
        runtime.instance.start().await.unwrap();
        let mut events = runtime.subscribe();
        runtime
            .handle()
            .user_message("Change the one JSON node through normal approval".into())
            .await
            .unwrap();
        let observed = tokio::time::timeout(Duration::from_secs(15), async {
            let mut output = None;
            loop {
                let event = events.recv().await.unwrap().event;
                if let RuntimeEvent::ToolFinished { output: row, .. } = &event
                    && row.call_id == "json-node-edit"
                {
                    output = Some(row.clone());
                }
                if matches!(
                    event,
                    RuntimeEvent::TurnCompleted | RuntimeEvent::TurnFailed { .. }
                ) {
                    return output.unwrap();
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(observed.ok, allow, "{}", observed.model_content);
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["unchanged"], 42);
        assert_eq!(
            value["refs"],
            if allow {
                json!(["valid-id"])
            } else {
                json!(["missing-id"])
            }
        );
        if allow {
            assert_eq!(
                observed.metadata["revision"],
                ContentDigest::sha256_bytes(&std::fs::read(&path).unwrap()).to_string()
            );
        } else {
            assert_eq!(std::fs::read(&path).unwrap(), original);
        }
        runtime.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_runtime_suppressed_duplicate_does_not_leave_completion_debt_after_json_repair() {
    let directory = tempfile::tempdir().unwrap();
    let original = b"{\"refs\":[\"missing-id\"]}\n";
    std::fs::write(directory.path().join("data.json"), original).unwrap();
    let workspace = Workspace::open(directory.path()).await.unwrap();
    let tools = Arc::new(tool_runtime::BuiltinToolDispatcher::new(workspace.clone()).unwrap());
    tools.load("edit.replace").unwrap();
    tools.load("edit.json").unwrap();
    let mut config = ComposeConfig::product_baseline(
        workspace.clone(),
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        Arc::new(DuplicateModel {
            round: AtomicUsize::new(0),
            revision: ContentDigest::sha256_bytes(original).to_string(),
        }),
        Arc::new(PolicyApprovalGate::permissive()),
        tools,
    );
    config.capability_aware = false;
    config.host_death_watchdog = false;
    config.max_tool_rounds = Some(6);
    config.host_policies = Some(Arc::new(
        HostToolPolicyRegistry::with_builtins_and_verification(
            &tool_runtime::VerificationRecipes::default(),
        )
        .unwrap(),
    ));
    config.output_broker = Some(Arc::new(WorkspaceOutputBroker::new(Arc::new(
        workspace.clone(),
    ))));
    config.artifact_store = Some(Arc::new(workspace));
    let runtime = compose_with_prompt_layout(config, PromptLayout::ProtocolBeforeContext)
        .await
        .unwrap();
    runtime.instance.start().await.unwrap();
    let mut events = runtime.subscribe();
    runtime
        .handle()
        .user_message("Repair a JSON node after an exact-anchor refusal".into())
        .await
        .unwrap();
    let (duplicate, dispatched) = tokio::time::timeout(Duration::from_secs(15), async {
        let mut duplicate = None;
        let mut dispatched = false;
        loop {
            let event = events.recv().await.unwrap().event;
            if let RuntimeEvent::ToolStarted { call, .. } = &event
                && call.id == "bad-1"
            {
                dispatched = true;
            }
            if let RuntimeEvent::ToolFinished { output, .. } = &event
                && output.call_id == "bad-1"
            {
                duplicate = Some(output.clone());
            }
            if matches!(
                event,
                RuntimeEvent::TurnCompleted | RuntimeEvent::TurnFailed { .. }
            ) {
                return (duplicate.unwrap(), dispatched);
            }
        }
    })
    .await
    .unwrap();
    assert!(!dispatched);
    assert_eq!(
        duplicate.failure_class(),
        Some(ToolFailureClass::DuplicateNoProgress)
    );
    assert_eq!(
        duplicate
            .native_execution_facts()
            .unwrap()
            .may_mutate_workspace(),
        Some(false)
    );
    let checkpoint = runtime.instance.checkpoint().await.unwrap();
    assert!(
        checkpoint.tasks.tasks[0].resume.failed_commands.is_empty(),
        "{:?}",
        checkpoint.tasks.tasks[0].resume.failed_commands
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(
            &std::fs::read(directory.path().join("data.json")).unwrap()
        )
        .unwrap()["refs"],
        json!(["valid-id"])
    );
    runtime.shutdown().await.unwrap();
}
