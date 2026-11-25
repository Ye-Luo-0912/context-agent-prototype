//! Live repository-agent static APK task. The host supplies tools and an
//! independent mechanical verifier; analysis and deliverables are model work.
use agent_compose::{ComposeConfig, HostToolPolicyRegistry, compose_with_prompt_layout};
use agent_contracts::*;
use agent_core::{PolicyApprovalGate, TaskApprovalGate};
use agent_runtime::{AnchorPatch, AutonomousExecutionPolicy};
use agent_workspace::{Workspace, WorkspaceOutputBroker};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use provider_openai::{
    ChatThinkingMode, JsonlRetryObserver, OpenAiCallObserver, OpenAiConfig, OpenAiProtocol,
    OpenAiProvider, RetryingTransport, SamplingPolicy, WireRequestObservation,
    WireResponseObservation,
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tool_runtime::{
    BuiltinToolDispatcher, ToolLifecycleConfig, VerificationRecipe, VerificationRecipes,
};

fn live_prompt_file(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../experiment-evidence/tb213-apk-long-task-20261107")
        .join(name);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read live task prompt {}: {error}", path.display()))
}
const ALLOWED: [&str; 16] = [
    "fs.list",
    "fs.read",
    "fs.write",
    "fs.mkdir",
    "edit.patch",
    "edit.replace",
    "edit.json",
    "search.grep",
    "process.run",
    "process.session",
    "artifact.read",
    "verify.run",
    "task.manage",
    "task.complete",
    "context.manage",
    "capability.manage",
];

struct ScopedTools {
    inner: Arc<BuiltinToolDispatcher>,
    programs: Vec<String>,
    review_only: bool,
}
impl ScopedTools {
    fn allowed(&self, name: &str) -> bool {
        ALLOWED.contains(&name)
            && !(self.review_only && matches!(name, "process.run" | "process.session"))
    }
}
fn writable(path: &str) -> bool {
    let path = path.replace('\\', "/");
    !path.split('/').any(|part| part == "..")
        && ["scripts", "analysis", "evidence", "deliverables"]
            .iter()
            .any(|prefix| path == *prefix || path.starts_with(&format!("{prefix}/")))
}
#[async_trait::async_trait]
impl ToolDispatcher for ScopedTools {
    fn specs(&self) -> Vec<ToolSpec> {
        self.inner
            .specs()
            .into_iter()
            .filter(|s| self.allowed(&s.name))
            .collect()
    }
    fn snapshot(&self) -> ToolSurfaceSnapshot {
        let mut s = self.inner.snapshot();
        s.specs.retain(|s| self.allowed(&s.name));
        s
    }
    fn catalog(&self) -> Vec<ToolCatalogEntry> {
        self.inner
            .catalog()
            .into_iter()
            .filter(|s| self.allowed(&s.name))
            .collect()
    }
    fn inspect_tool(&self, name: &str) -> Option<ToolSpec> {
        if self.allowed(name) {
            self.inner.inspect_tool(name)
        } else {
            None
        }
    }
    fn load_tool(&self, name: &str) -> AgentResult<()> {
        if self.allowed(name) {
            self.inner.load_tool(name)
        } else {
            Err(AgentError::InvalidRequest(
                "tool outside static APK task".into(),
            ))
        }
    }
    fn load_tool_for_lease(&self, name: &str) -> AgentResult<()> {
        self.load_tool(name)
    }
    fn unload_tool(&self, name: &str) -> AgentResult<()> {
        self.inner.unload_tool(name)
    }
    fn may_omit_from_round(&self, name: &str) -> bool {
        self.inner.may_omit_from_round(name)
    }
    fn gc(&self, roots: &[String]) {
        self.inner.gc(roots)
    }
    fn reconcile_leases(&self, roots: &[String]) -> ToolLeaseReconcileReport {
        self.inner.reconcile_leases(roots)
    }
    fn loaded_surface_bytes(&self) -> usize {
        self.inner.loaded_surface_bytes()
    }
    fn execution_attribution(&self, call: &ToolCall) -> ToolExecutionAttribution {
        self.inner.execution_attribution(call)
    }
    fn execution_facts(&self, output: &ToolOutput) -> ToolExecutionFacts {
        self.inner.execution_facts(output)
    }
    fn process_sessions(&self, task_id: TaskId) -> Option<ProcessSessionInventory> {
        self.inner.process_sessions(task_id)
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
        let name = request.call.name.as_str();
        if !self.allowed(name) {
            return Err(AgentError::InvalidRequest(
                "tool outside static APK task".into(),
            ));
        }
        if self.review_only
            && name == "capability.manage"
            && matches!(
                request.call.arguments["name"].as_str(),
                Some("process.run" | "process.session" | "shell.exec")
            )
        {
            return Err(AgentError::InvalidRequest("this report-review role has no arbitrary process launcher; use verify.run for the fixed host check".into()));
        }
        if matches!(name, "fs.write" | "fs.mkdir" | "edit.replace" | "edit.json")
            && !writable(request.call.arguments["path"].as_str().unwrap_or(""))
        {
            return Err(AgentError::InvalidRequest(
                "writes are scoped to scripts/ analysis/ evidence/ deliverables/".into(),
            ));
        }
        if name == "edit.patch"
            && !request.call.arguments["files"]
                .as_array()
                .is_some_and(|files| {
                    !files.is_empty()
                        && files
                            .iter()
                            .all(|file| writable(file["path"].as_str().unwrap_or("")))
                })
        {
            return Err(AgentError::InvalidRequest(
                "every patch file must stay in scripts/ analysis/ evidence/ deliverables/".into(),
            ));
        }
        if name == "process.run"
            || name == "process.session" && request.call.arguments["action"] == "start"
        {
            let program = request.call.arguments["argv"][0].as_str().unwrap_or("");
            if !self.programs.iter().any(|allowed| allowed == program) {
                return Err(AgentError::InvalidRequest(
                    "use the exact portable Python or Java path in TOOLCHAIN.json".into(),
                ));
            }
            if request.call.arguments["inherit_env"] != false {
                return Err(AgentError::InvalidRequest("process execution requires explicit inherit_env=false; use the exact TOOLCHAIN.json program path".into()));
            }
        }
        self.inner.execute(request).await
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

struct SharedMeasured(Arc<Measured>);
#[async_trait::async_trait]
impl ModelTransport for SharedMeasured {
    fn capabilities(&self) -> ModelCapabilities {
        self.0.capabilities()
    }
    fn cache_capabilities(&self) -> Option<ModelCacheCapabilities> {
        self.0.cache_capabilities()
    }
    fn cumulative_budget_feedback(&self) -> Option<CumulativeBudgetFeedback> {
        self.0.cumulative_budget_feedback()
    }
    fn prepare_request(&self, request: &mut ModelRequest) -> AgentResult<()> {
        self.0.prepare_request(request)
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        self.0.complete(request).await
    }
    async fn complete_stream(
        &self,
        request: ModelRequest,
        sink: &dyn ModelEventSink,
    ) -> AgentResult<ModelOutput> {
        self.0.complete_stream(request, sink).await
    }
}
fn provider(endpoint: String, credential: String, model: &str, output: usize) -> OpenAiProvider {
    OpenAiProvider::with_client(
        OpenAiConfig {
            api_key: credential,
            base_url: endpoint,
            model: model.into(),
            protocol: OpenAiProtocol::ChatCompletions,
            max_output_tokens: output,
            context_window: Some(65536),
            timeout: Duration::from_secs(90),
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

fn save(path: &Path, value: &Value) {
    std::fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

#[tokio::test]
async fn task_scope_refuses_input_mutation_patch_escape_and_ungranted_launchers() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("input")).unwrap();
    std::fs::write(dir.path().join("input/target.apk"), b"immutable fixture").unwrap();
    let workspace = Workspace::open(dir.path()).await.unwrap();
    let tools = ScopedTools {
        inner: Arc::new(BuiltinToolDispatcher::new(workspace).unwrap()),
        programs: vec!["portable-python".into()],
        review_only: false,
    };
    for (name, arguments, reason) in [
        (
            "fs.write",
            json!({"path":"input/target.apk","content":"bad"}),
            "writes are scoped",
        ),
        (
            "edit.patch",
            json!({"files":[{"path":"scripts/a.py"},{"path":"input/target.apk"}]}),
            "every patch file",
        ),
        (
            "process.run",
            json!({"argv":["other-python","-c","print(1)"],"inherit_env":false}),
            "exact portable",
        ),
        (
            "process.run",
            json!({"argv":["portable-python","-c","print(1)"]}),
            "inherit_env=false",
        ),
    ] {
        let error = tools
            .execute(ToolExecutionRequest {
                run_id: RunId::new(),
                call: ToolCall {
                    id: "refused".into(),
                    name: name.into(),
                    arguments,
                },
                effect_context: None,
                cancel: CancellationToken::new(),
            })
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains(reason), "{error}");
    }
    assert_eq!(
        std::fs::read(dir.path().join("input/target.apk")).unwrap(),
        b"immutable fixture"
    );
    let review = ScopedTools {
        inner: tools.inner.clone(),
        programs: tools.programs.clone(),
        review_only: true,
    };
    assert!(
        review
            .specs()
            .iter()
            .all(|spec| !matches!(spec.name.as_str(), "process.run" | "process.session"))
    );
    assert!(
        review
            .catalog()
            .iter()
            .all(|row| !matches!(row.name.as_str(), "process.run" | "process.session"))
    );
    assert!(review.execute(ToolExecutionRequest{run_id:RunId::new(),call:ToolCall{id:"no-review-process".into(),name:"process.run".into(),arguments:json!({"argv":["portable-python","-c","print(1)"],"inherit_env":false})},effect_context:None,cancel:CancellationToken::new()}).await.is_err());
}

#[tokio::test]
#[ignore = "real supplied APK reverse engineering under the explicitly bounded relay"]
async fn bounded_live_apk_reverse_long_task() {
    assert_eq!(std::env::var("APK_BOUND_RELAY").as_deref(), Ok("1"));
    let config_path = PathBuf::from(std::env::var("APK_RUN_CONFIG").unwrap());
    let settings: Value = serde_json::from_slice(&std::fs::read(config_path).unwrap()).unwrap();
    let root = PathBuf::from(settings["scenario_root"].as_str().unwrap());
    let report_path = PathBuf::from(settings["report_path"].as_str().unwrap());
    assert!(!report_path.exists());
    let workspace = Workspace::open(root.join("workspace")).await.unwrap();
    let python = settings["tools"]["python"].as_str().unwrap().to_owned();
    let java = settings["tools"]["java"].as_str().unwrap().to_owned();
    let checker = PathBuf::from(settings["checker"].as_str().unwrap());
    let argv = vec![
        python.clone(),
        "-I".into(),
        checker.to_string_lossy().into_owned(),
        workspace.root().to_string_lossy().into_owned(),
    ];
    let revision = ContentDigest::sha256_bytes(&std::fs::read(&checker).unwrap()).to_string();
    let mut exact_inputs = vec![
        "deliverables/REPORT.md".into(),
        "deliverables/findings.json".into(),
        "deliverables/README.md".into(),
        "evidence/index.json".into(),
        "scripts/apk_inventory.py".into(),
    ];
    if settings["review"] == true {
        exact_inputs.extend([
            "deliverables/REVIEW.md".into(),
            "deliverables/review.json".into(),
        ]);
    }
    let recipe = VerificationRecipe::new(
        "apk.deliverables",
        "Verify actual APK inventory, evidence references and reproducible delivery",
        revision,
        argv.clone(),
    )
    .unwrap()
    .with_exact_current_world_reuse()
    .with_exact_inputs(exact_inputs)
    .unwrap()
    .with_coverage_domain("apk-delivery")
    .unwrap();
    let recipes = Arc::new(
        VerificationRecipes::new(vec![recipe])
            .unwrap()
            .with_domains(vec![tool_runtime::VerificationCoverageDomain {
                domain_id: "apk-delivery".into(),
                declaration_revision: 1,
                members: vec!["apk.deliverables".into()],
            }])
            .unwrap(),
    );
    let policies =
        Arc::new(HostToolPolicyRegistry::with_builtins_and_verification(&recipes).unwrap());
    let gate = Arc::new(
        TaskApprovalGate::new(Arc::new(PolicyApprovalGate::read_only()))
            .with_host_policies(policies.clone()),
    );
    for directory in ["scripts", "analysis", "evidence", "deliverables"] {
        gate.grant(StandingGrant {
            id: format!("write-{directory}"),
            risk: ToolRisk::WorkspaceWrite,
            target: GrantTarget {
                workspace_path_prefix: Some(directory.into()),
                ..Default::default()
            },
            constraint: GrantConstraint {
                max_content_bytes: Some(1024 * 1024),
                ..Default::default()
            },
            expires_at_ms: u64::MAX,
        })
        .await
        .unwrap();
    }
    let programs = if settings["review_file_only"] == true {
        vec![]
    } else {
        vec![python.clone(), java.clone()]
    };
    for (index, program) in programs.into_iter().enumerate() {
        gate.grant(StandingGrant {
            id: format!("static-program-{index}"),
            risk: ToolRisk::ProcessExecution,
            target: GrantTarget {
                exec_argv_prefix: Some(vec![program]),
                ..Default::default()
            },
            constraint: GrantConstraint {
                max_runs: Some(300),
                ..Default::default()
            },
            expires_at_ms: u64::MAX,
        })
        .await
        .unwrap();
    }
    if settings["review_file_only"] == true {
        gate.grant(StandingGrant {
            id: "fixed-review-verifier".into(),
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
    let tools = Arc::new(ScopedTools {
        inner: Arc::new(BuiltinToolDispatcher::with_config_and_verification_recipes(
            workspace.clone(),
            ToolLifecycleConfig {
                always_loaded: [
                    "fs.list",
                    "fs.read",
                    "fs.write",
                    "process.run",
                    "task.manage",
                    "task.complete",
                    "capability.manage",
                    "verify.run",
                ]
                .into_iter()
                .map(str::to_owned)
                .chain(if settings["json_editor"] == true {
                    Some("edit.json".to_owned())
                } else {
                    None
                })
                .collect(),
                ..Default::default()
            },
            (*recipes).clone(),
        )),
        programs: vec![python, java],
        review_only: settings["review_file_only"] == true,
    });
    let endpoint = std::env::var("OPENAI_BASE_URL").unwrap();
    assert!(endpoint.starts_with("http://127.0.0.1:"));
    let supplier_model = settings["model"].as_str().unwrap_or("deepseek-flash");
    assert!(matches!(
        supplier_model,
        "deepseek-flash" | "deepseek-v4-pro"
    ));
    assert_eq!(std::env::var("OPENAI_MODEL").as_deref(), Ok(supplier_model));
    let measured = Arc::new(Measured {
        provider: provider(
            endpoint,
            std::env::var("OPENAI_API_KEY").unwrap(),
            supplier_model,
            settings["per_request_output"].as_u64().unwrap_or(4096) as usize,
        ),
        calls: Mutex::new(vec![]),
    });
    let context = Arc::new(SimpleContextEngine::new(SimpleContextConfig {
        context_store_dir: Some(workspace.state_dir().join("context")),
        ..Default::default()
    }));
    let journal = Arc::new(
        agent_storage::FileEventJournal::open(workspace.state_dir().join("traces"))
            .await
            .unwrap(),
    );
    let model: Arc<dyn ModelTransport> = if settings["production_retry_layer"] == true {
        Arc::new(
            RetryingTransport::new_buffering(
                SharedMeasured(measured.clone()),
                2,
                Duration::from_millis(500),
            )
            .with_require_reported_usage_for_retry(true)
            .with_require_reported_usage_for_format_retry(true)
            .with_observer(Arc::new(JsonlRetryObserver::new(Some(
                root.join("retry-metrics.jsonl"),
            )))),
        )
    } else {
        measured.clone()
    };
    let mut config =
        ComposeConfig::product_baseline(workspace.clone(), context, model, gate, tools);
    config.capability_aware = false;
    config.host_death_watchdog = false;
    config.max_tool_rounds = Some(settings["max_decisions"].as_u64().unwrap() as usize);
    config.journal = Some(journal);
    config.host_policies = Some(policies);
    config.artifact_store = Some(Arc::new(workspace.clone()));
    config.output_broker = Some(Arc::new(WorkspaceOutputBroker::new(Arc::new(
        workspace.clone(),
    ))));
    config.effect_reservation_journal = Some(
        workspace
            .state_dir()
            .join("authority/broker-reservations.jsonl"),
    );
    config.verification_recipes = Some(recipes.clone());
    config.project_proof_refresh = true;
    let runtime = compose_with_prompt_layout(config, PromptLayout::ProtocolBeforeContext)
        .await
        .unwrap();
    runtime.instance.start().await.unwrap();
    runtime
        .handle()
        .enable_autonomous_execution_until_verified_completion(AutonomousExecutionPolicy {
            max_final_reviews: 4,
            max_duration_ms: settings["agent_deadline_ms"].as_u64().unwrap(),
        })
        .await
        .unwrap();
    runtime
        .handle()
        .set_focus(
            if settings["review"] == true {
                "独立复核APK静态报告，限定证据不能支持的断言并验证修订交付"
            } else {
                "对给定 APK 完成可复现的离线静态逆向、证据报告及当前宿主核验后持久交付"
            }
            .into(),
        )
        .await
        .unwrap();
    let task_id = runtime.handle().list_tasks().await.unwrap()[0].id;
    runtime
        .handle()
        .patch_task_anchor(
            task_id,
            0,
            AnchorPatch {
                completion_policy: Some(
                    agent_runtime::task::TaskCompletionPolicy::EvidenceRequired,
                ),
                acceptance_criteria: Some(vec![
                    agent_runtime::task::AcceptanceCriterion::declared(
                        "APK基础事实、证据引用与分析脚本通过独立宿主核验；报告明确静态推断及局限",
                        recipes.coverage_declaration("apk-delivery").unwrap(),
                    ),
                ]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    runtime
        .handle()
        .replace_task_tool_requirements(
            task_id,
            0,
            [
                "fs.read",
                "fs.write",
                "process.run",
                "verify.run",
                "task.manage",
                "task.complete",
            ]
            .into_iter()
            .chain(if settings["json_editor"] == true {
                Some("edit.json")
            } else {
                None
            })
            .filter(|name| settings["review_file_only"] != true || *name != "process.run")
            .map(|tool_name| ToolSurfaceRequirement {
                tool_name: tool_name.into(),
                demand: ToolSurfaceDemand::MustSurface,
                reason: "APK static reverse engineering and verified delivery".into(),
            })
            .collect(),
        )
        .await
        .unwrap();
    let mut events = runtime.subscribe();
    let mut event_file =
        std::io::BufWriter::new(std::fs::File::create(root.join("host-events.jsonl")).unwrap());
    let mut report = json!({"identity":settings["identity"],"task_id":task_id,"quality_ok":false,"semantic_review":"mechanical verifier does not prove every reverse-engineering claim"});
    let started = Instant::now();
    let mut prompt = if settings["consistency_only"] == true {
        settings["consistency_prompt"].as_str().unwrap_or("仅对已有交付做记录一致性校对，不重新逆向：逐项核对deliverables/review.json里old_excerpt、disposition、reason、evidence_ids是否彼此对应，并与REPORT.md、REVIEW.md一致。目前存在理由与被审查原句错位的情况，请自主定位并纠正；不要只靠机械验收PASS判断语义正确。优先用edit.json做小范围节点替换，保留原APK事实和证据，不制造新事实。old_excerpt必须来自input/PRE_REVIEW_REPORT.md，所有evidence_ids必须已登记。若改动影响叙述，同步必要的审阅文档。完成后verify.run recipe apk.deliverables并通过正常Core门禁task.complete。此角色仅提供文件工具与固定验收，不提供任意进程或网络。").to_owned()
    } else if settings["finalize_only"] == true {
        "只做已有交付的验收与持久提交：本工作区已有完成的REPORT.md、findings.json、REVIEW.md和review.json，以及脚本和证据；不需要重新逆向或重新展开审阅。第一步直接调用 verify.run recipe apk.deliverables。若通过，按当前Task条件调用task.complete，保留简短准确摘要；若失败，只根据具体字段反馈做必要小修订再验证。不要重复读完整反编译工程，不要操作工作区外文件。文件修改仍仅限scripts/ analysis/ evidence/ deliverables/，原input/target.apk不可变；此角色没有任意进程入口，只提供文件工具和固定verify.run。old_excerpt对应input/PRE_REVIEW_REPORT.md的真实原文。已有文件不是当前PASS，必须获得本Task的新验证收据；不得绕过Core完成门禁。".to_owned()
    } else if settings["review"] == true {
        let review = settings["review_prompt"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| live_prompt_file("review-task.md"));
        let task = live_prompt_file("task.md");
        format!("{review}\n\n原始任务、输入和工具约束仍适用：\n{task}")
    } else if settings["continue_artifacts"] == true {
        let task = live_prompt_file("task.md");
        format!(
            "继续已有文件成果：当前工作区保留了前次仓库 agent 的脚本、解包/反编译结果和部分证据。前次因模型响应被严格校验拒绝而停止，持久任务未完成；这是新版本承接文件成果的新 Task，旧失败及用量独立保留。Windows 清洁环境的 SystemRoot 已修复。请自主检查现有结果、脚本和绕行措施，完成原任务，不把旧 PASS 当作当前验证。宿主没有补写分析内容。\n\n{task}"
        )
    } else {
        live_prompt_file("task.md")
    };
    if settings["json_editor"] == true {
        prompt.push_str("\n本轮提供 edit.json：对于JSON字段修改，优先使用当前fs.read的base_revision及hunks[{pointer,new}]，new是一个JSON值编码后的字符串。用JSON Pointer定位已有字段，避免猜文本锚点或重写整份JSON。该工具会原子预备所有替换并由Core正常审批/提交；不支持重复键或非整数JSON数值，格式可能规范化。根据真实校验反馈自行补齐证据登记或改用现有支持的引用，不得虚构ID。保留已经修正的字段。\n");
    }
    runtime.handle().user_message(prompt).await.unwrap();
    let mut terminal = false;
    let mut result_count = 0;
    while started.elapsed()
        < Duration::from_millis(settings["agent_deadline_ms"].as_u64().unwrap() + 120_000)
    {
        match tokio::time::timeout(Duration::from_secs(10), events.recv()).await {
            Ok(Ok(event)) => {
                let done = matches!(
                    event.event,
                    RuntimeEvent::TurnCompleted
                        | RuntimeEvent::TurnFailed { .. }
                        | RuntimeEvent::TurnCancelled { .. }
                        | RuntimeEvent::RecoveryRequired
                );
                let progress = done
                    || matches!(
                        event.event,
                        RuntimeEvent::ModelUsed { .. } | RuntimeEvent::ToolFinished { .. }
                    );
                if matches!(event.event, RuntimeEvent::ToolFinished { .. }) {
                    result_count += 1;
                }
                if !event.event.is_live_only() {
                    use std::io::Write;
                    serde_json::to_writer(&mut event_file, &event).unwrap();
                    event_file.write_all(b"\n").unwrap();
                }
                if progress {
                    use std::io::Write;
                    event_file.flush().unwrap();
                    report["model_calls_observed"] = json!(measured.calls.lock().unwrap().len());
                    report["tool_results_observed"] = json!(result_count);
                    report["elapsed_ms"] = json!(started.elapsed().as_millis());
                    save(&report_path, &report);
                }
                if done {
                    terminal = true;
                    break;
                }
            }
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(count))) => {
                // Live deltas may burst after buffering. They are not task
                // authority; all durable facts remain in the Core journal.
                // Record the observation gap and keep watching, rather than
                // cancelling valid model/tool work because a monitor lagged.
                let previous = report["observer_lagged_events"].as_u64().unwrap_or(0);
                report["observer_lagged_events"] = json!(previous.saturating_add(count));
            }
            Ok(Err(error)) => {
                report["receiver_error"] = json!(error.to_string());
                break;
            }
            Err(_) => continue,
        }
    }
    if !terminal {
        let _ = runtime.handle().cancel_turn().await;
    }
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
        if settling.elapsed() > Duration::from_secs(45) {
            report["settlement_wait_timed_out"] = json!(true);
            break;
        }
        if let Ok(Ok(event)) = tokio::time::timeout(Duration::from_millis(30), events.recv()).await
            && !event.event.is_live_only()
        {
            use std::io::Write;
            serde_json::to_writer(&mut event_file, &event).unwrap();
            event_file.write_all(b"\n").unwrap();
        }
    }
    while let Ok(event) = events.try_recv() {
        if !event.event.is_live_only() {
            use std::io::Write;
            serde_json::to_writer(&mut event_file, &event).unwrap();
            event_file.write_all(b"\n").unwrap();
        }
    }
    {
        use std::io::Write;
        event_file.flush().unwrap();
    }
    report["terminal_observed"] = json!(terminal);
    match runtime.checkpoint().await {
        Ok(checkpoint) => {
            std::fs::write(
                root.join("final-checkpoint.json"),
                serde_json::to_vec(&checkpoint).unwrap(),
            )
            .unwrap();
            report["completion_records"] = json!(checkpoint.tasks.completed);
            let completed = checkpoint.tasks.completed.iter().any(|record| {
                record.task_id == task_id
                    && record.disposition == agent_runtime::task::CompletionDisposition::Verified
            });
            report["verified_completion"] = json!(completed);
            let before = measured.calls.lock().unwrap().len();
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
                report["terminal_reentry_refused"] = json!(matches!(
                    runtime
                        .handle()
                        .continue_active_task_expecting(Some(task_id))
                        .await
                        .unwrap(),
                    agent_runtime::ContinueOutcome::ExpectedTaskMismatch { .. }
                ));
            }
            report["no_calls_after_completion"] =
                json!(before == measured.calls.lock().unwrap().len());
        }
        Err(error) => report["checkpoint_error"] = json!(error.to_string()),
    }
    let status = runtime.handle().status_snapshot().await.unwrap();
    report["cache_diagnostics"] = json!(status.cache_diagnostics);
    report["usage_audit_pending"] = json!(status.usage_audit_pending);
    report["shutdown_ok"] = json!(runtime.shutdown().await.is_ok());
    report["model_calls"] = json!(*measured.calls.lock().unwrap());
    report["elapsed_ms"] = json!(started.elapsed().as_millis());
    report["quality_ok"] = json!(
        report["verified_completion"] == true
            && report["completed_survives_restore"] == true
            && report["terminal_reentry_refused"] == true
            && report["shutdown_ok"] == true
            && !status.usage_audit_pending
    );
    save(&report_path, &report);
    assert_eq!(
        report["quality_ok"], true,
        "see preserved APK task report and Core trace"
    );
}
