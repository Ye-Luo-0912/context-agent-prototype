//! Failed usage writes must fence admission without certifying missing data.
use agent_contracts::{
    AgentError, AgentResult, EventJournal, ModelAttemptProtocol, ModelAttemptState,
    ModelCapabilities, ModelOutput, ModelRequest, ModelTransport, ModelUsage, RuntimeEvent,
    RuntimeEventEnvelope, UsageIdentity,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::sync::Notify;

#[derive(Clone, Copy, Debug)]
enum Mode {
    UnknownFailure,
    KnownFailure,
    KnownCancellation,
    OutputLimit,
    Parked,
    LateFailureWithSuccessor,
    ObserveAttempt,
}
struct Model {
    mode: Mode,
    calls: AtomicUsize,
    entered: Notify,
    release: Notify,
}
fn usage() -> ModelUsage {
    ModelUsage {
        input_tokens: Some(123),
        output_tokens: Some(7),
        cached_input_tokens: Some(80),
        ..Default::default()
    }
}

#[tokio::test]
async fn late_audit_failure_stops_successor_model_admission() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("source.txt"), "retained source").unwrap();
    let model = Arc::new(Model {
        mode: Mode::LateFailureWithSuccessor,
        calls: AtomicUsize::new(0),
        entered: Notify::new(),
        release: Notify::new(),
    });
    let journal = Arc::new(Journal {
        reject: AtomicBool::new(false),
        reject_input: Some(123),
        reject_attempt: None,
        rows: Mutex::new(vec![]),
    });
    let runtime = instance(directory.path(), model.clone(), journal.clone()).await;
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message("first parked decision".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), model.entered.notified())
        .await
        .unwrap();
    runtime.handle().cancel_turn().await.unwrap();
    runtime
        .handle()
        .user_message("successor already admitted".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), model.entered.notified())
        .await
        .unwrap();
    journal.reject.store(true, Ordering::SeqCst);
    model.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(
                events.recv().await.unwrap().event,
                RuntimeEvent::RecoveryRequired
            ) {
                break;
            }
        }
    })
    .await
    .unwrap();
    model.release.notify_one();
    let extra_admission = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::ModelStarted { .. } => break true,
                RuntimeEvent::TurnCompleted
                | RuntimeEvent::TurnFailed { .. }
                | RuntimeEvent::TurnCommitFailed { .. } => break false,
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    runtime.shutdown().await.unwrap();
    assert!(
        !extra_admission,
        "a failed old usage write must stop further inference"
    );
    assert_eq!(model.calls.load(Ordering::SeqCst), 2);
    assert!(journal.rows.lock().unwrap().iter().any(|event| matches!(
        event,
        RuntimeEvent::ModelUsed {
            input_tokens: 456,
            ..
        }
    )));
}
#[async_trait::async_trait]
impl ModelTransport for Model {
    fn cache_capabilities(&self) -> Option<agent_contracts::ModelCacheCapabilities> {
        Some(agent_contracts::ModelCacheCapabilities {
            mechanism: agent_contracts::CacheMechanism::AutomaticPrefix,
            usage_reporting: agent_contracts::CacheUsageReporting::Read,
        })
    }
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            tool_calls: matches!(self.mode, Mode::ObserveAttempt),
            ..Default::default()
        }
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let attempt = if matches!(self.mode, Mode::ObserveAttempt) {
            let observer = request.attempt_observer.unwrap();
            let number = observer
                .admit(ModelAttemptProtocol::ChatCompletions)
                .await?;
            Some((observer, number))
        } else {
            None
        };
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        match self.mode {
            Mode::ObserveAttempt => {
                let (observer, number) = attempt.unwrap();
                let usage = usage();
                observer.settle(number, Some(&usage)).await?;
                Ok(ModelOutput {
                    content: "recorded result".into(),
                    tool_calls: vec![],
                    usage,
                    response_state: None,
                })
            }
            Mode::UnknownFailure => Err(AgentError::Model("fixture failed without usage".into())),
            Mode::KnownFailure => Err(AgentError::failed_with_usage(
                usage(),
                AgentError::Model("fixture failed after usage".into()),
            )),
            Mode::KnownCancellation => Err(AgentError::failed_with_usage(
                usage(),
                AgentError::Cancelled,
            )),
            Mode::OutputLimit => Err(AgentError::failed_with_usage(
                usage(),
                AgentError::ModelOutputLimit {
                    reason: "fixture output ceiling".into(),
                },
            )),
            Mode::LateFailureWithSuccessor => {
                if call < 2 {
                    self.entered.notify_one();
                    self.release.notified().await;
                }
                let mut reported = usage();
                reported.input_tokens = Some(if call == 0 { 123 } else { 456 });
                Ok(ModelOutput {
                    content: if call == 1 {
                        String::new()
                    } else {
                        "completed".into()
                    },
                    tool_calls: if call == 1 {
                        vec![agent_contracts::ToolCall {
                            id: "must-not-run".into(),
                            name: "fs.read".into(),
                            arguments: serde_json::json!({"path":"source.txt"}),
                        }]
                    } else {
                        vec![]
                    },
                    usage: reported,
                    response_state: None,
                })
            }
            Mode::Parked => {
                if call == 0 {
                    self.entered.notify_one();
                    self.release.notified().await;
                }
                Ok(ModelOutput {
                    content: "known result".into(),
                    tool_calls: vec![],
                    usage: usage(),
                    response_state: None,
                })
            }
        }
    }
}
#[derive(Clone, Copy, Debug)]
enum AttemptWrite {
    Admission,
    Settlement,
}
struct Journal {
    reject: AtomicBool,
    reject_input: Option<u64>,
    reject_attempt: Option<AttemptWrite>,
    rows: Mutex<Vec<RuntimeEvent>>,
}
#[async_trait::async_trait]
impl EventJournal for Journal {
    async fn append(&self, row: &RuntimeEventEnvelope) -> AgentResult<()> {
        if let RuntimeEvent::ModelAttempt { state, .. } = &row.event
            && matches!(
                (self.reject_attempt, state),
                (Some(AttemptWrite::Admission), ModelAttemptState::Admitted)
                    | (
                        Some(AttemptWrite::Settlement),
                        ModelAttemptState::Settled { .. }
                    )
            )
        {
            return Err(AgentError::Storage("fixture attempt append failure".into()));
        }
        if matches!(row.event, RuntimeEvent::ModelUsed { input_tokens,.. } if self.reject_input.is_none_or(|value|value==input_tokens))
            && self.reject.load(Ordering::SeqCst)
        {
            return Err(AgentError::Storage("fixture usage append failure".into()));
        }
        self.rows.lock().unwrap().push(row.event.clone());
        Ok(())
    }
}
async fn instance(
    directory: &std::path::Path,
    model: Arc<Model>,
    journal: Arc<Journal>,
) -> RuntimeInstance {
    let runtime = start_instance(directory, model, Some(journal)).await;
    runtime
        .handle()
        .set_focus("usage audit fixture".into())
        .await
        .unwrap();
    runtime
}

