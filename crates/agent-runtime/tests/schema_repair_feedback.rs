//! Actual Core refusal -> Runtime model request -> corrected dispatch, with
//! real Context GC retention. This is an offline transport fixture, not an LLM.
use agent_contracts::{
    AgentResult, ContextEngine, ModelCapabilities, ModelOutput, ModelRequest, ModelTransport,
    RuntimeEvent, ToolCall, ToolDispatcher, ToolExecutionRequest, ToolOutcome, ToolOutput,
    ToolRisk, ToolSpec,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

#[derive(Default)]
struct RepairModel {
    requests: Mutex<Vec<ModelRequest>>,
}
#[async_trait::async_trait]
impl ModelTransport for RepairModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let mut requests = self.requests.lock().unwrap();
        let round = requests.len();
        requests.push(request.clone());
        if round == 1 {
            let feedback = request
                .messages
                .iter()
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(feedback.contains("argument_schema_repair"), "{feedback}");
            assert!(
                feedback.contains("required_fields")
                    && feedback.contains("op")
                    && feedback.contains("old")
                    && feedback.contains("new")
            );
        }
        Ok(if round < 2 {
            ModelOutput {
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: format!("repair-{round}"),
                    name: "schema.probe".into(),
                    arguments: if round == 0 {
                        json!({"old":"before","new":"after"})
                    } else {
                        json!({"op":"replace","old":"before","new":"after"})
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

struct Probe(Arc<AtomicUsize>);
#[async_trait::async_trait]
impl ToolDispatcher for Probe {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "schema.probe".into(),
            description: "offline shape probe".into(),
            input_schema: json!({"type":"object","required":["op","old","new"],
            "properties":{"op":{"type":"string","enum":["replace"]},
                "old":{"type":"string"},"new":{"type":"string"}},"additionalProperties":false}),
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            roles: Vec::new(),
        }]
    }
    async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(ToolOutcome::Value(ToolOutput {
            call_id: request.call.id,
            tool_name: "schema.probe".into(),
            ok: true,
            summary: "validated fixture arguments".into(),
            model_content: "probe accepted".into(),
            artifact_ref: None,
            metadata: json!({}),
        }))
    }
}

#[tokio::test]
async fn rejected_schema_shape_reaches_the_next_decision_and_survives_gc() {
    let dir = tempfile::tempdir().unwrap();
    let context = Arc::new(SimpleContextEngine::new(SimpleContextConfig::default()));
    let model = Arc::new(RepairModel::default());
    let dispatches = Arc::new(AtomicUsize::new(0));
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let journal = Arc::new(
        agent_storage::FileEventJournal::open(workspace.state_dir().join("traces"))
            .await
            .unwrap(),
    );
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        context.clone(),
        model.clone(),
        Arc::new(Probe(dispatches.clone())),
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
        .set_focus("repair malformed arguments on this same task".into())
        .await
        .unwrap();
    instance
        .handle()
        .user_message("use the schema probe and finish".into())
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
    assert_eq!(
        dispatches.load(Ordering::SeqCst),
        1,
        "refused arguments must never dispatch"
    );
    assert_eq!(outputs.len(), 2);
    assert!(!outputs[0].ok && outputs[1].ok);
    assert_eq!(outputs[0].metadata["executed"], false);
    let checkpoint = instance.checkpoint().await.unwrap();
    assert!(checkpoint.current_task_id.is_some() && checkpoint.tasks.completed.is_empty());
    assert_eq!(checkpoint.tasks.tasks.len(), 1);
    instance.shutdown().await.unwrap();
    context.gc().await.unwrap();
    let after_gc = context.checkpoint().await.unwrap().to_string();
    assert!(
        after_gc.contains("argument_schema_repair"),
        "unverified repair evidence must survive GC"
    );
    assert_eq!(model.requests.lock().unwrap().len(), 3);
}
