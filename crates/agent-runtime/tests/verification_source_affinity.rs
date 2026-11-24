//! Source-affine schema residency through the real Actor. The fixture source
//! has no Verify role, so semantic-role fallback cannot hide a basis bug.
use agent_contracts::{
    AgentError, AgentResult, ModelCapabilities, ModelOutput, ModelRequest, ModelTransport,
    RuntimeEvent, ToolCall, ToolCatalogEntry, ToolDispatcher, ToolExecutionAttribution,
    ToolExecutionPurpose, ToolExecutionRequest, ToolLeaseReconcileReport, ToolLifecycle,
    ToolOutcome, ToolOutput, ToolRisk, ToolSpec, VerificationReuse,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::Duration;

const SOURCE: &str = "fixture.source-check";

#[derive(Default)]
struct AffinityModel {
    requests: Mutex<Vec<ModelRequest>>,
    gc_roots: Arc<Mutex<Vec<Vec<String>>>>,
    decision_roots: Mutex<Vec<Vec<String>>>,
}

#[async_trait::async_trait]
impl ModelTransport for AffinityModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let mut requests = self.requests.lock().unwrap();
        let round = requests.len();
        self.decision_roots.lock().unwrap().push(
            self.gc_roots
                .lock()
                .unwrap()
                .last()
                .cloned()
                .unwrap_or_default(),
        );
        requests.push(request);
        let call = match round {
            0 => Some((SOURCE, json!({}))),
            1 => Some((
                "task.manage",
                json!({"base_anchor_revision":0,
                "plan_progress":["progress-only CAS preserves verification basis"]}),
            )),
            _ => None,
        };
        Ok(ModelOutput {
            content: if call.is_none() {
                "fixture boundary reached".into()
            } else {
                String::new()
            },
            tool_calls: call
                .into_iter()
                .map(|(name, arguments)| ToolCall {
                    id: format!("affinity-{round}"),
                    name: name.into(),
                    arguments,
                })
                .collect(),
            usage: Default::default(),
            response_state: None,
        })
    }
}

struct AffinityDispatcher {
    builtin: tool_runtime::BuiltinToolDispatcher,
    loaded: AtomicBool,
    source_ok: bool,
    reloads: AtomicUsize,
    roots: Arc<Mutex<Vec<Vec<String>>>>,
    source_calls: AtomicUsize,
}

impl AffinityDispatcher {
    fn source_spec() -> ToolSpec {
        ToolSpec {
            name: SOURCE.into(),
            description: "host-attributed offline source fixture".into(),
            input_schema: json!({"type":"object","additionalProperties":false}),
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            // The host can own attribution without advertising a generic
            // Verify role. Exact source continuity must still work.
            roles: Vec::new(),
        }
    }
    fn manage_spec(&self) -> ToolSpec {
        self.builtin.inspect_tool("task.manage").unwrap()
    }
}

#[async_trait::async_trait]
impl ToolDispatcher for AffinityDispatcher {
    fn specs(&self) -> Vec<ToolSpec> {
        let mut specs = vec![self.manage_spec()];
        if self.loaded.load(Ordering::SeqCst) {
            specs.push(Self::source_spec());
        }
        specs
    }
    fn catalog(&self) -> Vec<ToolCatalogEntry> {
        [self.manage_spec(), Self::source_spec()]
            .into_iter()
            .map(|spec| ToolCatalogEntry {
                state: if spec.name != SOURCE || self.loaded.load(Ordering::SeqCst) {
                    ToolLifecycle::Loaded
                } else {
                    ToolLifecycle::Warm
                },
                name: spec.name,
                owner: "offline-host".into(),
                description: spec.description,
                risk: spec.risk,
                roles: spec.roles,
            })
            .collect()
    }
    fn inspect_tool(&self, name: &str) -> Option<ToolSpec> {
        match name {
            SOURCE => Some(Self::source_spec()),
            "task.manage" => Some(self.manage_spec()),
            _ => None,
        }
    }
    fn gc(&self, roots: &[String]) {
        self.roots.lock().unwrap().push(roots.to_vec());
        if self.source_calls.load(Ordering::SeqCst) > 0 && !roots.iter().any(|name| name == SOURCE)
        {
            self.loaded.store(false, Ordering::SeqCst);
        }
    }
    fn reconcile_leases(&self, roots: &[String]) -> ToolLeaseReconcileReport {
        let mut report = ToolLeaseReconcileReport::default();
        if self.source_calls.load(Ordering::SeqCst) > 0 && self.loaded.load(Ordering::SeqCst) {
            if roots.iter().any(|name| name == SOURCE) {
                report.record_retained();
            } else {
                self.loaded.store(false, Ordering::SeqCst);
                report.record_released(SOURCE);
            }
        }
        report
    }
    fn load_tool_for_lease(&self, name: &str) -> AgentResult<()> {
        if name != SOURCE {
            return Err(AgentError::InvalidRequest("unknown fixture source".into()));
        }
        self.loaded.store(true, Ordering::SeqCst);
        self.reloads.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn unload_tool(&self, name: &str) -> AgentResult<()> {
        if name != SOURCE {
            return Err(AgentError::InvalidRequest("unknown fixture source".into()));
        }
        self.loaded.store(false, Ordering::SeqCst);
        Ok(())
    }
    fn execution_attribution(&self, call: &ToolCall) -> ToolExecutionAttribution {
        if call.name == SOURCE {
            ToolExecutionAttribution::bounded(
                ToolExecutionPurpose::Verify,
                Vec::<String>::new(),
                VerificationReuse::TaskScoped,
            )
        } else {
            self.builtin.execution_attribution(call)
        }
    }
    async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        if request.call.name != SOURCE {
            return self.builtin.execute(request).await;
        }
        self.source_calls.fetch_add(1, Ordering::SeqCst);
        Ok(ToolOutcome::Value(ToolOutput {
            call_id: request.call.id,
            tool_name: SOURCE.into(),
            ok: self.source_ok,
            summary: if self.source_ok {
                "source check passed".into()
            } else {
                "source check failed".into()
            },
            model_content: "offline source result".into(),
            artifact_ref: None,
            metadata: json!({"mutates_workspace":false}),
        }))
    }
}

