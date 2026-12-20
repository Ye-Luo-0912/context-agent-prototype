//! Real Actor/Core association and request packing with an offline model.
//! Most receipts are host fixtures. The native instance regression launches
//! bounded test-owned Python children; no provider or benchmark candidate runs.
use agent_contracts::{
    AgentError, AgentResult, ContextDiagnostics, ContextEngine, ContextHints, ContextIngress,
    ContextItemSummary, ContextMaintenanceReport, ContextMaintenanceTrigger, ContextQuery,
    ContextStateTransition, ExecutionProcessOutcome, ExecutionProcessState, MaterializedContext,
    ModelCapabilities, ModelOutput, ModelRequest, ModelTransport, NativeInvocation, RuntimeEvent,
    ScopeId, ScopeKind, ToolCall, ToolDispatcher, ToolExecutionAttribution, ToolExecutionFacts,
    ToolExecutionRequest, ToolOutcome, ToolOutput, ToolSpec, ValidationPhase, ValidationScope,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use serde_json::json;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;

#[derive(Default)]
struct RecordingContext(Mutex<Vec<ContextHints>>);

#[async_trait::async_trait]
impl ContextEngine for RecordingContext {
    async fn ingest(&self, _ingress: ContextIngress) -> AgentResult<()> {
        Ok(())
    }
    async fn maintain(
        &self,
        _trigger: ContextMaintenanceTrigger,
    ) -> AgentResult<ContextMaintenanceReport> {
        Ok(ContextMaintenanceReport::default())
    }
    async fn materialize(&self, query: ContextQuery) -> AgentResult<MaterializedContext> {
        self.0.lock().unwrap().push(query.hints);
        Ok(MaterializedContext {
            materialization_id: 0,
            focus: None,
            task: None,
            items: Vec::new(),
            external: Default::default(),
            selected: Vec::new(),
            approx_tokens: 0,
            foreground: Vec::new(),
            required_item_ids: Vec::new(),
            required_misses: Default::default(),
            optional_misses: Default::default(),
            diagnostics: Default::default(),
        })
    }
    async fn open_scope(&self, _kind: ScopeKind, _parent: Option<ScopeId>) -> AgentResult<ScopeId> {
        Ok(ScopeId::new())
    }
    async fn close_scope(&self, _scope_id: ScopeId) -> AgentResult<Vec<ContextStateTransition>> {
        Ok(Vec::new())
    }
    async fn diagnostics(&self) -> AgentResult<ContextDiagnostics> {
        Ok(ContextDiagnostics::default())
    }
    async fn inspect(&self, _limit: usize) -> AgentResult<Vec<ContextItemSummary>> {
        Ok(Vec::new())
    }
    async fn checkpoint(&self) -> AgentResult<serde_json::Value> {
        Ok(serde_json::Value::Null)
    }
    async fn restore(&self, _data: serde_json::Value) -> AgentResult<()> {
        Ok(())
    }
}

struct RepairModel {
    requests: Mutex<Vec<ModelRequest>>,
    context: Arc<RecordingContext>,
}

impl RepairModel {
    fn check_projection(&self, request: &ModelRequest, expected_call: &str, expected_path: &str) {
        let primary = request
            .messages
            .iter()
            .find(|message| message.content.starts_with("ORIGINAL VALIDATION OUTPUT"))
            .and_then(|message| {
                message
                    .content
                    .lines()
                    .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                    .find(|value| value["call_id"].is_string())
            })
            .expect("the actual request must contain an original native witness");
        assert_eq!(primary["call_id"], expected_call);
        let hints = self.context.0.lock().unwrap();
        let foreground = &hints.last().unwrap().foreground_resources;
        assert_eq!(
            foreground.first().map(|row| row.path.as_str()),
            Some(expected_path)
        );
        assert!(foreground[0].revision.is_some());
    }
}

#[async_trait::async_trait]
impl ModelTransport for RepairModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let mut requests = self.requests.lock().unwrap();
        let round = requests.len();
        if round == 4 || round == 12 {
            self.check_projection(&request, "repair-actor-3", "a.rs");
        } else if round == 13 {
            self.check_projection(&request, "repair-actor-12", "b.rs");
        }
        requests.push(request);
        let call = match round {
            0 => Some((
                "task.manage",
                json!({
                    "base_anchor_revision":0,
                    "validation_checks":[
                        {"id":"subject-a","requirement":"check subject A","source_paths":["a.rs"]},
                        {"id":"subject-b","requirement":"check subject B","source_paths":["b.rs"]}
                    ]
                }),
            )),
            1 => Some(("fs.read", json!({"path":"a.rs"}))),
            2 => Some(("fs.read", json!({"path":"b.rs"}))),
            3 => Some((
                "process.run",
                json!({"argv":["offline-fixture","subject-a"],"validation_check_id":"subject-a"}),
            )),
            4..=11 => Some((
                "process.run",
                json!({"argv":["offline-fixture","diagnostic",round.to_string()]}),
            )),
            12 => Some((
                "process.run",
                json!({"argv":["offline-fixture","subject-b"],"validation_check_id":"subject-b"}),
            )),
            _ => None,
        };
        Ok(ModelOutput {
            content: if call.is_none() {
                "offline fixture reached its boundary".into()
            } else {
                String::new()
            },
            tool_calls: call
                .into_iter()
                .map(|(name, arguments)| ToolCall {
                    id: format!("repair-actor-{round}"),
                    name: name.into(),
                    arguments,
                })
                .collect(),
            usage: Default::default(),
            response_state: None,
        })
    }
}

