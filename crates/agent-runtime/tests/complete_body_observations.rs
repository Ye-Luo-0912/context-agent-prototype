//! Complete edit bodies require a real successful Core commit; reads remain real.
use agent_contracts::{
    ActualWorkspaceWrite, AgentResult, ContentDigest, Effect, EffectReceipt, ModelCapabilities,
    ModelOutput, ModelRequest, ModelTransport, RuntimeEvent, ToolCall, ToolDispatcher,
    ToolExecutionRequest, ToolOutcome, ToolOutput, ToolSpec,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct NotAppliedEffect(Box<dyn Effect>);
#[async_trait::async_trait]
impl Effect for NotAppliedEffect {
    fn describe(&self) -> String {
        self.0.describe()
    }
    fn actual_workspace_writes(&self) -> Option<Vec<ActualWorkspaceWrite>> {
        self.0.actual_workspace_writes()
    }
    async fn commit(self: Box<Self>) -> EffectReceipt {
        match self.0.rollback("injected pre-application refusal").await {
            Ok(()) => EffectReceipt::NotApplied {
                error: "injected pre-application refusal".into(),
            },
            Err(error) => EffectReceipt::Unknown {
                error: error.to_string(),
            },
        }
    }
    async fn rollback(self: Box<Self>, reason: &str) -> AgentResult<()> {
        self.0.rollback(reason).await
    }
}
struct Tools {
    base: tool_runtime::BuiltinToolDispatcher,
    not_applied: bool,
}
#[async_trait::async_trait]
impl ToolDispatcher for Tools {
    fn specs(&self) -> Vec<ToolSpec> {
        self.base.specs()
    }
    fn execution_facts(&self, output: &ToolOutput) -> agent_contracts::ToolExecutionFacts {
        self.base.execution_facts(output)
    }
    async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        let outcome = self.base.execute(request).await?;
        if let ToolOutcome::PreparedEffect { output, effect } = outcome {
            let facts = output.native_execution_facts().unwrap();
            assert!(
                facts.rendered_file_bodies().is_empty(),
                "prepared text must not be observed yet"
            );
            assert_eq!(
                serde_json::to_value(&facts).unwrap()["rendered_file_bodies"]["phase"],
                "prepared"
            );
            Ok(ToolOutcome::PreparedEffect {
                output,
                effect: if self.not_applied {
                    Box::new(NotAppliedEffect(effect))
                } else {
                    effect
                },
            })
        } else {
            Ok(outcome)
        }
    }
}
struct Model {
    requests: Mutex<Vec<ModelRequest>>,
    before: String,
    after: String,
    not_applied: bool,
    replace: bool,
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
        let calls = match round {
            0 if !request.tools.iter().any(|tool| {
                tool.name
                    == if self.replace {
                        "edit.replace"
                    } else {
                        "edit.patch"
                    }
            }) =>
            {
                panic!("test host must surface the selected tool")
            }
            0 if self.replace => vec![ToolCall {
                id: "apply".into(),
                name: "edit.replace".into(),
                arguments: json!({"path":"a.txt","old":self.before,"new":self.after}),
            }],
            0 => vec![ToolCall {
                id: "apply".into(),
                name: "edit.patch".into(),
                arguments: json!({"files":[{"path":"a.txt",
                "base_revision":ContentDigest::sha256_bytes(self.before.as_bytes()).to_string(),
                "hunks":[{"op":"replace","old":self.before,"new":self.after}]}]}),
            }],
            1 => {
                if !self.not_applied {
                    let snippet = format!(
                        "full_text_utf8={}",
                        serde_json::to_string(&self.after).unwrap()
                    );
                    assert_eq!(
                        request
                            .messages
                            .iter()
                            .map(|m| m.content.matches(&snippet).count())
                            .sum::<usize>(),
                        1
                    );
                    assert!(
                        request
                            .messages
                            .iter()
                            .any(|m| m.role == agent_contracts::ModelRole::User
                                && m.content.contains("file_body_reference="))
                    );
                }
                vec![ToolCall {
                    id: "explicit-read".into(),
                    name: "fs.read".into(),
                    arguments: json!({"path":"a.txt"}),
                }]
            }
            _ => Vec::new(),
        };
        Ok(ModelOutput {
            content: if calls.is_empty() {
                "Report actual observations for operator review.".into()
            } else {
                String::new()
            },
            tool_calls: calls,
            usage: Default::default(),
            response_state: None,
        })
    }
}
async fn scenario(not_applied: bool, replace: bool, no_op: bool) {
    let dir = tempfile::tempdir().unwrap();
    let before = format!("head\n{}\n", "before ".repeat(32));
    let after = if no_op {
        before.clone()
    } else {
        format!("head\n{}\n", "ready ".repeat(32))
    };
    std::fs::write(dir.path().join("a.txt"), before.as_bytes()).unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let model = Arc::new(Model {
        requests: Mutex::new(Vec::new()),
        before: before.clone(),
        after: after.clone(),
        not_applied,
        replace,
    });
    let builtin = tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap();
    if replace {
        builtin.load("edit.replace").unwrap();
    }
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig {
            host_policies: Some(Arc::new(tool_runtime::BuiltinToolPolicies)),
            ..Default::default()
        },
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        model.clone(),
        Arc::new(Tools {
            base: builtin,
            not_applied,
        }),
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
        .set_focus("Update a.txt and report the exact observed file.".into())
        .await
        .unwrap();
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message("Update a.txt and explicitly read its current bytes.".into())
        .await
        .unwrap();
    let mut outputs = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } => outputs.push(output),
                RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed { class, .. } => panic!("scenario failed: {class:?}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let checkpoint = runtime.checkpoint().await.unwrap();
    runtime.shutdown().await.unwrap();
    assert_eq!(outputs.len(), 2);
    assert_eq!(model.requests.lock().unwrap().len(), 3);
    let edit = &outputs[0];
    let read = &outputs[1];
    assert_eq!(edit.ok, !not_applied);
    assert_eq!(
        edit.native_execution_facts()
            .map(|facts| agent_contracts::observed_file_bodies(edit, &facts).len())
            .unwrap_or(0),
        usize::from(!not_applied)
    );
    assert!(read.ok);
    assert_eq!(
        std::fs::read(dir.path().join("a.txt")).unwrap(),
        if not_applied {
            before.into_bytes()
        } else {
            after.into_bytes()
        }
    );
    assert_eq!(
        read.metadata["fs_read_motive"] == "body-visible-current",
        !not_applied
    );
    assert!(checkpoint.tasks.completed.is_empty());
}
#[tokio::test]
async fn committed_complete_body_is_shared_and_acknowledged_without_suppressing_read() {
    scenario(false, false, false).await;
}
#[tokio::test]
async fn rejected_commit_cannot_publish_candidate_body_as_observed() {
    scenario(true, false, false).await;
}

#[tokio::test]
async fn committed_replace_body_uses_the_same_observation_contract() {
    scenario(false, true, false).await;
}
#[tokio::test]
async fn no_op_patch_observes_current_bytes_without_inventing_a_commit() {
    scenario(false, false, true).await;
}
