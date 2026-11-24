//! Saturate the bounded incident table, then exercise an actual Core schema
//! refusal and builtin file read. Offline model; no provider or process effects.
use agent_contracts::{
    AgentResult, ModelCapabilities, ModelOutput, ModelRequest, ModelTransport, RuntimeEvent,
    ToolCall, ToolDispatcher, ToolExecutionRequest, ToolOutcome, ToolOutput, ToolRisk, ToolSpec,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct SaturatedModel(Mutex<Vec<ModelRequest>>);

#[async_trait::async_trait]
impl ModelTransport for SaturatedModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let mut requests = self.0.lock().unwrap();
        let round = requests.len();
        if round == 33 {
            let text = request
                .messages
                .iter()
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(text.contains("argument_schema_repair"));
            assert!(text.contains("required_fields"));
            let repair = text
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .find(|value| {
                    value["tool"] == "process.run"
                        && value["expected"] == "object with required field 'sample'"
                })
                .expect("the current no-dispatch refusal needs its own bounded correction lane");
            assert_eq!(repair["field"], "");
            assert_eq!(repair["actual"], "object with 0 fields");
            assert!(text.contains("correct_arguments_from_tool_constraints"));
            assert!(
                text.contains("\"omitted_conditions\":30"),
                "bounded advice must account for all omitted conditions: {text}"
            );
        }
        requests.push(request);
        let call = match round {
            0..32 => Some(("process.run", json!({"sample":round}))),
            32 => Some(("process.run", json!({}))),
            33 => Some(("fs.read", json!({"path":"source.txt"}))),
            _ => None,
        };
        Ok(ModelOutput {
            content: if call.is_none() {
                "offline fixture finished".into()
            } else {
                String::new()
            },
            tool_calls: call
                .into_iter()
                .map(|(name, arguments)| ToolCall {
                    id: format!("saturation-{round}"),
                    name: name.into(),
                    arguments,
                })
                .collect(),
            usage: Default::default(),
            response_state: None,
        })
    }
}

struct ProbeDispatcher(tool_runtime::BuiltinToolDispatcher);

#[async_trait::async_trait]
impl ToolDispatcher for ProbeDispatcher {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![
            ToolSpec {
                name: "process.run".into(),
                description: "offline fixture only; no executable is launched".into(),
                input_schema: json!({"type":"object","required":["sample"],"properties":{"sample":{"type":"integer"}},"additionalProperties":false}),
                risk: ToolRisk::ReadOnly,
                output_budget: None,
                roles: Vec::new(),
            },
            self.0.inspect_tool("fs.read").unwrap(),
        ]
    }

    async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        if request.call.name == "process.run" {
            return Ok(ToolOutcome::Value(ToolOutput {
                call_id: request.call.id,
                tool_name: "process.run".into(),
                ok: false,
                summary: "offline diagnostic failed".into(),
                model_content: "offline diagnostic failed".into(),
                artifact_ref: None,
                metadata: json!({"failure_class":"process_exit"}),
            }));
        }
        self.0.execute(request).await
    }
}

#[tokio::test]
async fn current_core_refusal_reaches_the_next_model_after_failure_table_saturation() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("source.txt"), "CURRENT_SOURCE_BODY\n").unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let model = Arc::new(SaturatedModel::default());
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig {
            max_tool_rounds: 40,
            ..Default::default()
        },
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        model.clone(),
        Arc::new(ProbeDispatcher(
            tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap(),
        )),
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
        .set_focus("correct the current file-read arguments".into())
        .await
        .unwrap();
    instance
        .handle()
        .user_message("run offline probes then read source.txt".into())
        .await
        .unwrap();
    let mut outputs = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } => outputs.push(output),
                RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed { .. } => panic!("offline fixture failed"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(outputs.len(), 34);
    assert_eq!(outputs[32].metadata["executed"], false);
    assert!(outputs[33].ok && outputs[33].model_content.contains("CURRENT_SOURCE_BODY"));
    let checkpoint = instance.checkpoint().await.unwrap();
    let resume = &checkpoint.tasks.tasks[0].resume;
    assert_eq!(resume.failed_commands.len(), 32);
    assert_eq!(resume.failure_overflow.omitted_failed_commands, 0);
    assert!(
        resume
            .failed_commands
            .iter()
            .all(|row| row.failure_class != Some(agent_contracts::ToolFailureClass::SchemaMismatch))
    );
    assert_eq!(resume.argument_repairs.len(), 1);
    assert_eq!(resume.argument_repairs[0].tool, "process.run");
    assert_eq!(resume.argument_repairs[0].repair.pointer, "");
    assert!(
        checkpoint.tasks.completed.is_empty(),
        "successful corrected read cannot waive other failures"
    );
    checkpoint.validate().unwrap();
    instance.shutdown().await.unwrap();
    assert_eq!(model.0.lock().unwrap().len(), 35);
}