struct NativeFixtureDispatcher {
    builtin: tool_runtime::BuiltinToolDispatcher,
    clock: AtomicU64,
    saturated: bool,
    stopped: bool,
}

#[async_trait::async_trait]
impl ToolDispatcher for NativeFixtureDispatcher {
    fn specs(&self) -> Vec<ToolSpec> {
        if self.saturated {
            let mut specs = self.builtin.specs();
            for name in [
                "fs.mkdir",
                "task.manage",
                "context.manage",
                "process.run",
                "process.session",
            ] {
                if !specs.iter().any(|spec| spec.name == name) {
                    specs.push(self.builtin.inspect_tool(name).unwrap());
                }
            }
            return specs;
        }
        let names = ["task.manage", "fs.read", "process.run", "process.session"];
        names
            .iter()
            .copied()
            .map(|name| self.builtin.inspect_tool(name).unwrap())
            .collect()
    }
    fn may_omit_from_round(&self, name: &str) -> bool {
        self.builtin.may_omit_from_round(name)
    }
    fn execution_attribution(&self, call: &ToolCall) -> ToolExecutionAttribution {
        self.builtin.execution_attribution(call)
    }
    fn execution_facts(&self, output: &ToolOutput) -> ToolExecutionFacts {
        // This fixture is the trusted host for these builtin-owned names;
        // forwarding execute alone deliberately contributes no host facts.
        self.builtin.execution_facts(output)
    }
    async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        if !matches!(
            request.call.name.as_str(),
            "process.run" | "process.session"
        ) {
            return self.builtin.execute(request).await;
        }
        request.validate().unwrap();
        let context = request
            .effect_context
            .as_ref()
            .expect("Core must assign the operation identity");
        let check = request.call.arguments["validation_check_id"].as_str();
        let stopped = self.stopped && request.call.name == "process.session";
        let success = check.is_none();
        let start = self.clock.fetch_add(2, Ordering::SeqCst) + 10;
        Ok(ToolOutcome::Value(
            ToolOutput {
                call_id: request.call.id.clone(),
                tool_name: request.call.name.clone(),
                ok: success,
                summary: if success {
                    "diagnostic succeeded"
                } else {
                    "subject failed"
                }
                .into(),
                model_content: if success {
                    "OFFLINE_DIAGNOSTIC"
                } else {
                    "OFFLINE_ORIGINAL_FAILURE"
                }
                .into(),
                artifact_ref: None,
                metadata: if success {
                    json!({})
                } else {
                    json!({"failure_class":"process_exit"})
                },
            }
            .with_native_execution_facts(
                ToolExecutionFacts::empty()
                    .with_invocation(Some(NativeInvocation {
                        identity: context.identity.clone(),
                        resolved_program: "offline-fixture".into(),
                        cwd: ".".into(),
                        paths_partial: false,
                    }))
                    .with_observation_window(start, start + 1)
                    .with_mutation_bound(false)
                    .with_validation_check_id(check)
                    .with_validation_scope(check.map(|id| ValidationScope {
                        phase: ValidationPhase::Candidate,
                        target: id.into(),
                        recheck_of: None,
                    }))
                    .with_process_outcome(ExecutionProcessOutcome {
                        state: if stopped {
                            ExecutionProcessState::Stopped
                        } else {
                            ExecutionProcessState::Exited
                        },
                        exit_code: (!stopped).then_some(i32::from(!success)),
                        success: (!stopped).then_some(success),
                        output_pending: false,
                    }),
            ),
        ))
    }
}

