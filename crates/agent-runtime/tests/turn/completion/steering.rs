use super::*;

#[tokio::test]
async fn queued_correction_preempts_verified_closure_on_its_original_task() {
    use agent_contracts::InputLifecycle;
    const CORRECTION: &str = "Keep the change within the original task.";
    #[derive(Debug, Default)]
    struct HeldCompletion {
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
        calls: AtomicUsize,
    }
    #[async_trait::async_trait]
    impl ModelTransport for HeldCompletion {
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }
        async fn complete(&self, _: ModelRequest) -> AgentResult<ModelOutput> {
            let first = self.calls.fetch_add(1, Ordering::SeqCst) == 0;
            if first {
                self.entered.notify_one();
                self.release.notified().await;
            }
            Ok(ModelOutput {
                content: if first {
                    String::new()
                } else {
                    "Observed follow-up".into()
                },
                tool_calls: if first {
                    vec![ToolCall {
                        id: "finish-original".into(),
                        name: "task.complete".into(),
                        arguments: json!({"summary":"Original task is verified","artifacts":[]}),
                    }]
                } else {
                    vec![]
                },
                usage: Default::default(),
                response_state: None,
            })
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let model = Arc::new(HeldCompletion::default());
    let services = RuntimeServices::new(
        CoreAuthorityConfig::default(),
        Arc::new(TestContextEngine),
        Arc::new(WithCompletionVerificationModel::new(model.clone())),
        Arc::new(WithCompletionVerificationTools {
            inner: CompletionToolDispatcher {
                workspace: Some((*workspace).clone()),
            },
        }),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    )
    .with_artifact_workspace(workspace);
    let mut modules = ModuleHost::new();
    modules.start().await.unwrap();
    let instance = RuntimeInstance::spawn(modules, services);
    instance.start().await.unwrap();
    let handle = instance.handle();
    declare_completion_acceptance(handle, "finish the verified original task").await;
    let original = handle
        .status_snapshot()
        .await
        .unwrap()
        .focus_task_id
        .unwrap();
    let mut events = handle.subscribe();
    handle
        .user_message("finish the verified original task".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(6), model.entered.notified())
        .await
        .unwrap();
    let ack = handle
        .steer_active_task(CORRECTION.into(), Some(original))
        .await
        .unwrap();
    assert_eq!(
        ack,
        agent_runtime::SteeringOutcome::Accepted {
            disposition: agent_runtime::SteeringDisposition::Queued,
            task_id: original
        }
    );
    model.release.notify_one();
    let target = tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            let row = events.recv().await.unwrap();
            if let RuntimeEvent::UserMessageAccepted { input } = row.event
                && input.preview == CORRECTION
                && input.lifecycle == InputLifecycle::Applied
            {
                break input.task_id;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(target, Some(original));
    assert_eq!(handle.list_tasks().await.unwrap().len(), 1);
    assert!(handle.status_snapshot().await.unwrap().focus_task_id == Some(original));
    tokio::time::timeout(Duration::from_secs(6), async {
        while !matches!(
            events.recv().await.unwrap().event,
            RuntimeEvent::TurnCompleted
        ) {}
    })
    .await
    .unwrap();
    instance.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_and_steering_remain_live_during_core_effect_commit() {
    steer_during_core_effect_commit(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn withdrawn_interrupt_does_not_cancel_the_committing_turn() {
    steer_during_core_effect_commit(true).await;
}

async fn steer_during_core_effect_commit(withdraw: bool) {
    use agent_contracts::{
        Effect, EffectDurability, EffectReceipt, RuntimeInputId, ToolSemanticRole,
    };
    use agent_platform_protocol::{InputDelivery, WorkInputAction, WorkInputRequest};
    #[derive(Default, Clone)]
    struct Gate {
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
        commits: Arc<AtomicUsize>,
    }
    #[async_trait::async_trait]
    impl Effect for Gate {
        fn describe(&self) -> String {
            "controlled local commit".into()
        }
        async fn commit(self: Box<Self>) -> EffectReceipt {
            self.entered.notify_one();
            self.release.notified().await;
            self.commits.fetch_add(1, Ordering::SeqCst);
            EffectReceipt::Applied {
                durability: EffectDurability::Durable,
                evidence: None,
            }
        }
        async fn rollback(self: Box<Self>, _: &str) -> AgentResult<()> {
            Ok(())
        }
    }
    #[async_trait::async_trait]
    impl ToolDispatcher for Gate {
        fn specs(&self) -> Vec<ToolSpec> {
            vec![ToolSpec {
                name: "fs.read".into(),
                description: "prepared local fixture".into(),
                input_schema: json!({"type":"object"}),
                risk: ToolRisk::WorkspaceWrite,
                output_budget: None,
                roles: vec![ToolSemanticRole::ReadResource],
            }]
        }
        async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
            Ok(ToolOutcome::PreparedEffect {
                output: ToolOutput {
                    call_id: request.call.id,
                    tool_name: request.call.name,
                    ok: true,
                    summary: "staged".into(),
                    model_content: "staged".into(),
                    artifact_ref: None,
                    metadata: json!({}),
                },
                effect: Box::new(self.clone()),
            })
        }
    }
    let gate = Arc::new(Gate::default());
    let model = Arc::new(TwoRoundToolModel::default());
    let handle = spawn_with_approval(
        model.clone(),
        Arc::new(TestContextEngine),
        gate.clone(),
        Arc::new(PolicyApprovalGate::permissive()),
    )
    .await;
    handle
        .set_focus("local commit fixture".into())
        .await
        .unwrap();
    let task = handle.list_tasks().await.unwrap()[0].id;
    let mut events = handle.subscribe();
    handle.user_message("run the fixture".into()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(4), gate.entered.notified())
        .await
        .unwrap();
    let status_handle = handle.clone();
    let status = tokio::spawn(async move { status_handle.status_snapshot().await });
    let steer_handle = handle.clone();
    let input_id = RuntimeInputId::new();
    let steer = tokio::spawn(async move {
        steer_handle
            .work_input(WorkInputRequest {
                task_id: task,
                input_id,
                action: WorkInputAction::Deliver {
                    instruction: "Changed while committing.".into(),
                    interrupt: true,
                    expected_revision: None,
                    expected_turn: None,
                },
            })
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), status)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let receipt = tokio::time::timeout(Duration::from_secs(2), steer)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(receipt.state, InputDelivery::Queued);
    assert_eq!(receipt.task_id, task);
    if withdraw {
        let receipt = handle
            .work_input(WorkInputRequest {
                task_id: task,
                input_id,
                action: WorkInputAction::Withdraw,
            })
            .await
            .unwrap();
        assert_eq!(receipt.state, InputDelivery::Withdrawn);
    }
    assert_eq!(gate.commits.load(Ordering::SeqCst), 0);
    gate.release.notify_one();
    let cancelled = tokio::time::timeout(Duration::from_secs(3), async {
        let mut cancelled = false;
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::TurnCancelled { .. } => {
                    assert!(!withdraw, "withdrawn input cancelled the turn");
                    cancelled = true;
                }
                RuntimeEvent::TurnCompleted => break cancelled,
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(cancelled, !withdraw);
    assert_eq!(gate.commits.load(Ordering::SeqCst), 1);
    assert_eq!(model.rounds.load(Ordering::SeqCst), 2);
    let receipt = handle
        .work_input(WorkInputRequest {
            task_id: task,
            input_id,
            action: WorkInputAction::Query,
        })
        .await
        .unwrap();
    assert_eq!(
        receipt.state,
        if withdraw {
            InputDelivery::Withdrawn
        } else {
            InputDelivery::Applied
        }
    );
}
