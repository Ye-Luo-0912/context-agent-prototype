//! Real builtin refusal -> same-task model feedback -> explicit corrected read.
//! The scripted transport is an offline boundary fixture, not a quality eval.
use agent_contracts::{
    AgentResult, ContextEngine, ModelCapabilities, ModelOutput, ModelRequest, ModelTransport,
    RuntimeEvent, ToolCall,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct RangeRepairModel {
    requests: Mutex<Vec<ModelRequest>>,
}

#[async_trait::async_trait]
impl ModelTransport for RangeRepairModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let mut requests = self.requests.lock().unwrap();
        let round = requests.len();
        let feedback = request
            .messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if round == 1 {
            assert!(feedback.contains("argument_value_repair"), "{feedback}");
            assert!(feedback.contains("retry_arguments"), "{feedback}");
            assert!(feedback.contains("max_inclusive_lines"), "{feedback}");
            assert!(feedback.contains("read_performed"), "{feedback}");
            assert!(
                !feedback.contains("LINE0001"),
                "invalid window must not read a file"
            );
        }
        if round == 2 {
            assert!(
                feedback.contains("LINE0400"),
                "first bounded window is missing"
            );
            assert!(
                !feedback.contains("LINE0620"),
                "a corrected window must not silently read the whole file"
            );
        }
        if round == 3 {
            assert!(
                feedback.contains("LINE0620"),
                "explicit continuation did not arrive"
            );
        }
        let suggested_arguments = (round == 1).then(|| {
            feedback
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .find_map(|value| {
                    value["argument_value_repair"]["retry_arguments"]
                        .as_object()
                        .cloned()
                })
                .map(serde_json::Value::Object)
                .expect("repair must be usable as explicit call arguments")
        });
        requests.push(request);
        Ok(if round < 3 {
            ModelOutput {
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: format!("range-{round}"),
                    name: "fs.read".into(),
                    arguments: match round {
                        0 => json!({"path":"large.txt","start_line":1,"end_line":900}),
                        1 => suggested_arguments.unwrap(),
                        _ => json!({"path":"large.txt","start_line":401,"end_line":620}),
                    },
                }],
                usage: Default::default(),
                response_state: None,
            }
        } else {
            ModelOutput {
                content: "offline read fixture finished".into(),
                tool_calls: Vec::new(),
                usage: Default::default(),
                response_state: None,
            }
        })
    }
}

#[tokio::test]
async fn builtin_range_refusal_is_actionable_without_reading_or_replaying() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = (1..=620)
        .map(|line| format!("LINE{line:04}\n"))
        .collect::<String>();
    std::fs::write(dir.path().join("large.txt"), &bytes).unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let dispatcher =
        Arc::new(tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap());
    let context = Arc::new(SimpleContextEngine::new(SimpleContextConfig::default()));
    let model = Arc::new(RangeRepairModel::default());
    let journal = Arc::new(
        agent_storage::FileEventJournal::open(workspace.state_dir().join("traces"))
            .await
            .unwrap(),
    );
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        context.clone(),
        model.clone(),
        dispatcher,
        Arc::new(PolicyApprovalGate::read_only()),
        Some(journal),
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
        .set_focus("Read large.txt using bounded windows".into())
        .await
        .unwrap();
    instance
        .handle()
        .user_message("read the file and report".into())
        .await
        .unwrap();
    let mut outputs = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let event = events.recv().await.unwrap();
            match event.event {
                RuntimeEvent::ToolFinished { output, .. } => outputs.push(output),
                RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed { .. } => panic!("fixture turn failed"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(outputs.len(), 3, "only explicit model calls may execute");
    assert!(!outputs[0].ok && outputs[1].ok && outputs[2].ok);
    assert_eq!(outputs[0].metadata["read_performed"], false);
    assert_eq!(outputs[1].file_line_range(), Some((1, 400)));
    assert_eq!(outputs[2].file_line_range(), Some((401, 620)));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("large.txt")).unwrap(),
        bytes
    );
    let checkpoint = instance.checkpoint().await.unwrap();
    assert!(checkpoint.current_task_id.is_some());
    assert_eq!(checkpoint.tasks.tasks.len(), 1);
    assert!(
        checkpoint.tasks.completed.is_empty(),
        "ordinary final is not durable closure"
    );
    instance.shutdown().await.unwrap();
    context.gc().await.unwrap();
    assert!(
        context
            .checkpoint()
            .await
            .unwrap()
            .to_string()
            .contains("argument_value_repair")
    );
    assert_eq!(model.requests.lock().unwrap().len(), 4);
}
