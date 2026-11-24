//! Long dependency chain, real workspace effects, host verification and durable
//! model-proposed completion. Live calls are opt-in through a bounded relay.
use agent_compose::{ComposeConfig, HostToolPolicyRegistry, compose_with_prompt_layout};
use agent_contracts::*;
use agent_core::{PolicyApprovalGate, TaskApprovalGate};
use agent_runtime::{AnchorPatch, AutonomousExecutionPolicy};
use agent_workspace::{Workspace, WorkspaceOutputBroker};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use provider_openai::{
    ChatThinkingMode, OpenAiCallObserver, OpenAiConfig, OpenAiProtocol, OpenAiProvider,
    SamplingPolicy, WireRequestObservation, WireResponseObservation,
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tool_runtime::{
    BuiltinToolDispatcher, ToolLifecycleConfig, VerificationRecipe, VerificationRecipes,
};

const NODES: usize = 24;
const RECIPE: &str = "chain.report";
const ALLOWED: [&str; 8] = [
    "fs.read",
    "fs.write",
    "verify.run",
    "task.manage",
    "task.complete",
    "context.manage",
    "artifact.read",
    "capability.manage",
];
const CHECKER: &str = r#"import json,sys
from pathlib import Path
try:
    actual=json.loads(Path(sys.argv[1]).read_text(encoding='utf-8'))
    expected=json.loads(Path(sys.argv[2]).read_text(encoding='utf-8'))
    rows=[json.loads(line) for line in Path(sys.argv[3]).read_text(encoding='utf-8').splitlines() if line]
    seen={row['index'] for row in rows if row.get('ok')}
    shape=isinstance(actual,list) and all(isinstance(row,dict) and type(row.get('index')) is int and type(row.get('value')) is str for row in actual)
    ok=shape and actual==expected and seen==set(range(len(expected)))
    mismatch=[i for i in range(len(expected)) if not isinstance(actual,list) or i>=len(actual) or actual[i]!=expected[i]]
    print(json.dumps({'passed':ok,'expected_count':len(expected),'actual_count':len(actual) if isinstance(actual,list) else None,'unread_indices':sorted(set(range(len(expected)))-seen),'mismatch_indices':mismatch}))
except Exception:
    ok=False
    print(json.dumps({'passed':False,'error':'invalid report or source audit'}))
sys.exit(0 if ok else 1)
"#;

struct Chain {
    rows: Vec<Value>,
    cursors: Vec<String>,
    failed_once: AtomicBool,
    fetches: Mutex<Vec<Value>>,
    audit: PathBuf,
}
impl Chain {
    fn new(private: &Path, nonce: &str, nodes: usize) -> Self {
        let rows=(0..nodes).map(|index|json!({"index":index,"value":ContentDigest::sha256_bytes(format!("{nonce}/value/{index}").as_bytes()).to_string()[..16]})).collect();
        let cursors = (0..nodes)
            .map(|index| {
                ContentDigest::sha256_bytes(format!("{nonce}/cursor/{index}").as_bytes())
                    .to_string()[..16]
                    .to_owned()
            })
            .collect();
        let audit = private.join("fetches.jsonl");
        std::fs::write(&audit, "").unwrap();
        Self {
            rows,
            cursors,
            failed_once: AtomicBool::new(false),
            fetches: Mutex::new(Vec::new()),
            audit,
        }
    }
    fn spec() -> ToolSpec {
        ToolSpec{name:"chain.fetch".into(),description:"Read one immutable source record by opaque cursor; follow next_cursor until null. Temporary errors are safe to retry.".into(),input_schema:json!({"type":"object","properties":{"cursor":{"type":"string","minLength":16,"maxLength":16}},"required":["cursor"],"additionalProperties":false}),risk:ToolRisk::ReadOnly,..Default::default()}
    }
    fn fetch(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        let cursor = request.call.arguments["cursor"].as_str().unwrap_or("");
        let index = self
            .cursors
            .iter()
            .position(|candidate| candidate == cursor);
        let transient = index == Some(7) && !self.failed_once.swap(true, Ordering::SeqCst);
        let ok = index.is_some() && !transient;
        let body = if transient {
            json!({"error":"temporary_unavailable","retryable":true,"cursor":cursor,"side_effects":"none"})
        } else if let Some(index) = index {
            json!({"record":self.rows[index],"next_cursor":self.cursors.get(index+1),"total_records":self.rows.len()})
        } else {
            json!({"error":"unknown_cursor","retryable":false,"side_effects":"none"})
        };
        let row = json!({"call_id":request.call.id,"index":index,"cursor":cursor,"ok":ok,"transient":transient});
        let mut fetches = self.fetches.lock().unwrap();
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&self.audit)
            .map_err(|error| AgentError::Tool(error.to_string()))?;
        let mut line =
            serde_json::to_vec(&row).map_err(|error| AgentError::Tool(error.to_string()))?;
        line.push(b'\n');
        file.write_all(&line)
            .map_err(|error| AgentError::Tool(error.to_string()))?;
        fetches.push(row);
        Ok(ToolOutcome::Value(
            ToolOutput {
                call_id: request.call.id,
                tool_name: request.call.name,
                ok,
                summary: if ok {
                    format!("source record {} read", index.unwrap())
                } else {
                    "readonly source unavailable".into()
                },
                model_content: body.to_string(),
                artifact_ref: None,
                metadata: json!({}),
            }
            .with_native_execution_facts(ToolExecutionFacts::empty().with_mutation_bound(false)),
        ))
    }
}
struct Tools {
    inner: Arc<BuiltinToolDispatcher>,
    chain: Arc<Chain>,
}
impl Tools {
    fn allowed(name: &str) -> bool {
        name == "chain.fetch" || ALLOWED.contains(&name)
    }
}
#[async_trait::async_trait]
impl ToolDispatcher for Tools {
    fn specs(&self) -> Vec<ToolSpec> {
        let mut specs = self
            .inner
            .specs()
            .into_iter()
            .filter(|spec| Self::allowed(&spec.name))
            .collect::<Vec<_>>();
        specs.push(Chain::spec());
        specs
    }
    fn snapshot(&self) -> ToolSurfaceSnapshot {
        let mut snapshot = self.inner.snapshot();
        snapshot.specs.retain(|spec| Self::allowed(&spec.name));
        snapshot.specs.push(Chain::spec());
        snapshot
    }
    fn catalog(&self) -> Vec<ToolCatalogEntry> {
        let mut rows = self
            .inner
            .catalog()
            .into_iter()
            .filter(|row| Self::allowed(&row.name))
            .collect::<Vec<_>>();
        rows.push(ToolCatalogEntry {
            name: "chain.fetch".into(),
            state: ToolLifecycle::Loaded,
            owner: "fixture-host".into(),
            description: Chain::spec().description,
            risk: ToolRisk::ReadOnly,
            roles: Vec::new(),
        });
        rows
    }
    fn inspect_tool(&self, name: &str) -> Option<ToolSpec> {
        if name == "chain.fetch" {
            Some(Chain::spec())
        } else if Self::allowed(name) {
            self.inner.inspect_tool(name)
        } else {
            None
        }
    }
    fn load_tool(&self, name: &str) -> AgentResult<()> {
        if name == "chain.fetch" {
            Ok(())
        } else if Self::allowed(name) {
            self.inner.load_tool(name)
        } else {
            Err(AgentError::InvalidRequest(
                "tool outside fixture scope".into(),
            ))
        }
    }
    fn load_tool_for_lease(&self, name: &str) -> AgentResult<()> {
        self.load_tool(name)
    }
    fn unload_tool(&self, name: &str) -> AgentResult<()> {
        if name == "chain.fetch" {
            Err(AgentError::InvalidRequest(
                "source is required by this task".into(),
            ))
        } else if Self::allowed(name) {
            self.inner.unload_tool(name)
        } else {
            Err(AgentError::InvalidRequest(
                "tool outside fixture scope".into(),
            ))
        }
    }
    fn may_omit_from_round(&self, name: &str) -> bool {
        name != "chain.fetch" && self.inner.may_omit_from_round(name)
    }
    fn gc(&self, roots: &[String]) {
        self.inner.gc(roots);
    }
    fn reconcile_leases(&self, roots: &[String]) -> ToolLeaseReconcileReport {
        self.inner.reconcile_leases(roots)
    }
    fn loaded_surface_bytes(&self) -> usize {
        self.inner.loaded_surface_bytes()
    }
    fn execution_attribution(&self, call: &ToolCall) -> ToolExecutionAttribution {
        if call.name == "chain.fetch" {
            ToolExecutionAttribution::bounded(
                ToolExecutionPurpose::Observe,
                Vec::<String>::new(),
                VerificationReuse::None,
            )
        } else {
            self.inner.execution_attribution(call)
        }
    }
    fn execution_facts(&self, output: &ToolOutput) -> ToolExecutionFacts {
        if output.tool_name == "chain.fetch" {
            output.native_execution_facts().unwrap_or_default()
        } else {
            self.inner.execution_facts(output)
        }
    }
    fn verification_equivalent(&self, a: (&str, &str), b: (&str, &str)) -> bool {
        self.inner.verification_equivalent(a, b)
    }
    fn verification_coverage_declarations(&self) -> Vec<VerificationCoverageDeclaration> {
        self.inner.verification_coverage_declarations()
    }
    async fn shutdown(&self) -> AgentResult<()> {
        self.inner.shutdown().await
    }
    async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        if request.call.name == "chain.fetch" {
            return self.chain.fetch(request);
        }
        if !Self::allowed(&request.call.name)
            || matches!(request.call.name.as_str(), "fs.read" | "fs.write")
                && request.call.arguments["path"] != "report.json"
        {
            return Err(AgentError::InvalidRequest(
                "only report.json and the declared source/verifier are in this task scope".into(),
            ));
        }
        self.inner.execute(request).await
    }
}

