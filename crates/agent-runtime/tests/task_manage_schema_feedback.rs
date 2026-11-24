//! Real builtin/Core/Actor progress proposals: argument mistakes are not file
//! revision conflicts, and progress text never becomes completion evidence.
use agent_contracts::{
    AgentResult, ModelCapabilities, ModelOutput, ModelRequest, ModelTransport, RuntimeEvent,
    ToolCall, ToolFailureClass,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct ProgressModel {
    requests: Mutex<Vec<ModelRequest>>,
}

#[derive(Default)]
struct MisroutedProgressModel {
    requests: Mutex<Vec<ModelRequest>>,
    stale_correction: bool,
    source_tool: &'static str,
}

#[async_trait::async_trait]
impl ModelTransport for MisroutedProgressModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let mut requests = self.requests.lock().unwrap();
        let round = requests.len();
        let text = request
            .messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let call = if round == 0 {
            Some((
                self.source_tool,
                json!({"base_anchor_revision":0,"plan_progress":["correct role before updating"],"next_action":"verify current work"}),
            ))
        } else if round == 1 {
            assert!(text.contains("tool_role_repair"));
            assert!(text.contains("task.manage"));
            Some((
                "task.manage",
                json!({"base_anchor_revision":if self.stale_correction {99} else {0},"plan_progress":["correct role before updating"],"next_action":"verify current work"}),
            ))
        } else {
            None
        };
        requests.push(request);
        Ok(ModelOutput {
            content: if call.is_none() {
                "progress recorded, task still requires verification".into()
            } else {
                String::new()
            },
            tool_calls: call
                .into_iter()
                .map(|(name, arguments)| ToolCall {
                    id: format!("role-{round}"),
                    name: name.into(),
                    arguments,
                })
                .collect(),
            usage: Default::default(),
            response_state: None,
        })
    }
}

async fn run_role_correction_fixture(source_tool: &'static str, stale_correction: bool) {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let model = Arc::new(MisroutedProgressModel {
        stale_correction,
        source_tool,
        ..Default::default()
    });
    let mut lifecycle = tool_runtime::ToolLifecycleConfig::default();
    lifecycle.always_loaded.extend([
        "task.manage".into(),
        "context.manage".into(),
        source_tool.into(),
    ]);
    let dispatcher = Arc::new(
        tool_runtime::BuiltinToolDispatcher::with_config((*workspace).clone(), lifecycle).unwrap(),
    );
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        model.clone(),
        dispatcher,
        Arc::new(PolicyApprovalGate::read_only()),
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
    .with_artifact_workspace(workspace);
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let instance = RuntimeInstance::spawn(host, services);
    instance.start().await.unwrap();
    let mut events = instance.handle().subscribe();
    instance
        .handle()
        .set_focus("original trusted task".into())
        .await
        .unwrap();
    instance
        .handle()
        .user_message("record progress using the correct tool".into())
        .await
        .unwrap();
    let outputs = tokio::time::timeout(Duration::from_secs(15), async {
        let mut outputs = Vec::new();
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } => outputs.push(output),
                RuntimeEvent::TurnCompleted => break outputs,
                RuntimeEvent::TurnFailed { .. } => panic!("fixture failed"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(outputs.len(), 2);
    assert_eq!(outputs[0].metadata["executed"], false);
    assert_eq!(outputs[0].metadata["tool_role_repair"], "task.manage");
    assert_eq!(outputs[1].ok, !stale_correction);
    let checkpoint = instance.checkpoint().await.unwrap();
    assert_eq!(
        checkpoint.tasks.tasks[0].anchor.revision,
        if stale_correction { 0 } else { 1 }
    );
    assert_eq!(checkpoint.tasks.tasks[0].anchor.verification_revision, 0);
    assert!(
        checkpoint.tasks.tasks[0].resume.argument_repairs.is_empty(),
        "a role mistake must not leave an unrelated missing-field repair: {:?}",
        checkpoint.tasks.tasks[0].resume.argument_repairs
    );
    assert_eq!(
        checkpoint.tasks.tasks[0]
            .resume
            .progress_role_diagnostic
            .is_some(),
        stale_correction,
        "only an accepted matching CAS retires its routing diagnostic: metadata={} failures={:?}",
        outputs[0].metadata,
        checkpoint.tasks.tasks[0].resume.failed_commands
    );
    assert!(checkpoint.tasks.completed.is_empty());
    instance.shutdown().await.unwrap();
}

#[tokio::test]
async fn task_progress_misrouted_to_context_gets_a_concrete_role_correction_then_cas_applies() {
    run_role_correction_fixture("context.manage", false).await;
}

#[tokio::test]
async fn stale_corrected_progress_cas_keeps_the_original_role_diagnostic() {
    run_role_correction_fixture("context.manage", true).await;
}

#[tokio::test]
async fn progress_misrouted_to_write_gets_role_repair_without_file_or_approval_effects() {
    run_role_correction_fixture("fs.write", false).await;
}

#[tokio::test]
async fn progress_misrouted_to_patch_keeps_advice_until_the_matching_cas_is_accepted() {
    run_role_correction_fixture("edit.patch", true).await;
}

#[async_trait::async_trait]
impl ModelTransport for ProgressModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let mut requests = self.requests.lock().unwrap();
        let round = requests.len();
        requests.push(request);
        let arguments = match round {
            // This reproduces the actual TB69 request: its required CAS field
            // is present, but a file-tool spelling was added as an extra key.
            0 => Some(json!({"base_anchor_revision":0,"base_revision":0,
                "plan_progress":["malformed proposal must not land"]})),
            1 => Some(json!({"base_anchor_revision":0,
                "plan_progress":["one accepted progress proposal"],
                "next_action":"run the appropriate self-check"})),
            2 => Some(json!({"base_anchor_revision":0,
                "plan_progress":["stale proposal must not replace progress"]})),
            3 => Some(json!({"base_anchor_revision":1,
                "original_goal":"untrusted replacement",
                "constraints":["untrusted replacement"],
                "plan_progress":["authority proposal must not land"]})),
            _ => None,
        };
        Ok(ModelOutput {
            content: if arguments.is_none() {
                "recorded progress; business verification remains unproven".into()
            } else {
                String::new()
            },
            tool_calls: arguments
                .map(|arguments| ToolCall {
                    id: format!("progress-{round}"),
                    name: "task.manage".into(),
                    arguments,
                })
                .into_iter()
                .collect(),
            usage: Default::default(),
            response_state: None,
        })
    }
}