async fn start_instance(
    directory: &std::path::Path,
    model: Arc<Model>,
    journal: Option<Arc<dyn EventJournal>>,
) -> RuntimeInstance {
    let declared = model.cache_capabilities();
    let workspace = Arc::new(agent_workspace::Workspace::open(directory).await.unwrap());
    let mut services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        model,
        Arc::new(tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap()),
        Arc::new(PolicyApprovalGate::read_only()),
        journal,
        agent_runtime::AuthorityRecoveryServices::new(
            Arc::new(
                agent_storage::FileOperationJournal::open(directory.join("operations.jsonl"))
                    .unwrap()
                    .0,
            ),
            None,
        ),
    )
    .unwrap()
    .with_artifact_workspace(workspace);
    services.set_autonomous_budget_publisher(agent_storage::publish_synced_file);
    let mut modules = ModuleHost::new();
    modules.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(modules, services);
    runtime.start().await.unwrap();
    assert_eq!(
        runtime
            .handle()
            .status_snapshot()
            .await
            .unwrap()
            .model_cache_capabilities,
        declared
    );
    runtime
}
async fn terminal(events: &mut tokio::sync::broadcast::Receiver<RuntimeEventEnvelope>) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(
                events.recv().await.unwrap().event,
                RuntimeEvent::RecoveryRequired
                    | RuntimeEvent::TurnCompleted
                    | RuntimeEvent::TurnFailed { .. }
                    | RuntimeEvent::TurnCancelled { .. }
            ) {
                break;
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn failed_and_self_cancelled_usage_writes_fence_future_model_admission() {
    for mode in [
        Mode::UnknownFailure,
        Mode::KnownFailure,
        Mode::KnownCancellation,
        Mode::OutputLimit,
    ] {
        let directory = tempfile::tempdir().unwrap();
        let model = Arc::new(Model {
            mode,
            calls: AtomicUsize::new(0),
            entered: Notify::new(),
            release: Notify::new(),
        });
        let journal = Arc::new(Journal {
            reject: AtomicBool::new(true),
            reject_input: None,
            reject_attempt: None,
            rows: Mutex::new(vec![]),
        });
        let runtime = instance(directory.path(), model.clone(), journal.clone()).await;
        let original = runtime.checkpoint().await.unwrap();
        let mut events = runtime.handle().subscribe();
        runtime
            .handle()
            .user_message("run one decision".into())
            .await
            .unwrap();
        terminal(&mut events).await;
        assert!(
            runtime
                .handle()
                .status_snapshot()
                .await
                .unwrap()
                .usage_audit_pending
        );
        let next = runtime
            .handle()
            .user_message("must stay fenced".into())
            .await;
        if next.is_ok() {
            terminal(&mut events).await;
        }
        let restore = runtime.restore(original).await;
        let capture = runtime.checkpoint().await;
        runtime.shutdown().await.unwrap();
        assert!(
            matches!(next, Err(AgentError::RecoveryRequired(_))),
            "{mode:?} admitted work after missing usage"
        );
        assert!(
            matches!(restore, Err(AgentError::RecoveryRequired(_))),
            "{mode:?} old checkpoint erased the usage obligation"
        );
        assert!(matches!(capture, Err(AgentError::RecoveryRequired(_))));
        assert_eq!(model.calls.load(Ordering::SeqCst), 1);
        assert!(
            !journal
                .rows
                .lock()
                .unwrap()
                .iter()
                .any(|event| matches!(event, RuntimeEvent::ModelUsed { .. }))
        );
    }
}

#[tokio::test]
async fn cancelled_unknown_audit_can_only_be_reconciled_by_persisted_late_usage() {
    let directory = tempfile::tempdir().unwrap();
    let model = Arc::new(Model {
        mode: Mode::Parked,
        calls: AtomicUsize::new(0),
        entered: Notify::new(),
        release: Notify::new(),
    });
    let journal = Arc::new(Journal {
        reject: AtomicBool::new(true),
        reject_input: None,
        reject_attempt: None,
        rows: Mutex::new(vec![]),
    });
    let runtime = instance(directory.path(), model.clone(), journal.clone()).await;
    let original = runtime.checkpoint().await.unwrap();
    runtime
        .handle()
        .user_message("one parked decision".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), model.entered.notified())
        .await
        .unwrap();
    let cancelled = runtime.handle().cancel_turn().await;
    let blocked_restore = runtime.restore(original.clone()).await;
    journal.reject.store(false, Ordering::SeqCst);
    let mut events = runtime.handle().subscribe();
    model.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(
                events.recv().await.unwrap().event,
                RuntimeEvent::ModelUsed {
                    input_tokens: 123,
                    ..
                }
            ) {
                break;
            }
        }
    })
    .await
    .unwrap();
    let restored = runtime.restore(original).await;
    assert!(
        !runtime
            .handle()
            .status_snapshot()
            .await
            .unwrap()
            .usage_audit_pending
    );
    if restored.is_ok() {
        runtime
            .handle()
            .user_message("new decision after reconciliation".into())
            .await
            .unwrap();
        terminal(&mut events).await;
    }
    runtime.shutdown().await.unwrap();
    assert!(
        matches!(cancelled, Err(AgentError::RecoveryRequired(_))),
        "missing audit must not return a clean cancel receipt"
    );
    assert!(matches!(
        blocked_restore,
        Err(AgentError::RecoveryRequired(_))
    ));
    restored.unwrap();
    assert_eq!(model.calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        journal
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|event| matches!(
                event,
                RuntimeEvent::ModelUsed {
                    input_tokens: 123,
                    ..
                }
            ))
            .count(),
        2
    );
}