async fn wait_turn(
    events: &mut tokio::sync::broadcast::Receiver<agent_contracts::RuntimeEventEnvelope>,
) {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed { .. } => panic!("source fixture turn failed"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
}

async fn source_scenario(source_ok: bool, change_authority: bool) {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let model = Arc::new(AffinityModel::default());
    let dispatcher = Arc::new(AffinityDispatcher {
        builtin: tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap(),
        loaded: AtomicBool::new(true),
        source_ok,
        reloads: AtomicUsize::new(0),
        roots: model.gc_roots.clone(),
        source_calls: AtomicUsize::new(0),
    });
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        model.clone(),
        dispatcher.clone(),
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
        .set_focus("maintain one source-attributed check".into())
        .await
        .unwrap();
    instance
        .handle()
        .user_message("run the source fixture and record progress".into())
        .await
        .unwrap();
    wait_turn(&mut events).await;
    let first = instance.checkpoint().await.unwrap();
    let task = &first.tasks.tasks[0];
    assert_eq!(task.anchor.revision, 1);
    assert_eq!(task.anchor.verification_revision, 0);
    assert_eq!(task.resume.verification_sources.len(), 1);
    assert_eq!(task.resume.verification_sources[0].anchor_revision, 0);
    assert_eq!(dispatcher.source_calls.load(Ordering::SeqCst), 1);

    // Explicit unload is a legal host action even while a runtime source is
    // rooted. A due next decision must restore it from the current basis.
    dispatcher.unload_tool(SOURCE).unwrap();
    if change_authority {
        instance
            .handle()
            .patch_task_anchor(
                task.id,
                1,
                agent_runtime::task::AnchorPatch {
                    constraints: Some(vec!["new operator boundary".into()]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }
    instance
        .handle()
        .user_message("report the current verification evidence".into())
        .await
        .unwrap();
    wait_turn(&mut events).await;
    let final_checkpoint = instance.checkpoint().await.unwrap();
    instance.shutdown().await.unwrap();
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    let after_progress_has_source = requests[2].tools.iter().any(|spec| spec.name == SOURCE);
    let after_unload_has_source = requests[3].tools.iter().any(|spec| spec.name == SOURCE);
    assert_eq!(
        after_progress_has_source, !source_ok,
        "progress CAS must preserve a due source lease, and not pin an already current source"
    );
    assert_eq!(
        after_unload_has_source,
        !source_ok && !change_authority,
        "reload only a due source from the same verification basis"
    );
    if !source_ok && !change_authority {
        assert!(dispatcher.reloads.load(Ordering::SeqCst) >= 1);
        assert!(
            model.decision_roots.lock().unwrap()[2]
                .iter()
                .any(|name| name == SOURCE),
            "real GC roots must contain the source after progress-only CAS"
        );
    }
    if change_authority {
        assert_eq!(
            final_checkpoint.tasks.tasks[0].anchor.verification_revision,
            1
        );
    }
    assert!(
        final_checkpoint.current_task_id.is_some() && final_checkpoint.tasks.completed.is_empty()
    );
}

#[tokio::test]
async fn progress_only_cas_keeps_due_source_through_gc_and_explicit_unload() {
    source_scenario(false, false).await;
}

#[tokio::test]
async fn source_is_not_pinned_when_verification_is_not_due() {
    source_scenario(true, false).await;
}

#[tokio::test]
async fn authority_change_does_not_reload_an_old_basis_source() {
    source_scenario(false, true).await;
}