#[tokio::test]
async fn actor_keeps_a_failed_check_then_honors_explicit_active_check_switch() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.rs"), "SOURCE_A\n").unwrap();
    std::fs::write(dir.path().join("b.rs"), "SOURCE_B\n").unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let context = Arc::new(RecordingContext::default());
    let model = Arc::new(RepairModel {
        requests: Mutex::new(Vec::new()),
        context: context.clone(),
    });
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig {
            max_tool_rounds: 20,
            ..Default::default()
        },
        context,
        model.clone(),
        Arc::new(NativeFixtureDispatcher {
            builtin: tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap(),
            clock: AtomicU64::new(0),
            saturated: false,
            stopped: false,
        }),
        Arc::new(PolicyApprovalGate::permissive()),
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
        .set_focus("repair the selected check".into())
        .await
        .unwrap();
    instance
        .handle()
        .user_message("exercise the offline repair path".into())
        .await
        .unwrap();
    let mut outputs = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } => outputs.push(output),
                RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed { .. } => panic!("offline actor fixture failed"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(outputs.len(), 13, "only explicit model calls may run");
    let checkpoint = instance.checkpoint().await.unwrap();
    checkpoint.validate().unwrap();
    assert_eq!(checkpoint.tasks.tasks[0].anchor.validation_checks.len(), 2);
    let state = &checkpoint.tasks.tasks[0].resume;
    assert_eq!(state.unresolved_failed_command_count(), 2);
    assert_eq!(
        state.view().repair_observation.unwrap().call_id,
        "repair-actor-12"
    );
    assert!(state.verifications.is_empty());
    assert!(checkpoint.tasks.completed.is_empty());
    assert_eq!(model.requests.lock().unwrap().len(), 14);
    instance.shutdown().await.unwrap();
}

struct BoundaryModel {
    closure: bool,
    requests: Mutex<Vec<ModelRequest>>,
}

struct ReferenceModel(Mutex<Vec<ModelRequest>>);

