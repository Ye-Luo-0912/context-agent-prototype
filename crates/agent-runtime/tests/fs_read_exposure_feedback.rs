//! Real builtin reads -> Core -> exact Context ACK -> low-authority feedback.
//! The scripted model is an offline transport fixture, not a quality eval.
use agent_contracts::{
    AgentResult, ContextEngine, ModelCapabilities, ModelOutput, ModelRequest, ModelRole,
    ModelTransport, RuntimeEvent, ToolCall,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct ExposureModel {
    requests: Mutex<Vec<ModelRequest>>,
}

#[async_trait::async_trait]
impl ModelTransport for ExposureModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let mut requests = self.requests.lock().unwrap();
        let round = requests.len();
        if round == 2 {
            let feedback =
                request_feedback(&request).expect("repeat guidance must reach the decision");
            assert_eq!(
                feedback["fs_read_exposure_feedback"]["reads"][0]["repeated_visible_reads"],
                1
            );
            assert!(
                feedback["fs_read_exposure_feedback"]["guidance"]
                    .as_str()
                    .unwrap()
                    .contains("missing ranges")
            );
        }
        requests.push(request);
        Ok(if round < 3 {
            ModelOutput {
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: format!("exposure-{round}"),
                    name: "fs.read".into(),
                    arguments: if round < 2 {
                        json!({"path":"source.txt","start_line":1,"end_line":10})
                    } else {
                        json!({"path":"source.txt","start_line":11,"end_line":20})
                    },
                }],
                usage: Default::default(),
                response_state: None,
            }
        } else {
            ModelOutput {
                content: "offline fixture finished".into(),
                tool_calls: Vec::new(),
                usage: Default::default(),
                response_state: None,
            }
        })
    }
}

#[derive(Default)]
struct MutationModel(Mutex<usize>);

#[async_trait::async_trait]
impl ModelTransport for MutationModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let mut round = self.0.lock().unwrap();
        if *round == 2 {
            assert!(request_feedback(&request).is_some());
        }
        if *round >= 3 {
            assert!(
                request_feedback(&request).is_none(),
                "old version repeat advice survived an actual write"
            );
        }
        let call = match *round {
            0 | 1 | 3 => Some(("fs.read", json!({"path":"source.txt"}))),
            2 => Some((
                "fs.write",
                json!({"path":"source.txt","content":"NEW_VERSION\n"}),
            )),
            _ => None,
        };
        let output = ModelOutput {
            content: if call.is_none() {
                "offline fixture finished".into()
            } else {
                String::new()
            },
            tool_calls: call
                .into_iter()
                .map(|(name, arguments)| ToolCall {
                    id: format!("mutation-{}", *round),
                    name: name.into(),
                    arguments,
                })
                .collect(),
            usage: Default::default(),
            response_state: None,
        };
        *round += 1;
        Ok(output)
    }
}

#[tokio::test]
async fn actual_core_write_retires_old_version_repeat_advice_without_blocking_a_fresh_read() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("source.txt"), "OLD_VERSION\n").unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let model = Arc::new(MutationModel::default());
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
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
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .set_focus("inspect and update source.txt in this isolated fixture".into())
        .await
        .unwrap();
    runtime
        .handle()
        .user_message("read source.txt, write its new version, then recheck".into())
        .await
        .unwrap();
    let mut outputs = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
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
    assert_eq!(outputs.len(), 4);
    assert!(outputs.iter().all(|out| out.ok));
    assert_eq!(outputs[2].tool_name, "fs.write");
    assert!(outputs[3].model_content.contains("NEW_VERSION"));
    assert_ne!(
        outputs[0].metadata["revision"],
        outputs[3].metadata["revision"]
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("source.txt")).unwrap(),
        "NEW_VERSION\n"
    );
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
    assert_eq!(*model.0.lock().unwrap(), 5);
}

