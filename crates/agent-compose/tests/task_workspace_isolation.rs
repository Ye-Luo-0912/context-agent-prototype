//! Physical host allocation -> real Core writes -> Actor/checkpoint fences.
//! Offline transport fixtures; these do not measure real model quality.
use agent_contracts::{
    AgentResult, ModelCapabilities, ModelOutput, ModelRequest, ModelTransport, RuntimeEvent,
    TaskId, ToolCall,
};
use agent_core::PolicyApprovalGate;
use agent_runtime::RuntimeServices;
use agent_runtime::{
    AuthorityRecoveryServices, ModuleHost, ProofVerifier, ProofVerifierOutcome,
    ProofVerifierRequest, RuntimeInstance,
};
use agent_workspace::{TaskWorkspaceLimits, Workspace};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

struct WriteThenRead {
    label: &'static str,
    calls: AtomicUsize,
}

struct ScopeOnlyVerifier(String);
#[async_trait::async_trait]
impl ProofVerifier for ScopeOnlyVerifier {
    fn workspace_scope_identity(&self) -> Option<String> {
        Some(self.0.clone())
    }
    async fn verify_exact(&self, _: ProofVerifierRequest) -> AgentResult<ProofVerifierOutcome> {
        panic!("a wrong task verifier must not be invoked")
    }
}

fn raw_services(
    workspace: &Workspace,
    model: Arc<WriteThenRead>,
    config: agent_core::CoreAuthorityConfig,
) -> RuntimeServices {
    RuntimeServices::try_new(
        config,
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        model,
        Arc::new(tool_runtime::BuiltinToolDispatcher::new(workspace.clone()).unwrap()),
        Arc::new(PolicyApprovalGate::permissive()),
        None,
        AuthorityRecoveryServices::new(
            Arc::new(
                agent_storage::FileOperationJournal::open(
                    workspace
                        .state_dir()
                        .join(format!("fixture-{}.jsonl", TaskId::new())),
                )
                .unwrap()
                .0,
            ),
            None,
        ),
    )
    .unwrap()
}
#[async_trait::async_trait]
impl ModelTransport for WriteThenRead {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, _: ModelRequest) -> AgentResult<ModelOutput> {
        let round = self.calls.fetch_add(1, Ordering::SeqCst);
        let call = match round {
            0 => Some(ToolCall {
                id: "write".into(),
                name: "fs.write".into(),
                arguments: json!({"path":"note.txt","content":self.label}),
            }),
            1 => Some(ToolCall {
                id: "read".into(),
                name: "fs.read".into(),
                arguments: json!({"path":"note.txt"}),
            }),
            _ => None,
        };
        Ok(ModelOutput {
            content: if call.is_none() {
                "Ready for operator review".into()
            } else {
                String::new()
            },
            tool_calls: call.into_iter().collect(),
            usage: Default::default(),
            response_state: None,
        })
    }
}

async fn compose(
    workspace: Workspace,
    label: &'static str,
) -> anyhow::Result<agent_compose::ComposedRuntime> {
    let context = Arc::new(SimpleContextEngine::new(SimpleContextConfig {
        context_store_dir: Some(workspace.state_dir().join("context-store")),
        ..Default::default()
    }));
    let mut config = agent_compose::ComposeConfig::product_baseline(
        workspace.clone(),
        context,
        Arc::new(WriteThenRead {
            label,
            calls: AtomicUsize::new(0),
        }),
        Arc::new(PolicyApprovalGate::permissive()),
        Arc::new(tool_runtime::BuiltinToolDispatcher::new(workspace.clone()).unwrap()),
    );
    config.artifact_store = Some(Arc::new(workspace));
    agent_compose::compose(config).await
}