struct ReferenceDriftModel(AtomicU64);
#[async_trait::async_trait]
impl ModelTransport for ReferenceDriftModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
        let step = self.0.fetch_add(1, Ordering::SeqCst);
        let calls = match step {
            0 => vec![(
                "declare",
                "task.manage",
                json!({"base_anchor_revision":0,"validation_checks":[{"id":"api_parity","requirement":"old definition"}]}),
            )],
            1 => vec![
                (
                    "change",
                    "task.manage",
                    json!({"base_anchor_revision":1,"validation_checks":[{"id":"api_parity","requirement":"replacement definition"}]}),
                ),
                (
                    "stale",
                    "process.run",
                    json!({"argv":["offline-fixture"],"validation_check_id":"api_parity"}),
                ),
            ],
            2 => vec![(
                "current",
                "process.run",
                json!({"argv":["offline-fixture"],"validation_check_id":"api_parity"}),
            )],
            _ => vec![],
        };
        Ok(ModelOutput {
            content: if calls.is_empty() {
                "boundary".into()
            } else {
                String::new()
            },
            tool_calls: calls
                .into_iter()
                .map(|(id, name, arguments)| ToolCall {
                    id: id.into(),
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
async fn redefining_a_check_in_a_tool_batch_cannot_retag_the_old_rounds_pending_call() {
    let model = Arc::new(ReferenceDriftModel(AtomicU64::new(0)));
    let (checkpoint, outputs, clock) = run_reference_fixture(model).await;
    assert_eq!(outputs.len(), 4);
    assert_eq!(outputs[2].call_id, "stale");
    assert_eq!(outputs[2].metadata["executed"], false);
    assert_eq!(
        outputs[2].failure_class(),
        Some(agent_contracts::ToolFailureClass::SchemaMismatch)
    );
    assert_eq!(clock, 2, "only the fresh model round invokes the child");
    let state = &checkpoint.tasks.tasks[0].resume;
    let bound = &state.validation_check_observations[0];
    assert_eq!(bound.observation.call_id, "current");
    assert_eq!(
        bound.proposal.as_ref().unwrap().requirement,
        "replacement definition"
    );
    assert_eq!(
        state.unresolved_failed_command_count(),
        1,
        "stale reference refusal is not business debt"
    );
}

#[async_trait::async_trait]
impl ModelTransport for ReferenceModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let mut requests = self.0.lock().unwrap();
        let round = requests.len();
        requests.push(request);
        let call = match round {
            0 => Some((
                "task.manage",
                json!({"base_anchor_revision":0,"validation_checks":[{"id":"api_parity","requirement":"registered scope"}]}),
            )),
            1 => Some((
                "process.run",
                json!({"argv":["offline-fixture"],"validation_check_id":"api-parity-v1"}),
            )),
            2 => Some((
                "process.run",
                json!({"argv":["offline-fixture"],"validation_check_id":"api_parity"}),
            )),
            3 => Some((
                "process.run",
                json!({"argv":["offline-fixture"],"validation_check_id":null}),
            )),
            _ => None,
        };
        Ok(ModelOutput {
            content: if call.is_none() {
                "boundary".into()
            } else {
                String::new()
            },
            tool_calls: call
                .into_iter()
                .map(|(name, arguments)| ToolCall {
                    id: format!("reference-{round}"),
                    name: name.into(),
                    arguments,
                })
                .collect(),
            usage: Default::default(),
            response_state: None,
        })
    }
}

async fn run_reference_fixture(
    model: Arc<dyn ModelTransport>,
) -> (agent_runtime::RuntimeCheckpoint, Vec<ToolOutput>, u64) {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let tools = Arc::new(NativeFixtureDispatcher {
        builtin: tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap(),
        clock: AtomicU64::new(0),
        saturated: false,
        stopped: false,
    });
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig {
            max_tool_rounds: 10,
            ..Default::default()
        },
        Arc::new(RecordingContext::default()),
        model.clone(),
        tools.clone(),
        Arc::new(PolicyApprovalGate::permissive()),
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
        .set_focus("verify registered check".into())
        .await
        .unwrap();
    instance
        .handle()
        .user_message("exercise references".into())
        .await
        .unwrap();
    let mut outputs = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } => outputs.push(output),
                RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed { .. } => panic!("reference fixture failed"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let checkpoint = instance.checkpoint().await.unwrap();
    checkpoint.validate().unwrap();
    let clock = tools.clock.load(Ordering::SeqCst);
    instance.shutdown().await.unwrap();
    (checkpoint, outputs, clock)
}

#[tokio::test]
async fn unknown_check_reference_is_refused_before_execution_and_null_stays_unlinked() {
    let model = Arc::new(ReferenceModel(Mutex::new(Vec::new())));
    let (checkpoint, outputs, clock) = run_reference_fixture(model.clone()).await;
    assert_eq!(outputs.len(), 4);
    assert_eq!(
        outputs[1].metadata["executed"], false,
        "unknown registered reference must be a no-dispatch result"
    );
    assert_eq!(
        outputs[1].failure_class(),
        Some(agent_contracts::ToolFailureClass::SchemaMismatch)
    );
    assert_eq!(clock, 4, "only corrected and explicit null calls execute");
    let state = &checkpoint.tasks.tasks[0].resume;
    assert_eq!(state.validation_check_observations.len(), 1);
    assert_eq!(
        state.validation_check_observations[0].observation.call_id,
        "reference-2"
    );
    assert_eq!(state.unresolved_failed_command_count(), 1);
    let requests = model.0.lock().unwrap();
    let spec = requests[1]
        .tools
        .iter()
        .find(|spec| spec.name == "process.run")
        .unwrap();
    assert_eq!(
        spec.input_schema["properties"]["validation_check_id"]["enum"],
        json!(["api_parity", null])
    );
    drop(requests);
}

#[async_trait::async_trait]
impl ModelTransport for BoundaryModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let mut requests = self.requests.lock().unwrap();
        let round = requests.len();
        if self.closure && round == 0 {
            assert!(
                request.tools.iter().any(|tool| tool.name == "task.manage"),
                "closure refusal should reclaim its slot for task.manage"
            );
        }
        if self.closure && round > 0 {
            assert!(request.tools.iter().any(|tool| tool.name == "task.manage"));
            assert!(
                !request
                    .tools
                    .iter()
                    .any(|tool| tool.name == "task.complete")
            );
            assert!(agent_runtime::approx_layer_tokens(&request.tools) <= 4096);
        }
        let call = if self.closure {
            match round {
                0 => Some((
                    "task.complete",
                    json!({"summary":"proposal","artifacts":[]}),
                )),
                1 => Some((
                    "task.manage",
                    json!({"base_anchor_revision":0,"validation_checks":[{"id":"business-check","requirement":"verify real business behavior"}]}),
                )),
                _ => None,
            }
        } else {
            match round {
                0 => Some((
                    "process.session",
                    json!({"action":"stop","session_id":"00000000-0000-4000-8000-000000000001"}),
                )),
                1..=6 => Some((
                    "process.run",
                    json!({"argv":["offline-fixture","diagnostic",round.to_string()]}),
                )),
                _ => None,
            }
        };
        requests.push(request);
        Ok(ModelOutput {
            content: if call.is_none() {
                "fixture boundary reached".into()
            } else {
                String::new()
            },
            tool_calls: call
                .into_iter()
                .map(|(name, arguments)| ToolCall {
                    id: format!("boundary-{round}"),
                    name: name.into(),
                    arguments,
                })
                .collect(),
            usage: Default::default(),
            response_state: None,
        })
    }
}

