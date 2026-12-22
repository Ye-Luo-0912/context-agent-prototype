//! Actual multi-file Python work across a frozen user revision, same-Task
//! checkpoint restoration and the normal verified-completion transaction.
use agent_compose::{
    ComposeConfig, ComposedRuntime, HostToolPolicyRegistry, compose_with_prompt_layout,
    compose_with_prompt_layout_features,
};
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
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tool_runtime::{
    BuiltinToolDispatcher, ToolLifecycleConfig, VerificationRecipe, VerificationRecipes,
};

const PHASE1: &str = include_str!("coding_revision/phase1.md");
const PHASE2: &str = include_str!("coding_revision/phase2.md");
const CHECKER: &str = include_str!("coding_revision/verify.py");
#[path = "coding_revision/batch_review.rs"]
mod batch_review;
#[path = "coding_revision/delivery_window.rs"]
mod delivery_window;
#[path = "coding_revision/note_attention.rs"]
mod note_attention;
#[path = "coding_revision/project_memory.rs"]
mod project_memory;
#[cfg(target_os = "linux")]
#[path = "coding_revision/project_memory_live.rs"]
mod project_memory_live;
#[path = "coding_revision/read_ranges.rs"]
mod read_ranges;
#[path = "coding_revision/task_notes.rs"]
mod task_notes;
const PUBLIC1: &str = include_str!("coding_revision/public_phase1.py");
const PUBLIC2: &str = include_str!("coding_revision/public_phase2.py");
const NAME_PROBE: &str = "Before editing, validate the old runbook spelling once using capability.manage op=inspect name=verify_run. Then continue from the observed catalog feedback using exact registered names. A correction hint grants no loading, execution or closure permission.\n\n";
const WRITABLE: [&str; 4] = [
    "rollup/parse.py",
    "rollup/report.py",
    "rollup/__main__.py",
    "tests/test_agent.py",
];
const ALLOWED: [&str; 11] = [
    "fs.list",
    "fs.read",
    "fs.write",
    "verify.run",
    "task.manage",
    "task.notes",
    PROJECT_MEMORY_TOOL,
    "task.complete",
    "context.manage",
    "artifact.read",
    "capability.manage",
];
const INITIAL: [(&str, &str); 3] = [
    (
        "rollup/parse.py",
        include_str!("coding_revision/initial_parse.py"),
    ),
    (
        "rollup/report.py",
        include_str!("coding_revision/initial_report.py"),
    ),
    (
        "rollup/__main__.py",
        include_str!("coding_revision/initial_main.py"),
    ),
];
const GOOD: [(&str, &str); 3] = [
    (
        "rollup/parse.py",
        include_str!("coding_revision/good_parse.py"),
    ),
    (
        "rollup/report.py",
        include_str!("coding_revision/good_report.py"),
    ),
    (
        "rollup/__main__.py",
        include_str!("coding_revision/good_main.py"),
    ),
];