#[tokio::test]
async fn attempt_audit_write_failure_fences_admission_and_preserves_the_lower_bound() {
    for (write, dispatched) in [(AttemptWrite::Admission, 0), (AttemptWrite::Settlement, 1)] {
        let directory = tempfile::tempdir().unwrap();
        let model = Arc::new(Model {
            mode: Mode::ObserveAttempt,
            calls: AtomicUsize::new(0),
            entered: Notify::new(),
            release: Notify::new(),
        });
        let journal = Arc::new(Journal {
            reject: AtomicBool::new(false),
            reject_input: None,
            reject_attempt: Some(write),
            rows: Mutex::new(vec![]),
        });
        let runtime = instance(directory.path(), model.clone(), journal.clone()).await;
        let mut events = runtime.handle().subscribe();
        runtime
            .handle()
            .user_message("audit one attempt".into())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let RuntimeEvent::ModelUsed {
                    usage,
                    usage_identity,
                    ..
                } = events.recv().await.unwrap().event
                {
                    assert_eq!(usage_identity, UsageIdentity::Unknown, "{write:?}");
                    let usage = usage.unwrap();
                    assert_eq!(usage.input_tokens, (dispatched == 1).then_some(123));
                    let trace = usage.attempt_accounting.unwrap();
                    assert!(trace.audit_incomplete);
                    assert_eq!(trace.admitted, dispatched as u32);
                    assert_eq!(trace.settled, 0);
                    assert_eq!(trace.fully_reported, 0);
                    break;
                }
            }
        })
        .await
        .unwrap();
        assert!(matches!(
            runtime
                .handle()
                .user_message("must stay fenced".into())
                .await,
            Err(AgentError::RecoveryRequired(_))
        ));
        runtime.shutdown().await.unwrap();
        assert_eq!(model.calls.load(Ordering::SeqCst), dispatched);
        let rows = journal.rows.lock().unwrap();
        assert_eq!(
            rows.iter()
                .filter(|row| matches!(
                    row,
                    RuntimeEvent::ModelAttempt {
                        state: ModelAttemptState::Admitted,
                        ..
                    }
                ))
                .count(),
            dispatched
        );
        assert!(!rows.iter().any(|row| matches!(
            row,
            RuntimeEvent::ModelAttempt {
                state: ModelAttemptState::Settled { .. },
                ..
            } | RuntimeEvent::AutonomousDispatchAccounted { .. }
        )));
    }
}

#[tokio::test]
async fn durable_model_admission_requires_an_event_journal() {
    let directory = tempfile::tempdir().unwrap();
    let model = Arc::new(Model {
        mode: Mode::ObserveAttempt,
        calls: AtomicUsize::new(0),
        entered: Notify::new(),
        release: Notify::new(),
    });
    let runtime = start_instance(directory.path(), model, None).await;
    let handle = runtime.handle();
    handle
        .enable_autonomous_execution(agent_runtime::AutonomousExecutionPolicy {
            max_final_reviews: 1,
            max_duration_ms: 10_000,
        })
        .await
        .unwrap();
    let error = handle.enable_durable_autonomous_budget().await.unwrap_err();
    assert!(
        matches!(error, AgentError::RecoveryRequired(reason) if reason.contains("requires an event journal"))
    );
    runtime.shutdown().await.unwrap();
}