#[derive(Default)]
struct Observer(Mutex<Vec<WireRequestObservation>>);
impl OpenAiCallObserver for Observer {
    fn on_request(&self, row: WireRequestObservation) {
        self.0.lock().unwrap().push(row);
    }
    fn on_response(&self, _row: WireResponseObservation) {}
}
struct Measured {
    provider: OpenAiProvider,
    calls: Mutex<Vec<Value>>,
}
#[async_trait::async_trait]
impl ModelTransport for Measured {
    fn capabilities(&self) -> ModelCapabilities {
        self.provider.capabilities()
    }
    fn cache_capabilities(&self) -> Option<ModelCacheCapabilities> {
        self.provider.cache_capabilities()
    }
    fn cumulative_budget_feedback(&self) -> Option<CumulativeBudgetFeedback> {
        self.provider.cumulative_budget_feedback()
    }
    fn prepare_request(&self, request: &mut ModelRequest) -> AgentResult<()> {
        self.provider.prepare_request(request)
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        self.complete_stream(request, &NullSink).await
    }
    async fn complete_stream(
        &self,
        request: ModelRequest,
        sink: &dyn ModelEventSink,
    ) -> AgentResult<ModelOutput> {
        let metadata = request.metadata.clone();
        let observer = Observer::default();
        let started = Instant::now();
        let result = self
            .provider
            .complete_stream_observed(request, sink, &observer)
            .await;
        let mut row = json!({"elapsed_ms":started.elapsed().as_millis(),"operation_id":metadata["operation_id"],"task_id":metadata["task_id"],"generation":metadata["generation"],"model_round":metadata["model_round"],"wire":*observer.0.lock().unwrap()});
        match &result {
            Ok(output) => {
                row["usage"] = json!(output.usage);
                row["tool_call_count"] = json!(output.tool_calls.len());
            }
            Err(error) => {
                row["error"] = json!(error.to_string());
                row["usage"] = json!(error.reported_usage());
            }
        }
        self.calls.lock().unwrap().push(row);
        result
    }
}
struct NullSink;
#[async_trait::async_trait]
impl ModelEventSink for NullSink {
    async fn on_chunk(&self, _chunk: ModelChunk) -> AgentResult<()> {
        Ok(())
    }
}
fn provider(endpoint: String, credential: String) -> OpenAiProvider {
    OpenAiProvider::with_client(
        OpenAiConfig {
            api_key: credential,
            base_url: endpoint,
            model: "deepseek-flash".into(),
            protocol: OpenAiProtocol::ChatCompletions,
            max_output_tokens: 2048,
            context_window: Some(32768),
            timeout: Duration::from_secs(75),
            send_stream_options: true,
            send_max_tokens: true,
            max_stream_bytes: 2 * 1024 * 1024,
            sampling: SamplingPolicy::ProviderDefault,
        },
        reqwest::Client::builder().no_proxy().build().unwrap(),
    )
    .with_chat_thinking(ChatThinkingMode::Disabled)
    .unwrap()
    .with_cache_capabilities(Some(ModelCacheCapabilities {
        mechanism: CacheMechanism::AutomaticPrefix,
        usage_reporting: CacheUsageReporting::Read,
    }))
    .unwrap()
    .with_cumulative_budget_feedback(true)
    .unwrap()
}

