//! A real, authorized note write can wait on disk without occupying the Actor.
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::Duration;

use agent_contracts::{
    AgentError, AgentResult, ContextDiagnostics, ContextEngine, ContextIngress, ContextItemSummary,
    ContextMaintenanceReport, ContextMaintenanceTrigger, ContextQuery, ContextStateTransition,
    EventJournal, MaterializedContext, ModelCapabilities, ModelOutput, ModelRequest,
    ModelTransport, RuntimeEvent, RuntimeEventEnvelope, ScopeId, ScopeKind, ToolCall,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;
use tokio::sync::Notify;

#[derive(Default)]
struct NoteModel(AtomicUsize);

#[async_trait::async_trait]
impl ModelTransport for NoteModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            tool_calls: true,
            ..Default::default()
        }
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let (name, id, arguments) = match self.0.fetch_add(1, Ordering::SeqCst) {
            0 => ("fs.read", "read", json!({"path":"source.txt"})),
            1 => (
                "task.notes",
                "note",
                json!({
                    "op":"put", "id":"source-finding", "expected_revision":0,
                    "kind":"finding", "text":"Retain this source finding.", "evidence_paths":["source.txt"]
                }),
            ),
            2 if request.tools.iter().any(|s| {
                s.name == "task.notes" && s.input_schema["properties"].get("attention").is_some()
            }) =>
            {
                (
                    "task.notes",
                    "change-attention",
                    json!({"op":"attention","id":"source-finding","expected_revision":1,"attention":"focus"}),
                )
            }
            _ => {
                return Ok(ModelOutput {
                    content: "Ready for review.".into(),
                    tool_calls: Vec::new(),
                    usage: Default::default(),
                    response_state: None,
                });
            }
        };
        Ok(ModelOutput {
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: id.into(),
                name: name.into(),
                arguments,
            }],
            usage: Default::default(),
            response_state: None,
        })
    }
}

struct SlowNoteJournal {
    disk: agent_storage::FileEventJournal,
    pending_note: AtomicBool,
    fail_note: bool,
    wait_for_attention: bool,
    entered: Notify,
    release: Notify,
}

#[async_trait::async_trait]
impl EventJournal for SlowNoteJournal {
    async fn append(&self, envelope: &RuntimeEventEnvelope) -> AgentResult<()> {
        self.disk.append(envelope).await?;
        if matches!(
            (&envelope.event, self.wait_for_attention),
            (RuntimeEvent::TaskNoteRecorded { .. }, false)
                | (RuntimeEvent::TaskNoteAttentionChanged { .. }, true)
        ) {
            self.pending_note.store(true, Ordering::SeqCst);
        }
        Ok(())
    }

    async fn flush(&self) -> AgentResult<()> {
        if self.pending_note.swap(false, Ordering::SeqCst) {
            self.entered.notify_one();
            self.release.notified().await;
            if self.fail_note {
                return Err(AgentError::Storage(
                    "injected task note sync failure".into(),
                ));
            }
        }
        self.disk.flush().await
    }
}

#[derive(Default)]
struct SlowCheckpoint {
    block_once: AtomicBool,
    entered: Notify,
    release: Notify,
}

#[async_trait::async_trait]
impl ContextEngine for SlowCheckpoint {
    async fn ingest(&self, _: ContextIngress) -> AgentResult<()> {
        Ok(())
    }

    async fn maintain(
        &self,
        trigger: ContextMaintenanceTrigger,
    ) -> AgentResult<ContextMaintenanceReport> {
        if matches!(trigger, ContextMaintenanceTrigger::Checkpoint)
            && self.block_once.swap(false, Ordering::SeqCst)
        {
            self.entered.notify_one();
            self.release.notified().await;
        }
        Ok(ContextMaintenanceReport::default())
    }

    async fn materialize(&self, _: ContextQuery) -> AgentResult<MaterializedContext> {
        Ok(MaterializedContext::default())
    }

    async fn open_scope(&self, _: ScopeKind, _: Option<ScopeId>) -> AgentResult<ScopeId> {
        Ok(ScopeId::new())
    }

