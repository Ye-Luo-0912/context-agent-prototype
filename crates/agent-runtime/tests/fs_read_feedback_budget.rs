//! Advisory read feedback must not displace required evidence at either
//! the Context query boundary or Runtime's final provider-window guard.
//! Builtin reads and SimpleContext ACKs are real; the model is offline.
use agent_contracts::{
    AgentResult, AttentionState, ContextConsumptionAck, ContextDiagnostics, ContextEngine,
    ContextIngress, ContextItemId, ContextItemSummary, ContextKind, ContextMaintenanceReport,
    ContextMaintenanceTrigger, ContextMaterializationIdentity, ContextMaterializationMiss,
    ContextMaterializationMissReason, ContextQuery, ContextRetention, ContextScope,
    ContextStateTransition, FsRereadClass, MaterializedContext, MaterializedItem,
    ModelCapabilities, ModelOutput, ModelRequest, ModelRole, ModelTransport, PromptLayerCosts,
    RuntimeEvent, ScopeId, ScopeKind, SemanticState, ToolCall, ToolDispatcher,
    ToolExecutionAttribution, ToolExecutionRequest, ToolOutcome, ToolSpec, TurnCheckpointStats,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices, approx_layer_tokens};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;

// A body is allowed to quote the feedback label. Runtime must drop only
// its own typed generated block, never a context body found by text scan.
const SENTINEL: &str = "REQUIRED_EVIDENCE_SENTINEL fs_read_exposure_feedback";
const RESERVE: usize = 64;
const GENEROUS_WINDOW: usize = 60_000;
const OPERATOR_INPUT: &str = "inspect source.txt";

/// One mandatory schema prevents optional-schema trimming or semantic-role
/// fallback from hiding the feedback-vs-required-body ordering bug.
struct ReadDispatcher(tool_runtime::BuiltinToolDispatcher);

#[async_trait::async_trait]
impl ToolDispatcher for ReadDispatcher {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![self.0.inspect_tool("fs.read").unwrap()]
    }

    fn inspect_tool(&self, name: &str) -> Option<ToolSpec> {
        (name == "fs.read")
            .then(|| self.0.inspect_tool(name))
            .flatten()
    }

    fn execution_attribution(&self, call: &ToolCall) -> ToolExecutionAttribution {
        self.0.execution_attribution(call)
    }

    async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        self.0.execute(request).await
    }
}

struct ReadModel {
    requests: Mutex<Vec<ModelRequest>>,
    final_input_limit: Option<usize>,
}

#[async_trait::async_trait]
impl ModelTransport for ReadModel {
    fn capabilities(&self) -> ModelCapabilities {
        let final_round = self.requests.lock().unwrap().len() >= 2;
        ModelCapabilities {
            context_window: Some(if final_round {
                self.final_input_limit
                    .map(|limit| limit + RESERVE)
                    .unwrap_or(GENEROUS_WINDOW)
            } else {
                GENEROUS_WINDOW
            }),
            max_output_tokens: RESERVE,
            ..Default::default()
        }
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let mut requests = self.requests.lock().unwrap();
        let round = requests.len();
        requests.push(request);
        Ok(if round < 2 {
            ModelOutput {
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: format!("budget-read-{round}"),
                    name: "fs.read".into(),
                    arguments: json!({"path":"source.txt","start_line":1,"end_line":10}),
                }],
                usage: Default::default(),
                response_state: None,
            }
        } else {
            ModelOutput {
                content: "offline budget fixture reached the final boundary".into(),
                tool_calls: Vec::new(),
                usage: Default::default(),
                response_state: None,
            }
        })
    }
}

struct BudgetContext {
    inner: SimpleContextEngine,
    expose_exact_ack: bool,
    required_tokens: usize,
    respect_query_budget: bool,
    optional_tokens: usize,
    queries: Mutex<Vec<ContextQuery>>,
    final_misses: Mutex<Vec<ContextMaterializationMiss>>,
    acks: Mutex<Vec<ContextConsumptionAck>>,
}

impl BudgetContext {
    fn required_item(&self) -> MaterializedItem {
        let content = format!(
            "{SENTINEL}{}",
            "x".repeat(self.required_tokens * 4 - SENTINEL.len())
        );
        assert_eq!(
            agent_contracts::tokens::approx_tokens(&content),
            self.required_tokens
        );
        MaterializedItem {
            // Keep the same immutable required identity across calibration
            // and the assertion run; runtime/task ids remain independent.
            item_id: serde_json::from_value(json!("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa")).unwrap(),
            kind: ContextKind::Note,
            scope: ContextScope::Task,
            attention: AttentionState::Active,
            semantic: SemanticState::Live,
            retention: ContextRetention::Working,
            content,
            source: None,
            file_path: None,
            file_revision: None,
            file_start_line: None,
            file_end_line: None,
            partial_body: false,
        }
    }
}