struct Setup {
    root: PathBuf,
    workspace: Workspace,
    chain: Arc<Chain>,
    recipes: Arc<VerificationRecipes>,
    policies: Arc<HostToolPolicyRegistry>,
    tools: Arc<Tools>,
    gate: Arc<TaskApprovalGate>,
    private_hashes: Value,
}
async fn setup(root: &Path, nonce: &str) -> Setup {
    setup_nodes(root, nonce, NODES).await
}

async fn setup_nodes(root: &Path, nonce: &str, nodes: usize) -> Setup {
    let public = root.join("workspace");
    let private = root.join("private");
    std::fs::create_dir_all(&public).unwrap();
    std::fs::create_dir_all(&private).unwrap();
    std::fs::write(public.join("report.json"), "[]\n").unwrap();
    let chain = Arc::new(Chain::new(&private, nonce, nodes));
    let expected = private.join("expected.json");
    std::fs::write(&expected, serde_json::to_vec(&chain.rows).unwrap()).unwrap();
    let checker = private.join("verify.py");
    std::fs::write(&checker, CHECKER).unwrap();
    let workspace = Workspace::open(&public).await.unwrap();
    let python = tool_runtime::resolve_python_interpreter(&[]).unwrap();
    let argv = python.command_argv([
        "-I".to_owned(),
        checker.to_string_lossy().into_owned(),
        public.join("report.json").to_string_lossy().into_owned(),
        expected.to_string_lossy().into_owned(),
        chain.audit.to_string_lossy().into_owned(),
    ]);
    let revision = ContentDigest::sha256_bytes(
        &serde_json::to_vec(&json!({"checker":CHECKER,"expected":chain.rows})).unwrap(),
    )
    .to_string();
    let recipe = VerificationRecipe::new(
        RECIPE,
        "Verify report.json exactly matches all source records and every source page was read",
        revision,
        argv.clone(),
    )
    .unwrap()
    .with_exact_current_world_reuse()
    .with_exact_inputs(vec!["report.json".into()])
    .unwrap()
    .with_coverage_domain("chain-delivery")
    .unwrap();
    let recipes = Arc::new(
        VerificationRecipes::new(vec![recipe])
            .unwrap()
            .with_domains(vec![tool_runtime::VerificationCoverageDomain {
                domain_id: "chain-delivery".into(),
                declaration_revision: 1,
                members: vec![RECIPE.into()],
            }])
            .unwrap(),
    );
    let policies =
        Arc::new(HostToolPolicyRegistry::with_builtins_and_verification(&recipes).unwrap());
    let lifecycle = ToolLifecycleConfig {
        always_loaded: ALLOWED.iter().map(|name| (*name).to_owned()).collect(),
        ..Default::default()
    };
    let inner = Arc::new(BuiltinToolDispatcher::with_config_and_verification_recipes(
        workspace.clone(),
        lifecycle,
        (*recipes).clone(),
    ));
    let tools = Arc::new(Tools {
        inner,
        chain: chain.clone(),
    });
    let gate = Arc::new(
        TaskApprovalGate::new(Arc::new(PolicyApprovalGate::read_only()))
            .with_host_policies(policies.clone()),
    );
    gate.grant(StandingGrant {
        id: "report-only".into(),
        risk: ToolRisk::WorkspaceWrite,
        target: GrantTarget {
            workspace_path_prefix: Some("report.json".into()),
            ..Default::default()
        },
        constraint: GrantConstraint {
            max_content_bytes: Some(32768),
            ..Default::default()
        },
        expires_at_ms: u64::MAX,
    })
    .await
    .unwrap();
    gate.grant(StandingGrant {
        id: "fixed-verifier".into(),
        risk: ToolRisk::ProcessExecution,
        target: GrantTarget {
            exec_argv_prefix: Some(argv),
            ..Default::default()
        },
        constraint: GrantConstraint {
            max_runs: Some(4),
            ..Default::default()
        },
        expires_at_ms: u64::MAX,
    })
    .await
    .unwrap();
    let private_hashes = json!({"expected":ContentDigest::sha256_bytes(&std::fs::read(expected).unwrap()),"checker":ContentDigest::sha256_bytes(CHECKER.as_bytes())});
    Setup {
        root: root.to_owned(),
        workspace,
        chain,
        recipes,
        policies,
        tools,
        gate,
        private_hashes,
    }
}
fn save(path: Option<&Path>, report: &Value) {
    if let Some(path) = path {
        std::fs::write(path, serde_json::to_vec_pretty(report).unwrap()).unwrap();
    }
}
async fn execute(
    setup: Setup,
    model: Arc<dyn ModelTransport>,
    measured: Option<Arc<Measured>>,
    report_path: Option<&Path>,
    autonomous: bool,
) -> Value {
    let context = Arc::new(SimpleContextEngine::new(SimpleContextConfig {
        context_store_dir: Some(setup.workspace.state_dir().join("context")),
        ..Default::default()
    }));
    let journal = Arc::new(
        agent_storage::FileEventJournal::open(setup.workspace.state_dir().join("traces"))
            .await
            .unwrap(),
    );
    let mut config = ComposeConfig::product_baseline(
        setup.workspace.clone(),
        context,
        model,
        setup.gate.clone(),
        setup.tools.clone(),
    );
    config.capability_aware = false;
    config.host_death_watchdog = false;
    let (decision_limit, duration_ms) = if measured.is_some() {
        let decisions = std::env::var("LONG_CHAIN_DECISION_LIMIT")
            .ok()
            .map(|value| value.parse::<usize>().unwrap())
            .unwrap_or(64);
        let duration = std::env::var("LONG_CHAIN_DEADLINE_MS")
            .ok()
            .map(|value| value.parse::<u64>().unwrap())
            .unwrap_or(1_500_000);
        assert!((1..=64).contains(&decisions) && (1..=1_500_000).contains(&duration));
        (decisions, duration)
    } else {
        ((setup.chain.rows.len() + 16).max(64), 1_500_000)
    };
    config.max_tool_rounds = Some(decision_limit);
    config.journal = Some(journal);
    config.host_policies = Some(setup.policies.clone());
    config.artifact_store = Some(Arc::new(setup.workspace.clone()));
    config.output_broker = Some(Arc::new(WorkspaceOutputBroker::new(Arc::new(
        setup.workspace.clone(),
    ))));
    config.effect_reservation_journal = Some(
        setup
            .workspace
            .state_dir()
            .join("authority/broker-reservations.jsonl"),
    );
    config.verification_recipes = Some(setup.recipes.clone());
    config.project_proof_refresh = true;
    let runtime = compose_with_prompt_layout(config, PromptLayout::ProtocolBeforeContext)
        .await
        .unwrap();
    runtime.instance.start().await.unwrap();
    if autonomous {
        runtime
            .handle()
            .enable_autonomous_execution_until_verified_completion(AutonomousExecutionPolicy {
                max_final_reviews: 3,
                max_duration_ms: duration_ms,
            })
            .await
            .unwrap();
    }
    runtime.handle().set_focus("Collect every record from the immutable cursor chain into report.json and complete only after host verification.".into()).await.unwrap();
    let task_id = runtime.handle().list_tasks().await.unwrap()[0].id;
    runtime.handle().patch_task_anchor(task_id,0,AnchorPatch{completion_policy:Some(agent_runtime::task::TaskCompletionPolicy::EvidenceRequired),
        acceptance_criteria:Some(vec![agent_runtime::task::AcceptanceCriterion::declared("report.json exactly contains all source records and all pages were observed",setup.recipes.coverage_declaration("chain-delivery").expect("host domain is registered"))]),..Default::default()}).await.unwrap();
    runtime
        .handle()
        .replace_task_tool_requirements(
            task_id,
            0,
            ["chain.fetch", "fs.write", "verify.run", "task.complete"]
                .into_iter()
                .map(|tool_name| ToolSurfaceRequirement {
                    tool_name: tool_name.into(),
                    demand: ToolSurfaceDemand::MustSurface,
                    reason: "long-chain delivery contract".into(),
                })
                .collect(),
        )
        .await
        .unwrap();
    let nodes = setup.chain.rows.len();
    let prompt = format!(
        "Collect all {nodes} immutable source records. Start with chain.fetch cursor {} and follow next_cursor until null. Write report.json as a JSON array in ascending index order, with exactly index and value for every record. Save progress in report.json as needed so earlier records are not lost. A temporary_unavailable read is safe to retry with the same cursor; do not skip a record. After delivery is complete, run verify.run recipe {RECIPE} and use task.complete only after verification passes. Only report.json writes and the fixed verifier command are granted. No other files or commands are needed.",
        setup.chain.cursors[0]
    );
    let mut events = runtime.subscribe();
    let started = Instant::now();
    runtime.handle().user_message(prompt).await.unwrap();
    let mut report = json!({"identity":"tb210-long-chain-budget-index-20261106","task_id":task_id,"events":[],"private_hashes":setup.private_hashes,"nodes":nodes});
    let mut terminal = false;
    while started.elapsed() < Duration::from_secs(1560) {
        match tokio::time::timeout(Duration::from_secs(10), events.recv()).await {
            Ok(Ok(event)) => {
                let record_progress = matches!(
                    event.event,
                    RuntimeEvent::ModelUsed { .. }
                        | RuntimeEvent::TaskCompleted { .. }
                        | RuntimeEvent::TurnCompleted
                        | RuntimeEvent::TurnFailed { .. }
                        | RuntimeEvent::TurnCancelled { .. }
                        | RuntimeEvent::RecoveryRequired
                );
                let done = matches!(
                    event.event,
                    RuntimeEvent::TurnCompleted
                        | RuntimeEvent::TurnFailed { .. }
                        | RuntimeEvent::TurnCancelled { .. }
                        | RuntimeEvent::RecoveryRequired
                );
                if !event.event.is_live_only() {
                    report["events"]
                        .as_array_mut()
                        .unwrap()
                        .push(serde_json::to_value(&event).unwrap());
                }
                if record_progress {
                    if let Some(model) = &measured {
                        report["model_calls"] = json!(*model.calls.lock().unwrap());
                    }
                    report["fetches"] = json!(*setup.chain.fetches.lock().unwrap());
                    save(report_path, &report);
                }
                if done {
                    terminal = true;
                    break;
                }
            }
            Ok(Err(error)) => {
                report["receiver_error"] = json!(error.to_string());
                break;
            }
            Err(_) => continue,
        }
    }
    report["terminal_observed"] = json!(terminal);
    report["elapsed_ms"] = json!(started.elapsed().as_millis());
    if !terminal {
        let _ = runtime.handle().cancel_turn().await;
    }
    // A committed turn can precede its separate task-completion transaction.
    // Observe the typed idle gate and retain the trailing durable events.
    let settling = Instant::now();
    loop {
        let status = runtime.handle().status_snapshot().await.unwrap();
        if !matches!(
            status.continue_readiness.reason,
            agent_runtime::ContinueReason::CleanupInFlight
                | agent_runtime::ContinueReason::TurnRunning
        ) {
            break;
        }
        if settling.elapsed() > Duration::from_secs(30) {
            report["settlement_wait_timed_out"] = json!(true);
            break;
        }
        if let Ok(Ok(event)) = tokio::time::timeout(Duration::from_millis(20), events.recv()).await
            && !event.event.is_live_only()
        {
            report["events"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::to_value(event).unwrap());
        }
    }
    while let Ok(event) = events.try_recv() {
        if !event.event.is_live_only() {
            report["events"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::to_value(event).unwrap());
        }
    }
    report["settlement_wait_ms"] = json!(settling.elapsed().as_millis());
    let checkpoint = match runtime.checkpoint().await {
        Ok(checkpoint) => checkpoint,
        Err(error) => {
            report["checkpoint_error"] = json!(error.to_string());
            report["quality_ok"] = json!(false);
            report["shutdown_ok"] = json!(runtime.shutdown().await.is_ok());
            save(report_path, &report);
            return report;
        }
    };
    std::fs::write(
        setup.root.join("checkpoint.json"),
        serde_json::to_vec(&checkpoint).unwrap(),
    )
    .unwrap();
    report["completion_records"] = json!(checkpoint.tasks.completed);
    report["task_status"] = json!(
        checkpoint
            .tasks
            .tasks
            .iter()
            .find(|task| task.id == task_id)
            .map(|task| task.status)
    );
    let delivered = std::fs::read(setup.workspace.root().join("report.json")).unwrap();
    report["delivery_sha256"] = json!(ContentDigest::sha256_bytes(&delivered));
    report["delivery_correct"] =
        json!(serde_json::from_slice::<Value>(&delivered).ok() == Some(json!(setup.chain.rows)));
    report["fetches"] = json!(*setup.chain.fetches.lock().unwrap());
    let completed = checkpoint.tasks.completed.iter().any(|record| {
        record.task_id == task_id
            && record.disposition == agent_runtime::task::CompletionDisposition::Verified
    });
    let before = measured
        .as_ref()
        .map(|model| model.calls.lock().unwrap().len());
    if completed {
        runtime.instance.restore(checkpoint).await.unwrap();
        report["completed_survives_restore"] = json!(
            runtime
                .handle()
                .list_tasks()
                .await
                .unwrap()
                .iter()
                .any(|task| task.id == task_id
                    && task.status == agent_runtime::TaskStatus::Completed)
        );
        let continuation = runtime
            .handle()
            .continue_active_task_expecting(Some(task_id))
            .await
            .unwrap();
        report["terminal_reentry_refused"] = json!(matches!(
            continuation,
            agent_runtime::ContinueOutcome::ExpectedTaskMismatch { .. }
        ));
    }
    let snapshot = runtime.handle().status_snapshot().await.unwrap();
    report["cache_diagnostics"] = json!(snapshot.cache_diagnostics);
    report["usage_audit_pending"] = json!(snapshot.usage_audit_pending);
    let shutdown = runtime.shutdown().await;
    report["shutdown_ok"] = json!(shutdown.is_ok());
    if let Err(error) = shutdown {
        report["shutdown_error"] = json!(error.to_string());
    }
    if let Some(model) = &measured {
        report["model_calls"] = json!(*model.calls.lock().unwrap());
        report["no_calls_after_completion"] =
            json!(before == Some(model.calls.lock().unwrap().len()));
    }
    report["verified_completion"] = json!(completed);
    report["quality_ok"] = json!(
        completed
            && report["delivery_correct"] == true
            && report["completed_survives_restore"] == true
            && report["terminal_reentry_refused"] == true
            && report["shutdown_ok"] == true
            && !snapshot.usage_audit_pending
    );
    save(report_path, &report);
    report
}