async fn run(runtime: &agent_compose::ComposedRuntime, goal: &str) {
    let mut events = runtime.subscribe();
    runtime.instance.start().await.unwrap();
    runtime.handle().set_focus(goal.into()).await.unwrap();
    runtime
        .handle()
        .user_message("write the isolated note and read it back".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        let mut writes = 0;
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ToolFinished { output, .. } if output.tool_name == "fs.write" => {
                    assert!(output.ok);
                    writes += 1;
                }
                RuntimeEvent::TurnFailed { .. } => panic!("isolated fixture failed"),
                RuntimeEvent::TurnCompleted => {
                    assert_eq!(writes, 1);
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn real_core_writes_are_task_local_and_restore_cannot_cross_bindings() {
    let source = tempfile::tempdir().unwrap();
    let pool = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("note.txt"), "seed").unwrap();
    let aid = TaskId::new();
    let bid = TaskId::new();
    let a = Workspace::prepare_task_isolation(
        source.path(),
        pool.path(),
        aid,
        TaskWorkspaceLimits::default(),
    )
    .await
    .unwrap();
    let b = Workspace::prepare_task_isolation(
        source.path(),
        pool.path(),
        bid,
        TaskWorkspaceLimits::default(),
    )
    .await
    .unwrap();
    let a = compose(a, "task A").await.unwrap();
    let b = compose(b, "task B").await.unwrap();
    tokio::join!(run(&a, "A goal"), run(&b, "B goal"));
    assert_eq!(
        std::fs::read_to_string(a.workspace.root().join("note.txt")).unwrap(),
        "task A"
    );
    assert_eq!(
        std::fs::read_to_string(b.workspace.root().join("note.txt")).unwrap(),
        "task B"
    );
    assert_eq!(
        std::fs::read_to_string(source.path().join("note.txt")).unwrap(),
        "seed"
    );
    let ac = a.checkpoint().await.unwrap();
    let bc = b.checkpoint().await.unwrap();
    assert_eq!(ac.current_task_id, Some(aid));
    assert_eq!(bc.current_task_id, Some(bid));
    assert!(ac.tasks.completed.is_empty() && bc.tasks.completed.is_empty());
    assert_eq!(
        ac.run_metadata
            .task_workspace_binding
            .as_ref()
            .unwrap()
            .task_id,
        aid
    );
    assert!(
        a.handle()
            .set_focus("another task goal".into())
            .await
            .is_err()
    );
    let before = a.checkpoint().await.unwrap();
    assert!(a.instance.restore(bc).await.is_err());
    let after = a.checkpoint().await.unwrap();
    assert_eq!(before.current_task_id, after.current_task_id);
    assert!(after.context.to_string().contains("A goal"));
    assert!(
        !after.context.to_string().contains("B goal"),
        "foreign restore must be refused before mutation"
    );
    assert!(
        compose(a.workspace.clone(), "duplicate").await.is_err(),
        "lease refusal precedes child reconciliation"
    );
    let mut wrong = ac.clone();
    wrong
        .run_metadata
        .task_workspace_binding
        .as_mut()
        .unwrap()
        .snapshot_digest = "0".repeat(64);
    assert!(a.instance.restore(wrong).await.is_err());
    a.instance.restore(ac).await.unwrap();
    assert_eq!(a.checkpoint().await.unwrap().current_task_id, Some(aid));
    a.handle().suspend_task().await.unwrap();
    let mut resumed = a.subscribe();
    a.handle()
        .user_message("continue the same isolated task after suspending focus".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(
                resumed.recv().await.unwrap().event,
                RuntimeEvent::TurnCompleted
            ) {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(a.checkpoint().await.unwrap().current_task_id, Some(aid));
    a.shutdown().await.unwrap();
    b.shutdown().await.unwrap();
}

#[tokio::test]
async fn claimed_runtime_lease_cannot_be_attached_to_a_different_workspace() {
    let source = tempfile::tempdir().unwrap();
    let pool = tempfile::tempdir().unwrap();
    let a = Arc::new(
        Workspace::prepare_task_isolation(
            source.path(),
            pool.path(),
            TaskId::new(),
            TaskWorkspaceLimits::default(),
        )
        .await
        .unwrap(),
    );
    let b = Arc::new(
        Workspace::prepare_task_isolation(
            source.path(),
            pool.path(),
            TaskId::new(),
            TaskWorkspaceLimits::default(),
        )
        .await
        .unwrap(),
    );
    let lease = a.claim_task_runtime().unwrap();
    let services = RuntimeServices::try_new(
        agent_core::CoreAuthorityConfig::default(),
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        Arc::new(WriteThenRead {
            label: "none",
            calls: AtomicUsize::new(0),
        }),
        Arc::new(tool_runtime::BuiltinToolDispatcher::new((*b).clone()).unwrap()),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
        agent_runtime::AuthorityRecoveryServices::new(
            Arc::new(
                agent_storage::FileOperationJournal::open(
                    b.state_dir().join("fixture-operations.jsonl"),
                )
                .unwrap()
                .0,
            ),
            None,
        ),
    )
    .unwrap();
    assert!(services.with_claimed_task_workspace(b, lease).is_err());
}

#[tokio::test]
async fn composition_refuses_a_dispatcher_or_artifact_store_from_another_task() {
    let source = tempfile::tempdir().unwrap();
    let pool = tempfile::tempdir().unwrap();
    let a = Workspace::prepare_task_isolation(
        source.path(),
        pool.path(),
        TaskId::new(),
        TaskWorkspaceLimits::default(),
    )
    .await
    .unwrap();
    let b = Workspace::prepare_task_isolation(
        source.path(),
        pool.path(),
        TaskId::new(),
        TaskWorkspaceLimits::default(),
    )
    .await
    .unwrap();
    let make = |tools: Workspace, store: Workspace| {
        let mut config = agent_compose::ComposeConfig::product_baseline(
            b.clone(),
            Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
            Arc::new(WriteThenRead {
                label: "wrong",
                calls: AtomicUsize::new(0),
            }),
            Arc::new(PolicyApprovalGate::permissive()),
            Arc::new(tool_runtime::BuiltinToolDispatcher::new(tools).unwrap()),
        );
        config.artifact_store = Some(Arc::new(store));
        config
    };
    assert!(
        agent_compose::compose(make(a.clone(), b.clone()))
            .await
            .is_err()
    );
    assert!(agent_compose::compose(make(b.clone(), a)).await.is_err());
    let valid = compose(b, "valid").await.unwrap();
    valid.instance.start().await.unwrap();
    valid.shutdown().await.unwrap();
}

#[tokio::test]
async fn physical_workspace_replacement_fences_the_live_actor_before_a_new_turn() {
    let source = tempfile::tempdir().unwrap();
    let pool = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("note.txt"), "seed").unwrap();
    let workspace = Workspace::prepare_task_isolation(
        source.path(),
        pool.path(),
        TaskId::new(),
        TaskWorkspaceLimits::default(),
    )
    .await
    .unwrap();
    let runtime = compose(workspace, "settled task").await.unwrap();
    run(&runtime, "bound goal").await;
    let root = runtime.workspace.root().to_path_buf();
    let held = root.with_file_name("workspace-held-test");
    std::fs::rename(&root, &held).unwrap();
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("note.txt"), "replacement must remain untouched").unwrap();
    let error = runtime
        .handle()
        .user_message("try another write".into())
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        agent_contracts::AgentError::RecoveryRequired(_)
    ));
    assert!(
        runtime
            .handle()
            .activate_task_reporting(runtime.workspace.task_binding().unwrap().task_id)
            .await
            .is_err()
    );
    assert!(
        runtime
            .handle()
            .pin("must not be installed".into())
            .await
            .is_err()
    );
    assert!(
        runtime
            .handle()
            .complete_current_task("must not close".into())
            .await
            .is_err()
    );
    assert!(
        runtime
            .handle()
            .status_snapshot()
            .await
            .unwrap()
            .focus_task_id
            .is_some()
    );
    assert!(matches!(
        runtime.handle().continue_active_task().await.unwrap_err(),
        agent_contracts::AgentError::RecoveryRequired(_)
    ));
    assert!(
        runtime.checkpoint().await.is_err(),
        "cannot stamp a replaced physical allocation as trusted"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("note.txt")).unwrap(),
        "replacement must remain untouched"
    );
    assert_eq!(
        std::fs::read_to_string(held.join("note.txt")).unwrap(),
        "settled task"
    );
    let _ = runtime.shutdown().await;
}