async fn boundary_checkpoint(closure: bool) -> agent_runtime::RuntimeCheckpoint {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let model = Arc::new(BoundaryModel {
        closure,
        requests: Mutex::new(Vec::new()),
    });
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig {
            max_tool_rounds: 10,
            ..Default::default()
        },
        Arc::new(RecordingContext::default()),
        model.clone(),
        Arc::new(NativeFixtureDispatcher {
            builtin: tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap(),
            clock: AtomicU64::new(0),
            saturated: closure,
            stopped: !closure,
        }),
        Arc::new(PolicyApprovalGate::permissive()),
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
        .set_focus("exercise execution boundary".into())
        .await
        .unwrap();
    if closure {
        let task_id = instance.handle().list_tasks().await.unwrap()[0].id;
        instance
            .handle()
            .replace_task_tool_requirements(
                task_id,
                0,
                [
                    (
                        "process.run",
                        agent_contracts::ToolSurfaceDemand::MustSurface,
                    ),
                    (
                        "process.session",
                        agent_contracts::ToolSurfaceDemand::MustSurface,
                    ),
                    (
                        "context.manage",
                        agent_contracts::ToolSurfaceDemand::PreferSurface,
                    ),
                ]
                .into_iter()
                .map(
                    |(tool_name, demand)| agent_contracts::ToolSurfaceRequirement {
                        tool_name: tool_name.into(),
                        demand,
                        reason: "recorded saturation shape".into(),
                    },
                )
                .collect(),
            )
            .await
            .unwrap();
    }
    instance
        .handle()
        .user_message("mark this done".into())
        .await
        .unwrap();
    let mut outputs = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } => outputs.push(output),
                RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed { .. } => panic!("boundary fixture failed"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(outputs.len(), if closure { 2 } else { 7 });
    if closure {
        assert!(!outputs[0].ok);
        assert!(outputs[1].ok);
    } else {
        assert!(outputs[0].ok);
    }
    let checkpoint = instance.checkpoint().await.unwrap();
    checkpoint.validate().unwrap();
    let store = agent_runtime::CheckpointStore::new(dir.path().join("explicit-checkpoint"));
    let stored = store
        .write_atomic(&serde_json::to_vec(&checkpoint).unwrap())
        .await
        .unwrap();
    let bytes = store.load_verified(&stored.artifact).await.unwrap();
    let restored: agent_runtime::RuntimeCheckpoint = serde_json::from_slice(&bytes).unwrap();
    restored.validate().unwrap();
    assert!(restored.tasks.completed.is_empty());
    assert!(restored.tasks.active.is_some());
    assert_eq!(
        model.requests.lock().unwrap().len(),
        if closure { 3 } else { 8 }
    );
    instance.shutdown().await.unwrap();
    restored
}

#[tokio::test]
async fn actor_reallocates_unavailable_closure_budget_to_real_task_management() {
    let checkpoint = boundary_checkpoint(true).await;
    assert_eq!(
        checkpoint.tasks.tasks[0].anchor.validation_checks[0].id,
        "business-check"
    );
}

#[tokio::test]
async fn actor_persists_api_successful_stop_after_diagnostics_evict_the_recent_receipt() {
    let checkpoint = boundary_checkpoint(false).await;
    let state = &checkpoint.tasks.tasks[0].resume;
    assert_eq!(state.unresolved_failed_command_count(), 1);
    assert!(
        state
            .validation_observations
            .iter()
            .all(|row| row.call_id != "boundary-0")
    );
    let witness = state.view().repair_observation.unwrap();
    assert_eq!(witness.call_id, "boundary-0");
    assert!(witness.ok);
    assert_eq!(
        witness.process.unwrap().state,
        ExecutionProcessState::Stopped
    );
    assert!(state.verifications.is_empty());
}

struct CapturedNativeTools {
    builtin: tool_runtime::BuiltinToolDispatcher,
    outputs: Arc<Mutex<Vec<ToolOutput>>>,
}
#[async_trait::async_trait]
impl ToolDispatcher for CapturedNativeTools {
    fn specs(&self) -> Vec<ToolSpec> {
        [
            "task.manage",
            "fs.read",
            "fs.write",
            "process.run",
            "process.session",
        ]
        .into_iter()
        .map(|name| self.builtin.inspect_tool(name).unwrap())
        .collect()
    }
    fn may_omit_from_round(&self, name: &str) -> bool {
        self.builtin.may_omit_from_round(name)
    }
    fn execution_attribution(&self, call: &ToolCall) -> ToolExecutionAttribution {
        self.builtin.execution_attribution(call)
    }
    fn execution_facts(&self, output: &ToolOutput) -> ToolExecutionFacts {
        self.builtin.execution_facts(output)
    }
    async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        let result = self.builtin.execute(request).await?;
        if let ToolOutcome::Value(output) = &result {
            self.outputs.lock().unwrap().push(output.clone());
        }
        Ok(result)
    }
}

struct NativeInstanceModel {
    step: AtomicU64,
    request_index: AtomicU64,
    python: String,
    outputs: Arc<Mutex<Vec<ToolOutput>>>,
}
impl NativeInstanceModel {
    fn new(outputs: Arc<Mutex<Vec<ToolOutput>>>) -> Self {
        Self {
            step: AtomicU64::new(0),
            request_index: AtomicU64::new(0),
            python: std::env::var("AGENT_PYTHON")
                .unwrap_or_else(|_| if cfg!(windows) { "python" } else { "python3" }.into()),
            outputs,
        }
    }

