//! Real Runtime + SimpleContext external catalog, with local model transport.
//! Late Context framing is not covered by the pre-query render margin.
use agent_contracts::*;
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::sync::{Notify, broadcast};

const DIRECTIVE: &str = "INPUT_BUDGET_DIRECTIVE_KEEP_EXACT: inspect the bounded observations and preserve the required constraint.";
const REQUIRED: &str = "PINNED_REQUIRED_EVIDENCE_KEEP_EXACT";

#[derive(Clone)]
struct Config {
    // A separate, byte-priced relay allowance, including one unknown debit.
    relay_limit: Option<u64>,
    catalog: bool,
    file_reads: bool,
    mismatched_note_result: bool,
    body_chars: usize,
    required_chars: usize,
    pin_required: bool,
    final_round: usize,
    window: usize,
    reserve: usize,
    continuation_bytes: usize,
    layout: PromptLayout,
    pack_window: usize,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            relay_limit: None,
            catalog: true,
            file_reads: false,
            mismatched_note_result: false,
            body_chars: 7000,
            required_chars: 0,
            pin_required: true,
            final_round: 15,
            window: 8192,
            reserve: 1024,
            continuation_bytes: 0,
            layout: PromptLayout::CurrentStateLast,
            pack_window: 24_000,
        }
    }
}
struct Model {
    config: Config,
    calls: AtomicUsize,
    requests: Mutex<Vec<ModelRequest>>,
}
#[async_trait::async_trait]
impl ModelTransport for Model {
    fn cumulative_budget_feedback(&self) -> Option<CumulativeBudgetFeedback> {
        let limit = self.config.relay_limit?;
        let used = self.calls.load(Ordering::SeqCst);
        Some(serde_json::from_value(json!({"state":"current","snapshot":{
            "schema":CUMULATIVE_BUDGET_SCHEMA,"scope":"7".repeat(32),"sequence":used+1,
            "request_limit":20,"requests_used":used+1,"input_limit":limit,"output_limit":null,
            "input_committed":used*100,"output_committed":used*10,
            "input_reserved":4000,"unknown_input_reserved":4000,"output_reserved":512,
            "unknown_output_reserved":512,"unknown_requests":1,"input_reservation_overhead_bytes":512,
            "observed_input_reservation_peak":12000,"observed_output_reservation_peak":1024,
            "admission_closed":false
        }})).unwrap())
    }
    fn closeout_request_body_bytes(&self, request: &ModelRequest) -> Option<usize> {
        self.config.relay_limit?;
        Some(
            serde_json::to_vec(&(&request.messages, &request.tools))
                .unwrap()
                .len(),
        )
    }
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(self.config.window),
            max_output_tokens: self.config.reserve,
            ..Default::default()
        }
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        self.requests.lock().unwrap().push(request);
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ModelOutput {
            content: if n == self.config.final_round {
                "Ready for review.".into()
            } else {
                String::new()
            },
            tool_calls: if n == self.config.final_round {
                vec![]
            } else {
                vec![ToolCall {
                    id: format!("read-{n}"),
                    name: if self.config.mismatched_note_result && n == 1 {
                        "probe.note".into()
                    } else if self.config.file_reads {
                        "fs.read".into()
                    } else {
                        "probe.observe".into()
                    },
                    arguments: if self.config.file_reads {
                        json!({"path":format!("file-{n}.txt")})
                    } else {
                        json!({"index":n})
                    },
                }]
            },
            usage: ModelUsage {
                input_tokens: Some(100),
                output_tokens: Some(10),
                attempts: 1,
                ..Default::default()
            },
            response_state: (self.config.continuation_bytes>0 && n<self.config.final_round).then(|| ModelResponseState {
                protocol:"local.fixture.v1".into(),provider_key:"local-budget-profile".into(),
                estimated_input_tokens:None,
                items:vec![json!({"type":"reasoning","encrypted_content":"x".repeat(self.config.continuation_bytes),"summary":[]})],
                phase:Some("commentary".into()),omitted_reason:None,
            }),
        })
    }
}
struct Observations {
    body_chars: usize,
    file_reads: bool,
    mismatched_note_result: bool,
    calls: Mutex<Vec<String>>,
}
#[async_trait::async_trait]
impl ToolDispatcher for Observations {
    fn specs(&self) -> Vec<ToolSpec> {
        let mut specs = vec![ToolSpec {
            name: if self.file_reads {
                "fs.read".into()
            } else {
                "probe.observe".into()
            },
            description: "bounded read-only observation".into(),
            input_schema: if self.file_reads {
                json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"]})
            } else {
                json!({"type":"object","properties":{"index":{"type":"integer"}},"required":["index"]})
            },
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            roles: vec![],
        }];
        if self.mismatched_note_result {
            specs.push(ToolSpec {
                name: "probe.note".into(),
                description: "Fixture for a mismatched control result".into(),
                input_schema: json!({"type":"object"}),
                risk: ToolRisk::ReadOnly,
                output_budget: None,
                roles: vec![],
            });
        }
        specs
    }
    async fn execute(&self, req: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        self.calls.lock().unwrap().push(req.call.id.clone());
        if self.mismatched_note_result && req.call.name == "probe.note" {
            return Ok(ToolOutcome::RuntimeDirective {
                output: ToolOutput {
                    call_id: req.call.id,
                    tool_name: "task.notes".into(),
                    ok: true,
                    summary: "fixture result with another tool label".into(),
                    model_content: String::new(),
                    artifact_ref: None,
                    metadata: json!({}),
                },
                directive: RuntimeDirective::TaskNotes(TaskNoteRequest::Put {
                    attention: None,
                    id: "mismatched-result".into(),
                    expected_revision: 0,
                    kind: TaskNoteKind::Finding,
                    scope: Default::default(),
                    text: "A fixture note outside the admitted tool".into(),
                    evidence_call_ids: vec!["read-0".into()],
                    evidence_paths: Vec::new(),
                }),
            });
        }
        let n = if self.file_reads {
            req.call.arguments["path"]
                .as_str()
                .unwrap()
                .trim_start_matches("file-")
                .trim_end_matches(".txt")
                .parse::<u64>()
                .unwrap()
        } else {
            req.call.arguments["index"].as_u64().unwrap()
        };
        let metadata = if self.file_reads {
            json!({"path":format!("file-{n}.txt"),"revision":format!("fixture-revision-{n}"),"start_line":1,"end_line":1,"line_count":1,"covers_file":true})
        } else {
            json!({})
        };
        Ok(ToolOutcome::Value(ToolOutput {
            call_id: req.call.id,
            tool_name: req.call.name,
            ok: true,
            summary: format!("observation {n}"),
            model_content: format!("OBSERVATION_{n}: {}", "x".repeat(self.body_chars)),
            artifact_ref: None,
            metadata,
        }))
    }
}
struct Preview {
    calls: usize,
    materialization_id: u64,
    budget: usize,
    required_budget_miss: bool,
    visible_windows: Vec<FileBodyWindow>,
    external_refs: Vec<ContextItemId>,
}
struct RecordingContext {
    inner: Arc<SimpleContextEngine>,
    model: Arc<Model>,
    queries: Mutex<Vec<Preview>>,
    acks: Mutex<Vec<ContextConsumptionAck>>,
    last_calls: AtomicUsize,
    gate_repack: AtomicBool,
    fail_repack: AtomicBool,
    entered: Notify,
    release: Notify,
    dropped: AtomicBool,
}
struct PendingPreview<'a> {
    flag: &'a AtomicBool,
    done: bool,
}
impl Drop for PendingPreview<'_> {
    fn drop(&mut self) {
        if !self.done {
            self.flag.store(true, Ordering::SeqCst);
        }
    }
}
#[async_trait::async_trait]
impl ContextEngine for RecordingContext {
    async fn ingest(&self, x: ContextIngress) -> AgentResult<()> {
        self.inner.ingest(x).await
    }
    async fn maintain(
        &self,
        x: ContextMaintenanceTrigger,
    ) -> AgentResult<ContextMaintenanceReport> {
        self.inner.maintain(x).await
    }
    async fn gc(&self) -> AgentResult<ContextGcReport> {
        self.inner.gc().await
    }
    async fn materialize(&self, q: ContextQuery) -> AgentResult<MaterializedContext> {
        let n = self.model.calls.load(Ordering::SeqCst);
        let repeated = self.last_calls.swap(n, Ordering::SeqCst) == n;
        let preview = self.inner.materialize(q.clone()).await?;
        self.queries.lock().unwrap().push(Preview {
            calls: n,
            materialization_id: preview.materialization_id,
            budget: q.budget_tokens,
            visible_windows: q.hints.visible_body_windows.clone(),
            external_refs: preview.external.iter().map(|entry| entry.item_id).collect(),
            required_budget_miss: preview
                .required_misses
                .iter()
                .any(|m| m.reason == ContextMaterializationMissReason::BudgetExcluded),
        });
        if repeated && self.fail_repack.swap(false, Ordering::SeqCst) {
            return Err(AgentError::Context(
                "controlled real preview failure during input repack".into(),
            ));
        }
        if repeated && self.gate_repack.swap(false, Ordering::SeqCst) {
            let mut pending = PendingPreview {
                flag: &self.dropped,
                done: false,
            };
            self.entered.notify_one();
            self.release.notified().await;
            pending.done = true;
        }
        Ok(preview)
    }
    async fn acknowledge_consumption(&self, a: ContextConsumptionAck) -> AgentResult<()> {
        self.acks.lock().unwrap().push(a.clone());
        self.inner.acknowledge_consumption(a).await
    }
    async fn open_scope(&self, k: ScopeKind, p: Option<ScopeId>) -> AgentResult<ScopeId> {
        self.inner.open_scope(k, p).await
    }
    async fn close_scope(&self, s: ScopeId) -> AgentResult<Vec<ContextStateTransition>> {
        self.inner.close_scope(s).await
    }
    async fn diagnostics(&self) -> AgentResult<ContextDiagnostics> {
        self.inner.diagnostics().await
    }
    async fn inspect(&self, n: usize) -> AgentResult<Vec<ContextItemSummary>> {
        self.inner.inspect(n).await
    }
    async fn checkpoint(&self) -> AgentResult<Value> {
        self.inner.checkpoint().await
    }
    async fn restore(&self, v: Value) -> AgentResult<()> {
        self.inner.restore(v).await
    }
}
struct Fixture {
    _dir: tempfile::TempDir,
    runtime: RuntimeInstance,
    context: Arc<RecordingContext>,
    model: Arc<Model>,
    tools: Arc<Observations>,
    required: String,
}
async fn fixture(config: Config) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let engine = Arc::new(SimpleContextEngine::new(SimpleContextConfig {
        context_store_dir: Some(dir.path().join("context")),
        ..Default::default()
    }));
    let model = Arc::new(Model {
        config: config.clone(),
        calls: AtomicUsize::new(0),
        requests: Mutex::new(vec![]),
    });
    let context = Arc::new(RecordingContext {
        inner: engine.clone(),
        model: model.clone(),
        queries: Mutex::new(vec![]),
        acks: Mutex::new(vec![]),
        last_calls: AtomicUsize::new(usize::MAX),
        gate_repack: AtomicBool::new(false),
        fail_repack: AtomicBool::new(false),
        entered: Notify::new(),
        release: Notify::new(),
        dropped: AtomicBool::new(false),
    });
    let tools = Arc::new(Observations {
        body_chars: config.body_chars,
        file_reads: config.file_reads,
        mismatched_note_result: config.mismatched_note_result,
        calls: Mutex::new(vec![]),
    });
    let services = RuntimeServices::new(
        CoreAuthorityConfig {
            max_tool_rounds: 20,
            context_budget_tokens: config.pack_window,
            // Keep this pressure fixture independent of product policy prose:
            // it must still reach late rematerialization when that prose changes.
            system_prompt: "p".repeat(2500),
            ..Default::default()
        },
        context.clone(),
        model.clone(),
        tools.clone(),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    )
    .with_prompt_layout(config.layout);
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    runtime
        .handle()
        .set_focus("inspect a long-lived task without losing required evidence".into())
        .await
        .unwrap();
    if config.catalog {
        for n in 0..600 {
            let scope = engine.open_scope(ScopeKind::Tool, None).await.unwrap();
            engine
                .ingest(ContextIngress::ToolObservation {
                    scope_id: Some(scope),
                    facts: None,
                    output: ToolOutput {
                        call_id: format!("old-{n}"),
                        tool_name: "history.observe".into(),
                        ok: true,
                        summary: format!("old observation {n}"),
                        model_content: format!("old observation {n}: {}", "old detail ".repeat(30)),
                        artifact_ref: None,
                        metadata: json!({}),
                    },
                })
                .await
                .unwrap();
            engine.close_scope(scope).await.unwrap();
            engine
                .maintain(ContextMaintenanceTrigger::AfterModel)
                .await
                .unwrap();
        }
        let gc = engine.gc().await.unwrap();
        let preview = engine
            .materialize(ContextQuery {
                current_input: DIRECTIVE.into(),
                budget_tokens: 0,
                hints: Default::default(),
            })
            .await
            .unwrap();
        assert!(
            !preview.external.is_empty(),
            "fixture must build real external catalog: {gc:?}"
        );
        let assembler = agent_runtime::PromptAssembler::new("fixture");
        let input = assembler.assemble(None, None, None, &preview, &TurnFrame::new(""), vec![]);
        let tokens = agent_contracts::tokens::approx_tokens(
            &serde_json::to_string(&input.context_frame).unwrap(),
        );
        eprintln!(
            "real catalog rows={}, serialized estimated tokens={tokens}",
            preview.external.len()
        );
        assert!(
            tokens > 512,
            "the real external catalog framing exceeds the pre-query margin"
        );
    }
    let required = format!("{REQUIRED}{}", "p".repeat(config.required_chars));
    if config.pin_required {
        engine
            .ingest(ContextIngress::Pin {
                content: required.clone(),
                kind: ContextKind::Constraint,
            })
            .await
            .unwrap();
    }
    Fixture {
        _dir: dir,
        runtime,
        context,
        model,
        tools,
        required,
    }
}
async fn terminal(events: &mut broadcast::Receiver<RuntimeEventEnvelope>) -> Vec<RuntimeEvent> {
    tokio::time::timeout(Duration::from_secs(30), async {
        let mut out = vec![];
        loop {
            let e = events.recv().await.unwrap().event;
            let done = matches!(
                e,
                RuntimeEvent::TurnCompleted
                    | RuntimeEvent::TurnFailed { .. }
                    | RuntimeEvent::RecoveryRequired
            );
            out.push(e);
            if done {
                return out;
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn ordinary_relay_budget_repacks_without_refunding_unknown_usage_or_replaying_tools() {
    let limit = 20_000;
    let f = fixture(Config {
        relay_limit: Some(limit),
        catalog: false,
        body_chars: 3800,
        final_round: 5,
        window: 32_000,
        ..Default::default()
    })
    .await;
    let mut events = f.runtime.handle().subscribe();
    f.runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    let rows = terminal(&mut events).await;
    assert!(matches!(rows.last(), Some(RuntimeEvent::TurnCompleted)));
    assert_eq!(f.model.calls.load(Ordering::SeqCst), 6);
    assert_eq!(f.tools.calls.lock().unwrap().len(), 5);
    assert_actual_requests(&f, &rows, true);
    for (i, request) in f.model.requests.lock().unwrap().iter().enumerate() {
        let bytes = f.model.closeout_request_body_bytes(request).unwrap() as u64;
        assert!(
            bytes + 512 + 4000 + i as u64 * 100 <= limit,
            "round {i}: {bytes} bytes beyond relay budget"
        );
        if i > 0 {
            let id = format!("read-{}", i - 1);
            assert!(
                request
                    .messages
                    .iter()
                    .any(|m| m.tool_call_id.as_ref() == Some(&id))
            );
        }
    }
    assert!(f.context.queries.lock().unwrap().len() > 6);
    assert_eq!(f.context.acks.lock().unwrap().len(), 6);
    f.runtime.shutdown().await.unwrap();
}

async fn assert_relay_refusal(limit: u64) {
    let f = fixture(Config {
        relay_limit: Some(limit),
        catalog: false,
        required_chars: 2000,
        final_round: 0,
        ..Default::default()
    })
    .await;
    let mut events = f.runtime.handle().subscribe();
    f.runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    let rows = terminal(&mut events).await;
    assert!(matches!(
        rows.last(),
        Some(RuntimeEvent::TurnFailed {
            class: RuntimeFailureClass::RunInputBudget,
            ..
        })
    ));
    assert_eq!(f.model.calls.load(Ordering::SeqCst), 0);
    assert!(f.context.acks.lock().unwrap().is_empty());
    assert!(f.context.queries.lock().unwrap().len() <= 4);
    f.runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn ordinary_relay_budget_refuses_before_dispatch_if_required_layers_do_not_fit() {
    assert_relay_refusal(5500).await;
}

#[tokio::test]
async fn ordinary_relay_budget_fully_reserved_by_unknown_usage_stays_closed() {
    assert_relay_refusal(4000).await;
}

fn assert_actual_requests(f: &Fixture, events: &[RuntimeEvent], require_body: bool) {
    let reports: BTreeMap<u64, usize> = events
        .iter()
        .filter_map(|e| {
            if let RuntimeEvent::ToolSurfacePlanned { report } = e {
                let v = serde_json::to_value(report).unwrap();
                (v["status"] == "ready").then(|| {
                    (
                        v["surface_revision"].as_u64().unwrap(),
                        v["estimated_input_tokens"].as_u64().unwrap() as usize,
                    )
                })
            } else {
                None
            }
        })
        .collect();
    for request in f.model.requests.lock().unwrap().iter() {
        let wire = serde_json::to_string(&request.messages).unwrap();
        assert!(wire.contains(DIRECTIVE));
        if require_body {
            assert!(
                wire.contains(&f.required),
                "required evidence must survive repacking"
            );
        }
        let cost = agent_contracts::tokens::approx_tokens(&wire)
            + agent_contracts::tokens::approx_tokens(
                &serde_json::to_string(&request.tools).unwrap(),
            );
        assert!(
            cost <= f.model.config.window - f.model.config.reserve,
            "sent {cost} beyond original budget"
        );
        let expected = reports
            .get(&request.metadata["tool_surface_revision"].as_u64().unwrap())
            .expect("each dispatched request has a published Ready plan");
        assert_eq!(
            cost, *expected,
            "published estimate must price the actual sent messages/schemas"
        );
        for m in request.messages.iter().filter(|m| m.tool_call_id.is_some()) {
            assert!(
                request
                    .messages
                    .iter()
                    .flat_map(|a| a.tool_calls.iter())
                    .any(|c| Some(&c.id) == m.tool_call_id.as_ref()),
                "result without matching call"
            );
        }
        for call in request.messages.iter().flat_map(|m| m.tool_calls.iter()) {
            assert!(
                request
                    .messages
                    .iter()
                    .any(|m| m.tool_call_id.as_ref() == Some(&call.id)),
                "call without matching result"
            );
        }
    }
    let calls = f.tools.calls.lock().unwrap();
    assert_eq!(
        calls.len(),
        calls.iter().collect::<HashSet<_>>().len(),
        "repacking must not redispatch a settled tool"
    );
    let previews = f.context.queries.lock().unwrap();
    let mut per_round = BTreeMap::new();
    for p in previews.iter() {
        *per_round.entry(p.calls).or_insert(0usize) += 1;
    }
    assert!(
        per_round.values().all(|n| *n <= 4),
        "at most initial+three previews per logical decision: {per_round:?}"
    );
    for ack in f.context.acks.lock().unwrap().iter() {
        assert!(
            previews
                .iter()
                .any(|p| p.materialization_id == ack.materialization_id)
        );
    }
    let requests = f.model.requests.lock().unwrap();
    let acks = f.context.acks.lock().unwrap();
    assert_eq!(requests.len(), acks.len());
    for (request, ack) in requests.iter().zip(acks.iter()) {
        let preview = previews
            .iter()
            .find(|p| p.materialization_id == ack.materialization_id)
            .unwrap();
        let wire = serde_json::to_string(&request.messages).unwrap();
        let actually_shown = preview
            .external_refs
            .iter()
            .copied()
            .filter(|id| {
                wire.contains(&format!("id={id} |"))
                    || wire.contains(&format!("context://run/{id} |"))
            })
            .collect::<Vec<_>>();
        assert_eq!(
            ack.external_item_ids, actually_shown,
            "omitted navigation cannot receive a consumption stamp"
        );
    }
}
#[tokio::test]
async fn segmented_runtime_keeps_current_evidence_and_paired_calls_within_original_budget() {
    let f = fixture(Config {
        catalog: false,
        body_chars: 1200,
        final_round: 18,
        window: 20_000,
        pack_window: 18_800,
        layout: PromptLayout::ProtocolBeforeContext,
        ..Default::default()
    })
    .await;
    let mut events = f.runtime.handle().subscribe();
    f.runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    let seen = terminal(&mut events).await;
    assert!(matches!(seen.last(), Some(RuntimeEvent::TurnCompleted)));
    assert_actual_requests(&f, &seen, true);
    {
        let requests = f.model.requests.lock().unwrap();
        assert_eq!(requests.len(), 19);
        let mut first = Vec::new();
        for (round, request) in requests.iter().enumerate().skip(6) {
            let calls: Vec<usize> = request
                .messages
                .iter()
                .flat_map(|message| &message.tool_calls)
                .filter_map(|call| call.id.strip_prefix("read-").and_then(|id| id.parse().ok()))
                .collect();
            for latest in round - 6..round {
                assert!(calls.contains(&latest), "round {round}: {calls:?}");
            }
            if round >= 10 {
                first.push(calls[0]);
            }
        }
        assert!(
            first.windows(2).any(|pair| pair[0] == pair[1]),
            "segmentation must survive production assembly: {first:?}"
        );
        assert!(
            first.windows(2).any(|pair| pair[1] > pair[0]),
            "must exercise an actual segment rollover"
        );
    }
    assert!(
        f.runtime
            .checkpoint()
            .await
            .unwrap()
            .tasks
            .completed
            .is_empty()
    );
    f.runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn fixed_request_guard_preserves_segmented_history_under_output_reserve_pressure() {
    for layout in [
        PromptLayout::ProtocolBeforeContext,
        PromptLayout::ProtocolBeforeContextData,
    ] {
        let f = fixture(Config {
            catalog: false,
            body_chars: 2400,
            pin_required: false,
            final_round: 18,
            window: 20_000,
            pack_window: 8_000,
            reserve: 10_000,
            layout,
            ..Default::default()
        })
        .await;
        let mut events = f.runtime.handle().subscribe();
        f.runtime
            .handle()
            .user_message(DIRECTIVE.into())
            .await
            .unwrap();
        let seen = terminal(&mut events).await;
        assert!(
            matches!(seen.last(), Some(RuntimeEvent::TurnCompleted)),
            "{layout:?}"
        );
        assert_actual_requests(&f, &seen, false);
        {
            let requests = f.model.requests.lock().unwrap();
            assert_eq!(requests.len(), 19);
            let mut first = Vec::new();
            for (round, request) in requests.iter().enumerate().skip(10) {
                let calls: Vec<usize> = request
                    .messages
                    .iter()
                    .flat_map(|m| &m.tool_calls)
                    .filter_map(|call| call.id.strip_prefix("read-").and_then(|id| id.parse().ok()))
                    .collect();
                for latest in round - 6..round {
                    assert!(calls.contains(&latest), "round {round}: {calls:?}");
                }
                first.push(calls[0]);
            }
            let rotations = first.windows(2).filter(|pair| pair[0] != pair[1]).count();
            eprintln!("fixed_guard layout={layout:?} oldest={first:?} rotations={rotations}");
            assert!(
                first.windows(2).any(|pair| pair[0] < pair[1]),
                "must hit actual guard pressure"
            );
            assert!(
                rotations <= 4,
                "fixed-request trimming must preserve amortized history rotation: {first:?}"
            );
        }
        f.runtime.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn protocol_first_pressure_keeps_repacking_and_consumption_fences() {
    let f = fixture(Config {
        layout: PromptLayout::ProtocolBeforeContext,
        required_chars: 5000,
        ..Default::default()
    })
    .await;
    let mut events = f.runtime.handle().subscribe();
    f.runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    let seen = terminal(&mut events).await;
    assert!(matches!(seen.last(), Some(RuntimeEvent::TurnCompleted)));
    assert_actual_requests(&f, &seen, true);
    assert!(
        f.context
            .queries
            .lock()
            .unwrap()
            .iter()
            .any(|preview| preview.required_budget_miss)
    );
    f.runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn provider_continuation_is_priced_in_actual_repacking_without_tool_replay() {
    let f = fixture(Config {
        catalog: false,
        body_chars: 1500,
        continuation_bytes: 10000,
        final_round: 10,
        ..Default::default()
    })
    .await;
    let mut events = f.runtime.handle().subscribe();
    f.runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    let events = terminal(&mut events).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, RuntimeEvent::TurnCompleted))
    );
    assert_eq!(f.model.calls.load(Ordering::SeqCst), 11);
    assert_actual_requests(&f, &events, true);
    assert!(
        f.model
            .requests
            .lock()
            .unwrap()
            .iter()
            .skip(1)
            .all(|request| request.metadata["provider_continuation"]["items"]
                .as_u64()
                .unwrap()
                > 0)
    );
    f.runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn real_external_catalog_repacking_keeps_the_next_decision_within_its_original_input_budget()
{
    let f = fixture(Config::default()).await;
    let mut events = f.runtime.handle().subscribe();
    f.runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    let seen = terminal(&mut events).await;
    assert!(
        matches!(seen.last(), Some(RuntimeEvent::TurnCompleted)),
        "unexpected terminal after {} requests: {:?}",
        f.model.calls.load(Ordering::SeqCst),
        seen.last()
    );
    assert_eq!(f.model.calls.load(Ordering::SeqCst), 16);
    let rounds: Vec<_> = seen
        .iter()
        .filter_map(|event| match event {
            RuntimeEvent::ModelStarted { model_round, .. } => Some(*model_round),
            _ => None,
        })
        .collect();
    assert_eq!(
        rounds,
        (1..=16).collect::<Vec<_>>(),
        "preview backoff must not consume another decision"
    );
    assert_eq!(
        seen.iter()
            .filter(|event| matches!(
                event,
                RuntimeEvent::ModelUsed {
                    role: ModelCallRole::Main,
                    ..
                }
            ))
            .count(),
        16
    );
    assert_actual_requests(&f, &seen, true);
    assert!(
        f.context.queries.lock().unwrap().len() > 16,
        "must exercise actual rematerialization, not only the old pre-pass"
    );
    assert_eq!(f.context.acks.lock().unwrap().len(), 16);
    assert!(
        f.runtime
            .checkpoint()
            .await
            .unwrap()
            .tasks
            .completed
            .is_empty()
    );
    f.runtime.shutdown().await.unwrap();
}
#[tokio::test]
async fn required_budget_miss_gets_more_space_without_deleting_the_required_body() {
    let f = fixture(Config {
        required_chars: 5000,
        ..Default::default()
    })
    .await;
    let mut events = f.runtime.handle().subscribe();
    f.runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    let seen = terminal(&mut events).await;
    assert!(
        matches!(seen.last(), Some(RuntimeEvent::TurnCompleted)),
        "{:?}",
        seen.last()
    );
    assert_actual_requests(&f, &seen, true);
    {
        let q = f.context.queries.lock().unwrap();
        assert!(
            q.iter().any(|p| p.required_budget_miss),
            "fixture must exercise engine BudgetExcluded, not unavailable evidence"
        );
        assert!(
            q.windows(2)
                .any(|p| p[0].calls == p[1].calls && p[1].budget > p[0].budget)
        );
    }
    f.runtime.shutdown().await.unwrap();
}
#[tokio::test]
async fn ordinary_small_input_materializes_once_per_decision() {
    let f = fixture(Config {
        catalog: false,
        body_chars: 100,
        final_round: 2,
        ..Default::default()
    })
    .await;
    let mut events = f.runtime.handle().subscribe();
    f.runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    let seen = terminal(&mut events).await;
    assert!(matches!(seen.last(), Some(RuntimeEvent::TurnCompleted)));
    assert_actual_requests(&f, &seen, true);
    assert_eq!(f.context.queries.lock().unwrap().len(), 3);
    assert_eq!(f.context.acks.lock().unwrap().len(), 3);
    f.runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn task_notes_yield_to_required_evidence_in_a_tight_provider_window() {
    let f = fixture(Config {
        catalog: false,
        final_round: 0,
        window: 2650,
        reserve: 512,
        required_chars: 3200,
        ..Default::default()
    })
    .await;
    let mut cp = f.runtime.checkpoint().await.unwrap();
    let task = cp
        .tasks
        .tasks
        .iter_mut()
        .find(|task| Some(task.id) == cp.current_task_id)
        .unwrap();
    let notes = (0..4)
        .map(|i| TaskNote {
            task_id: task.id,
            id: format!("older-note-{i}"),
            revision: 1,
            kind: TaskNoteKind::Finding,
            text: format!("OPTIONAL_NOTES_FIXTURE_{} {}", i, "x".repeat(174)),
            directive_revision: task.resume.directive_revision,
            basis: None,
            evidence: (0..4)
                .map(|j| TaskNoteEvidence {
                    run_id: cp.run_metadata.run_id,
                    turn_id: TurnId::new(),
                    call_id: format!("saved-{i}-{j}-{}", "x".repeat(62)),
                    tool: "probe.observe".into(),
                    ok: true,
                    failure: None,
                    summary: "y".repeat(100),
                    output_digest: ContentDigest::sha256_bytes(b"previous observation"),
                    artifact_ref: None,
                    resources: vec![],
                    absent_path: None,
                    observed_body: None,
                    verification: None,
                })
                .collect(),
        })
        .collect::<Vec<_>>();
    task.resume.task_notes = serde_json::from_value(json!({"entries":notes})).unwrap();
    f.runtime.restore(cp).await.unwrap();

    let mut events = f.runtime.handle().subscribe();
    f.runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    let seen = terminal(&mut events).await;
    assert!(
        matches!(seen.last(), Some(RuntimeEvent::TurnCompleted)),
        "{:?}",
        seen.last()
    );
    {
        let requests = f.model.requests.lock().unwrap();
        let request = &requests[0];
        assert!(
            request
                .messages
                .iter()
                .any(|m| m.content.contains(&f.required)),
            "pinned evidence must reach the actual model request"
        );
        assert!(
            request
                .messages
                .iter()
                .all(|m| m.name.as_deref() != Some("task_notes"))
        );
    }
    assert!(!f.context.queries.lock().unwrap()[0].required_budget_miss);
    let after = serde_json::to_value(f.runtime.checkpoint().await.unwrap()).unwrap();
    assert_eq!(
        after["tasks"]["tasks"][0]["resume"]["task_notes"]["entries"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    f.runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_mismatched_tool_result_cannot_write_task_notes() {
    let f = fixture(Config {
        catalog: false,
        mismatched_note_result: true,
        body_chars: 100,
        final_round: 2,
        ..Default::default()
    })
    .await;
    let mut events = f.runtime.handle().subscribe();
    f.runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    let seen = terminal(&mut events).await;
    assert!(matches!(seen.last(), Some(RuntimeEvent::TurnCompleted)));
    assert!(seen.iter().any(|event| matches!(event, RuntimeEvent::ToolFinished {output, ..}
        if output.call_id == "read-1" && !output.ok && output.metadata["refused"] == "task_note_binding")));
    assert!(
        !seen
            .iter()
            .any(|event| matches!(event, RuntimeEvent::TaskNoteRecorded { .. }))
    );
    assert!(
        f.runtime.checkpoint().await.unwrap().tasks.tasks[0]
            .resume
            .task_notes
            .is_empty()
    );
    f.runtime.shutdown().await.unwrap();
}
#[tokio::test]
async fn irreducible_fixed_input_still_fails_without_calling_the_provider() {
    let f = fixture(Config {
        catalog: false,
        window: 512,
        reserve: 384,
        ..Default::default()
    })
    .await;
    let mut events = f.runtime.handle().subscribe();
    f.runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    let seen = terminal(&mut events).await;
    assert!(matches!(
        seen.last(),
        Some(RuntimeEvent::TurnFailed {
            class: RuntimeFailureClass::InputBudget,
            ..
        })
    ));
    assert_eq!(f.model.calls.load(Ordering::SeqCst), 0);
    assert!(f.tools.calls.lock().unwrap().is_empty());
    assert!(f.context.acks.lock().unwrap().is_empty());
    assert_eq!(f.context.queries.lock().unwrap().len(), 1);
    let cp = f.runtime.checkpoint().await.unwrap();
    assert!(cp.tasks.completed.is_empty());
    assert_eq!(cp.context["focus"]["current_query"], DIRECTIVE);
    f.runtime.shutdown().await.unwrap();
}
#[tokio::test]
async fn cancelling_a_repack_preview_joins_it_and_continues_same_task_without_replay() {
    let f = fixture(Config::default()).await;
    f.context.gate_repack.store(true, Ordering::SeqCst);
    let task = f.runtime.checkpoint().await.unwrap().current_task_id;
    let mut events = f.runtime.handle().subscribe();
    f.runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), f.context.entered.notified())
        .await
        .expect("must reach an actual budget re-preview");
    let calls = f.model.calls.load(Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(1), f.runtime.handle().status_snapshot())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), f.runtime.handle().cancel_turn())
            .await
            .unwrap()
            .unwrap(),
        TurnCancelAck::Cancelled { .. }
    ));
    assert!(f.context.dropped.load(Ordering::SeqCst));
    assert_eq!(f.model.calls.load(Ordering::SeqCst), calls);
    assert_eq!(f.context.acks.lock().unwrap().len(), calls);
    let cp = f.runtime.checkpoint().await.unwrap();
    assert_eq!(cp.current_task_id, task);
    assert!(cp.tasks.completed.is_empty());
    let mut resumed = f.runtime.handle().subscribe();
    f.runtime.handle().continue_active_task().await.unwrap();
    let seen = terminal(&mut resumed).await;
    assert!(
        matches!(seen.last(), Some(RuntimeEvent::TurnCompleted)),
        "{:?}",
        seen.last()
    );
    let mut all = Vec::new();
    while let Ok(envelope) = events.try_recv() {
        all.push(envelope.event);
    }
    assert_eq!(
        all.iter()
            .filter(|event| matches!(event, RuntimeEvent::TurnCancelled { .. }))
            .count(),
        1
    );
    assert_actual_requests(&f, &all, true);
    assert_eq!(f.runtime.checkpoint().await.unwrap().current_task_id, task);
    f.runtime.shutdown().await.unwrap();
}
#[tokio::test]
async fn a_failed_repack_preview_fences_instead_of_retrying_model_or_tools() {
    let f = fixture(Config::default()).await;
    f.context.fail_repack.store(true, Ordering::SeqCst);
    let mut events = f.runtime.handle().subscribe();
    f.runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    let seen = terminal(&mut events).await;
    assert!(matches!(seen.last(), Some(RuntimeEvent::RecoveryRequired)));
    let calls = f.model.calls.load(Ordering::SeqCst);
    assert!(calls > 0 && calls < 16);
    assert_eq!(f.context.acks.lock().unwrap().len(), calls);
    assert_eq!(f.tools.calls.lock().unwrap().len(), calls);
    assert!(matches!(
        f.runtime.handle().continue_active_task().await,
        Err(AgentError::RecoveryRequired(_))
    ));
    assert_eq!(f.model.calls.load(Ordering::SeqCst), calls);
    f.runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn shortened_protocol_tail_rebuilds_visible_windows_before_the_final_ack() {
    let f = fixture(Config {
        file_reads: true,
        body_chars: 1500,
        window: 5000,
        ..Default::default()
    })
    .await;
    let mut events = f.runtime.handle().subscribe();
    f.runtime
        .handle()
        .user_message(DIRECTIVE.into())
        .await
        .unwrap();
    let seen = terminal(&mut events).await;
    assert!(
        matches!(seen.last(), Some(RuntimeEvent::TurnCompleted)),
        "{:?}; packing diagnostics: {:?}",
        seen.last(),
        seen.iter()
            .filter(|event| matches!(
                event,
                RuntimeEvent::Warning { .. } | RuntimeEvent::Failure { .. }
            ))
            .collect::<Vec<_>>()
    );
    assert_actual_requests(&f, &seen, true);
    {
        let q = f.context.queries.lock().unwrap();
        let acks = f.context.acks.lock().unwrap();
        let requests = f.model.requests.lock().unwrap();
        assert!(
            q.windows(2)
                .any(|p| p[0].calls == p[1].calls && p[0].visible_windows != p[1].visible_windows),
            "shortened history must change query visibility for actual fs.read windows"
        );
        for (request, ack) in requests.iter().zip(acks.iter()) {
            let preview = q
                .iter()
                .find(|p| p.materialization_id == ack.materialization_id)
                .unwrap();
            // The preview prices the retained protocol. Final assembly can
            // also restore an exact body when spare input capacity remains.
            let mut delivered = Vec::new();
            for n in 0..f.model.config.final_round {
                let body = format!("OBSERVATION_{n}: {}", "x".repeat(f.model.config.body_chars));
                if request.messages.iter().any(|message| {
                    (message.role == ModelRole::Tool
                        || message.content.starts_with("RESTORED TURN BODIES"))
                        && message.content.contains(&body)
                }) {
                    delivered.push(format!("file-{n}.txt@fixture-revision-{n}"));
                }
            }
            let mut acknowledged = ack
                .file_body_windows
                .iter()
                .map(|window| {
                    assert!(window.complete && window.covers_file);
                    assert_eq!((window.start_line, window.end_line), (Some(1), Some(1)));
                    format!("{}@{}", window.path, window.revision.as_deref().unwrap())
                })
                .collect::<Vec<_>>();
            delivered.sort_unstable();
            acknowledged.sort_unstable();
            assert_eq!(
                delivered, acknowledged,
                "ACK must match the sent protocol and restored bodies"
            );
            assert_eq!(
                q.iter()
                    .rfind(|p| p.calls == preview.calls)
                    .unwrap()
                    .materialization_id,
                ack.materialization_id,
                "discarded preview cannot receive consumption ACK"
            );
        }
    }
    f.runtime.shutdown().await.unwrap();
}