#[tokio::test]
async fn late_host_miswiring_and_missing_lease_are_refused_before_serving_or_inference() {
    let source = tempfile::tempdir().unwrap();
    let pool = tempfile::tempdir().unwrap();
    for scenario in 0..4 {
        let a = Arc::new(
            Workspace::prepare_task_isolation(
                source.path(),
                pool.path(),
                TaskId::new(),
                TaskWorkspaceLimits::default(),
            )
            .await
            .unwrap(),
        );
        let b = Arc::new(
            Workspace::prepare_task_isolation(
                source.path(),
                pool.path(),
                TaskId::new(),
                TaskWorkspaceLimits::default(),
            )
            .await
            .unwrap(),
        );
        let model = Arc::new(WriteThenRead {
            label: "must not run",
            calls: AtomicUsize::new(0),
        });
        let mut config = agent_core::CoreAuthorityConfig::default();
        if scenario == 1 {
            config.output_broker = Some(Arc::new(agent_workspace::WorkspaceOutputBroker::new(
                b.clone(),
            )));
        }
        let mut services = raw_services(&a, model.clone(), config);
        if scenario != 3 {
            services = services.with_task_workspace(a.clone()).unwrap();
        }
        services =
            services.with_artifact_workspace(if scenario == 0 { b.clone() } else { a.clone() });
        if scenario == 2 {
            services = services.with_proof_verifier(Arc::new(ScopeOnlyVerifier(
                b.task_binding().unwrap().fingerprint(),
            )));
        }
        let mut host = ModuleHost::new();
        host.start().await.unwrap();
        let runtime = RuntimeInstance::spawn(host, services);
        let mut events = runtime.handle().subscribe();
        assert!(matches!(
            runtime.start().await.unwrap_err(),
            agent_contracts::AgentError::RecoveryRequired(_)
        ));
        assert_eq!(model.calls.load(Ordering::SeqCst), 0);
        assert!(
            !std::fs::read_dir(b.state_dir().join("artifacts"))
                .unwrap()
                .next()
                .is_some(),
            "must not persist to another task"
        );
        while let Ok(event) = events.try_recv() {
            assert!(
                !matches!(event.event, RuntimeEvent::RunStarted),
                "bad host config must not enter Serving"
            );
        }
        let _ = runtime.shutdown().await;
    }
}

#[tokio::test]
async fn isolated_services_cannot_be_downgraded_to_an_unbound_workspace() {
    let source = tempfile::tempdir().unwrap();
    let pool = tempfile::tempdir().unwrap();
    let legacy = tempfile::tempdir().unwrap();
    let a = Arc::new(
        Workspace::prepare_task_isolation(
            source.path(),
            pool.path(),
            TaskId::new(),
            TaskWorkspaceLimits::default(),
        )
        .await
        .unwrap(),
    );
    let services = raw_services(
        &a,
        Arc::new(WriteThenRead {
            label: "none",
            calls: AtomicUsize::new(0),
        }),
        agent_core::CoreAuthorityConfig::default(),
    )
    .with_task_workspace(a)
    .unwrap();
    assert!(
        services
            .with_task_workspace(Arc::new(Workspace::open(legacy.path()).await.unwrap()))
            .is_err()
    );
}
