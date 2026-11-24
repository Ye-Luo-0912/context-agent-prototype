//! Long scripted sequence through real Core, builtin tools and Context.
//! Proves wire/receipt accuracy, not autonomous model quality or billing.
use agent_contracts::{
    AgentResult, ModelCapabilities, ModelOutput, ModelRequest, ModelRole, ModelTransport,
    RuntimeEvent, ToolCall,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn body(version: &str) -> String {
    (1..=120)
        .map(|line| format!("{version} exact evidence at line {line:03}\n"))
        .collect()
}

#[derive(Default)]
struct SequenceModel(Mutex<Vec<ModelRequest>>);

#[async_trait::async_trait]
impl ModelTransport for SequenceModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(24_000),
            max_output_tokens: 1024,
            ..Default::default()
        }
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let mut requests = self.0.lock().unwrap();
        let round = requests.len();
        requests.push(request);
        let call = match round {
            16 => Some((
                "fs.write",
                json!({"path":"source.txt","content":body("VERSION_B")}),
            )),
            33 => Some((
                "fs.read",
                json!({"path":"source.txt","start_line":61,"end_line":100}),
            )),
            0..48 => Some((
                "fs.read",
                json!({"path":"source.txt","start_line":1,"end_line":120}),
            )),
            _ => None,
        };
        Ok(ModelOutput {
            content: if call.is_none() {
                "Sequence finished; ready for operator review.".into()
            } else {
                String::new()
            },
            tool_calls: call
                .into_iter()
                .map(|(name, arguments)| ToolCall {
                    id: format!("long-{round}"),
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
async fn long_sequence_keeps_exact_receipts_and_request_local_bodies_across_mutation_and_eviction()
{
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("source.txt"), body("VERSION_A")).unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let model = Arc::new(SequenceModel::default());
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig {
            max_tool_rounds: 64,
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
        .set_focus(
            "Read and revise exact source evidence; leave durable completion to the operator."
                .into(),
        )
        .await
        .unwrap();
    let task = runtime.checkpoint().await.unwrap().current_task_id;
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message("Inspect source.txt through the scripted long sequence".into())
        .await
        .unwrap();
    let mut outputs = HashMap::new();
    let mut acks = Vec::new();
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } => {
                    assert!(output.ok, "{}: {}", output.tool_name, output.summary);
                    outputs.insert(output.call_id.clone(), output);
                }
                RuntimeEvent::ContextConsumed { ack } => acks.push(ack),
                RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed { class, .. } => panic!("long fixture failed: {class:?}"),
                RuntimeEvent::RecoveryRequired => panic!("unexpected recovery fence"),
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
        std::fs::read_to_string(dir.path().join("source.txt")).unwrap(),
        body("VERSION_B")
    );
    assert_eq!(outputs.len(), 48);
    assert_ne!(
        outputs["long-0"].file_revision(),
        outputs["long-17"].file_revision()
    );
    assert!(outputs["long-17"].model_content.contains("VERSION_B"));
    assert_eq!(outputs["long-33"].file_line_range(), Some((61, 100)));
    let requests = model.0.lock().unwrap();
    assert_eq!(requests.len(), 49);
    let mut references = 0usize;
    let mut raw_read_bytes = 0usize;
    let mut sent_read_bytes = 0usize;
    let mut advice_rounds = HashSet::new();
    let mut evicted = false;
    for (round, request) in requests.iter().enumerate() {
        let mut calls = HashSet::new();
        let mut results = HashMap::new();
        for message in &request.messages {
            for call in &message.tool_calls {
                assert!(calls.insert(call.id.as_str()));
            }
            if let Ok(value) = serde_json::from_str::<Value>(&message.content)
                && value.get("recent_work_observations").is_some()
            {
                assert_eq!(message.role, ModelRole::User);
                assert!(message.content.chars().count() <= 1024);
                assert_eq!(value["recent_work_observations"]["advisory_only"], true);
                advice_rounds.insert(round);
            }
            if message.role != ModelRole::Tool {
                continue;
            }
            let id = message.tool_call_id.as_deref().unwrap();
            assert!(calls.contains(id), "orphan result {id} at round {round}");
            let raw = &outputs[id];
            if raw.tool_name == "fs.read" {
                raw_read_bytes += raw.model_content.len();
                sent_read_bytes += message.content.len();
                if message.content != raw.model_content {
                    let reference: Value = serde_json::from_str(&message.content).unwrap();
                    let reference = &reference["fs_read_body_reference"];
                    let source = reference["body_source_call_id"].as_str().unwrap();
                    assert_eq!(
                        results.get(source).copied(),
                        Some(raw.model_content.as_str()),
                        "dangling or indirect ref at round {round}"
                    );
                    assert_eq!(reference["revision"].as_str(), raw.file_revision());
                    let (start, end) = raw.file_line_range().unwrap();
                    assert_eq!(reference["start_line"], start);
                    assert_eq!(reference["end_line"], end);
                    references += 1;
                }
            }
            assert!(results.insert(id, message.content.as_str()).is_none());
        }
        assert_eq!(calls.len(), results.len());
        if round > 6 && !results.contains_key("long-0") {
            evicted = true;
        }
    }
    assert!(evicted, "fixture must exercise request tail eviction");
    assert!(
        references > 100,
        "projection did not reach production wire: {references}"
    );
    assert!(sent_read_bytes * 2 < raw_read_bytes);
    assert!(advice_rounds.contains(&4));
    assert!(
        !advice_rounds.contains(&17),
        "write did not retire ordinary repeat advice"
    );
    assert!(
        !advice_rounds.contains(&18),
        "fresh revision inherited old repeat advice"
    );
    assert!(
        !advice_rounds.contains(&34),
        "fresh range inherited old repeat advice"
    );
    assert!(acks.iter().any(|ack| {
        ack.file_body_windows.iter().any(|w| {
            w.path == "source.txt" && w.revision.as_deref() == outputs["long-17"].file_revision()
        })
    }));
    println!(
        "long_sequence_metrics {}",
        json!({"model_requests":requests.len(),"executed_tools":outputs.len(),"wire_body_references":references,"same_tail_unshared_read_bytes":raw_read_bytes,"sent_read_bytes":sent_read_bytes,"advisory_rounds":advice_rounds.len()})
    );
}