    fn session(&self, index: usize) -> String {
        self.outputs
            .lock()
            .unwrap()
            .iter()
            .filter(|output| output.metadata["action"] == "start")
            .nth(index)
            .unwrap()
            .metadata["session_id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn service_ready(&self, index: usize) -> AgentResult<bool> {
        let session = self.session(index);
        let marker = if index == 0 { "LOADED:v1" } else { "LOADED:v2" };
        let outputs = self.outputs.lock().unwrap();
        let poll = outputs
            .last()
            .filter(|output| {
                output.ok
                    && output.metadata["action"] == "poll"
                    && output.metadata["session_id"] == session
            })
            .ok_or_else(|| {
                AgentError::Internal(format!("expected a poll for service {session}"))
            })?;
        if poll.metadata["status"] == "running" {
            if poll.model_content.lines().any(|line| line == marker) {
                return Ok(true);
            }
            if poll.metadata["session_elapsed_ms"]
                .as_u64()
                .is_some_and(|ms| ms < 8_000)
            {
                return Ok(false);
            }
        }
        Err(AgentError::Internal(format!(
            "service did not become ready ({marker}): {}",
            poll.model_content
        )))
    }
}
#[async_trait::async_trait]
impl ModelTransport for NativeInstanceModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
        let request_index = self.request_index.fetch_add(1, Ordering::SeqCst);
        let mut step = self.step.fetch_add(1, Ordering::SeqCst);
        // Poll wakes on output, including a startup banner. Only the marker
        // from the expected live service releases the next scripted action.
        if matches!(step, 4 | 10) && !self.service_ready(usize::from(step == 10))? {
            self.step.store(step, Ordering::SeqCst);
            step -= 1;
        }
        let call = match step {
            0 => Some((
                "task.manage",
                json!({"base_anchor_revision":0,"validation_checks":[{"id":"service","requirement":"check this native service instance","source_paths":["service.txt"]}]}),
            )),
            1 => Some(("fs.read", json!({"path":"service.txt"}))),
            2 | 8 => Some((
                "process.session",
                json!({"action":"start","argv":[self.python,"-u","server.py",if step==2 {"running-one.txt"} else {"running-two.txt"}],"validation_check_id":"service"}),
            )),
            3 | 9 => Some((
                "process.session",
                json!({"action":"poll","session_id":self.session(usize::from(step==9)),"wait_ms":1000}),
            )),
            4 => Some(("fs.write", json!({"path":"service.txt","content":"v2"}))),
            5 | 10 => Some((
                "process.run",
                json!({"argv":[self.python,"client.py",if step==5 {"running-one.txt"} else {"running-two.txt"}],"timeout_ms":3000,"validation_check_id":"service"}),
            )),
            7 | 12 => Some((
                "process.session",
                json!({"action":"stop","session_id":self.session(usize::from(step==12))}),
            )),
            6 | 11 | 13 => None,
            _ => panic!("unexpected native fixture call"),
        };
        Ok(ModelOutput {
            content: if call.is_none() {
                "native fixture boundary".into()
            } else {
                String::new()
            },
            tool_calls: call
                .into_iter()
                .map(|(name, arguments)| ToolCall {
                    id: format!("native-instance-{request_index}"),
                    name: name.into(),
                    arguments,
                })
                .collect(),
            usage: Default::default(),
            response_state: None,
        })
    }
}