fn request_feedback(request: &ModelRequest) -> Option<serde_json::Value> {
    assert!(
        request
            .messages
            .iter()
            .filter(|m| m.role == ModelRole::System)
            .all(|message| !message.content.contains("fs_read_exposure_feedback"))
    );
    request.messages.iter().find_map(|message| {
        let value = serde_json::from_str::<serde_json::Value>(&message.content).ok()?;
        value.get("fs_read_exposure_feedback")?;
        assert_eq!(message.role, ModelRole::User);
        assert!(message.content.chars().count() <= 1_024);
        Some(value)
    })
}

#[tokio::test]
async fn same_version_acknowledged_read_gets_feedback_without_rewriting_tool_body() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = (1..=30)
        .map(|n| format!("LINE{n:04}\n"))
        .collect::<String>();
    std::fs::write(dir.path().join("source.txt"), &bytes).unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let dispatcher =
        Arc::new(tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap());
    let context = Arc::new(SimpleContextEngine::new(SimpleContextConfig::default()));
    let model = Arc::new(ExposureModel::default());
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        context.clone(),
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
        .set_focus("Read source.txt using bounded windows".into())
        .await
        .unwrap();
    instance
        .handle()
        .user_message("inspect source.txt".into())
        .await
        .unwrap();
    let mut outputs = Vec::new();
    let mut acknowledgements = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } => outputs.push(output),
                RuntimeEvent::ContextConsumed { ack } => acknowledgements.push(ack),
                RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed { .. } => panic!("fixture turn failed"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(outputs.len(), 3, "reads must remain explicit model calls");
    assert!(outputs.iter().all(|output| output.ok));
    assert_eq!(outputs[0].file_line_range(), Some((1, 10)));
    assert_eq!(outputs[1].file_line_range(), Some((1, 10)));
    assert_eq!(outputs[2].file_line_range(), Some((11, 20)));
    assert_eq!(outputs[0].model_content, outputs[1].model_content);
    assert_eq!(
        outputs[0].metadata["revision"],
        outputs[1].metadata["revision"]
    );
    assert_eq!(
        outputs[1].metadata["fs_read_motive"],
        "body-visible-current"
    );
    assert_ne!(
        outputs[2].metadata["fs_read_motive"],
        "body-visible-current"
    );
    assert!(outputs.iter().all(|output| {
        output.model_content.chars().count() <= agent_contracts::MAX_TOOL_MODEL_CONTENT_CHARS
            && !output.model_content.contains("fs_read_exposure_feedback")
    }));
    assert!(
        acknowledgements
            .iter()
            .any(|ack| ack.file_body_windows.iter().any(|window| {
                window.path == "source.txt"
                    && window.start_line == Some(1)
                    && window.end_line == Some(10)
                    && window.complete
            }))
    );
    let checkpoint = instance.checkpoint().await.unwrap();
    assert!(checkpoint.current_task_id.is_some());
    assert!(checkpoint.tasks.completed.is_empty());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("source.txt")).unwrap(),
        bytes
    );
    instance.shutdown().await.unwrap();
    context.gc().await.unwrap();
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert!(
        request_feedback(&requests[1]).is_none(),
        "a first read is not a duplicate"
    );
    let feedback =
        request_feedback(&requests[2]).expect("ACK-visible repeated read feedback is missing");
    let row = &feedback["fs_read_exposure_feedback"]["reads"][0];
    assert_eq!(row["path"], "source.txt");
    assert_eq!(row["start_line"], 1);
    assert_eq!(row["end_line"], 10);
    assert_eq!(row["previous_request_body_visible"], true);
    assert_eq!(
        feedback["fs_read_exposure_feedback"]["current_request_body_guaranteed"],
        false
    );
    assert_eq!(
        feedback["fs_read_exposure_feedback"]["read_still_allowed"],
        true
    );
    if let Some(feedback) = request_feedback(&requests[3]) {
        assert!(
            feedback["fs_read_exposure_feedback"]["reads"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["start_line"] != 11)
        );
    }
    assert!(
        requests[3]
            .messages
            .iter()
            .any(|m| m.content.contains("LINE0020"))
    );
}