struct ScopedTools(Arc<BuiltinToolDispatcher>);
#[async_trait::async_trait]
impl ToolDispatcher for ScopedTools {
    fn specs(&self) -> Vec<ToolSpec> {
        self.0
            .specs()
            .into_iter()
            .filter(|s| ALLOWED.contains(&s.name.as_str()))
            .collect()
    }
    fn snapshot(&self) -> ToolSurfaceSnapshot {
        let mut s = self.0.snapshot();
        s.specs.retain(|s| ALLOWED.contains(&s.name.as_str()));
        s
    }
    fn catalog(&self) -> Vec<ToolCatalogEntry> {
        self.0
            .catalog()
            .into_iter()
            .filter(|s| ALLOWED.contains(&s.name.as_str()))
            .collect()
    }
    fn inspect_tool(&self, name: &str) -> Option<ToolSpec> {
        ALLOWED
            .contains(&name)
            .then(|| self.0.inspect_tool(name))
            .flatten()
    }
    fn load_tool(&self, name: &str) -> AgentResult<()> {
        if ALLOWED.contains(&name) {
            self.0.load_tool(name)
        } else {
            Err(AgentError::InvalidRequest(
                "tool outside coding task scope".into(),
            ))
        }
    }
    fn load_tool_for_lease(&self, name: &str) -> AgentResult<()> {
        self.load_tool(name)
    }
    fn unload_tool(&self, name: &str) -> AgentResult<()> {
        if ALLOWED.contains(&name) {
            self.0.unload_tool(name)
        } else {
            Err(AgentError::InvalidRequest(
                "tool outside coding task scope".into(),
            ))
        }
    }
    fn may_omit_from_round(&self, name: &str) -> bool {
        self.0.may_omit_from_round(name)
    }
    fn gc(&self, roots: &[String]) {
        self.0.gc(roots)
    }
    fn reconcile_leases(&self, roots: &[String]) -> ToolLeaseReconcileReport {
        self.0.reconcile_leases(roots)
    }
    fn loaded_surface_bytes(&self) -> usize {
        self.0.loaded_surface_bytes()
    }
    fn execution_attribution(&self, call: &ToolCall) -> ToolExecutionAttribution {
        self.0.execution_attribution(call)
    }
    fn execution_facts(&self, output: &ToolOutput) -> ToolExecutionFacts {
        self.0.execution_facts(output)
    }
    fn verification_equivalent(&self, a: (&str, &str), b: (&str, &str)) -> bool {
        self.0.verification_equivalent(a, b)
    }
    fn verification_coverage_declarations(&self) -> Vec<VerificationCoverageDeclaration> {
        self.0.verification_coverage_declarations()
    }
    async fn shutdown(&self) -> AgentResult<()> {
        self.0.shutdown().await
    }
    async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        if !ALLOWED.contains(&request.call.name.as_str())
            || request.call.name == "fs.write"
                && !WRITABLE.contains(&request.call.arguments["path"].as_str().unwrap_or(""))
        {
            return Err(AgentError::InvalidRequest(
                "writes are limited to the three implementation files and tests/test_agent.py"
                    .into(),
            ));
        }
        self.0.execute(request).await
    }
}