    async fn close_scope(&self, _: ScopeId) -> AgentResult<Vec<ContextStateTransition>> {
        Ok(Vec::new())
    }

    async fn diagnostics(&self) -> AgentResult<ContextDiagnostics> {
        Ok(ContextDiagnostics::default())
    }

    async fn inspect(&self, _: usize) -> AgentResult<Vec<ContextItemSummary>> {
        Ok(Vec::new())
    }

    async fn checkpoint(&self) -> AgentResult<serde_json::Value> {
        Ok(serde_json::Value::Null)
    }

    async fn restore(&self, _: serde_json::Value) -> AgentResult<()> {
        Ok(())
    }
}

#[tokio::test]
async fn status_and_interrupt_stay_live_until_the_note_is_durable() {
    check_note_commit(false, false).await;
}

#[tokio::test]
async fn failed_task_note_flush_fences_the_unconfirmed_result() {
    check_note_commit(true, false).await;
}

#[tokio::test]
async fn attention_flush_keeps_cancellation_live_and_fences_unconfirmed_changes() {
    check_note_commit(false, true).await;
    check_note_commit(true, true).await;
}

#[tokio::test]
async fn steering_can_be_received_and_withdrawn_during_a_note_flush() {
    use agent_contracts::{InputLifecycle, RuntimeInputId};
    use agent_platform_protocol::{InputDelivery, WorkInputAction, WorkInputRequest};

    let (_fixture, runtime, model, journal, mut events) = start_note_write(
        false,
        false,
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
    )
    .await;
    let handle = runtime.handle();
    let responsiveness = Duration::from_secs(2);
    let task_id = handle
        .status_snapshot()
        .await
        .unwrap()
        .focus_task_id
        .unwrap();
    let input_id = RuntimeInputId::new();
    let actions = tokio::time::timeout(responsiveness, async {
        for (action, state) in [
            (
                WorkInputAction::Deliver {
                    instruction: "Change the next decision.".into(),
                    interrupt: true,
                    expected_revision: None,
                    expected_turn: None,
                },
                InputDelivery::Queued,
            ),
            (WorkInputAction::Withdraw, InputDelivery::Withdrawn),
        ] {
            let receipt = handle
                .work_input(WorkInputRequest {
                    task_id,
                    input_id,
                    action,
                })
                .await
                .unwrap();
            assert_eq!(receipt.state, state);
        }
        handle.status_snapshot().await.unwrap();
    })
    .await;
    journal.release.notify_one();
    actions.expect("note audit held the steering command lane");

    tokio::time::timeout(Duration::from_secs(5), async {
        let mut queued_event = false;
        let mut note_durable = false;
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::TaskNoteRecorded { .. } => note_durable = true,
                RuntimeEvent::UserMessageAccepted { input } if input.input_id == Some(input_id) => {
                    assert!(note_durable);
                    assert_eq!(input.lifecycle, InputLifecycle::Queued);
                    assert!(!queued_event);
                    queued_event = true;
                }
                RuntimeEvent::TurnCompleted => {
                    assert!(queued_event && note_durable);
                    break;
                }
                RuntimeEvent::TurnCancelled { .. } | RuntimeEvent::RecoveryRequired => {
                    panic!("withdrawn input disturbed the committing note")
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(model.0.load(Ordering::SeqCst), 3);
    runtime.shutdown().await.unwrap();
}

async fn start_note_write(
    fail_note: bool,
    wait_for_attention: bool,
    context: Arc<dyn ContextEngine>,
) -> (
    tempfile::TempDir,
    RuntimeInstance,
    Arc<NoteModel>,
    Arc<SlowNoteJournal>,
    tokio::sync::broadcast::Receiver<RuntimeEventEnvelope>,
) {
    let fixture = tempfile::tempdir().unwrap();
    std::fs::write(fixture.path().join("source.txt"), "stable finding\n").unwrap();
    let workspace = Arc::new(
        agent_workspace::Workspace::open(fixture.path())
            .await
            .unwrap(),
    );
    let mut surface = tool_runtime::ToolLifecycleConfig::default();
    surface.always_loaded.push("task.notes".into());
    let model = Arc::new(NoteModel::default());
    let journal = Arc::new(SlowNoteJournal {
        disk: agent_storage::FileEventJournal::open(workspace.state_dir().join("traces"))
            .await
            .unwrap(),
        pending_note: AtomicBool::new(false),
        fail_note,
        wait_for_attention,
        entered: Notify::new(),
        release: Notify::new(),
    });
    let services = RuntimeServices::new(
        CoreAuthorityConfig::default(),
        context,
        model.clone(),
        Arc::new(
            tool_runtime::BuiltinToolDispatcher::with_config((*workspace).clone(), surface)
                .unwrap(),
        ),
        Arc::new(PolicyApprovalGate::permissive()),
        Some(journal.clone()),
    )
    .with_memory_autonomy(wait_for_attention)
    .with_artifact_workspace(workspace);
    let mut modules = ModuleHost::new();
    modules.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(modules, services);
    runtime.start().await.unwrap();
    let handle = runtime.handle();
    handle
        .set_focus("read and retain a finding".into())
        .await
        .unwrap();
    let events = handle.subscribe();
    handle
        .user_message("Read source.txt and keep one evidence-backed finding.".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), journal.entered.notified())
        .await
        .unwrap();
    (fixture, runtime, model, journal, events)
}

#[tokio::test]
async fn task_note_checkpoint_failure_does_not_report_success_or_dispatch_again() {
    let (fixture, runtime, model, journal, mut events) = start_note_write(
        false,
        false,
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
    )
    .await;
    let checkpoints = fixture.path().join(".focus-agent/checkpoints");
    std::fs::write(&checkpoints, "fixture blocked checkpoint directory").unwrap();
    journal.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut audited = false;
        let mut checkpoint_failed = false;
        let mut recovery = false;
        let mut refused = false;
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::TaskNoteRecorded { .. } => audited = true,
                RuntimeEvent::CheckpointWriteFailed { .. } => checkpoint_failed = true,
                RuntimeEvent::ToolFinished { output, .. } if output.call_id == "note" => {
                    assert!(!output.ok, "{output:?}");
                    refused = true;
                }
                RuntimeEvent::RecoveryRequired => {
                    assert!(audited && checkpoint_failed);
                    recovery = true;
                }
                RuntimeEvent::ModelStarted { .. } if recovery => {
                    panic!("a failed note checkpoint started another model decision");
                }
                RuntimeEvent::TurnCompleted => panic!("a failed checkpoint cannot complete"),
                RuntimeEvent::TurnFailed { retryable, .. } => {
                    assert!(recovery && refused && !retryable);
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(model.0.load(Ordering::SeqCst), 2);
    assert!(matches!(
        runtime.handle().continue_active_task().await,
        Err(AgentError::RecoveryRequired(_))
    ));
    let shutdown = runtime.shutdown().await.unwrap_err();
    assert!(
        shutdown
            .to_string()
            .contains("final safe-point write failed")
    );
}

#[tokio::test]
async fn failed_attention_audit_stops_the_turn_without_a_cancel_request() {
    let (_fixture, runtime, model, journal, mut events) = start_note_write(
        true,
        true,
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
    )
    .await;
    journal.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut recovery = false;
        let mut refused = false;
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::TaskNoteAttentionChanged { .. } | RuntimeEvent::TurnCompleted => {
                    panic!("unconfirmed attention change was published")
                }
                RuntimeEvent::RecoveryRequired => recovery = true,
                RuntimeEvent::ToolFinished { output, .. }
                    if output.call_id == "change-attention" =>
                {
                    assert!(!output.ok);
                    refused = true;
                }
                RuntimeEvent::ModelStarted { .. } if recovery => {
                    panic!("model dispatch after recovery")
                }
                RuntimeEvent::TurnFailed { retryable, .. } => {
                    assert!(recovery && refused && !retryable);
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(model.0.load(Ordering::SeqCst), 3);
    assert!(matches!(
        runtime.handle().continue_active_task().await,
        Err(AgentError::RecoveryRequired(_))
    ));
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn note_checkpoint_preparation_keeps_status_and_cancel_serviceable() {
    let context = Arc::new(SlowCheckpoint::default());
    let (fixture, runtime, model, journal, mut events) =
        start_note_write(false, false, context.clone()).await;
    context.block_once.store(true, Ordering::SeqCst);
    journal.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), context.entered.notified())
        .await
        .unwrap();

    let handle = runtime.handle();
    let status = tokio::time::timeout(Duration::from_millis(500), handle.status_snapshot()).await;
    let cancel = tokio::time::timeout(Duration::from_millis(500), handle.cancel_turn()).await;
    context.release.notify_one();
    assert!(matches!(status, Ok(Ok(status)) if status.active_turn_id.is_some()));
    assert!(matches!(cancel, Ok(Err(_))));
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::TurnCancelled { .. } => break,
                RuntimeEvent::ToolFinished { output, .. } if output.call_id == "note" => {
                    panic!("a parked cancel emitted an ordinary note success: {output:?}");
                }
                RuntimeEvent::RecoveryRequired => panic!("confirmed note was fenced"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(model.0.load(Ordering::SeqCst), 2);
    let checkpoint =
        agent_runtime::CheckpointStore::new(fixture.path().join(".focus-agent/checkpoints"))
            .load_latest_runtime_checkpoint(None)
            .await
            .unwrap()
            .unwrap();
    assert!(!checkpoint.tasks.tasks[0].resume.task_notes.is_empty());
    runtime.shutdown().await.unwrap();
}

async fn check_note_commit(fail_note: bool, wait_for_attention: bool) {
    let (_fixture, runtime, model, journal, mut events) = start_note_write(
        fail_note,
        wait_for_attention,
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
    )
    .await;
    let handle = runtime.handle();

    let responsiveness = Duration::from_millis(500);
    let status = tokio::time::timeout(responsiveness, handle.status_snapshot()).await;
    let published_cancel =
        tokio::time::timeout(responsiveness, handle.cancel_turn_expecting(None)).await;
    let cancel = tokio::time::timeout(responsiveness, handle.cancel_turn()).await;
    journal.release.notify_one();
    assert!(
        matches!(status, Ok(Ok(_))),
        "note flush occupied the status command lane"
    );
    assert!(matches!(
        published_cancel,
        Ok(Ok(agent_runtime::CancelOutcome::CommitInProgress { .. }))
    ));
    assert!(
        cancel.is_ok(),
        "note flush occupied the cancellation command lane"
    );
    assert!(
        cancel.unwrap().is_err(),
        "cancel claimed completion before the write settled"
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut durable = false;
        let mut rows = Vec::new();
        loop {
            let event = events.recv().await.unwrap().event;
            rows.push(event.clone());
            match event {
                RuntimeEvent::TaskNoteRecorded { .. } if !wait_for_attention => durable = true,
                RuntimeEvent::TaskNoteAttentionChanged { .. } if wait_for_attention => {
                    durable = true
                }
                RuntimeEvent::RecoveryRequired if fail_note => {
                    assert!(!durable);
                    break;
                }
                RuntimeEvent::TurnCancelled { .. } => {
                    assert!(durable && !fail_note);
                    break;
                }
                RuntimeEvent::TurnCompleted | RuntimeEvent::RecoveryRequired => {
                    panic!("unexpected terminal while settling note: {rows:?}")
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        model.0.load(Ordering::SeqCst),
        if wait_for_attention { 3 } else { 2 }
    );
    if fail_note {
        assert!(matches!(
            handle.user_message("another decision".into()).await,
            Err(AgentError::RecoveryRequired(_))
        ));
    } else {
        let checkpoint = serde_json::to_value(runtime.checkpoint().await.unwrap()).unwrap();
        if wait_for_attention {
            assert_eq!(
                checkpoint["tasks"]["tasks"][0]["resume"]["task_notes"]["attention"]["source-finding"]
                    ["mode"],
                "focus"
            );
        }
        assert!(
            checkpoint
                .to_string()
                .contains("Retain this source finding.")
        );
    }
    runtime.shutdown().await.unwrap();
}