#[async_trait::async_trait]
impl ContextEngine for BudgetContext {
    async fn ingest(&self, ingress: ContextIngress) -> AgentResult<()> {
        self.inner.ingest(ingress).await
    }

    async fn maintain(
        &self,
        trigger: ContextMaintenanceTrigger,
    ) -> AgentResult<ContextMaintenanceReport> {
        self.inner.maintain(trigger).await
    }

    async fn materialize(&self, query: ContextQuery) -> AgentResult<MaterializedContext> {
        let round = {
            let mut queries = self.queries.lock().unwrap();
            let round = queries.len();
            queries.push(query.clone());
            round
        };
        if round < 2 {
            // Real SimpleContext previews and consumption receipts establish
            // that the subsequent repeated read was ACK-visible.
            return self.inner.materialize(query).await;
        }
        assert_eq!(round, 2, "the fixture makes exactly three model decisions");
        let item = self.required_item();
        let mut materialized = MaterializedContext {
            materialization_id: 77,
            ..Default::default()
        };
        if self.respect_query_budget && query.budget_tokens < self.required_tokens {
            let miss = ContextMaterializationMiss {
                identity: ContextMaterializationIdentity::new(
                    "context://fixture/required-sentinel",
                    Some(item.item_id),
                    "fixture_required_body",
                    0,
                ),
                reason: ContextMaterializationMissReason::BudgetExcluded,
            };
            self.final_misses.lock().unwrap().push(miss.clone());
            materialized.required_misses.push(miss);
        } else {
            materialized.required_item_ids.push(item.item_id);
            materialized.items.push(item);
            materialized.approx_tokens = self.required_tokens;
        }
        if self.optional_tokens > 0 {
            let mut optional = self.required_item();
            optional.item_id =
                serde_json::from_value(json!("bbbbbbbb-bbbb-4bbb-bbbb-bbbbbbbbbbbb")).unwrap();
            optional.content = format!(
                "OPTIONAL_OLD_DETAIL{}",
                "y".repeat(self.optional_tokens * 4)
            );
            materialized.items.push(optional);
        }
        Ok(materialized)
    }

    async fn acknowledge_consumption(&self, ack: ContextConsumptionAck) -> AgentResult<()> {
        self.acks.lock().unwrap().push(ack.clone());
        if ack.materialization_id == 77 {
            ack.validate()
        } else {
            self.inner.acknowledge_consumption(ack).await
        }
    }

    async fn fs_read_residency_for(
        &self,
        path: &str,
        revision: Option<&str>,
        range: Option<(u32, u32)>,
    ) -> AgentResult<FsRereadClass> {
        let class = self
            .inner
            .fs_read_residency_for(path, revision, range)
            .await?;
        Ok(
            if !self.expose_exact_ack && class == FsRereadClass::PreviouslySelected {
                // An observation-only compatibility baseline does not advertise
                // exact exposure. It retains the same real read body and ACKs.
                FsRereadClass::ResidentUnselected
            } else {
                class
            },
        )
    }

    async fn open_scope(&self, kind: ScopeKind, parent: Option<ScopeId>) -> AgentResult<ScopeId> {
        self.inner.open_scope(kind, parent).await
    }

    async fn close_scope(&self, scope_id: ScopeId) -> AgentResult<Vec<ContextStateTransition>> {
        self.inner.close_scope(scope_id).await
    }

    async fn diagnostics(&self) -> AgentResult<ContextDiagnostics> {
        self.inner.diagnostics().await
    }

    async fn inspect(&self, limit: usize) -> AgentResult<Vec<ContextItemSummary>> {
        self.inner.inspect(limit).await
    }

    async fn checkpoint(&self) -> AgentResult<Value> {
        self.inner.checkpoint().await
    }

    async fn restore(&self, checkpoint: Value) -> AgentResult<()> {
        self.inner.restore(checkpoint).await
    }
}

struct RunEvidence {
    requests: Vec<ModelRequest>,
    queries: Vec<ContextQuery>,
    misses: Vec<ContextMaterializationMiss>,
    outputs: Vec<agent_contracts::ToolOutput>,
    acks: Vec<ContextConsumptionAck>,
    prompt_layers: Vec<PromptLayerCosts>,
    turn_checkpoints: Vec<TurnCheckpointStats>,
}

async fn scenario(
    exact_ack: bool,
    required_tokens: usize,
    respect_query_budget: bool,
    kernel_budget: usize,
    final_input_limit: Option<usize>,
) -> RunEvidence {
    scenario_with_optional(
        exact_ack,
        required_tokens,
        respect_query_budget,
        kernel_budget,
        final_input_limit,
        0,
    )
    .await
}