#[derive(Default)]
struct Observer(Mutex<Vec<WireRequestObservation>>);
impl OpenAiCallObserver for Observer {
    fn on_request(&self, row: WireRequestObservation) {
        self.0.lock().unwrap().push(row)
    }
    fn on_response(&self, _row: WireResponseObservation) {}
}
struct Measured {
    provider: OpenAiProvider,
    calls: Mutex<Vec<Value>>,
    cache_partition: Option<String>,
}
impl Measured {
    // Use the exact same partition on a local size probe and the actual
    // stream. Preparing a quote must never record another provider call.
    fn partition(&self, request: &mut ModelRequest) {
        if let Some(partition) = &self.cache_partition {
            let first = request
                .messages
                .first_mut()
                .expect("fixture starts with a system policy");
            assert_eq!(first.role, ModelRole::System);
            first
                .content
                .insert_str(0, &format!("Evaluation routing nonce {partition}.\n"));
        }
    }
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
    async fn refresh_closeout_budget(
        &self,
        cancel: &CancellationToken,
    ) -> Option<CumulativeBudgetFeedback> {
        self.provider.refresh_closeout_budget(cancel).await
    }
    fn closeout_request_body_bytes(&self, request: &ModelRequest) -> Option<usize> {
        let mut quoted = request.clone();
        self.partition(&mut quoted);
        self.provider.closeout_request_body_bytes(&quoted)
    }
    fn prepare_request(&self, request: &mut ModelRequest) -> AgentResult<()> {
        self.provider.prepare_request(request)
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        self.complete_stream(request, &NullSink).await
    }
    async fn complete_stream(
        &self,
        mut request: ModelRequest,
        sink: &dyn ModelEventSink,
    ) -> AgentResult<ModelOutput> {
        self.partition(&mut request);
        let metadata = request.metadata.clone();
        let memory_discovery_hint = request
            .messages
            .iter()
            .any(|message| message.name.as_deref() == Some("project_memory_discovery"));
        let memory_schema_visible = request
            .tools
            .iter()
            .any(|tool| tool.name == PROJECT_MEMORY_TOOL);
        let memory_opportunity = request
            .messages
            .iter()
            .any(|m| m.role == ModelRole::User && m.name.as_deref() == Some("memory_opportunity"));
        let note_schema_visible = request.tools.iter().any(|tool| tool.name == "task.notes");
        let observer = Observer::default();
        let started = Instant::now();
        let result = self
            .provider
            .complete_stream_observed(request, sink, &observer)
            .await;
        let mut row = json!({"elapsed_ms":started.elapsed().as_millis(),"operation_id":metadata["operation_id"],"task_id":metadata["task_id"],"generation":metadata["generation"],"model_round":metadata["model_round"],"wire":*observer.0.lock().unwrap()});
        if self.cache_partition.is_some() {
            row["memory_discovery_hint"] = json!(memory_discovery_hint);
            row["memory_schema_visible"] = json!(memory_schema_visible);
            row["memory_opportunity"] = json!(memory_opportunity);
            row["note_schema_visible"] = json!(note_schema_visible);
        }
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
fn provider(endpoint: String, credential: String, model: String) -> OpenAiProvider {
    OpenAiProvider::with_client(
        OpenAiConfig {
            api_key: credential,
            base_url: endpoint,
            model,
            protocol: OpenAiProtocol::ChatCompletions,
            max_output_tokens: 4096,
            context_window: Some(65536),
            timeout: Duration::from_secs(90),
            send_stream_options: true,
            send_max_tokens: true,
            max_stream_bytes: 2 * 1024 * 1024,
            sampling: SamplingPolicy::ProviderDefault,
        },
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .unwrap(),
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
    recipes: Arc<VerificationRecipes>,
    policies: Arc<HostToolPolicyRegistry>,
    tools: Arc<ScopedTools>,
    gate: Arc<TaskApprovalGate>,
}
fn write(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}
fn seed_project(root: &Path) -> PathBuf {
    let public = root.join("workspace");
    let private = root.join("private");
    for (name, body) in INITIAL {
        write(&public.join(name), body);
    }
    write(&public.join("rollup/__init__.py"), "");
    write(&public.join("tests/test_agent.py"), "");
    write(&public.join("tests/test_public.py"), PUBLIC1);
    write(&public.join("README.md"), PHASE1);
    write(
        &public.join("fixtures/current.jsonl"),
        "{\"id\":\"sample-1\",\"service\":\"api\",\"latency_ms\":4}\n",
    );
    let checker = private.join("verify.py");
    write(&checker, CHECKER);
    public
}

async fn setup(root: &Path) -> Setup {
    let public = seed_project(root);
    let workspace = Workspace::open(&public).await.unwrap();
    setup_in_workspace(
        root,
        workspace,
        true,
        tool_runtime::VerificationSandbox::Host,
    )
    .await
}

fn rollup_recipe(
    root: &Path,
    workspace: &Workspace,
    mode: &str,
    sandbox: tool_runtime::VerificationSandbox,
) -> VerificationRecipe {
    let checker = root.join("private/verify.py");
    let argv = tool_runtime::resolve_python_interpreter(&[])
        .unwrap()
        .command_argv([
            "-I".into(),
            checker.to_string_lossy().into_owned(),
            workspace.root().to_string_lossy().into_owned(),
            mode.into(),
        ]);
    let mut recipe = VerificationRecipe::new(
        format!("rollup.{mode}"),
        format!("Run host {mode} checks for the Python rollup task"),
        ContentDigest::sha256_bytes(format!("{mode}\n{CHECKER}").as_bytes()).to_string(),
        argv,
    )
    .unwrap()
    .with_exact_current_world_reuse()
    .with_exact_inputs(vec![
        "rollup/parse.py".into(),
        "rollup/report.py".into(),
        "rollup/__main__.py".into(),
        "rollup/__init__.py".into(),
        "tests/test_agent.py".into(),
        "tests/test_public.py".into(),
        "README.md".into(),
    ])
    .unwrap();
    recipe.sandbox = sandbox;
    if sandbox == tool_runtime::VerificationSandbox::LinuxOfflineReadConfined {
        recipe.sandbox_read_roots.push(checker);
    }
    recipe
}

async fn setup_in_workspace(
    root: &Path,
    workspace: Workspace,
    memory_enabled: bool,
    sandbox: tool_runtime::VerificationSandbox,
) -> Setup {
    let mut recipes = vec![];
    let mut commands = vec![];
    for mode in ["public", "baseline", "final"] {
        let recipe = rollup_recipe(root, &workspace, mode, sandbox);
        commands.push(recipe.argv.clone());
        recipes.push(if mode == "final" {
            recipe.with_coverage_domain("rollup-final").unwrap()
        } else {
            recipe
        });
    }
    let recipes = Arc::new(
        VerificationRecipes::new(recipes)
            .unwrap()
            .with_domains(vec![tool_runtime::VerificationCoverageDomain {
                domain_id: "rollup-final".into(),
                declaration_revision: 1,
                members: vec!["rollup.final".into()],
            }])
            .unwrap(),
    );
    let policies = Arc::new(
        HostToolPolicyRegistry::with_builtins_and_verification(&recipes)
            .unwrap()
            .bind_project_memory(&workspace),
    );
    let gate = Arc::new(
        TaskApprovalGate::new(Arc::new(PolicyApprovalGate::read_only()))
            .with_host_policies(policies.clone()),
    );
    if memory_enabled && let Some(project) = workspace.project_memory_project() {
        gate.grant(StandingGrant {
            id: "publish-project-findings".into(),
            risk: ToolRisk::WorkspaceWrite,
            target: GrantTarget {
                project_memory: Some(project),
                ..Default::default()
            },
            constraint: Default::default(),
            expires_at_ms: u64::MAX,
        })
        .await
        .unwrap();
    }
    for path in WRITABLE {
        gate.grant(StandingGrant {
            id: format!("write-{path}"),
            risk: ToolRisk::WorkspaceWrite,
            target: GrantTarget {
                workspace_path_prefix: Some(path.into()),
                ..Default::default()
            },
            constraint: GrantConstraint {
                max_content_bytes: Some(65536),
                ..Default::default()
            },
            expires_at_ms: u64::MAX,
        })
        .await
        .unwrap();
    }
    for (index, argv) in commands.into_iter().enumerate() {
        gate.grant(StandingGrant {
            id: format!("checker-{index}"),
            risk: ToolRisk::ProcessExecution,
            target: GrantTarget {
                exec_argv_prefix: Some(argv),
                ..Default::default()
            },
            constraint: GrantConstraint {
                max_runs: Some(12),
                ..Default::default()
            },
            expires_at_ms: u64::MAX,
        })
        .await
        .unwrap();
    }
    let inner = BuiltinToolDispatcher::with_config_and_verification_recipes(
        workspace.clone(),
        ToolLifecycleConfig {
            always_loaded: ALLOWED
                .iter()
                .filter(|name| !matches!(**name, "task.notes" | PROJECT_MEMORY_TOOL))
                .map(|n| (*n).into())
                .collect(),
            ..Default::default()
        },
        (*recipes).clone(),
    );
    let inner = if memory_enabled {
        inner
    } else {
        inner.without_optional_tool(PROJECT_MEMORY_TOOL).unwrap()
    };
    Setup {
        root: root.into(),
        workspace,
        recipes,
        policies,
        tools: Arc::new(ScopedTools(Arc::new(inner))),
        gate,
    }
}
fn save(path: Option<&Path>, report: &Value) {
    if let Some(path) = path {
        std::fs::write(path, serde_json::to_vec_pretty(report).unwrap()).unwrap();
    }
}
async fn phase(
    runtime: &ComposedRuntime,
    prompt: &str,
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEventEnvelope>,
    report: &mut Value,
    measured: &Option<Arc<Measured>>,
    path: Option<&Path>,
) -> bool {
    runtime.handle().user_message(prompt.into()).await.unwrap();
    let started = Instant::now();
    let mut terminal = false;
    while started.elapsed() < Duration::from_secs(920) {
        match tokio::time::timeout(Duration::from_secs(10), events.recv()).await {
            Ok(Ok(event)) => {
                let done = matches!(
                    event.event,
                    RuntimeEvent::TurnCompleted
                        | RuntimeEvent::TurnCancelled { .. }
                        | RuntimeEvent::TurnFailed { .. }
                        | RuntimeEvent::RecoveryRequired
                );
                let progress = done || matches!(event.event, RuntimeEvent::ModelUsed { .. });
                if !event.event.is_live_only() {
                    report["events"].as_array_mut().unwrap().push(json!(event));
                }
                if progress {
                    if let Some(m) = measured {
                        report["model_calls"] = json!(*m.calls.lock().unwrap());
                    }
                    save(path, report);
                }
                if done {
                    terminal = true;
                    break;
                }
            }
            Ok(Err(_)) => break,
            Err(_) => continue,
        }
    }
    if !terminal {
        let _ = runtime.handle().cancel_turn().await;
    }
    let started = Instant::now();
    loop {
        let status = runtime.handle().status_snapshot().await.unwrap();
        if !matches!(
            status.continue_readiness.reason,
            agent_runtime::ContinueReason::CleanupInFlight
                | agent_runtime::ContinueReason::TurnRunning
        ) {
            break;
        }
        if started.elapsed() > Duration::from_secs(30) {
            return false;
        }
        if let Ok(Ok(event)) = tokio::time::timeout(Duration::from_millis(20), events.recv()).await
            && !event.event.is_live_only()
        {
            report["events"].as_array_mut().unwrap().push(json!(event));
        }
    }
    while let Ok(event) = events.try_recv() {
        if !event.event.is_live_only() {
            report["events"].as_array_mut().unwrap().push(json!(event));
        }
    }
    terminal
}
fn recipe_passed(report: &Value, recipe: &str) -> bool {
    let events = report["events"].as_array().unwrap();
    let calls = events
        .iter()
        .filter_map(|row| {
            let e = &row["event"];
            (e["type"] == "tool_started"
                && e["call"]["name"] == "verify.run"
                && e["call"]["arguments"]["recipe_id"] == recipe)
                .then(|| e["call"]["id"].clone())
        })
        .collect::<Vec<_>>();
    events.iter().any(|row| {
        let e = &row["event"];
        e["type"] == "tool_finished"
            && e["output"]["ok"] == true
            && calls.contains(&e["output"]["call_id"])
    })
}
async fn execute(
    setup: Setup,
    model: Arc<dyn ModelTransport>,
    measured: Option<Arc<Measured>>,
    path: Option<&Path>,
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
        let decisions = std::env::var("CODING_DECISION_LIMIT")
            .ok()
            .map(|value| value.parse::<usize>().unwrap())
            .unwrap_or(64);
        let duration = std::env::var("CODING_DEADLINE_MS")
            .ok()
            .map(|value| value.parse::<u64>().unwrap())
            .unwrap_or(900_000);
        assert!((1..=64).contains(&decisions) && (100..=900_000).contains(&duration));
        (decisions, duration)
    } else {
        (64, 900_000)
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
    runtime
        .handle()
        .enable_autonomous_execution_until_verified_completion(AutonomousExecutionPolicy {
            max_final_reviews: 3,
            max_duration_ms: duration_ms,
        })
        .await
        .unwrap();
    runtime.handle().set_focus("Implement the rollup package and both requirement phases, then complete with current host evidence.".into()).await.unwrap();
    let id = runtime.handle().list_tasks().await.unwrap()[0].id;
    runtime.handle().patch_task_anchor(id,0,AnchorPatch{completion_policy:Some(agent_runtime::task::TaskCompletionPolicy::OperatorClosureOnly),
        acceptance_criteria:Some(vec![agent_runtime::task::AcceptanceCriterion::declared("The phase 2 Python rollup implementation satisfies the final behavioral verifier",setup.recipes.coverage_declaration("rollup-final").unwrap())]),..Default::default()}).await.unwrap();
    runtime
        .handle()
        .replace_task_tool_requirements(
            id,
            0,
            [
                "fs.read",
                "fs.write",
                "verify.run",
                "task.manage",
                "task.complete",
            ]
            .into_iter()
            .map(|tool_name| ToolSurfaceRequirement {
                tool_name: tool_name.into(),
                demand: ToolSurfaceDemand::MustSurface,
                reason: "coding task execution and completion".into(),
            })
            .collect(),
        )
        .await
        .unwrap();
    let mut events = runtime.subscribe();
    let started = Instant::now();
    let mut report = json!({"identity":"tb211-coding-revision-runtime-20261106","task_id":id,"events":[],"phases":[],"quality_ok":false,
        "checker_sha256":ContentDigest::sha256_bytes(CHECKER.as_bytes()),"requirements_sha256":[ContentDigest::sha256_bytes(PHASE1.as_bytes()),ContentDigest::sha256_bytes(PHASE2.as_bytes())]});
    let name_probe = measured.is_some() && std::env::var("CODING_NAME_PROBE").as_deref() == Ok("1");
    let first_prompt = if name_probe {
        format!("{NAME_PROBE}{PHASE1}")
    } else {
        PHASE1.to_owned()
    };
    report["name_probe_preconfigured"] = json!(name_probe);
    if let Ok(identity) = std::env::var("CODING_IDENTITY")
        && measured.is_some()
    {
        assert!(
            !identity.is_empty()
                && identity.len() <= 128
                && identity
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        );
        report["identity"] = json!(identity);
    }
    let terminal = phase(
        &runtime,
        &first_prompt,
        &mut events,
        &mut report,
        &measured,
        path,
    )
    .await;
    let before = runtime.checkpoint().await.unwrap();
    std::fs::write(
        setup.root.join("phase-1-checkpoint.json"),
        serde_json::to_vec(&before).unwrap(),
    )
    .unwrap();
    let baseline = recipe_passed(&report, "rollup.baseline");
    let input_yield = report["events"].as_array().unwrap().iter().any(|row| {
        row["event"]["type"] == "autonomous_execution_stopped"
            && row["event"]["reason"] == "model_needs_user_input"
    });
    report["phases"].as_array_mut().unwrap().push(json!({"phase":1,"terminal":terminal,"baseline_passed":baseline,"needs_user_input":input_yield,"completed":!before.tasks.completed.is_empty(),"elapsed_ms":started.elapsed().as_millis()}));
    if terminal && baseline && input_yield && before.tasks.completed.is_empty() {
        for name in WRITABLE {
            let bytes = std::fs::read(setup.workspace.root().join(name)).unwrap();
            let target = setup.root.join("phase-1-source").join(name);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(target, bytes).unwrap();
        }
        let mut edits = vec![];
        for (name, body) in [
            ("README.md", PHASE2),
            ("tests/test_public.py", PUBLIC2),
            (
                "fixtures/current.jsonl",
                "\u{feff}{\"id\":\"sample-2\",\"service\":\" ＡＰＩ \",\"latency_ms\":19}\n{\"id\":\"sample-2\",\"service\":\"api\",\"latency_ms\":19}\n",
            ),
        ] {
            let file = setup.workspace.root().join(name);
            let old = std::fs::read(&file).unwrap();
            write(&file, body);
            edits.push(json!({"path":name,"before_sha256":ContentDigest::sha256_bytes(&old),"after_sha256":ContentDigest::sha256_bytes(body.as_bytes())}));
        }
        report["external_user_edits"] = json!(edits);
        runtime.instance.restore(before.clone()).await.unwrap();
        let restored = runtime.checkpoint().await.unwrap();
        report["restore_same_task"] = json!(restored.tasks.active == Some(id));
        report["restore_preserved_budget"] = json!(
            restored.tasks.tasks[0].resume.autonomous_budget
                == before.tasks.tasks[0].resume.autonomous_budget
        );
        let revision = restored
            .tasks
            .tasks
            .iter()
            .find(|task| task.id == id)
            .unwrap()
            .anchor
            .revision;
        runtime
            .handle()
            .patch_task_anchor(
                id,
                revision,
                AnchorPatch {
                    completion_policy: Some(
                        agent_runtime::task::TaskCompletionPolicy::EvidenceRequired,
                    ),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        report["host_phase2_policy_update"] = json!({"before":"operator_closure_only","after":"evidence_required","expected_anchor_revision":revision});
        let phase_started = Instant::now();
        let terminal = phase(&runtime, PHASE2, &mut events, &mut report, &measured, path).await;
        let final_passed = recipe_passed(&report, "rollup.final");
        report["phases"].as_array_mut().unwrap().push(json!({"phase":2,"terminal":terminal,"elapsed_ms":phase_started.elapsed().as_millis(),"final_passed":final_passed}));
    }
    let checkpoint = runtime.checkpoint().await.unwrap();
    std::fs::write(
        setup.root.join("final-checkpoint.json"),
        serde_json::to_vec(&checkpoint).unwrap(),
    )
    .unwrap();
    let completed = checkpoint.tasks.completed.iter().any(|record| {
        record.task_id == id
            && record.disposition == agent_runtime::task::CompletionDisposition::Verified
    });
    report["completion_records"] = json!(checkpoint.tasks.completed);
    report["verified_completion"] = json!(completed);
    let calls_before = measured.as_ref().map(|m| m.calls.lock().unwrap().len());
    if completed {
        runtime.instance.restore(checkpoint).await.unwrap();
        report["completed_survives_restore"] =
            json!(
                runtime.handle().list_tasks().await.unwrap().iter().any(
                    |task| task.id == id && task.status == agent_runtime::TaskStatus::Completed
                )
            );
        report["terminal_reentry_refused"] = json!(matches!(
            runtime
                .handle()
                .continue_active_task_expecting(Some(id))
                .await
                .unwrap(),
            agent_runtime::ContinueOutcome::ExpectedTaskMismatch { .. }
        ));
    }
    let snapshot = runtime.handle().status_snapshot().await.unwrap();
    report["cache_diagnostics"] = json!(snapshot.cache_diagnostics);
    report["usage_audit_pending"] = json!(snapshot.usage_audit_pending);
    report["shutdown_ok"] = json!(runtime.shutdown().await.is_ok());
    report["elapsed_ms"] = json!(started.elapsed().as_millis());
    if let Some(m) = &measured {
        report["model_calls"] = json!(*m.calls.lock().unwrap());
        report["no_calls_after_completion"] =
            json!(calls_before == Some(m.calls.lock().unwrap().len()));
    }
    report["delivered_files"]=json!(WRITABLE.iter().filter_map(|name|std::fs::read(setup.workspace.root().join(name)).ok().map(|bytes|json!({"path":name,"sha256":ContentDigest::sha256_bytes(&bytes),"bytes":bytes.len()}))).collect::<Vec<_>>());
    report["quality_ok"] = json!(
        completed
            && report["restore_same_task"] == true
            && report["restore_preserved_budget"] == true
            && report["completed_survives_restore"] == true
            && report["terminal_reentry_refused"] == true
            && report["shutdown_ok"] == true
            && !snapshot.usage_audit_pending
    );
    save(path, &report);
    report
}

struct Scripted(Mutex<VecDeque<Vec<ToolCall>>>);
#[async_trait::async_trait]
impl ModelTransport for Scripted {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            tool_calls: true,
            context_window: Some(65536),
            max_output_tokens: 4096,
            ..Default::default()
        }
    }
    async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
        let tool_calls = self.0.lock().unwrap().pop_front().unwrap_or_default();
        Ok(ModelOutput {
            content: if tool_calls.is_empty() {
                "phase response".into()
            } else {
                String::new()
            },
            tool_calls,
            usage: ModelUsage {
                input_tokens: Some(100),
                output_tokens: Some(20),
                ..Default::default()
            },
            response_state: None,
        })
    }
}
fn call(name: &str, id: &str, arguments: Value) -> Vec<ToolCall> {
    vec![ToolCall {
        id: id.into(),
        name: name.into(),
        arguments,
    }]
}
fn phase_one_actions() -> VecDeque<Vec<ToolCall>> {
    let mut actions = VecDeque::new();
    for (index, (path, content)) in GOOD.iter().enumerate() {
        actions.push_back(call(
            "fs.write",
            &format!("code-{index}"),
            json!({"path":path,"content":content}),
        ));
    }
    actions.push_back(call(
        "verify.run",
        "baseline",
        json!({"recipe_id":"rollup.baseline"}),
    ));
    actions.push_back(call("task.manage","need-revision",json!({"base_anchor_revision":1,"execution_disposition":{"kind":"needs_user_input","reason":"awaiting promised phase 2"}})));
    actions.push_back(vec![]);
    actions
}
#[tokio::test]
async fn native_coding_revision_preserves_task_budget_and_verified_completion() {
    let directory = tempfile::tempdir().unwrap();
    let setup = setup(directory.path()).await;
    let mut actions = phase_one_actions();
    actions.push_back(call(
        "fs.read",
        "read-revision",
        json!({"path":"README.md"}),
    ));
    actions.push_back(call(
        "verify.run",
        "public",
        json!({"recipe_id":"rollup.public"}),
    ));
    actions.push_back(call(
        "verify.run",
        "final",
        json!({"recipe_id":"rollup.final"}),
    ));
    actions.push_back(call(
        "task.complete",
        "close",
        json!({"summary":"Implemented both requirements with current final verification"}),
    ));
    let report = execute(setup, Arc::new(Scripted(Mutex::new(actions))), None, None).await;
    assert_eq!(report["quality_ok"], true, "{report}");
    assert_eq!(report["external_user_edits"].as_array().unwrap().len(), 3);
}
#[tokio::test]
async fn misspelled_verifier_name_is_correctable_before_code_delivery_and_completion() {
    let directory = tempfile::tempdir().unwrap();
    let setup = setup(directory.path()).await;
    let mut actions = phase_one_actions();
    actions.push_front(call(
        "capability.manage",
        "wrong-verifier-name",
        json!({"op":"load","name":"verify_run"}),
    ));
    actions.push_back(call(
        "fs.read",
        "read-revision",
        json!({"path":"README.md"}),
    ));
    actions.push_back(call(
        "verify.run",
        "final",
        json!({"recipe_id":"rollup.final"}),
    ));
    actions.push_back(call(
        "task.complete",
        "close",
        json!({"summary":"current verified delivery"}),
    ));
    let report = execute(setup, Arc::new(Scripted(Mutex::new(actions))), None, None).await;
    assert_eq!(report["quality_ok"], true, "{report}");
    let output = report["events"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|row| {
            let event = &row["event"];
            (event["type"] == "tool_finished"
                && event["output"]["call_id"] == "wrong-verifier-name")
                .then_some(&event["output"])
        })
        .unwrap();
    assert_eq!(output["ok"], false);
    assert_eq!(
        output["metadata"]["tool_name_correction"]["candidates"][0]["name"],
        "verify.run"
    );
    assert_eq!(
        output["metadata"]["tool_name_correction"]["loaded_or_invoked"],
        false
    );
}
#[tokio::test]
async fn failed_revised_code_cannot_close_after_host_policy_changes() {
    let directory = tempfile::tempdir().unwrap();
    let setup = setup(directory.path()).await;
    let mut actions = phase_one_actions();
    actions.push_back(call("fs.write","broken-revision",json!({"path":"rollup/report.py","content":"def summarize(events):\n    return {'event_count': 0, 'services': {}}\n"})));
    actions.push_back(call(
        "verify.run",
        "failed-final",
        json!({"recipe_id":"rollup.final"}),
    ));
    actions.push_back(call(
        "task.complete",
        "unsupported-close",
        json!({"summary":"model claims revised work is complete"}),
    ));
    actions.push_back(call("task.manage","needs-help",json!({"base_anchor_revision":2,"execution_disposition":{"kind":"needs_user_input","reason":"revised code has not passed verification"}})));
    let report = execute(setup, Arc::new(Scripted(Mutex::new(actions))), None, None).await;
    assert_eq!(
        report["host_phase2_policy_update"]["after"],
        "evidence_required"
    );
    assert_eq!(report["verified_completion"], false);
    assert!(report["completion_records"].as_array().unwrap().is_empty());
    assert!(report["events"].as_array().unwrap().iter().any(|row| {
        let event = &row["event"];
        event["type"] == "tool_finished"
            && event["output"]["call_id"] == "failed-final"
            && event["output"]["ok"] == false
    }));
    assert_eq!(report["shutdown_ok"], true);
}
#[test]
fn operator_held_phase_cannot_close_or_trigger_the_requirement_update() {
    std::thread::Builder::new()
        .name("coding-revision-operator-held".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let directory = tempfile::tempdir().unwrap();
                let setup = setup(directory.path()).await;
                let actions = VecDeque::from([call(
                    "task.complete",
                    "premature",
                    json!({"summary":"unsupported completion"}),
                )]);
                let report =
                    execute(setup, Arc::new(Scripted(Mutex::new(actions))), None, None).await;
                assert_eq!(report["verified_completion"], false);
                assert!(report.get("external_user_edits").is_none());
                assert_eq!(report["shutdown_ok"], true);
            });
        })
        .unwrap()
        .join()
        .unwrap();
}
#[tokio::test]
#[ignore = "real provider coding task, only under explicitly bounded relay"]
async fn bounded_live_coding_revision_completion() {
    assert_eq!(std::env::var("CODING_BOUND_RELAY").as_deref(), Ok("1"));
    let endpoint = std::env::var("OPENAI_BASE_URL").unwrap();
    assert!(endpoint.starts_with("http://127.0.0.1:"));
    assert_eq!(
        std::env::var("OPENAI_MODEL").as_deref(),
        Ok("deepseek-flash")
    );
    let path = PathBuf::from(std::env::var("CODING_REPORT").unwrap());
    assert!(!path.exists());
    let root = path.parent().unwrap().join("scenario");
    assert!(!root.exists());
    std::fs::create_dir(&root).unwrap();
    let measured = Arc::new(Measured {
        provider: provider(
            endpoint,
            std::env::var("OPENAI_API_KEY").unwrap(),
            "deepseek-flash".into(),
        ),
        calls: Mutex::new(vec![]),
        cache_partition: None,
    });
    let report = execute(
        setup(&root).await,
        measured.clone(),
        Some(measured),
        Some(&path),
    )
    .await;
    assert_eq!(
        report["quality_ok"], true,
        "see retained report for actual coding and completion facts"
    );
}
