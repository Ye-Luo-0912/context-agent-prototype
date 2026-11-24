//! Real builtin/Core/Context ACK range coverage, with an offline transport.
//! A new interval must not be attributed to a lost protocol body.
use agent_contracts::{
    AgentResult, ModelCapabilities, ModelOutput, ModelRequest, ModelTransport, RuntimeEvent,
    ToolCall,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct WindowModel {
    requests: Mutex<Vec<ModelRequest>>,
    repeat_within_batch: bool,
}

#[async_trait::async_trait]
impl ModelTransport for WindowModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let mut requests = self.requests.lock().unwrap();
        let round = requests.len();
        requests.push(request);
        let mut tool_calls = match round {
            0 | 1 => vec![ToolCall {
                id: format!("read-{round}"),
                name: "fs.read".into(),
                arguments: if round == 0 {
                    json!({"path":"source.txt","start_line":1,"end_line":10})
                } else {
                    json!({"path":"source.txt","start_line":5,"end_line":20})
                },
            }],
            _ => Vec::new(),
        };
        if round == 1 && self.repeat_within_batch {
            let mut again = tool_calls[0].clone();
            again.id = "same-batch-repeat".into();
            tool_calls.push(again);
        }
        Ok(ModelOutput {
            content: if tool_calls.is_empty() {
                "Actual windows read; ready for review.".into()
            } else {
                String::new()
            },
            tool_calls,
            usage: Default::default(),
            response_state: None,
        })
    }
}

#[tokio::test]
async fn partially_overlapping_new_window_is_not_a_lost_protocol_body() {
    run_range_case(false).await;
}

#[tokio::test]
async fn current_batch_read_does_not_certify_prior_protocol_exposure() {
    run_range_case(true).await;
}

async fn run_range_case(repeat_within_batch: bool) {
    let temp = tempfile::tempdir().unwrap();
    let body = (1..=30)
        .map(|n| format!("LINE{n:04}\n"))
        .collect::<String>();
    std::fs::write(temp.path().join("source.txt"), &body).unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(temp.path()).await.unwrap());
    let model = Arc::new(WindowModel {
        repeat_within_batch,
        ..Default::default()
    });
    let services = RuntimeServices::new(
        CoreAuthorityConfig::default(),
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        model.clone(),
        Arc::new(tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap()),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    )
    .with_artifact_workspace(workspace.clone())
    .with_resource_version_oracle(workspace);
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    runtime
        .handle()
        .set_focus("Inspect source.txt in exact bounded windows".into())
        .await
        .unwrap();
    let task = runtime.checkpoint().await.unwrap().current_task_id;
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message("Inspect source.txt".into())
        .await
        .unwrap();
    let mut reads = Vec::new();
    let mut acks = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } if output.tool_name == "fs.read" => {
                    reads.push(output)
                }
                RuntimeEvent::ContextConsumed { ack } => acks.push(ack),
                RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed { .. } | RuntimeEvent::RecoveryRequired => {
                    panic!("offline range fixture failed")
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let checkpoint = runtime.checkpoint().await.unwrap();
    runtime.shutdown().await.unwrap();
    assert_eq!(checkpoint.current_task_id, task);
    assert!(checkpoint.tasks.completed.is_empty());
    assert_eq!(
        std::fs::read_to_string(temp.path().join("source.txt")).unwrap(),
        body
    );
    assert_eq!(reads.len(), if repeat_within_batch { 3 } else { 2 });
    assert!(reads.iter().all(|output| output.ok));
    assert_eq!(reads[0].file_line_range(), Some((1, 10)));
    assert_eq!(reads[1].file_line_range(), Some((5, 20)));
    let before_second = acks.iter().find(|ack| ack.model_round == 2).unwrap();
    assert!(
        before_second
            .file_body_windows
            .iter()
            .any(|w| w.path == "source.txt" && w.start_line == Some(1) && w.end_line == Some(10))
    );
    assert!(!agent_contracts::visible_body_windows_cover(
        &before_second.file_body_windows,
        "source.txt",
        reads[1].metadata["revision"].as_str(),
        Some(5),
        Some(20)
    ));
    assert!(reads[1].model_content.contains("LINE0011"));
    for output in &reads[1..] {
        assert_ne!(output.metadata["fs_read_motive"], "body-visible-current");
        assert_ne!(
            output.metadata["fs_read_motive"], "protocol-checkpoint-body-missing",
            "new L11–20 was never consumed and cannot be a lost protocol body"
        );
    }
    assert_eq!(model.requests.lock().unwrap().len(), 3);
}