async fn native_turn(instance: &RuntimeInstance) -> Vec<ToolOutput> {
    let mut events = instance.handle().subscribe();
    instance
        .handle()
        .user_message("continue the native fixture".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(25), async {
        let mut outputs = Vec::new();
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } => outputs.push(output),
                RuntimeEvent::TurnCompleted => return outputs,
                RuntimeEvent::TurnFailed { class, .. } => {
                    panic!("native fixture failed: {class:?}")
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn real_native_instance_keeps_loaded_v1_after_source_edit_and_binds_the_v2_restart() {
    use agent_contracts::{ContentDigest, ValidationRuntimeStatus};
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("service.txt"), "v1").unwrap();
    std::fs::write(
        dir.path().join("server.py"),
        r#"import pathlib,sys,time,http.server
print('STARTING',flush=True)
time.sleep(1.2)
value=pathlib.Path('service.txt').read_text()
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body=value.encode()
        self.send_response(200)
        self.send_header('Content-Length',str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def log_message(self,*args): pass
with http.server.HTTPServer(('127.0.0.1',0),Handler) as server:
    server.timeout=.05
    pathlib.Path(sys.argv[1]).write_text(str(server.server_port))
    print('LOADED:'+value,flush=True)
    end=time.monotonic()+15
    while time.monotonic()<end: server.handle_request()
"#,
    )
    .unwrap();
    std::fs::write(dir.path().join("client.py"),r#"import pathlib,sys,json,urllib.request
port=int(pathlib.Path(sys.argv[1]).read_text())
opener=urllib.request.build_opener(urllib.request.ProxyHandler({}))
with opener.open('http://127.0.0.1:'+str(port),timeout=2) as response:
    running=response.read().decode()
print(json.dumps({'workspace':pathlib.Path('service.txt').read_text(),'running':running}),flush=True)
"#).unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let outputs = Arc::new(Mutex::new(Vec::new()));
    let builtin = tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap();
    for name in [
        "task.manage",
        "fs.read",
        "fs.write",
        "process.run",
        "process.session",
    ] {
        builtin.load(name).unwrap();
    }
    let model = Arc::new(NativeInstanceModel::new(outputs.clone()));
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig {
            max_tool_rounds: 16,
            ..Default::default()
        },
        Arc::new(RecordingContext::default()),
        model,
        Arc::new(CapturedNativeTools { builtin, outputs }),
        Arc::new(PolicyApprovalGate::permissive()),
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
    instance
        .handle()
        .set_focus("native instance identity regression".into())
        .await
        .unwrap();
    let first = native_turn(&instance).await;
    let stale = instance.checkpoint().await.unwrap();
    let second = native_turn(&instance).await;
    let current = instance.checkpoint().await.unwrap();
    let cleanup = native_turn(&instance).await;
    let closed = instance.checkpoint().await.unwrap();
    instance.shutdown().await.unwrap();
    for checkpoint in [&stale, &current, &closed] {
        checkpoint.validate().unwrap();
        assert!(checkpoint.tasks.completed.is_empty());
    }
    assert!(first.iter().all(|output| output.ok), "{first:?}");
    assert!(second.iter().all(|output| output.ok), "{second:?}");
    assert!(cleanup.iter().all(|output| output.ok));
    let old = &stale.tasks.tasks[0].resume.validation_check_observations[0];
    let old_target = old.basis.as_ref().unwrap().runtime_target.as_ref().unwrap();
    assert_eq!(old_target.status, ValidationRuntimeStatus::SourceChanged);
    assert_eq!(
        old_target.launch_sources[0].revision.as_deref(),
        Some(ContentDigest::sha256_bytes(b"v1").to_string().as_str())
    );
    assert_eq!(
        old.observation.source_versions[0].revision.as_deref(),
        Some(ContentDigest::sha256_bytes(b"v2").to_string().as_str())
    );
    let observed = first.last().unwrap().model_content.as_str();
    assert!(
        observed.contains("\"workspace\": \"v2\"") && observed.contains("\"running\": \"v1\""),
        "{observed}"
    );
    let new = current.tasks.tasks[0].resume.validation_check_observations[0]
        .basis
        .as_ref()
        .unwrap()
        .runtime_target
        .as_ref()
        .unwrap();
    assert_eq!(new.status, ValidationRuntimeStatus::LaunchBasisCurrent);
    assert_ne!(old_target.session_id, new.session_id);
    assert_ne!(
        old_target
            .invocation
            .as_ref()
            .unwrap()
            .identity
            .operation_id,
        new.invocation.as_ref().unwrap().identity.operation_id
    );
    assert_eq!(
        new.launch_sources[0].revision.as_deref(),
        Some(ContentDigest::sha256_bytes(b"v2").to_string().as_str())
    );
    assert_eq!(
        closed.tasks.tasks[0]
            .resume
            .runtime_instances
            .iter()
            .filter(|instance| instance.process.state == ExecutionProcessState::Running)
            .count(),
        0
    );
}

struct NativeConsumerModel(NativeInstanceModel, AtomicU64);

#[async_trait::async_trait]
impl ModelTransport for NativeConsumerModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
        let step = self.0.step.fetch_add(1, Ordering::SeqCst);
        let request_index = self.1.fetch_add(1, Ordering::SeqCst);
        if step == 11 {
            let checker_session = self.0.session(1);
            let settled = self
                .0
                .outputs
                .lock()
                .unwrap()
                .iter()
                .rev()
                .find(|output| {
                    output.tool_name == "process.session"
                        && output.metadata["session_id"] == checker_session
                })
                .is_some_and(|output| {
                    output.native_execution_facts().is_some_and(|facts| {
                        facts.process_outcome().is_some_and(|process| {
                            process.state == ExecutionProcessState::Exited
                                && !process.output_pending
                        })
                    })
                });
            if !settled {
                assert!(request_index < 17, "bounded checker must settle naturally");
                self.0.step.store(10, Ordering::SeqCst);
            }
        }
        let check = || json!({"id":"service","requirement":"check this native service instance","source_paths":["service.txt"],"runtime_target":self.0.session(0)});
        let calls = match step {
            0 => vec![(
                "task.manage",
                json!({"base_anchor_revision":0,"validation_checks":[{"id":"service","requirement":"check this native service instance","source_paths":["service.txt"]}]}),
            )],
            1 | 4 | 7 | 9 | 11 => vec![("fs.read", json!({"path":"service.txt"}))],
            2 => vec![(
                "process.session",
                json!({"action":"start","argv":[self.0.python,"-u","-c","import pathlib,time; print(pathlib.Path('service.txt').read_text(),flush=True); time.sleep(15)"]}),
            )],
            3 => vec![(
                "process.session",
                json!({"action":"poll","session_id":self.0.session(0),"wait_ms":100}),
            )],
            5 => vec![(
                "task.manage",
                json!({"base_anchor_revision":1,"validation_checks":[check()]}),
            )],
            6 => vec![(
                "process.run",
                json!({"argv":[self.0.python,"-c","print('preparation complete')"],"timeout_ms":3000}),
            )],
            8 => vec![(
                "process.session",
                json!({"action":"start","argv":[self.0.python,"-u","checker.py"],"validation_check_id":"service","validation_scope":{"phase":"delivery","target":"service"}}),
            )],
            10 => vec![(
                "process.session",
                json!({"action":"poll","session_id":self.0.session(1),"wait_ms":1000}),
            )],
            13 => vec![
                (
                    "process.session",
                    json!({"action":"stop","session_id":self.0.session(1)}),
                ),
                (
                    "process.session",
                    json!({"action":"stop","session_id":self.0.session(0)}),
                ),
            ],
            12 | 14 => vec![],
            _ => panic!("unexpected native consumer step"),
        };
        Ok(ModelOutput {
            content: if calls.is_empty() {
                "native consumer boundary".into()
            } else {
                String::new()
            },
            tool_calls: calls
                .into_iter()
                .enumerate()
                .map(|(index, (name, arguments))| ToolCall {
                    id: format!("native-consumer-{request_index}-{index}"),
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
async fn native_session_consumer_keeps_post_preparation_order_and_live_service_target() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("service.txt"), "v1").unwrap();
    std::fs::write(dir.path().join("checker.py"), r#"import json,time
time.sleep(.2)
print(json.dumps({'schema':'agent.validation.v1','passed':1,'failed':0,'unknown':0,'positive_passed':1,'negative_passed':0,'delivery':{'after_call_id':'native-consumer-6-0','isolated':False,'after_cleanup':True,'coverage':[]}}),flush=True)
"#).unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let outputs = Arc::new(Mutex::new(Vec::new()));
    let builtin = tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap();
    for name in ["task.manage", "fs.read", "process.run", "process.session"] {
        builtin.load(name).unwrap();
    }
    let model = Arc::new(NativeConsumerModel(
        NativeInstanceModel::new(outputs.clone()),
        AtomicU64::new(0),
    ));
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig {
            max_tool_rounds: 20,
            ..Default::default()
        },
        Arc::new(RecordingContext::default()),
        model.clone(),
        Arc::new(CapturedNativeTools { builtin, outputs }),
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
    .with_artifact_workspace(workspace);
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let instance = RuntimeInstance::spawn(host, services);
    instance.start().await.unwrap();
    instance
        .handle()
        .set_focus("native async consumer regression".into())
        .await
        .unwrap();
    let first = native_turn(&instance).await;
    let checkpoint = instance.checkpoint().await.unwrap();
    let cleanup = native_turn(&instance).await;
    instance.shutdown().await.unwrap();
    assert!(first.iter().all(|output| output.ok), "{first:?}");
    assert!(cleanup.iter().all(|output| output.ok));
    checkpoint.validate().unwrap();
    let state = &checkpoint.tasks.tasks[0].resume;
    let check = &state.validation_check_observations[0];
    assert_eq!(check.observation.tool_name, "process.session");
    assert_eq!(
        check
            .observation
            .invocation
            .as_ref()
            .unwrap()
            .identity
            .call_id,
        "native-consumer-8-0"
    );
    assert_eq!(
        check.observation.process.as_ref().unwrap().exit_code,
        Some(0)
    );
    let basis = check.basis.as_ref().unwrap();
    assert_eq!(
        basis.consumer_after.as_ref().unwrap().call_id,
        "native-consumer-6-0"
    );
    let target = basis.runtime_target.as_ref().unwrap();
    assert_eq!(target.session_id.unwrap().to_string(), model.0.session(0));
    assert_eq!(
        target.status,
        agent_contracts::ValidationRuntimeStatus::LaunchBasisCurrent
    );
    assert!(basis.invalidated.is_none());
    assert!(state.verifications.is_empty());
    assert!(checkpoint.tasks.completed.is_empty());
}