async fn scenario_with_optional(
    exact_ack: bool,
    required_tokens: usize,
    respect_query_budget: bool,
    kernel_budget: usize,
    final_input_limit: Option<usize>,
    optional_tokens: usize,
) -> RunEvidence {
    let dir = tempfile::tempdir().unwrap();
    let source = (1..=20)
        .map(|n| format!("LINE{n:04}\n"))
        .collect::<String>();
    std::fs::write(dir.path().join("source.txt"), &source).unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let model = Arc::new(ReadModel {
        requests: Mutex::new(Vec::new()),
        final_input_limit,
    });
    let context = Arc::new(BudgetContext {
        inner: SimpleContextEngine::new(SimpleContextConfig::default()),
        expose_exact_ack: exact_ack,
        required_tokens,
        respect_query_budget,
        optional_tokens,
        queries: Mutex::new(Vec::new()),
        final_misses: Mutex::new(Vec::new()),
        acks: Mutex::new(Vec::new()),
    });
    let dispatcher = Arc::new(ReadDispatcher(
        tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap(),
    ));
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig {
            context_budget_tokens: kernel_budget,
            ..Default::default()
        },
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
        .set_focus("bounded source inspection".into())
        .await
        .unwrap();
    instance
        .handle()
        .user_message(OPERATOR_INPUT.into())
        .await
        .unwrap();
    let mut outputs = Vec::new();
    let mut prompt_layers = Vec::new();
    let mut turn_checkpoints = Vec::new();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } => outputs.push(output),
                RuntimeEvent::ModelStarted {
                    prompt_layers: layers,
                    turn_checkpoint,
                    ..
                } => {
                    prompt_layers.push(layers);
                    turn_checkpoints.push(turn_checkpoint);
                }
                RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed { .. } => panic!("budget fixture turn failed"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let checkpoint = instance.checkpoint().await.unwrap();
    assert!(checkpoint.current_task_id.is_some() && checkpoint.tasks.completed.is_empty());
    instance.shutdown().await.unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("source.txt")).unwrap(),
        source
    );
    let evidence = RunEvidence {
        requests: model.requests.lock().unwrap().clone(),
        queries: context.queries.lock().unwrap().clone(),
        misses: context.final_misses.lock().unwrap().clone(),
        outputs,
        acks: context.acks.lock().unwrap().clone(),
        prompt_layers,
        turn_checkpoints,
    };
    assert_eq!(evidence.requests.len(), 3);
    assert_eq!(evidence.queries.len(), 3);
    assert_eq!(evidence.prompt_layers.len(), 3);
    assert_eq!(evidence.turn_checkpoints.len(), 3);
    assert_eq!(evidence.outputs.len(), 2);
    assert!(evidence.outputs.iter().all(|output| output.ok));
    assert_eq!(
        evidence.outputs[0].model_content,
        evidence.outputs[1].model_content
    );
    assert_eq!(
        evidence.outputs[0].metadata["revision"],
        evidence.outputs[1].metadata["revision"]
    );
    assert_eq!(
        evidence.outputs[1].metadata["fs_read_motive"],
        if exact_ack {
            "body-visible-current"
        } else {
            "checked-fresh"
        }
    );
    assert!(
        evidence
            .acks
            .iter()
            .any(|ack| ack.file_body_windows.iter().any(|window| {
                window.path == "source.txt"
                    && window.complete
                    && window.start_line == Some(1)
                    && window.end_line == Some(10)
            }))
    );
    evidence
}

fn contains_sentinel(request: &ModelRequest) -> bool {
    request
        .messages
        .iter()
        .any(|message| message.content.contains(SENTINEL))
}

fn feedback(request: &ModelRequest) -> Option<&agent_contracts::ModelMessage> {
    request.messages.iter().find(|message| {
        serde_json::from_str::<Value>(&message.content)
            .ok()
            .is_some_and(|value| {
                value["fs_read_exposure_feedback"]["schema"] == "runtime.fs_read_exposure.v1"
            })
    })
}

fn input_tokens(request: &ModelRequest) -> usize {
    approx_layer_tokens(&request.messages) + approx_layer_tokens(&request.tools)
}