struct Scripted(Mutex<VecDeque<ToolCall>>);
#[async_trait::async_trait]
impl ModelTransport for Scripted {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(32768),
            max_output_tokens: 2048,
            tool_calls: true,
            ..Default::default()
        }
    }
    async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
        let call = self.0.lock().unwrap().pop_front();
        Ok(ModelOutput {
            content: if call.is_none() {
                "finished".into()
            } else {
                String::new()
            },
            tool_calls: call.into_iter().collect(),
            usage: ModelUsage {
                input_tokens: Some(10),
                output_tokens: Some(1),
                ..Default::default()
            },
            response_state: None,
        })
    }
}
fn call(name: &str, id: impl Into<String>, arguments: Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        arguments,
    }
}
#[tokio::test]
async fn full_chain_recovers_read_failure_commits_delivery_and_verified_completion() {
    const LONG_NODES: usize = 128;
    let directory = tempfile::tempdir().unwrap();
    let setup = setup_nodes(directory.path(), "local-positive", LONG_NODES).await;
    let mut calls = VecDeque::new();
    for index in 0..LONG_NODES {
        calls.push_back(call(
            "chain.fetch",
            format!("fetch-{index}"),
            json!({"cursor":setup.chain.cursors[index]}),
        ));
        if index == 7 {
            calls.push_back(call(
                "chain.fetch",
                "fetch-7-retry",
                json!({"cursor":setup.chain.cursors[index]}),
            ));
        }
    }
    calls.push_back(call(
        "fs.write",
        "delivery",
        json!({"path":"report.json","content":serde_json::to_string(&setup.chain.rows).unwrap()}),
    ));
    calls.push_back(call("verify.run", "verify", json!({"recipe_id":RECIPE})));
    calls.push_back(call(
        "verify.run",
        "verify-identical",
        json!({"recipe_id":RECIPE}),
    ));
    calls.push_back(call(
        "task.manage",
        "review-is-not-completion",
        json!({"base_anchor_revision":2,"execution_disposition":{"kind":"ready_for_review","reason":"verified delivery","evidence_call_ids":["verify"]}}),
    ));
    calls.push_back(call(
        "task.complete",
        "close",
        json!({"summary":"All source records delivered and host verified"}),
    ));
    let report = execute(
        setup,
        Arc::new(Scripted(Mutex::new(calls))),
        None,
        None,
        true,
    )
    .await;
    assert_eq!(report["quality_ok"], true, "{report}");
    assert!(
        report["events"].as_array().unwrap().iter().any(|row| {
            let event = &row["event"];
            event["type"] == "tool_finished"
                && event["output"]["call_id"] == "review-is-not-completion"
                && event["output"]["ok"] == false
                && event["output"]["metadata"]["verified_task_completion_required"] == true
                && event["output"]["model_content"]
                    .as_str()
                    .is_some_and(|text| {
                        text.contains("This execution requires verified durable Task completion")
                    })
        }),
        "{report}"
    );
    let fetches = report["fetches"].as_array().unwrap();
    assert_eq!(
        fetches.iter().filter(|row| row["ok"] == true).count(),
        LONG_NODES
    );
    assert_eq!(
        fetches
            .iter()
            .filter(|row| row["transient"] == true)
            .count(),
        1
    );
    let events = report["events"].as_array().unwrap();
    assert!(events.iter().any(|row| {
        let output = &row["event"]["output"];
        output["call_id"] == "verify-identical"
            && output["metadata"]["verification_pass_reused"] == true
            && output["metadata"]["executed"] == false
    }));
    let timings: Vec<_> = events
        .iter()
        .filter_map(|row| row["event"]["usage"]["runtime_timing"]["elapsed_ms"].as_u64())
        .collect();
    assert!((100..=400).contains(&timings.len()));
    eprintln!(
        "{} main decisions, {} ms model transport, {} ms elapsed, independent completion passed",
        timings.len(),
        timings.iter().sum::<u64>(),
        report["elapsed_ms"]
    );
}
#[tokio::test]
async fn premature_completion_cannot_close_an_invalid_delivery() {
    let directory = tempfile::tempdir().unwrap();
    let setup = setup(directory.path(), "local-negative").await;
    let report = execute(
        setup,
        Arc::new(Scripted(Mutex::new(VecDeque::from([call(
            "task.complete",
            "premature",
            json!({"summary":"unsupported completion claim"}),
        )])))),
        None,
        None,
        false,
    )
    .await;
    assert_eq!(report["verified_completion"], false);
    assert_eq!(report["delivery_correct"], false);
    assert!(report["completion_records"].as_array().unwrap().is_empty());
    assert_eq!(report["shutdown_ok"], true);
}
#[tokio::test]
#[ignore = "real supplier long-chain task only under the explicitly bounded relay"]
async fn bounded_live_long_chain_verified_completion() {
    assert_eq!(std::env::var("LONG_CHAIN_BOUND_RELAY").as_deref(), Ok("1"));
    let endpoint = std::env::var("OPENAI_BASE_URL").unwrap();
    assert!(endpoint.starts_with("http://127.0.0.1:"));
    assert_eq!(
        std::env::var("OPENAI_MODEL").as_deref(),
        Ok("deepseek-flash")
    );
    let path = PathBuf::from(std::env::var("LONG_CHAIN_REPORT").unwrap());
    assert!(!path.exists());
    let root = path.parent().unwrap().join("scenario");
    assert!(!root.exists());
    std::fs::create_dir(&root).unwrap();
    let setup = setup(&root, &RunId::new().to_string()).await;
    let measured = Arc::new(Measured {
        provider: provider(endpoint, std::env::var("OPENAI_API_KEY").unwrap()),
        calls: Mutex::new(Vec::new()),
    });
    let report = execute(setup, measured.clone(), Some(measured), Some(&path), true).await;
    assert_eq!(
        report["quality_ok"], true,
        "see retained report for completion boundaries"
    );
}