#[tokio::test]
async fn malformed_progress_shape_is_rejected_before_dispatch_and_corrected_cas_lands_once() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let model = Arc::new(ProgressModel::default());
    let mut lifecycle = tool_runtime::ToolLifecycleConfig::default();
    lifecycle.always_loaded.push("task.manage".into());
    let dispatcher = Arc::new(
        tool_runtime::BuiltinToolDispatcher::with_config((*workspace).clone(), lifecycle).unwrap(),
    );
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        model.clone(),
        dispatcher,
        Arc::new(PolicyApprovalGate::read_only()),
        Some(Arc::new(
            agent_storage::FileEventJournal::open(workspace.state_dir().join("traces"))
                .await
                .unwrap(),
        )),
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
    .with_artifact_workspace(workspace);
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let instance = RuntimeInstance::spawn(host, services);
    instance.start().await.unwrap();
    let mut events = instance.handle().subscribe();
    instance
        .handle()
        .set_focus("original trusted goal".into())
        .await
        .unwrap();
    instance
        .handle()
        .user_message("record bounded progress then report".into())
        .await
        .unwrap();
    let mut outputs = Vec::new();
    let mut accepted_progress_events = 0;
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } => outputs.push(output),
                RuntimeEvent::TaskProgressUpdated { accepted: true, .. } => {
                    accepted_progress_events += 1;
                }
                RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed { .. } => panic!("fixture turn failed"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let checkpoint = instance.checkpoint().await.unwrap();
    instance.shutdown().await.unwrap();

    assert_eq!(outputs.len(), 4);
    assert_eq!(
        outputs[0].failure_class(),
        Some(ToolFailureClass::SchemaMismatch),
        "a malformed extra base_revision is an argument error, not a file version conflict"
    );
    assert_eq!(outputs[0].metadata["executed"], false);
    assert!(outputs[0].model_content.contains("argument_schema_repair"));
    assert!(outputs[1].ok);
    assert_eq!(outputs[1].metadata["anchor_revision"], 1);
    assert!(!outputs[2].ok);
    assert_eq!(outputs[2].metadata["refused"], "anchor_cas");
    assert!(outputs[2].summary.contains("expected 1, got 0"));
    assert_eq!(
        outputs[3].failure_class(),
        Some(ToolFailureClass::SchemaMismatch)
    );
    assert_eq!(outputs[3].metadata["executed"], false);
    assert_eq!(accepted_progress_events, 1);

    let task = &checkpoint.tasks.tasks[0];
    assert_eq!(task.anchor.original_goal, "original trusted goal");
    assert!(task.anchor.constraints.is_empty());
    assert_eq!(task.anchor.revision, 1);
    assert_eq!(task.anchor.verification_revision, 0);
    assert_eq!(
        task.anchor.plan_progress,
        ["one accepted progress proposal"]
    );
    assert_eq!(
        task.anchor.completion_policy,
        agent_runtime::task::TaskCompletionPolicy::OperatorClosureOnly
    );
    assert!(task.resume.verifications.is_empty());
    assert!(checkpoint.current_task_id.is_some() && checkpoint.tasks.completed.is_empty());

    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 5);
    let corrected_round = requests[1]
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        corrected_round.contains("argument_schema_repair")
            && corrected_round.contains("base_anchor_revision")
    );
    assert!(!corrected_round.contains("class=stale_revision"));
}