fn assert_final_context_accounting(evidence: &RunEvidence) {
    let request = &evidence.requests[2];
    let read = request
        .tools
        .iter()
        .find(|tool| tool.name == "fs.read")
        .unwrap();
    assert!(
        read.input_schema["description"]
            .as_str()
            .unwrap()
            .contains("absolute inclusive")
    );
    assert!(
        read.input_schema["properties"]["end_line"]["description"]
            .as_str()
            .unwrap()
            .contains("Inclusive last line")
    );
    let layers = &evidence.prompt_layers[2];
    // Both complete exchanges stay on the wire. The selected body's
    // low-role WORKING SET STATE is a current-state-frame sidecar, not
    // historical context; protocol user notes would also be another layer.
    assert_eq!(evidence.turn_checkpoints[2], TurnCheckpointStats::default());
    assert_eq!(layers.restored_protocol_tokens, 0);
    assert!(
        !request
            .messages
            .iter()
            .any(|message| { message.content.starts_with("RESTORED TURN BODIES") })
    );
    let actual_context_tokens: u64 = request
        .messages
        .iter()
        .filter(|message| {
            message.role == ModelRole::User
                && ((message.content.starts_with("SELECTED WORKING CONTEXT")
                    && message.content.contains(SENTINEL))
                    || serde_json::from_str::<Value>(&message.content)
                        .ok()
                        .is_some_and(|value| {
                            value["fs_read_exposure_feedback"]["schema"]
                                == "runtime.fs_read_exposure.v1"
                        }))
        })
        .map(|message| agent_contracts::tokens::approx_tokens(&message.content) as u64)
        .sum();
    assert_eq!(
        layers.historical_context_tokens, actual_context_tokens,
        "ModelStarted must price the published context without re-adding omitted feedback"
    );
    assert_eq!(
        layers.tool_schema_tokens,
        approx_layer_tokens(&request.tools) as u64
    );
}

#[tokio::test]
async fn query_budget_does_not_precharge_advisory_at_required_body_boundary() {
    // Calibrate the exact same fixed request without advertising advisory
    // exposure. The provider window is large, so only the kernel pack query
    // budget binds; final provider trimming cannot disguise this failure.
    let baseline = scenario(false, 100, true, 6_000, None).await;
    let body_budget = baseline.queries[2].budget_tokens;
    assert!(body_budget > 100);
    let read_feedback = scenario(true, 100, true, 6_000, None).await;
    let advisory = feedback(&read_feedback.requests[2]).expect("real ACK feedback missing");
    let advisory_tokens = approx_layer_tokens(&[advisory]);
    assert!(advisory_tokens > 0);

    // R == B is the sharp boundary: B-F < R <= B. Any deduction for the
    // advisory loses a required body that otherwise fits the Context query.
    let actual = scenario(true, body_budget, true, 6_000, None).await;
    assert_final_context_accounting(&actual);
    assert_eq!(
        actual.queries[2].budget_tokens, body_budget,
        "optional exposure feedback must not precharge the required-evidence budget (B={body_budget}, F={advisory_tokens})"
    );
    assert!(
        actual.misses.is_empty(),
        "the required body must fit the original query budget"
    );
    assert!(contains_sentinel(&actual.requests[2]));
    assert!(
        !actual.requests[2]
            .messages
            .iter()
            .any(|m| m.content.contains("REQUIRED CONTEXT STATUS"))
    );
}

#[tokio::test]
async fn final_send_guard_omits_advisory_before_required_body() {
    // The controlled engine deliberately returns the required body even if
    // its preview cost exceeds the query, isolating Runtime's final guard.
    let baseline = scenario(false, 1_500, false, 60_000, None).await;
    let limit = input_tokens(&baseline.requests[2]);
    assert!(contains_sentinel(&baseline.requests[2]));
    assert!(feedback(&baseline.requests[2]).is_none());
    assert_eq!(baseline.requests[2].tools.len(), 1);

    let actual = scenario(true, 1_500, false, 60_000, Some(limit)).await;
    assert_final_context_accounting(&actual);
    assert_eq!(
        actual.requests[2].tools.len(),
        1,
        "the sole mandatory read schema must stay"
    );
    assert!(
        contains_sentinel(&actual.requests[2]),
        "send guard discarded required evidence although omitting advisory would fit limit {limit}"
    );
    assert!(
        feedback(&actual.requests[2]).is_none(),
        "the optional feedback must be omitted first"
    );
    let required_id: ContextItemId =
        serde_json::from_value(json!("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa")).unwrap();
    assert!(actual.acks[2].item_ids.contains(&required_id));
    assert!(
        !actual.requests[2]
            .messages
            .iter()
            .any(|m| m.content.contains("REQUIRED CONTEXT STATUS"))
    );
    assert!(input_tokens(&actual.requests[2]) <= limit);
}

#[tokio::test]
async fn optional_old_body_is_removed_before_actionable_read_feedback() {
    let baseline = scenario(true, 1500, false, 60000, None).await;
    let limit = input_tokens(&baseline.requests[2]);
    assert!(feedback(&baseline.requests[2]).is_some());
    let actual = scenario_with_optional(true, 1500, false, 60000, Some(limit), 1500).await;
    assert!(contains_sentinel(&actual.requests[2]));
    assert!(feedback(&actual.requests[2]).is_some());
    assert!(
        !actual.requests[2]
            .messages
            .iter()
            .any(|m| m.content.contains("OPTIONAL_OLD_DETAIL"))
    );
    assert!(input_tokens(&actual.requests[2]) <= limit);
    assert_final_context_accounting(&actual);
}
