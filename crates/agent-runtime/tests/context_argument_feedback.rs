//! Real Core/Actor/engine refusal followed only by explicit model discovery.
use agent_contracts::{
    AgentResult, ContextEngine, ContextIngress, ContextKind, ModelCapabilities, ModelOutput,
    ModelRequest, ModelTransport, RuntimeEvent, ToolCall,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::sync::{Arc, Mutex};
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
        let body = request
            .messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let arguments = match round {
            0 => Some(json!({"op":"inspect","scope":"Pinned","query":"TB75_REPAIR_NOTE"})),
            1 => Some(
                body.lines()
                    .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                    .find_map(|value| {
                        value["argument_value_repair"]["next_arguments"]
                            .as_object()
                            .cloned()
                    })
                    .map(serde_json::Value::Object)
                    .expect("typed no-query refusal must reach the next model call"),
            ),
            2 => {
                let reference = body
                    .lines()
                    .map(str::trim)
                    .find(|line| {
                        line.starts_with("context://run/") && line.contains("TB75_REPAIR_NOTE")
                    })
                    .and_then(|line| line.split_whitespace().next())
                    .expect("explicit search must return the exact catalog id");
                Some(json!({"op":"inspect","item_id":reference}))
            }
            _ => None,
        };
        requests.push(request);
        Ok(ModelOutput {
            content: if arguments.is_none() {
                "inspected the explicit reference; no completion claim".into()
            } else {
                String::new()
            },
            tool_calls: arguments
                .map(|arguments| ToolCall {
                    id: format!("context-{round}"),
                    name: "context.manage".into(),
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
async fn missing_identifier_repair_reaches_the_model_and_never_queries_implicitly() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let context = Arc::new(SimpleContextEngine::new(SimpleContextConfig::default()));
    context
        .ingest(ContextIngress::Pin {
            content: "TB75_REPAIR_NOTE".into(),
            kind: ContextKind::Constraint,
        })
        .await
        .unwrap();
    let model = Arc::new(RepairModel::default());
    let mut lifecycle = tool_runtime::ToolLifecycleConfig::default();
    lifecycle.always_loaded.push("context.manage".into());
    let dispatcher = Arc::new(
        tool_runtime::BuiltinToolDispatcher::with_config((*workspace).clone(), lifecycle).unwrap(),
    );
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        context.clone(),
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
        .set_focus("inspect retained evidence".into())
        .await
        .unwrap();
    instance
        .handle()
        .user_message("find and inspect the retained note".into())
        .await
        .unwrap();
    let mut outputs = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } => outputs.push(output),
                RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed { .. } => panic!("fixture turn failed"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(outputs.len(), 3, "only explicit calls may run");
    assert!(!outputs[0].ok && outputs[1].ok && outputs[2].ok);
    assert_eq!(outputs[0].metadata["engine_query_issued"], false);
    let checkpoint = instance.checkpoint().await.unwrap();
    assert_eq!(checkpoint.tasks.tasks.len(), 1);
    assert!(checkpoint.tasks.completed.is_empty());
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
