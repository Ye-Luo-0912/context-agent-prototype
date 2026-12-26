//! Scripted transport, real Actor/Core/builtin tools/SimpleContext. These
//! fixtures prove bounded continuation and authority, not model quality.
use agent_contracts::{
    AgentError, AgentResult, AutonomousStopReason, EventJournal, ModelCapabilities, ModelOutput,
    ModelRequest, ModelRole, ModelTransport, RuntimeEvent, RuntimeEventEnvelope, ToolCall,
    ToolSurfaceDemand, ToolSurfaceRequirement,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{AutonomousExecutionPolicy, ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct Script {
    actions: Vec<Vec<ToolCall>>,
    requests: Mutex<Vec<ModelRequest>>,
    hang_at: Option<usize>,
    transport_fail_at: Option<usize>,
    persistent_transport_failures: bool,
    budget_feedback: Mutex<Option<agent_contracts::CumulativeBudgetFeedback>>,
}

#[async_trait::async_trait]
impl ModelTransport for Script {
    fn cumulative_budget_feedback(&self) -> Option<agent_contracts::CumulativeBudgetFeedback> {
        self.budget_feedback.lock().unwrap().clone()
    }
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            tool_calls: true,
            context_window: Some(32_000),
            max_output_tokens: 1024,
            ..Default::default()
        }
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let cancel = request.cancel.clone();
        let step = {
            let mut requests = self.requests.lock().unwrap();
            let step = requests.len();
            requests.push(request);
            step
        };
        if self.hang_at == Some(step) {
            cancel.cancelled().await;
            return Err(agent_contracts::AgentError::Cancelled);
        }
        if self.transport_fail_at == Some(step) || self.persistent_transport_failures {
            return Err(agent_contracts::AgentError::Transport {
                message: "scripted incomplete pure-model response".into(),
                retryable: true,
            });
        }
        let tool_calls = self.actions.get(step).cloned().unwrap_or_default();
        Ok(ModelOutput {
            content: if tool_calls.is_empty() {
                "An ordinary final; no magic phrase.".into()
            } else {
                String::new()
            },
            tool_calls,
            usage: Default::default(),
            response_state: None,
        })
    }
}

fn call(id: &str, name: &str, arguments: Value) -> Vec<ToolCall> {
    vec![ToolCall {
        id: id.into(),
        name: name.into(),
        arguments,
    }]
}

fn report(kind: &str) -> Vec<ToolCall> {
    call(
        "report",
        "task.manage",
        json!({"base_anchor_revision":0,"execution_disposition":{"kind":kind,"reason":"MODEL_CLAIM_UNTRUSTED"}}),
    )
}

fn policy() -> AutonomousExecutionPolicy {
    AutonomousExecutionPolicy {
        max_final_reviews: 2,
        max_duration_ms: 60_000,
    }
}

async fn instance(
    directory: &std::path::Path,
    script: Arc<Script>,
    rounds: usize,
    autonomous: Option<AutonomousExecutionPolicy>,
    allow_write: bool,
    journal: Option<Arc<dyn EventJournal>>,
) -> RuntimeInstance {
    let workspace = Arc::new(agent_workspace::Workspace::open(directory).await.unwrap());
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig {
            max_tool_rounds: rounds,
            ..Default::default()
        },
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        script,
        Arc::new(tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap()),
        Arc::new(if allow_write {
            PolicyApprovalGate::permissive()
        } else {
            PolicyApprovalGate::read_only()
        }),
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
    let mut modules = ModuleHost::new();
    modules.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(modules, services);
    runtime.start().await.unwrap();
    if let Some(policy) = autonomous {
        runtime
            .handle()
            .enable_autonomous_execution(policy)
            .await
            .unwrap();
    }
    runtime
}

async fn focus(runtime: &RuntimeInstance) {
    runtime
        .handle()
        .set_focus("complete the allowed file and leave operator review open".into())
        .await
        .unwrap();
    let id = runtime.handle().list_tasks().await.unwrap()[0].id;
    runtime
        .handle()
        .replace_task_tool_requirements(
            id,
            0,
            vec![ToolSurfaceRequirement {
                tool_name: "task.manage".into(),
                demand: ToolSurfaceDemand::PreferSurface,
                reason: "long task control".into(),
            }],
        )
        .await
        .unwrap();
}

async fn drain(
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEventEnvelope>,
) -> Vec<RuntimeEvent> {
    tokio::time::timeout(Duration::from_secs(30), async {
        let mut rows = Vec::new();
        loop {
            let event = events.recv().await.unwrap().event;
            let terminal = matches!(
                event,
                RuntimeEvent::TurnCompleted
                    | RuntimeEvent::TurnCancelled { .. }
                    | RuntimeEvent::TurnFailed { .. }
            );
            rows.push(event);
            if terminal {
                return rows;
            }
        }
    })
    .await
    .expect("bounded fixture turn")
}

async fn run(runtime: &RuntimeInstance) -> Vec<RuntimeEvent> {
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message("Perform the authorized work; do not claim durable task closure.".into())
        .await
        .unwrap();
    drain(&mut events).await
}

fn stopped(events: &[RuntimeEvent]) -> AutonomousStopReason {
    events
        .iter()
        .find_map(|event| match event {
            RuntimeEvent::AutonomousExecutionStopped { reason, .. } => Some(*reason),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing typed stop: {events:?}"))
}

fn reviews(events: &[RuntimeEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, RuntimeEvent::AutonomousExecutionReviewed { .. }))
        .count()
}

fn disposition(id: &str, revision: u64, kind: &str) -> Vec<ToolCall> {
    call(
        id,
        "task.manage",
        json!({"base_anchor_revision":revision,"execution_disposition":{"kind":kind,"reason":"MODEL_CLAIM_UNTRUSTED"}}),
    )
}

fn disposition_with_answer(id: &str, kind: &str, answer: &str) -> Vec<ToolCall> {
    let mut calls = disposition(id, 0, kind);
    calls[0].arguments["final_answer"] = json!(answer);
    calls
}

#[tokio::test]
async fn final_answer_commits_the_model_text_after_its_terminal_report_without_a_successor() {
    let dir = tempfile::tempdir().unwrap();
    let answer = "The public check passed.\n\n证据来自本回合。\n";
    let mut close = disposition_with_answer("finished", "ready_for_review", answer);
    close[0].arguments["execution_disposition"]["evidence_call_ids"] = json!(["write"]);
    let model = Arc::new(Script {
        actions: vec![
            call(
                "write",
                "fs.write",
                json!({"path":"result.txt","content":"done"}),
            ),
            close,
        ],
        transport_fail_at: Some(2),
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 12, Some(policy()), true, None).await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(model.requests.lock().unwrap().len(), 2);
    assert_eq!(stopped(&events), AutonomousStopReason::ModelReadyForReview);
    let finished = events
        .iter()
        .position(|e| {
            matches!(e, RuntimeEvent::ToolFinished { output, .. }
        if output.call_id == "finished" && output.metadata["final_answer_submitted"] == true)
        })
        .unwrap();
    let settled = events
        .iter()
        .rposition(|e| {
            matches!(
                e,
                RuntimeEvent::ExecutionBatchSettled {
                    requested: 1,
                    terminal: 1,
                    succeeded: 1,
                    ..
                }
            )
        })
        .unwrap();
    let stop = events
        .iter()
        .position(|e| matches!(e, RuntimeEvent::AutonomousExecutionStopped { .. }))
        .unwrap();
    let replies: Vec<_> = events
        .iter()
        .enumerate()
        .filter_map(|(i, e)| match e {
            RuntimeEvent::AssistantMessage { content } => Some((i, content.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].1, answer);
    assert!(finished < settled && settled < stop && stop < replies[0].0);
    assert!(matches!(events.last(), Some(RuntimeEvent::TurnCompleted)));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("result.txt")).unwrap(),
        "done"
    );
    assert!(
        runtime
            .checkpoint()
            .await
            .unwrap()
            .tasks
            .completed
            .is_empty()
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn final_answer_commits_descriptive_progress_at_the_original_cas_basis() {
    let dir = tempfile::tempdir().unwrap();
    let mut close = disposition_with_answer(
        "publish-notes",
        "ready_for_review",
        "The base behavior passed. The extension is a separate finding.",
    );
    close[0].arguments["current_interpretation"] = json!("Base behavior verified");
    close[0].arguments["plan_progress"] = json!(["Public check passed"]);
    close[0].arguments["open_loops"] = json!(["Extension needs an operator decision"]);
    close[0].arguments["next_action"] = json!("Await operator review");
    let model = Arc::new(Script {
        actions: vec![close],
        transport_fail_at: Some(1),
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 10, Some(policy()), false, None).await;
    focus(&runtime).await;
    let prior = runtime.checkpoint().await.unwrap().tasks.tasks[0]
        .anchor
        .clone();
    let events = run(&runtime).await;
    assert_eq!(model.requests.lock().unwrap().len(), 1);
    let progress = events
        .iter()
        .position(|e| {
            matches!(
                e,
                RuntimeEvent::TaskProgressUpdated {
                    accepted: true,
                    anchor_revision: 1,
                    ..
                }
            )
        })
        .unwrap();
    let finish=events.iter().position(|e| matches!(e,RuntimeEvent::ToolFinished{output,..} if output.call_id=="publish-notes" && output.ok && output.metadata["anchor_revision"]==1)).unwrap();
    let stop = events
        .iter()
        .position(|e| {
            matches!(
                e,
                RuntimeEvent::AutonomousExecutionStopped {
                    reason: AutonomousStopReason::ModelReadyForReview,
                    ..
                }
            )
        })
        .unwrap();
    let delivered=events.iter().position(|e| matches!(e,RuntimeEvent::AssistantMessage{content} if content=="The base behavior passed. The extension is a separate finding.")).unwrap();
    assert!(progress < finish && finish < stop && stop < delivered);
    let saved = runtime.checkpoint().await.unwrap();
    let anchor = &saved.tasks.tasks[0].anchor;
    assert_eq!(anchor.revision, prior.revision + 1);
    assert_eq!(anchor.original_goal, prior.original_goal);
    assert_eq!(anchor.verification_revision, prior.verification_revision);
    assert_eq!(anchor.validation_checks, prior.validation_checks);
    assert_eq!(anchor.plan_progress, ["Public check passed"]);
    assert_eq!(anchor.open_loops, ["Extension needs an operator decision"]);
    assert_eq!(anchor.next_action, "Await operator review");
    assert!(saved.tasks.completed.is_empty());
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_batched_final_answer_never_discards_a_sibling_or_publishes_premature_text() {
    for report_first in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut batch =
            disposition_with_answer("invalid-final", "ready_for_review", "premature answer");
        batch.extend(call(
            "sibling",
            "fs.write",
            json!({"path":"sibling.txt","content":"settled"}),
        ));
        if !report_first {
            batch.reverse();
        }
        let model = Arc::new(Script {
            actions: vec![
                batch,
                disposition_with_answer(
                    "yield",
                    "needs_user_input",
                    "Which record should I review?",
                ),
            ],
            ..Default::default()
        });
        let runtime = instance(dir.path(), model.clone(), 8, Some(policy()), true, None).await;
        focus(&runtime).await;
        let events = run(&runtime).await;
        assert!(events.iter().any(|e| matches!(e, RuntimeEvent::ToolFinished {output,..} if output.call_id=="invalid-final" && !output.ok && output.model_content.contains("standalone"))));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("sibling.txt")).unwrap(),
            "settled"
        );
        let replies: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                RuntimeEvent::AssistantMessage { content } => Some(content.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(replies, ["Which record should I review?"]);
        assert_eq!(stopped(&events), AutonomousStopReason::ModelNeedsUserInput);
        assert_eq!(model.requests.lock().unwrap().len(), 2);
        runtime.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn final_answer_cannot_bypass_verified_closure_or_evidence_and_revision_checks() {
    let dir = tempfile::tempdir().unwrap();
    let mut stale = disposition_with_answer("stale", "needs_user_input", "stale reply");
    stale[0].arguments["base_anchor_revision"] = json!(80);
    stale[0].arguments["open_loops"] = json!(["must not apply"]);
    let mut unknown = disposition_with_answer("unknown", "blocked", "invented blocker");
    unknown[0].arguments["execution_disposition"]["blocker"] = json!("permission");
    unknown[0].arguments["execution_disposition"]["evidence_call_ids"] = json!(["invented"]);
    let model = Arc::new(Script {
        actions: vec![
            disposition_with_answer("unverified", "ready_for_review", "unchecked"),
            stale,
            unknown,
            disposition_with_answer(
                "ask",
                "needs_user_input",
                "Please identify the authorized scope.",
            ),
        ],
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 12, None, false, None).await;
    runtime
        .handle()
        .enable_autonomous_execution_until_verified_completion(policy())
        .await
        .unwrap();
    focus(&runtime).await;
    let events = run(&runtime).await;
    for id in ["unverified", "stale", "unknown"] {
        assert!(events.iter().any(|e| matches!(e, RuntimeEvent::ToolFinished {output,..}
            if output.call_id == id && !output.ok && output.metadata["final_answer_submitted"] != true)));
    }
    assert_eq!(model.requests.lock().unwrap().len(), 4);
    assert_eq!(stopped(&events), AutonomousStopReason::ModelNeedsUserInput);
    let replies: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            RuntimeEvent::AssistantMessage { content } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(replies, ["Please identify the authorized scope."]);
    assert!(
        runtime
            .checkpoint()
            .await
            .unwrap()
            .tasks
            .completed
            .is_empty()
    );
    runtime.shutdown().await.unwrap();
}

#[derive(Clone, Copy)]
enum FinalAuditFailure {
    Progress,
    Receipt,
    Batch,
    Stop,
}

#[async_trait::async_trait]
impl EventJournal for FinalAuditFailure {
    async fn append(&self, event: &RuntimeEventEnvelope) -> AgentResult<()> {
        let fail = match self {
            Self::Progress => matches!(
                event.event,
                RuntimeEvent::TaskProgressUpdated { accepted: true, .. }
            ),
            Self::Receipt => {
                matches!(&event.event,RuntimeEvent::ToolFinished { output,.. } if output.call_id=="publish")
            }
            Self::Batch => matches!(event.event, RuntimeEvent::ExecutionBatchSettled { .. }),
            Self::Stop => matches!(event.event, RuntimeEvent::AutonomousExecutionStopped { .. }),
        };
        if fail {
            return Err(AgentError::Storage("injected final audit failure".into()));
        }
        Ok(())
    }
}

#[tokio::test]
async fn final_answer_is_withheld_if_its_receipt_batch_or_stop_audit_fails() {
    for fail in [
        FinalAuditFailure::Progress,
        FinalAuditFailure::Receipt,
        FinalAuditFailure::Batch,
        FinalAuditFailure::Stop,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut close = disposition_with_answer("publish", "needs_user_input", "uncommitted reply");
        close[0].arguments["plan_progress"] = json!(["Recorded work"]);
        let model = Arc::new(Script {
            actions: vec![close],
            ..Default::default()
        });
        let runtime = instance(
            dir.path(),
            model.clone(),
            8,
            Some(policy()),
            false,
            Some(Arc::new(fail)),
        )
        .await;
        focus(&runtime).await;
        let events = run(&runtime).await;
        assert_eq!(model.requests.lock().unwrap().len(), 1);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, RuntimeEvent::RecoveryRequired))
        );
        assert!(!events.iter().any(|e| matches!(
            e,
            RuntimeEvent::AssistantMessage { .. } | RuntimeEvent::TurnCompleted
        )));
        let plan = runtime.handle().task_plan_view().await.unwrap().unwrap();
        assert_eq!(
            plan.plan_progress
                .iter()
                .any(|note| note == "Recorded work"),
            !matches!(fail, FinalAuditFailure::Progress)
        );
        runtime.shutdown().await.unwrap();
    }
}

fn autonomous_progress(request: &ModelRequest) -> &str {
    let marker = "AUTONOMOUS RUN decisions=";
    assert!(
        !request.messages.iter().any(|message| {
            message.role == ModelRole::System && message.content.contains(marker)
        })
    );
    request
        .messages
        .iter()
        .find(|message| message.role == ModelRole::User && message.content.contains(marker))
        .expect("runtime progress in a user-role data message")
        .content
        .as_str()
}

fn cumulative_feedback(
    state: agent_contracts::CumulativeBudgetState,
) -> agent_contracts::CumulativeBudgetFeedback {
    serde_json::from_value(json!({"state":state,"snapshot":{
        "schema":agent_contracts::CUMULATIVE_BUDGET_SCHEMA,"scope":"a".repeat(32),"sequence":6,
        "request_limit":20,"requests_used":3,"input_limit":1000,"output_limit":2000,
        "input_committed":400,"output_committed":50,"input_reserved":300,"output_reserved":100,
        "unknown_input_reserved":300,"unknown_output_reserved":100,"unknown_requests":1,
        "observed_input_reservation_peak":300,"observed_output_reservation_peak":100,"admission_closed":false
    }}))
    .unwrap()
}

#[tokio::test]
async fn final_answer_uses_the_last_reported_transport_forward_without_a_new_reservation() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        actions: vec![disposition_with_answer(
            "ask",
            "needs_user_input",
            "Which dataset should I use?",
        )],
        transport_fail_at: Some(1),
        ..Default::default()
    });
    let mut feedback = cumulative_feedback(agent_contracts::CumulativeBudgetState::Current);
    feedback.snapshot.as_mut().unwrap().request_limit = 4;
    *model.budget_feedback.lock().unwrap() = Some(feedback.clone());
    let runtime = instance(dir.path(), model.clone(), 28, Some(policy()), false, None).await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    {
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(autonomous_progress(&requests[0]).contains("provider_forwards_before_decision=1"));
        let spec = requests[0]
            .tools
            .iter()
            .find(|s| s.name == "task.manage")
            .unwrap();
        assert_eq!(
            spec.input_schema["properties"]["final_answer"]["type"],
            "string"
        );
    }
    assert_eq!(model.cumulative_budget_feedback(), Some(feedback));
    assert!(events.iter().any(|e| matches!(e,RuntimeEvent::AssistantMessage {content} if content=="Which dataset should I use?")));
    assert_eq!(stopped(&events), AutonomousStopReason::ModelNeedsUserInput);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn cumulative_budget_guides_closeout_with_unknown_debits_and_keeps_existing_authority() {
    let directory = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        actions: vec![
            call(
                "deliver",
                "fs.write",
                json!({"path":"delivered.txt","content":"bounded delivery"}),
            ),
            call("verify", "fs.read", json!({"path":"delivered.txt"})),
            report("ready_for_review"),
        ],
        ..Default::default()
    });
    let feedback = cumulative_feedback(agent_contracts::CumulativeBudgetState::Current);
    *model.budget_feedback.lock().unwrap() = Some(feedback.clone());
    let runtime = instance(
        directory.path(),
        model.clone(),
        12,
        Some(policy()),
        true,
        None,
    )
    .await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(stopped(&events), AutonomousStopReason::ModelReadyForReview);
    {
        let requests = model.requests.lock().unwrap();
        let progress = autonomous_progress(&requests[0]);
        assert!(progress.contains("CUMULATIVE BUDGET status=current"));
        assert!(progress.contains("provider_forwards_before_decision=17"));
        assert!(progress.contains(
            "input_committed=400 input_reserved=300 unknown_input_retained=300 input_remaining=300"
        ));
        assert!(
            progress.contains("CONVERGENCE phase=deliver") && progress.contains("input_headroom")
        );
        assert!(progress.contains("final-consumer checks"));
        assert_eq!(requests.len(), 4);
    }
    assert_eq!(model.cumulative_budget_feedback(), Some(feedback));
    assert_eq!(
        std::fs::read_to_string(directory.path().join("delivered.txt")).unwrap(),
        "bounded delivery"
    );
    assert!(
        runtime
            .checkpoint()
            .await
            .unwrap()
            .tasks
            .completed
            .is_empty()
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn unavailable_budget_withholds_remaining_and_preserves_known_snapshot_and_work() {
    let directory = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        actions: vec![
            call(
                "deliver",
                "fs.write",
                json!({"path":"delivered.txt","content":"known work"}),
            ),
            report("ready_for_review"),
        ],
        ..Default::default()
    });
    *model.budget_feedback.lock().unwrap() = Some(cumulative_feedback(
        agent_contracts::CumulativeBudgetState::Unavailable,
    ));
    let runtime = instance(
        directory.path(),
        model.clone(),
        12,
        Some(policy()),
        true,
        None,
    )
    .await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(stopped(&events), AutonomousStopReason::ModelReadyForReview);
    {
        let requests = model.requests.lock().unwrap();
        let progress = autonomous_progress(&requests[0]);
        assert!(progress.contains("status=unavailable"));
        assert!(progress.contains("provider_forwards_before_decision=unknown"));
        assert!(progress.contains("input_remaining=unknown"));
        assert!(!progress.contains("input_remaining=300"));
        assert!(progress.contains("unknown_input_retained=300"));
        assert!(progress.contains("budget_unavailable"));
    }
    assert!(directory.path().join("delivered.txt").exists());
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn old_checkpoint_cannot_rewind_transport_budget_feedback_or_live_decision_debits() {
    let directory = tempfile::tempdir().unwrap();
    for path in ["first.txt", "second.txt", "third.txt"] {
        std::fs::write(directory.path().join(path), "known evidence").unwrap();
    }
    let model = Arc::new(Script {
        actions: vec![
            call("first", "fs.read", json!({"path":"first.txt"})),
            report("ready_for_review"),
            Vec::new(),
            call("second", "fs.read", json!({"path":"second.txt"})),
            report("ready_for_review"),
            Vec::new(),
            call("third", "fs.read", json!({"path":"third.txt"})),
            report("ready_for_review"),
        ],
        ..Default::default()
    });
    let mut high = cumulative_feedback(agent_contracts::CumulativeBudgetState::Current);
    let snapshot = high.snapshot.as_mut().unwrap();
    snapshot.input_committed = 100;
    snapshot.input_reserved = 0;
    snapshot.unknown_input_reserved = 0;
    snapshot.unknown_requests = 0;
    snapshot.output_reserved = 0;
    snapshot.unknown_output_reserved = 0;
    snapshot.observed_input_reservation_peak = 100;
    *model.budget_feedback.lock().unwrap() = Some(high);
    let runtime = instance(
        directory.path(),
        model.clone(),
        20,
        Some(policy()),
        false,
        None,
    )
    .await;
    focus(&runtime).await;
    assert_eq!(
        stopped(&run(&runtime).await),
        AutonomousStopReason::ModelReadyForReview
    );
    let old = runtime.checkpoint().await.unwrap();
    let deadline = old.tasks.tasks[0]
        .resume
        .autonomous_budget
        .as_ref()
        .unwrap()
        .deadline_ms;
    let mut low = cumulative_feedback(agent_contracts::CumulativeBudgetState::Current);
    low.snapshot.as_mut().unwrap().sequence = 12;
    low.snapshot.as_mut().unwrap().requests_used = 6;
    *model.budget_feedback.lock().unwrap() = Some(low.clone());
    assert_eq!(
        stopped(&run(&runtime).await),
        AutonomousStopReason::ModelReadyForReview
    );
    runtime.restore(old).await.unwrap();
    assert_eq!(
        stopped(&run(&runtime).await),
        AutonomousStopReason::ModelReadyForReview
    );
    {
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 9);
        let progress = autonomous_progress(&requests[6]);
        assert!(progress.contains("input_remaining=300"));
        assert!(progress.contains("unknown_input_retained=300"));
        assert!(!progress.contains("input_remaining=900"));
    }
    let checkpoint = runtime.checkpoint().await.unwrap();
    let budget = checkpoint.tasks.tasks[0]
        .resume
        .autonomous_budget
        .as_ref()
        .unwrap();
    assert_eq!(budget.decisions_used, 9);
    assert_eq!(budget.deadline_ms, deadline);
    assert_eq!(model.cumulative_budget_feedback(), Some(low));
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn decision_headroom_guides_closeout_without_a_transport_budget_source() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("source.txt"), "evidence").unwrap();
    let model = Arc::new(Script {
        actions: vec![
            call("read", "fs.read", json!({"path":"source.txt"})),
            report("ready_for_review"),
        ],
        ..Default::default()
    });
    let runtime = instance(
        directory.path(),
        model.clone(),
        6,
        Some(policy()),
        false,
        None,
    )
    .await;
    focus(&runtime).await;
    assert_eq!(
        stopped(&run(&runtime).await),
        AutonomousStopReason::ModelReadyForReview
    );
    {
        let requests = model.requests.lock().unwrap();
        let progress = autonomous_progress(&requests[1]);
        assert!(progress.contains("decision_headroom"));
        assert!(!progress.contains("CUMULATIVE BUDGET"));
        assert!(progress.contains("provider_forwards_before_decision=unknown"));
    }
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn long_run_delivery_headroom_reaches_the_real_prompt_without_refunding_budget() {
    let directory = tempfile::tempdir().unwrap();
    let mut actions = (0..49)
        .map(|i| {
            call(
                &format!("work-{i}"),
                "fs.write",
                json!({"path":format!("work-{i}.txt"),"content":"observed progress"}),
            )
        })
        .collect::<Vec<_>>();
    actions.push(report("ready_for_review"));
    let model = Arc::new(Script {
        actions,
        ..Default::default()
    });
    let runtime = instance(
        directory.path(),
        model.clone(),
        64,
        Some(policy()),
        true,
        None,
    )
    .await;
    focus(&runtime).await;
    let before = runtime.checkpoint().await.unwrap();
    let _ = run(&runtime).await;
    {
        let requests = model.requests.lock().unwrap();
        let text = |index: usize| {
            requests[index]
                .messages
                .iter()
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(!text(47).contains("CONVERGENCE phase=deliver"));
        let closeout = text(48);
        assert!(
            closeout.contains("CONVERGENCE phase=deliver"),
            "the actual 49th request reserves 16 decisions for a 64-decision task"
        );
        assert!(closeout.contains("Stop optional exploration"));
        assert!(closeout.contains("proposed_check_gaps=0"));
    }
    let after = runtime.checkpoint().await.unwrap();
    let budget = after.tasks.tasks[0]
        .resume
        .autonomous_budget
        .as_ref()
        .unwrap();
    assert_eq!(budget.decision_limit, 64);
    assert_eq!(
        budget.deadline_ms,
        before.tasks.tasks[0]
            .resume
            .autonomous_budget
            .as_ref()
            .unwrap()
            .deadline_ms
    );
    assert_eq!(budget.decisions_used, model.requests.lock().unwrap().len());
    assert!(
        after.tasks.completed.is_empty(),
        "an early delivery hint is not persistent task completion"
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn known_cumulative_exhaustion_stops_before_another_model_admission() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("delivery.txt"), "retained delivery").unwrap();
    let model = Arc::new(Script::default());
    let mut feedback = cumulative_feedback(agent_contracts::CumulativeBudgetState::Current);
    feedback.snapshot.as_mut().unwrap().input_committed = 700;
    *model.budget_feedback.lock().unwrap() = Some(feedback);
    let runtime = instance(
        directory.path(),
        model.clone(),
        12,
        Some(policy()),
        false,
        None,
    )
    .await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(stopped(&events), AutonomousStopReason::CumulativeBudget);
    assert!(model.requests.lock().unwrap().is_empty());
    assert_eq!(
        std::fs::read_to_string(directory.path().join("delivery.txt")).unwrap(),
        "retained delivery"
    );
    assert!(
        runtime
            .checkpoint()
            .await
            .unwrap()
            .tasks
            .completed
            .is_empty()
    );
    runtime.shutdown().await.unwrap();
}

/// Advance the trusted source when real preparation reaches its audit boundary.
/// This models a maintenance provider settling usage before main dispatch.
struct PreparationBudgetJournal {
    model: Arc<Script>,
    after_materialization: bool,
}

#[async_trait::async_trait]
impl EventJournal for PreparationBudgetJournal {
    async fn append(&self, envelope: &RuntimeEventEnvelope) -> AgentResult<()> {
        let settled = if self.after_materialization {
            matches!(envelope.event, RuntimeEvent::ContextPrepared { .. })
        } else {
            matches!(
                envelope.event,
                RuntimeEvent::ContextMaintained {
                    trigger: agent_contracts::ContextMaintenanceTrigger::BeforeModel,
                    ..
                }
            )
        };
        if settled {
            let mut feedback = self.model.budget_feedback.lock().unwrap();
            let snapshot = feedback.as_mut().unwrap().snapshot.as_mut().unwrap();
            snapshot.sequence += 1;
            snapshot.input_committed = 700;
        }
        Ok(())
    }
}

#[tokio::test]
async fn preparation_budget_exhaustion_keeps_decision_debit_without_main_dispatch() {
    for after_materialization in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let model = Arc::new(Script::default());
        *model.budget_feedback.lock().unwrap() = Some(cumulative_feedback(
            agent_contracts::CumulativeBudgetState::Current,
        ));
        let runtime = instance(
            directory.path(),
            model.clone(),
            1,
            Some(policy()),
            false,
            Some(Arc::new(PreparationBudgetJournal {
                model: model.clone(),
                after_materialization,
            })),
        )
        .await;
        focus(&runtime).await;
        let events = run(&runtime).await;
        assert_eq!(stopped(&events), AutonomousStopReason::CumulativeBudget);
        // The usage source can change during maintenance or at the end
        // of materialization. Both are observed by the dispatch recheck.
        let mut before_stop = events
            .iter()
            .take_while(|event| !matches!(event, RuntimeEvent::AutonomousExecutionStopped { .. }));
        assert!(before_stop.any(|event| match event {
            RuntimeEvent::ContextMaintained {
                trigger: agent_contracts::ContextMaintenanceTrigger::BeforeModel,
                ..
            } => !after_materialization,
            RuntimeEvent::ContextPrepared { .. } => after_materialization,
            _ => false,
        }));
        let stops: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                RuntimeEvent::AutonomousExecutionStopped {
                    turn_id,
                    decisions_used,
                    ..
                } => Some((*turn_id, *decisions_used)),
                _ => None,
            })
            .collect();
        let Some(RuntimeEvent::TurnFailed {
            class: agent_contracts::RuntimeFailureClass::RunBudget,
            retryable: false,
            turn_id,
            ..
        }) = events.last()
        else {
            panic!("budget refusal must settle the same turn without retry");
        };
        assert_eq!(stops, [(*turn_id, 1)]);
        assert!(model.requests.lock().unwrap().is_empty());
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, RuntimeEvent::ModelStarted { .. }))
        );
        let checkpoint = runtime.checkpoint().await.unwrap();
        let budget = checkpoint.tasks.tasks[0]
            .resume
            .autonomous_budget
            .as_ref()
            .unwrap();
        assert_eq!(budget.decisions_used, 1);
        assert_eq!(budget.decision_limit, 1);
        assert_eq!(
            budget.stop_reason,
            Some(AutonomousStopReason::CumulativeBudget)
        );
        assert!(checkpoint.tasks.completed.is_empty());
        let snapshot = model
            .cumulative_budget_feedback()
            .unwrap()
            .snapshot
            .unwrap();
        assert_eq!(snapshot.unknown_input_reserved, 300);
        assert_eq!(snapshot.unknown_requests, 1);
        runtime.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn repeated_known_absent_batches_share_review_budget_and_stop_without_replay() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        actions: (0..12)
            .map(|i| {
                call(
                    &format!("missing-{i}"),
                    "fs.read",
                    json!({"path":"missing.txt"}),
                )
            })
            .collect(),
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 12, Some(policy()), false, None).await;
    focus(&runtime).await;
    let mut receiver = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message("Inspect the workspace and report the actual state.".into())
        .await
        .unwrap();
    let events = drain(&mut receiver).await;
    assert_eq!(stopped(&events), AutonomousStopReason::FinalReviewLimit);
    assert_eq!(reviews(&events), 2);
    assert_eq!(model.requests.lock().unwrap().len(), 5);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, RuntimeEvent::ToolStarted { .. }))
            .count(),
        1
    );
    assert_eq!(events.iter().filter(|e| matches!(e,RuntimeEvent::ToolFinished{output,..} if output.metadata["negative_fact_reused"]==true)).count(), 4);
    let checkpoint = runtime.checkpoint().await.unwrap();
    let task = &checkpoint.tasks.tasks[0];
    assert_eq!(
        task.resume
            .autonomous_budget
            .as_ref()
            .unwrap()
            .decisions_used,
        5
    );
    assert_eq!(
        task.resume.autonomous_budget.as_ref().unwrap().reviews_used,
        2
    );
    assert!(checkpoint.tasks.completed.is_empty());
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn cached_absence_review_does_not_block_real_file_creation_or_refund_its_debit() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        actions: vec![
            call("missing-first", "fs.read", json!({"path":"missing.txt"})),
            call("missing-cache-1", "fs.read", json!({"path":"missing.txt"})),
            call("missing-cache-2", "fs.read", json!({"path":"missing.txt"})),
            call(
                "create",
                "fs.write",
                json!({"path":"missing.txt","content":"created"}),
            ),
            call("read-created", "fs.read", json!({"path":"missing.txt"})),
            disposition("ready", 0, "ready_for_review"),
        ],
        ..Default::default()
    });
    let runtime = instance(dir.path(), model, 12, Some(policy()), true, None).await;
    focus(&runtime).await;
    let mut receiver = runtime.handle().subscribe();
    runtime.handle().user_message("Inspect the workspace, create the required file when appropriate, then read the actual result.".into()).await.unwrap();
    let events = drain(&mut receiver).await;
    assert_eq!(stopped(&events), AutonomousStopReason::ModelReadyForReview);
    assert_eq!(reviews(&events), 1);
    assert!(events.iter().any(|e| matches!(e,RuntimeEvent::ToolFinished{output,..} if output.call_id=="read-created" && output.ok && output.metadata["negative_fact_reused"]!=true)));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("missing.txt")).unwrap(),
        "created"
    );
    let checkpoint = runtime.checkpoint().await.unwrap();
    assert_eq!(
        checkpoint.tasks.tasks[0]
            .resume
            .autonomous_budget
            .as_ref()
            .unwrap()
            .reviews_used,
        1
    );
    assert!(checkpoint.tasks.completed.is_empty());
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn ordinary_interactive_cached_absences_do_not_activate_autonomous_stop() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        actions: (0..6)
            .map(|i| {
                call(
                    &format!("ordinary-missing-{i}"),
                    "fs.read",
                    json!({"path":"missing.txt"}),
                )
            })
            .collect(),
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 12, None, false, None).await;
    focus(&runtime).await;
    let mut receiver = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message("Inspect missing.txt and report the actual state.".into())
        .await
        .unwrap();
    let events = drain(&mut receiver).await;
    assert_eq!(model.requests.lock().unwrap().len(), 7);
    assert!(!events.iter().any(|e| matches!(
        e,
        RuntimeEvent::AutonomousExecutionStopped { .. }
            | RuntimeEvent::AutonomousExecutionReviewed { .. }
    )));
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn opaque_peer_checks_can_follow_feedback_into_one_complete_final_consumer() {
    for peer_count in [2, agent_contracts::MAX_VALIDATION_CHECKS] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("result.txt"),
            if cfg!(windows) {
                "EXACT\r\n"
            } else {
                "EXACT\n"
            },
        )
        .unwrap();
        let counts = json!({"schema":"agent.validation.v1","passed":1,"failed":0,"unknown":0,"positive_passed":1,"negative_passed":0});
        let complete = json!({"schema":"agent.validation.v1","passed":3,"failed":0,"unknown":0,"positive_passed":2,"negative_passed":1,
            "delivery":{"after_call_id":"prepare-final","isolated":false,"after_cleanup":true,"coverage":["content","write_readback","latency"],"latency":{"samples":20,"p95_us":1,"budget_us":1000}}});
        let checker = |id: &str, check: &str, report: &Value| {
            let script = if cfg!(windows) {
                let name = format!("{id}.cmd");
                std::fs::write(dir.path().join(&name),format!("@echo off\r\nfindstr /X /C:EXACT result.txt >NUL || exit /b 2\r\necho {}\r\n",report)).unwrap();
                name
            } else {
                format!(
                    "test \"$(cat result.txt)\" = EXACT || exit 2; printf '%s\\n' '{}'",
                    report
                )
            };
            let mut calls = command(id, script);
            calls[0].arguments["validation_check_id"] = json!(check);
            calls[0].arguments["validation_scope"] =
                json!({"phase":"delivery","target":"result.txt"});
            calls
        };
        let proposals:Vec<_>=(0..peer_count).map(|i|json!({"id":format!("p{i}"),"requirement":"Original final requirement","required_coverage":if i==0 {vec!["content"]}else{vec!["write_readback","latency"]}})).collect();
        let mut actions = vec![call(
            "declare-peers",
            "task.manage",
            json!({"base_anchor_revision":0,"validation_checks":proposals}),
        )];
        for i in 0..peer_count {
            actions.push(checker(&format!("peer-{i}"), &format!("p{i}"), &counts));
        }
        actions.push(disposition("unready", 1, "ready_for_review"));
        // At the six-node cap, revise an existing id so prior evidence is
        // retained without requiring a seventh observation slot.
        let composite = if peer_count == agent_contracts::MAX_VALIDATION_CHECKS {
            "p0"
        } else {
            "final"
        };
        actions.push(call("declare-composite","task.manage",json!({"base_anchor_revision":1,"validation_checks":[{"id":composite,"requirement":"All original requirements: content, write-readback and latency","required_coverage":["content","write_readback","latency"]}]})));
        actions.push(command(
            "prepare-final",
            "echo preparation and cleanup complete".into(),
        ));
        actions.push(checker("final-consumer", composite, &complete));
        actions.push(disposition("ready-composite", 2, "ready_for_review"));
        let model = Arc::new(Script {
            actions,
            ..Default::default()
        });
        let runtime = instance(dir.path(), model.clone(), 32, Some(policy()), true, None).await;
        focus(&runtime).await;
        let task = runtime.handle().list_tasks().await.unwrap()[0].id;
        runtime
            .handle()
            .replace_task_tool_requirements(
                task,
                1,
                vec![
                    ToolSurfaceRequirement {
                        tool_name: "task.manage".into(),
                        demand: ToolSurfaceDemand::PreferSurface,
                        reason: "progress".into(),
                    },
                    ToolSurfaceRequirement {
                        tool_name: "process.run".into(),
                        demand: ToolSurfaceDemand::PreferSurface,
                        reason: "native final consumer".into(),
                    },
                ],
            )
            .await
            .unwrap();
        let events = run(&runtime).await;
        let output = |id: &str| {
            events
                .iter()
                .find_map(|event| match event {
                    RuntimeEvent::ToolFinished { output, .. } if output.call_id == id => {
                        Some(output)
                    }
                    _ => None,
                })
                .unwrap()
        };
        let unready = output("unready");
        assert!(!unready.ok);
        for i in 0..peer_count {
            assert!(
                output(&format!("peer-{i}")).ok,
                "{}",
                output(&format!("peer-{i}")).model_content
            );
        }
        let gaps = unready.metadata["readiness_gaps"].as_array().unwrap();
        assert!(
            gaps.iter()
                .any(|row| row["opaque_check_interference"]["strategy"]
                    == "single_composite_final_consumer")
        );
        assert!(
            gaps.iter()
                .any(|row| row["consumer_report_repair"]["pointer"] == "/delivery"),
            "{}",
            unready.model_content
        );
        assert!(
            output("declare-composite").ok,
            "{}",
            output("declare-composite").model_content
        );
        assert!(
            output("ready-composite").ok,
            "{}",
            output("ready-composite").model_content
        );
        assert_eq!(stopped(&events), AutonomousStopReason::ModelReadyForReview);
        {
            let requests = model.requests.lock().unwrap();
            let progress = requests
                .iter()
                .flat_map(|r| r.tools.iter())
                .find(|t| t.name == "task.manage")
                .unwrap();
            assert!(
                progress.description.contains("200 chars") && progress.description.contains("512")
            );
            let process = requests
                .iter()
                .flat_map(|r| r.tools.iter())
                .find(|t| t.name == "process.run")
                .unwrap();
            let guidance = process.input_schema["description"].as_str().unwrap();
            assert!(
                guidance.contains("ACTUAL_PREPARATION_CALL_ID")
                    && guidance.contains("distinct consumer")
            );
        }
        assert!(
            runtime
                .checkpoint()
                .await
                .unwrap()
                .tasks
                .completed
                .is_empty()
        );
        runtime.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn alternating_cached_missing_paths_cannot_evade_the_shared_review_limit() {
    let dir = tempfile::tempdir().unwrap();
    let paths = [
        "a.txt", "b.txt", "a.txt", "b.txt", "a.txt", "b.txt", "a.txt",
    ];
    let model = Arc::new(Script {
        actions: paths
            .iter()
            .enumerate()
            .map(|(i, path)| {
                call(
                    &format!("missing-alternate-{i}"),
                    "fs.read",
                    json!({"path":path}),
                )
            })
            .collect(),
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 12, Some(policy()), false, None).await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(stopped(&events), AutonomousStopReason::FinalReviewLimit);
    assert_eq!(model.requests.lock().unwrap().len(), 6);
    assert_eq!(reviews(&events), 2);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, RuntimeEvent::ToolStarted { .. }))
            .count(),
        2
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn explicitly_rooted_missing_reads_remain_dispatchable() {
    let dir = tempfile::tempdir().unwrap();
    let mut actions: Vec<_> = (0..6)
        .map(|i| {
            call(
                &format!("rooted-missing-{i}"),
                "fs.read",
                json!({"path":"missing.txt"}),
            )
        })
        .collect();
    actions.push(disposition("rooted-ready", 0, "ready_for_review"));
    let model = Arc::new(Script {
        actions,
        ..Default::default()
    });
    let runtime = instance(dir.path(), model, 12, Some(policy()), false, None).await;
    focus(&runtime).await;
    let mut receiver = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message("Inspect missing.txt as an explicit current task input.".into())
        .await
        .unwrap();
    let events = drain(&mut receiver).await;
    assert_eq!(stopped(&events), AutonomousStopReason::ModelReadyForReview);
    assert_eq!(reviews(&events), 0);
    assert!(!events.iter().any(|e|matches!(e,RuntimeEvent::ToolFinished{output,..} if output.metadata["negative_fact_reused"]==true)));
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn decision_limit_still_precedes_negative_cache_review_accounting() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        actions: (0..8)
            .map(|i| {
                call(
                    &format!("bounded-missing-{i}"),
                    "fs.read",
                    json!({"path":"missing.txt"}),
                )
            })
            .collect(),
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 3, Some(policy()), false, None).await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(stopped(&events), AutonomousStopReason::DecisionBudget);
    assert_eq!(model.requests.lock().unwrap().len(), 3);
    assert_eq!(reviews(&events), 0);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn session_capacity_refusal_preserves_existing_resource_basis() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("proof.txt"), "stable source").unwrap();
    #[cfg(windows)]
    let argv = json!(["cmd.exe", "/C", "exit", "0"]);
    #[cfg(not(windows))]
    let argv = json!(["/bin/true"]);
    let mut actions = Vec::new();
    let limit = agent_contracts::MAX_PROCESS_SESSION_OBSERVATIONS;
    for group in 0..4 {
        actions.push(
            (0..limit / 4)
                .map(|index| ToolCall {
                    id: format!("start-{group}-{index}"),
                    name: "process.session".into(),
                    arguments: json!({"action":"start","argv":argv,"allow_parallel":true}),
                })
                .collect(),
        );
    }
    actions.push(call("read-basis", "fs.read", json!({"path":"proof.txt"})));
    actions.push(call(
        "at-capacity",
        "process.session",
        json!({"action":"start","argv":argv,"allow_parallel":true}),
    ));
    let model = Arc::new(Script {
        actions,
        ..Default::default()
    });
    let runtime = instance(dir.path(), model, 12, None, true, None).await;
    focus(&runtime).await;
    let id = runtime.handle().list_tasks().await.unwrap()[0].id;
    runtime
        .handle()
        .replace_task_tool_requirements(
            id,
            1, // focus() already installed the initial requirements revision.
            vec![ToolSurfaceRequirement {
                tool_name: "process.session".into(),
                demand: ToolSurfaceDemand::PreferSurface,
                reason: "bounded native session observations".into(),
            }],
        )
        .await
        .unwrap();
    let events = run(&runtime).await;
    let starts=events.iter().filter(|e|matches!(e,RuntimeEvent::ToolFinished {output,..} if output.tool_name=="process.session" && output.ok)).count();
    assert_eq!(starts, limit);
    let refused = events
        .iter()
        .find_map(|e| match e {
            RuntimeEvent::ToolFinished { output, .. } if output.call_id == "at-capacity" => {
                Some(output)
            }
            _ => None,
        })
        .unwrap();
    assert!(!refused.ok);
    assert_eq!(refused.metadata["executed"], false);
    assert_eq!(
        refused
            .native_execution_facts()
            .unwrap()
            .may_mutate_workspace(),
        Some(false)
    );
    assert_eq!(
        refused.metadata["session_inventory"]["sessions"]
            .as_array()
            .unwrap()
            .len(),
        limit
    );
    let checkpoint = runtime.checkpoint().await.unwrap();
    let task = &checkpoint.tasks.tasks[0];
    assert_eq!(
        task.resume.workspace_revision, limit as u64,
        "a refused launch must not add an unknown world change"
    );
    assert!(
        task.resume
            .checked_files
            .iter()
            .any(|r| r.path == "proof.txt"
                && r.freshness == agent_contracts::ResourceFreshness::Fresh)
    );
    assert!(checkpoint.tasks.completed.is_empty());
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn repeated_continue_without_work_uses_existing_review_limit() {
    let dir = tempfile::tempdir().unwrap();
    let mut actions = Vec::new();
    for index in 0..10 {
        actions.push(disposition(&format!("idle-{index}"), 0, "continue"));
        actions.push(vec![]);
    }
    let model = Arc::new(Script {
        actions,
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 24, Some(policy()), false, None).await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(stopped(&events), AutonomousStopReason::FinalReviewLimit);
    assert_eq!(reviews(&events), 2);
    assert_eq!(model.requests.lock().unwrap().len(), 8);
    assert!(events.iter().any(|event| matches!(event, RuntimeEvent::ToolFinished { output, .. }
        if output.call_id == "idle-1" && output.ok && output.metadata["continue_uses_review_budget"] == true)));
    let checkpoint = runtime.checkpoint().await.unwrap();
    let budget = checkpoint.tasks.tasks[0]
        .resume
        .autonomous_budget
        .as_ref()
        .unwrap();
    assert_eq!((budget.decisions_used, budget.reviews_used), (8, 2));
    assert!(checkpoint.tasks.completed.is_empty());
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn denied_dispatch_does_not_buy_another_free_continue() {
    let dir = tempfile::tempdir().unwrap();
    let mut actions = vec![disposition("initial", 0, "continue"), vec![]];
    for index in 0..3 {
        actions.push(call(
            &format!("denied-{index}"),
            "fs.write",
            json!({"path":"denied.txt","content":"must not land"}),
        ));
        actions.push(disposition(&format!("idle-{index}"), 0, "continue"));
        actions.push(vec![]);
    }
    let model = Arc::new(Script {
        actions,
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 30, Some(policy()), false, None).await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(stopped(&events), AutonomousStopReason::FinalReviewLimit);
    assert_eq!(reviews(&events), 2);
    assert_eq!(model.requests.lock().unwrap().len(), 11);
    assert!(!dir.path().join("denied.txt").exists());
    assert!(
        runtime
            .checkpoint()
            .await
            .unwrap()
            .tasks
            .completed
            .is_empty()
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn revised_task_plan_can_continue_without_spending_final_review() {
    let dir = tempfile::tempdir().unwrap();
    let mut actions = Vec::new();
    for revision in 0..4 {
        actions.push(call(&format!("plan-{revision}"), "task.manage",
            json!({"base_anchor_revision":revision,"next_action":format!("inspect phase {revision}")})));
        actions.push(disposition(
            &format!("continue-{revision}"),
            revision + 1,
            "continue",
        ));
        actions.push(vec![]);
    }
    actions.push(disposition("input", 4, "needs_user_input"));
    let model = Arc::new(Script {
        actions,
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 20, Some(policy()), false, None).await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(stopped(&events), AutonomousStopReason::ModelNeedsUserInput);
    assert_eq!(reviews(&events), 0);
    assert_eq!(model.requests.lock().unwrap().len(), 14);
    assert!(
        runtime
            .checkpoint()
            .await
            .unwrap()
            .tasks
            .completed
            .is_empty()
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn long_task_typed_continue_preserves_review_allowance_across_phases() {
    let dir = tempfile::tempdir().unwrap();
    let mut actions = Vec::new();
    for phase in 0..4 {
        let path = format!("phase-{phase}.txt");
        std::fs::write(dir.path().join(&path), format!("phase {phase} observation")).unwrap();
        actions.push(call(
            &format!("observe-{phase}"),
            "fs.read",
            json!({"path":path}),
        ));
        actions.push(disposition(&format!("continue-{phase}"), 0, "continue"));
        actions.push(vec![]);
    }
    actions.push(call(
        "write",
        "fs.write",
        json!({"path":"result.txt","content":"verified scope still needs operator acceptance"}),
    ));
    actions.push(disposition("ready", 0, "ready_for_review"));
    let model = Arc::new(Script {
        actions,
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 16, Some(policy()), true, None).await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(stopped(&events), AutonomousStopReason::ModelReadyForReview);
    assert!(dir.path().join("result.txt").exists());
    assert_eq!(reviews(&events), 0);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, RuntimeEvent::AutonomousExecutionContinued { .. }))
            .count(),
        4
    );
    let checkpoint = runtime.checkpoint().await.unwrap();
    let task = &checkpoint.tasks.tasks[0];
    let budget = task.resume.autonomous_budget.as_ref().unwrap();
    assert_eq!((budget.decisions_used, budget.reviews_used), (15, 0));
    assert!(checkpoint.tasks.completed.is_empty());
    assert!(model.requests.lock().unwrap().iter().all(|request| {
        request
            .messages
            .iter()
            .filter(|message| message.role == ModelRole::System)
            .all(|message| !message.content.contains("MODEL_CLAIM_UNTRUSTED"))
    }));
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn long_task_continue_keeps_shared_decision_budget() {
    let dir = tempfile::tempdir().unwrap();
    let mut actions = Vec::new();
    for phase in 0..5 {
        actions.push(disposition(&format!("continue-{phase}"), 0, "continue"));
        actions.push(vec![]);
    }
    let model = Arc::new(Script {
        actions,
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 6, Some(policy()), false, None).await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(stopped(&events), AutonomousStopReason::DecisionBudget);
    assert_eq!(model.requests.lock().unwrap().len(), 6);
    assert_eq!(reviews(&events), 1);
    let checkpoint = runtime.checkpoint().await.unwrap();
    assert_eq!(
        checkpoint.tasks.tasks[0]
            .resume
            .autonomous_budget
            .as_ref()
            .unwrap()
            .decisions_used,
        6
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn long_task_ready_requires_declared_delivery_observations() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        actions: vec![
            call(
                "checks",
                "task.manage",
                json!({"base_anchor_revision":0,"validation_checks":[{"id":"consumer","requirement":"Read the delivered value after cleanup","required_coverage":["content"]}]}),
            ),
            disposition("ready", 1, "ready_for_review"),
        ],
        ..Default::default()
    });
    let runtime = instance(dir.path(), model, 10, Some(policy()), false, None).await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(stopped(&events), AutonomousStopReason::FinalReviewLimit);
    assert!(events.iter().any(|event| matches!(event, RuntimeEvent::ToolFinished { output, .. } if output.call_id=="ready" && !output.ok && output.model_content.contains("consumer"))));
    assert!(events.iter().any(|event| matches!(event, RuntimeEvent::ToolFinished { output, .. }
        if output.call_id == "ready"
            && output.metadata["readiness_gaps"][0]["action"] == "link_or_obtain_missing_observation"
            && output.model_content.contains("validation_check_id on a supported invocation"))));
    assert!(
        runtime
            .checkpoint()
            .await
            .unwrap()
            .tasks
            .completed
            .is_empty()
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn long_task_report_freshness_is_visible_before_final() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("source.txt"), "new observation").unwrap();
    let model = Arc::new(Script {
        actions: vec![
            disposition("input-before", 0, "needs_user_input"),
            call("read", "fs.read", json!({"path":"source.txt"})),
            disposition("input-current", 0, "needs_user_input"),
        ],
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 10, Some(policy()), false, None).await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(stopped(&events), AutonomousStopReason::ModelNeedsUserInput);
    let progress_frames = {
        let requests = model.requests.lock().unwrap();
        requests
            .iter()
            .map(|request| {
                request
                    .messages
                    .iter()
                    .find(|message| message.content.contains("AUTONOMOUS RUN decisions="))
                    .expect("autonomous progress in the model request")
                    .content
                    .clone()
            })
            .collect::<Vec<_>>()
    };
    assert!(
        progress_frames[0].contains("base_anchor_revision, execution_disposition and final_answer")
    );
    assert!(progress_frames[1].contains("Your current disposition is recorded"));
    assert!(!progress_frames[1].contains("When ready to answer, use one standalone"));
    assert!(
        progress_frames[2].contains("disposition_stale=true")
            && progress_frames[2]
                .contains("base_anchor_revision, execution_disposition and final_answer"),
        "stale accepted report must be visible before final"
    );
    assert!(progress_frames[3].contains("Your current disposition is recorded"));
    runtime.shutdown().await.unwrap();
}

fn command(id: &str, script: String) -> Vec<ToolCall> {
    let argv = if cfg!(windows) {
        vec!["cmd.exe", "/C", &script]
    } else {
        vec!["/bin/sh", "-c", &script]
    };
    call(id, "process.run", json!({"argv":argv,"timeout_ms":5000}))
}

#[tokio::test]
async fn changed_check_in_same_batch_explains_round_refresh_then_executes_next_round() {
    let dir = tempfile::tempdir().unwrap();
    let mut stale = command("stale-check", "echo fixture".into());
    stale[0].arguments["validation_check_id"] = json!("check");
    let mut fresh = stale.clone();
    fresh[0].id = "fresh-check".into();
    let mut changed = call(
        "change",
        "task.manage",
        json!({"base_anchor_revision":1,
        "validation_checks":[{"id":"check","requirement":"changed scope"}]}),
    );
    changed.extend(stale);
    let model = Arc::new(Script {
        actions: vec![
            call(
                "define",
                "task.manage",
                json!({"base_anchor_revision":0,
            "validation_checks":[{"id":"check","requirement":"original scope"}]}),
            ),
            changed,
            fresh,
        ],
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 8, None, true, None).await;
    focus(&runtime).await;
    let id = runtime.handle().list_tasks().await.unwrap()[0].id;
    runtime
        .handle()
        .replace_task_tool_requirements(
            id,
            1,
            vec![
                ToolSurfaceRequirement {
                    tool_name: "task.manage".into(),
                    demand: ToolSurfaceDemand::MustSurface,
                    reason: "control".into(),
                },
                ToolSurfaceRequirement {
                    tool_name: "process.run".into(),
                    demand: ToolSurfaceDemand::MustSurface,
                    reason: "check".into(),
                },
            ],
        )
        .await
        .unwrap();
    let events = run(&runtime).await;
    let output = |id: &str| {
        events
            .iter()
            .find_map(|e| match e {
                RuntimeEvent::ToolFinished { output, .. } if output.call_id == id => Some(output),
                _ => None,
            })
            .unwrap()
    };
    let stale = output("stale-check");
    assert!(!stale.ok);
    assert_eq!(stale.metadata["executed"], false);
    assert_eq!(
        stale.metadata["validation_reference_repair"]["reason"],
        "definition_changed_since_model_request"
    );
    assert!(stale.model_content.contains("next model round"));
    assert!(output("fresh-check").ok);
    let request_text = model.requests.lock().unwrap()[2]
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(request_text.contains("validation_reference_repair"));
    let checkpoint = runtime.checkpoint().await.unwrap();
    assert_eq!(
        checkpoint.tasks.tasks[0].anchor.validation_checks[0].requirement,
        "changed scope"
    );
    assert!(checkpoint.tasks.completed.is_empty());
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn long_task_ready_checks_final_consumer_and_child_failure() {
    for delivered in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let value = if delivered { "EXACT" } else { "WRONG" };
        std::fs::write(
            dir.path().join("result.txt"),
            format!("{value}{}", if cfg!(windows) { "\r\n" } else { "\n" }),
        )
        .unwrap();
        let report = |success: bool| {
            json!({"schema":"agent.validation.v1","passed":u32::from(success),"failed":u32::from(!success),"unknown":0,"positive_passed":u32::from(success),"negative_passed":0,"delivery":{"after_call_id":"cleanup","isolated":false,"after_cleanup":true,"coverage":["content"]}}).to_string()
        };
        let script = if cfg!(windows) {
            format!(
                "findstr /X /C:EXACT result.txt >NUL && (echo {}) || (echo {})",
                report(true),
                report(false)
            )
        } else {
            format!(
                "if [ \"$(cat result.txt)\" = EXACT ]; then printf '%s\\n' '{}'; else printf '%s\\n' '{}'; fi",
                report(true),
                report(false)
            )
        };
        let script = if cfg!(windows) {
            // cmd parses its own command language, not C argv quoting. Keep
            // report JSON in a batch file so argv escaping cannot alter it.
            std::fs::write(
                dir.path().join("consumer-check.cmd"),
                format!("@echo off\r\n{script}\r\n"),
            )
            .unwrap();
            "consumer-check.cmd".into()
        } else {
            script
        };
        let mut check = command("consumer-check", script);
        check[0].arguments["validation_check_id"] = json!("consumer");
        check[0].arguments["validation_scope"] = json!({"phase":"delivery","target":"result.txt"});
        let model = Arc::new(Script {
            actions: vec![
                call(
                    "checks",
                    "task.manage",
                    json!({"base_anchor_revision":0,"validation_checks":[{"id":"consumer","requirement":"Read the final delivered result","required_coverage":["content"]}]}),
                ),
                command("cleanup", "echo preparation complete".into()),
                check,
                disposition("ready", 1, "ready_for_review"),
            ],
            ..Default::default()
        });
        let runtime = instance(dir.path(), model, 12, Some(policy()), true, None).await;
        focus(&runtime).await;
        let task = runtime.handle().list_tasks().await.unwrap()[0].id;
        runtime
            .handle()
            .replace_task_tool_requirements(
                task,
                1,
                vec![
                    ToolSurfaceRequirement {
                        tool_name: "task.manage".into(),
                        demand: ToolSurfaceDemand::PreferSurface,
                        reason: "progress".into(),
                    },
                    ToolSurfaceRequirement {
                        tool_name: "process.run".into(),
                        demand: ToolSurfaceDemand::PreferSurface,
                        reason: "native consumer check".into(),
                    },
                ],
            )
            .await
            .unwrap();
        let events = run(&runtime).await;
        let output = |id: &str| {
            events
                .iter()
                .find_map(|event| match event {
                    RuntimeEvent::ToolFinished { output, .. } if output.call_id == id => {
                        Some(output)
                    }
                    _ => None,
                })
                .unwrap()
        };
        let consumer = output("consumer-check");
        assert!(
            consumer.ok
                && consumer.native_execution_facts().is_some_and(|facts| facts
                    .process_outcome()
                    .is_some_and(|process| process.exit_code == Some(0)))
        );
        assert_eq!(
            output("ready").ok,
            delivered,
            "{}",
            output("ready").model_content
        );
        assert_eq!(
            stopped(&events),
            if delivered {
                AutonomousStopReason::ModelReadyForReview
            } else {
                AutonomousStopReason::FinalReviewLimit
            },
            "delivered={delivered}"
        );
        assert!(events.iter().any(|event| matches!(event,RuntimeEvent::ToolFinished{output,..} if output.call_id=="ready" && output.ok==delivered)));
        assert!(
            runtime
                .checkpoint()
                .await
                .unwrap()
                .tasks
                .completed
                .is_empty()
        );
        runtime.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn default_plain_final_remains_one_call_and_hides_disposition_schema() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script::default());
    let runtime = instance(dir.path(), model.clone(), 10, None, false, None).await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(reviews(&events), 0);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, RuntimeEvent::AutonomousExecutionStopped { .. }))
    );
    {
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let manage = requests[0]
            .tools
            .iter()
            .find(|s| s.name == "task.manage")
            .unwrap();
        assert!(
            manage.input_schema["properties"]
                .get("execution_disposition")
                .is_none()
        );
        assert!(
            manage.input_schema["properties"]
                .get("final_answer")
                .is_none()
        );
        assert!(
            requests[0]
                .messages
                .iter()
                .all(|m| !m.content.contains("AUTONOMOUS RUN"))
        );
    }
    assert!(
        runtime
            .checkpoint()
            .await
            .unwrap()
            .tasks
            .completed
            .is_empty()
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn ordinary_final_review_reaches_real_authorized_write_and_typed_yield_in_one_turn() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        actions: vec![
            vec![],
            call(
                "write",
                "fs.write",
                json!({"path":"result.txt","content":"EXACT\n"}),
            ),
            report("ready_for_review"),
        ],
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 10, Some(policy()), true, None).await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(stopped(&events), AutonomousStopReason::ModelReadyForReview);
    assert_eq!(reviews(&events), 1);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("result.txt")).unwrap(),
        "EXACT\n"
    );
    let inputs = events
        .iter()
        .filter_map(|e| match e {
            RuntimeEvent::UserMessageAccepted { input } => input.input_id,
            _ => None,
        })
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(inputs.len(), 1);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, RuntimeEvent::TurnCompleted))
            .count(),
        1
    );
    let checkpoint = runtime.checkpoint().await.unwrap();
    assert!(checkpoint.tasks.completed.is_empty());
    assert_eq!(checkpoint.tasks.tasks[0].anchor.revision, 0);
    let budget = checkpoint.tasks.tasks[0]
        .resume
        .autonomous_budget
        .as_ref()
        .unwrap();
    assert_eq!((budget.decisions_used, budget.reviews_used), (4, 1));
    {
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 4);
        assert!(
            requests[1]
                .messages
                .iter()
                .any(|m| m.content.contains("FINAL REVIEW"))
        );
        assert!(
            requests[1]
                .messages
                .iter()
                .any(|m| m.role == ModelRole::Assistant && m.content.contains("ordinary final"))
        );
        assert!(
            requests
                .iter()
                .flat_map(|r| &r.messages)
                .filter(|m| m.role == ModelRole::System)
                .all(|m| !m.content.contains("MODEL_CLAIM_UNTRUSTED"))
        );
    }
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn unclassified_finals_stop_at_shared_review_or_decision_limit() {
    for (limit, expected_calls, expected_reviews, reason) in [
        (10, 3, 2, AutonomousStopReason::FinalReviewLimit),
        (2, 2, 1, AutonomousStopReason::DecisionBudget),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let model = Arc::new(Script::default());
        let runtime = instance(
            dir.path(),
            model.clone(),
            limit,
            Some(policy()),
            false,
            None,
        )
        .await;
        focus(&runtime).await;
        let events = run(&runtime).await;
        assert_eq!(stopped(&events), reason);
        assert_eq!(reviews(&events), expected_reviews);
        assert_eq!(model.requests.lock().unwrap().len(), expected_calls);
        runtime.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn typed_user_input_yields_without_final_review_or_task_completion() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        actions: vec![report("needs_user_input")],
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 10, Some(policy()), false, None).await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(stopped(&events), AutonomousStopReason::ModelNeedsUserInput);
    assert_eq!(reviews(&events), 0);
    assert_eq!(model.requests.lock().unwrap().len(), 2);
    assert!(
        runtime
            .checkpoint()
            .await
            .unwrap()
            .tasks
            .completed
            .is_empty()
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn successful_observation_cannot_justify_blocking_authorized_agent_work() {
    for blocker in ["permission", "external_dependency", "uncertain_effects"] {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("source.txt"), "existing evidence").unwrap();
        let model = Arc::new(Script {
            actions: vec![
                call("observed-success", "fs.read", json!({"path":"source.txt"})),
                call(
                    "unsupported-block",
                    "task.manage",
                    json!({"base_anchor_revision":0,"execution_disposition":{
                        "kind":"blocked","blocker":blocker,
                        "reason":"MODEL_BLOCKER_UNTRUSTED",
                        "evidence_call_ids":["observed-success"]}}),
                ),
                call(
                    "self-block",
                    "task.manage",
                    json!({"base_anchor_revision":0,"execution_disposition":{
                        "kind":"blocked","blocker":"external_dependency",
                        "reason":"the prior report was refused",
                        "evidence_call_ids":["unsupported-block"]}}),
                ),
                Vec::new(),
                call(
                    "finish-work",
                    "fs.write",
                    json!({"path":"delivered.txt","content":"authorized work completed"}),
                ),
                report("ready_for_review"),
            ],
            ..Default::default()
        });
        let runtime = instance(
            directory.path(),
            model.clone(),
            12,
            Some(policy()),
            true,
            None,
        )
        .await;
        focus(&runtime).await;
        let events = run(&runtime).await;
        assert_eq!(
            stopped(&events),
            AutonomousStopReason::ModelReadyForReview,
            "{blocker}"
        );
        let refusal = events
            .iter()
            .find_map(|event| match event {
                RuntimeEvent::ToolFinished { output, .. }
                    if output.call_id == "unsupported-block" =>
                {
                    Some(output)
                }
                _ => None,
            })
            .unwrap();
        assert!(!refusal.ok);
        assert_eq!(refusal.metadata["execution_disposition_accepted"], false);
        assert_eq!(
            std::fs::read_to_string(directory.path().join("delivered.txt")).unwrap(),
            "authorized work completed"
        );
        assert_eq!(reviews(&events), 1);
        assert!(events.iter().any(
            |event| matches!(event,RuntimeEvent::ToolFinished {output,..}
            if output.call_id=="self-block" && !output.ok)
        ));
        assert_eq!(model.requests.lock().unwrap().len(), 7);
        assert!(
            model
                .requests
                .lock()
                .unwrap()
                .iter()
                .flat_map(|request| &request.messages)
                .filter(|message| message.role == ModelRole::System)
                .all(|message| !message.content.contains("MODEL_BLOCKER_UNTRUSTED"))
        );
        assert!(
            runtime
                .checkpoint()
                .await
                .unwrap()
                .tasks
                .completed
                .is_empty()
        );
        runtime.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn ordinary_missing_path_cannot_be_promoted_to_a_permission_blocker() {
    let directory = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        actions: vec![
            call("missing", "fs.read", json!({"path":"missing.txt"})),
            call(
                "wrong-permission",
                "task.manage",
                json!({"base_anchor_revision":0,
                "execution_disposition":{"kind":"blocked","blocker":"permission",
                "reason":"permission denied","evidence_call_ids":["missing"]}}),
            ),
            Vec::new(),
            call(
                "finish-work",
                "fs.write",
                json!({"path":"delivered.txt","content":"available permission used"}),
            ),
            report("ready_for_review"),
        ],
        ..Default::default()
    });
    let runtime = instance(directory.path(), model, 12, Some(policy()), true, None).await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(stopped(&events), AutonomousStopReason::ModelReadyForReview);
    assert!(events.iter().any(
        |event| matches!(event,RuntimeEvent::ToolFinished {output,..}
        if output.call_id=="wrong-permission" && !output.ok)
    ));
    assert!(directory.path().join("delivered.txt").exists());
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn failed_work_can_still_support_an_external_blocker_claim() {
    let directory = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        actions: vec![
            call(
                "missing-input",
                "fs.read",
                json!({"path":"external-input.txt"}),
            ),
            call(
                "observed-blocker",
                "task.manage",
                json!({"base_anchor_revision":0,
                "execution_disposition":{"kind":"blocked","blocker":"external_dependency",
                "reason":"observed input unavailable","evidence_call_ids":["missing-input"]}}),
            ),
        ],
        ..Default::default()
    });
    let runtime = instance(
        directory.path(),
        model.clone(),
        10,
        Some(policy()),
        false,
        None,
    )
    .await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(stopped(&events), AutonomousStopReason::ModelBlocked);
    assert_eq!(reviews(&events), 0);
    assert_eq!(model.requests.lock().unwrap().len(), 3);
    assert!(events.iter().any(
        |event| matches!(event,RuntimeEvent::ToolFinished {output,..}
        if output.call_id=="observed-blocker" && output.ok
            && output.metadata["execution_disposition_accepted"]==true)
    ));
    assert!(
        runtime
            .checkpoint()
            .await
            .unwrap()
            .tasks
            .completed
            .is_empty()
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn real_core_denial_cannot_be_overridden_by_a_blocked_report() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        actions: vec![
            call(
                "denied",
                "fs.write",
                json!({"path":"forbidden.txt","content":"never"}),
            ),
            call(
                "blocked",
                "task.manage",
                json!({"base_anchor_revision":0,"execution_disposition":{"kind":"blocked","blocker":"permission","reason":"observed refusal","evidence_call_ids":["denied"]}}),
            ),
        ],
        ..Default::default()
    });
    let runtime = instance(dir.path(), model, 10, Some(policy()), false, None).await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(stopped(&events), AutonomousStopReason::ModelBlocked);
    assert_eq!(reviews(&events), 0);
    assert!(!dir.path().join("forbidden.txt").exists());
    assert!(
        runtime.checkpoint().await.unwrap().tasks.tasks[0]
            .resume
            .failed_commands
            .is_empty(),
        "a Core no-dispatch denial is a permission fact, not a failed executed command"
    );
    assert!(
        runtime
            .checkpoint()
            .await
            .unwrap()
            .tasks
            .completed
            .is_empty()
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn unobserved_reference_stale_anchor_and_post_report_work_require_new_review() {
    let mut stale = report("ready_for_review");
    stale[0].arguments["base_anchor_revision"] = 77.into();
    let unobserved = call(
        "unobserved",
        "task.manage",
        json!({"base_anchor_revision":0,"execution_disposition":{"kind":"blocked","blocker":"external_dependency","reason":"unobserved","evidence_call_ids":["invented"]}}),
    );
    for (actions, rejection) in [
        (vec![stale], Some("Current anchor_revision=0")),
        (vec![unobserved], Some("unobserved current-turn call")),
        (
            vec![
                report("ready_for_review"),
                call("read-after", "fs.read", json!({"path":"source.txt"})),
            ],
            None,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("source.txt"), "evidence").unwrap();
        let model = Arc::new(Script {
            actions,
            ..Default::default()
        });
        let runtime = instance(dir.path(), model, 12, Some(policy()), false, None).await;
        focus(&runtime).await;
        let events = run(&runtime).await;
        if let Some(reason) = rejection {
            assert!(events.iter().any(
                |event| matches!(event, RuntimeEvent::ToolFinished { output, .. }
                if !output.ok && output.model_content.contains(reason))
            ));
        }
        assert_eq!(stopped(&events), AutonomousStopReason::FinalReviewLimit);
        assert_eq!(reviews(&events), 2);
        runtime.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn explicit_completion_target_survives_restore_without_granting_closure() {
    let directory = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        actions: vec![
            call(
                "close-0",
                "task.complete",
                json!({"summary":"model completion claim"}),
            ),
            disposition("ready-0", 0, "ready_for_review"),
            disposition("need-0", 0, "needs_user_input"),
            vec![],
            call(
                "close-1",
                "task.complete",
                json!({"summary":"model completion claim"}),
            ),
            disposition("ready-1", 0, "ready_for_review"),
            disposition("need-1", 0, "needs_user_input"),
            vec![],
        ],
        ..Default::default()
    });
    let runtime = instance(directory.path(), model.clone(), 12, None, false, None).await;
    runtime
        .handle()
        .enable_autonomous_execution_until_verified_completion(policy())
        .await
        .unwrap();
    focus(&runtime).await;
    let original = runtime.checkpoint().await.unwrap();
    for phase in 0..2 {
        if phase == 1 {
            runtime.restore(original.clone()).await.unwrap();
        }
        runtime
            .handle()
            .enable_autonomous_execution_until_verified_completion(policy())
            .await
            .unwrap();
        assert!(
            runtime
                .handle()
                .enable_autonomous_execution(policy())
                .await
                .is_err()
        );
        let events = run(&runtime).await;
        assert_eq!(stopped(&events), AutonomousStopReason::ModelNeedsUserInput);
        assert_eq!(reviews(&events), 0);
        let id = format!("ready-{phase}");
        let refused = events
            .iter()
            .find_map(|event| match event {
                RuntimeEvent::ToolFinished { output, .. } if output.call_id == id => Some(output),
                _ => None,
            })
            .unwrap();
        assert!(!refused.ok);
        assert!(
            refused
                .model_content
                .contains("reserves closure to the operator")
        );
        assert_eq!(refused.metadata["verified_task_completion_required"], true);
        let close_id = format!("close-{phase}");
        assert!(
            events
                .iter()
                .any(|event| matches!(event,RuntimeEvent::ToolFinished{output,..}
            if output.call_id==close_id && !output.ok)),
            "{events:?}"
        );
        let checkpoint = runtime.checkpoint().await.unwrap();
        assert!(checkpoint.tasks.completed.is_empty());
        let budget = checkpoint.tasks.tasks[0]
            .resume
            .autonomous_budget
            .as_ref()
            .unwrap();
        assert_eq!(budget.decisions_used, 4 * (phase + 1));
        assert_eq!(
            budget.deadline_ms,
            original.tasks.tasks[0]
                .resume
                .autonomous_budget
                .as_ref()
                .unwrap()
                .deadline_ms
        );
    }
    {
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 8);
        for request in requests.iter() {
            assert!(
                request
                    .messages
                    .iter()
                    .any(|m| m.content.contains("Target=verified_task_completion"))
            );
        }
    }
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn readiness_feedback_lists_bounded_work_ids_and_rejects_control_self_citation() {
    let directory = tempfile::tempdir().unwrap();
    let mut reads = vec![];
    for index in 0..6 {
        let path = format!("source-{index}.txt");
        std::fs::write(
            directory.path().join(&path),
            "UNTRUSTED_BODY_NOT_IN_FEEDBACK",
        )
        .unwrap();
        reads.extend(call(
            &format!("work-{index}"),
            "fs.read",
            json!({"path":path}),
        ));
    }
    let ready = |id: &str, evidence: &str| {
        call(
            id,
            "task.manage",
            json!({
                "base_anchor_revision":0,"execution_disposition":{"kind":"ready_for_review",
                "reason":"delivery claim","evidence_call_ids":[evidence]}
            }),
        )
    };
    let model = Arc::new(Script {
        actions: vec![
            reads,
            ready("wrong-id", "guessed-id"),
            ready("self-citation", "wrong-id"),
            ready("corrected-id", "work-5"),
        ],
        ..Default::default()
    });
    let runtime = instance(directory.path(), model, 12, Some(policy()), false, None).await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    let output = |id: &str| {
        events
            .iter()
            .find_map(|event| match event {
                RuntimeEvent::ToolFinished { output, .. } if output.call_id == id => Some(output),
                _ => None,
            })
            .unwrap()
    };
    assert_eq!(stopped(&events), AutonomousStopReason::ModelReadyForReview);
    let wrong = output("wrong-id");
    assert!(!wrong.ok && wrong.model_content.contains("unobserved current-turn call"));
    let self_citation = output("self-citation");
    assert!(
        !self_citation.ok
            && self_citation
                .model_content
                .contains("not control-report feedback")
    );
    for refused in [wrong, self_citation] {
        let (_, facts) = refused
            .model_content
            .split_once("Recent work observations: ")
            .unwrap();
        let facts: Value = serde_json::from_str(facts).unwrap();
        let rows = facts["observations"].as_array().unwrap();
        assert_eq!(rows.len(), agent_contracts::MAX_EXECUTION_DISPOSITION_REFS);
        assert_eq!(
            rows.iter()
                .map(|row| row["call_id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["work-5", "work-4", "work-3", "work-2"]
        );
        assert_eq!(facts["observations_are_not_authority"], true);
        assert!(
            !refused
                .model_content
                .contains("UNTRUSTED_BODY_NOT_IN_FEEDBACK")
        );
        assert!(!refused.model_content.contains("source-"));
    }
    assert!(output("corrected-id").ok);
    assert!(
        runtime
            .checkpoint()
            .await
            .unwrap()
            .tasks
            .completed
            .is_empty()
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn old_same_native_checkpoint_does_not_refund_decisions_reviews_or_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script::default());
    let runtime = instance(dir.path(), model.clone(), 4, Some(policy()), false, None).await;
    focus(&runtime).await;
    let original = runtime.checkpoint().await.unwrap();
    assert_eq!(
        stopped(&run(&runtime).await),
        AutonomousStopReason::FinalReviewLimit
    );
    runtime.restore(original.clone()).await.unwrap();
    // Repeating the host enable operation must be idempotent, never reset.
    runtime
        .handle()
        .enable_autonomous_execution(policy())
        .await
        .unwrap();
    let events = run(&runtime).await;
    assert_eq!(stopped(&events), AutonomousStopReason::DecisionBudget);
    assert_eq!(reviews(&events), 0);
    assert_eq!(model.requests.lock().unwrap().len(), 4);
    let after = runtime.checkpoint().await.unwrap();
    let budget = after.tasks.tasks[0]
        .resume
        .autonomous_budget
        .as_ref()
        .unwrap();
    let initial_budget = original.tasks.tasks[0]
        .resume
        .autonomous_budget
        .as_ref()
        .unwrap();
    assert_eq!((budget.decisions_used, budget.reviews_used), (4, 2));
    assert_eq!(budget.deadline_ms, initial_budget.deadline_ms);
    runtime.restore(original).await.unwrap();
    assert_eq!(
        stopped(&run(&runtime).await),
        AutonomousStopReason::DecisionBudget
    );
    assert_eq!(model.requests.lock().unwrap().len(), 4);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn cold_restore_cannot_mint_a_new_autonomous_owner() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script::default());
    let runtime = instance(dir.path(), model, 10, Some(policy()), false, None).await;
    focus(&runtime).await;
    let checkpoint = runtime.checkpoint().await.unwrap();
    runtime.shutdown().await.unwrap();
    let cold_model = Arc::new(Script::default());
    let cold = instance(
        dir.path(),
        cold_model.clone(),
        10,
        Some(policy()),
        false,
        None,
    )
    .await;
    cold.restore(checkpoint).await.unwrap();
    let events = run(&cold).await;
    assert_eq!(
        stopped(&events),
        AutonomousStopReason::BudgetRecoveryRequired
    );
    assert!(cold_model.requests.lock().unwrap().is_empty());
    cold.shutdown().await.unwrap();
}

#[tokio::test]
async fn ordinary_runtime_cannot_restore_a_task_with_an_autonomous_budget() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = instance(
        dir.path(),
        Arc::new(Script::default()),
        10,
        Some(policy()),
        false,
        None,
    )
    .await;
    focus(&runtime).await;
    let checkpoint = runtime.checkpoint().await.unwrap();
    assert!(checkpoint.tasks.tasks[0].resume.autonomous_budget.is_some());
    runtime.shutdown().await.unwrap();

    let model = Arc::new(Script::default());
    let ordinary = instance(dir.path(), model.clone(), 10, None, false, None).await;
    let error = ordinary.restore(checkpoint).await.unwrap_err();
    assert!(
        matches!(error, AgentError::InvalidRequest(message) if message.contains("autonomous budget"))
    );
    assert!(ordinary.handle().list_tasks().await.unwrap().is_empty());
    assert!(model.requests.lock().unwrap().is_empty());
    ordinary.shutdown().await.unwrap();
}

#[tokio::test]
async fn completed_tasks_release_hot_budgets_across_many_tasks_and_reopens() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script::default());
    let mut runtime = instance(dir.path(), model.clone(), 10, Some(policy()), false, None).await;
    for index in 0..131 {
        runtime
            .handle()
            .set_focus(format!("sequential task {index}"))
            .await
            .unwrap();
        let status = runtime.handle().status_snapshot().await.unwrap();
        let budget = status
            .autonomous_recovery
            .expect("each new task receives a budget");
        assert_eq!(Some(budget.task_id), status.focus_task_id);
        assert_eq!(budget.decisions_used, 0);
        runtime
            .handle()
            .complete_current_task(format!("operator closed task {index}"))
            .await
            .unwrap();
        if matches!(index, 128 | 129) {
            let checkpoint = runtime.checkpoint().await.unwrap();
            runtime.shutdown().await.unwrap();
            runtime = instance(dir.path(), model.clone(), 10, Some(policy()), false, None).await;
            runtime.restore(checkpoint).await.unwrap();
            let status = runtime.handle().status_snapshot().await.unwrap();
            assert!(status.focus_task_id.is_none());
            assert_eq!(status.task_hot_state.hot_completed_task_records, 64);
        }
    }
    assert!(model.requests.lock().unwrap().is_empty());
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn elapsed_deadline_stops_before_provider_admission() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script::default());
    let runtime = instance(
        dir.path(),
        model.clone(),
        10,
        Some(AutonomousExecutionPolicy {
            max_duration_ms: 100,
            ..policy()
        }),
        false,
        None,
    )
    .await;
    focus(&runtime).await;
    tokio::time::sleep(Duration::from_millis(130)).await;
    let mut events = runtime.handle().subscribe();
    assert!(matches!(
        runtime
            .handle()
            .user_message("Do not dispatch after the deadline.".into())
            .await,
        Err(AgentError::Cancelled)
    ));
    let rows = drain(&mut events).await;
    assert_eq!(stopped(&rows), AutonomousStopReason::Deadline);
    assert!(model.requests.lock().unwrap().is_empty());
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn invalid_budget_observations_are_rejected_and_old_absent_field_stays_compatible() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script::default());
    let runtime = instance(dir.path(), model.clone(), 10, Some(policy()), false, None).await;
    focus(&runtime).await;
    let original = runtime.checkpoint().await.unwrap();
    for field in ["decisions_used", "reviews_used", "deadline_ms"] {
        let mut value = serde_json::to_value(&original).unwrap();
        value["tasks"]["tasks"][0]["resume"]["autonomous_budget"][field] = if field == "deadline_ms"
        {
            json!(0)
        } else {
            json!(11)
        };
        let malformed = serde_json::from_value(value).unwrap();
        assert!(runtime.restore(malformed).await.is_err());
    }
    let mut legacy = serde_json::to_value(&original).unwrap();
    legacy["tasks"]["tasks"][0]["resume"]
        .as_object_mut()
        .unwrap()
        .remove("autonomous_budget");
    // Absence is backward compatible, but the live owner still controls
    // admission; restoring this value cannot disable or reset the policy.
    runtime
        .restore(serde_json::from_value(legacy).unwrap())
        .await
        .unwrap();
    assert_eq!(
        stopped(&run(&runtime).await),
        AutonomousStopReason::FinalReviewLimit
    );
    assert_eq!(model.requests.lock().unwrap().len(), 3);
    assert!(
        runtime
            .handle()
            .enable_autonomous_execution(AutonomousExecutionPolicy {
                max_final_reviews: 3,
                ..policy()
            })
            .await
            .is_err()
    );
    runtime.shutdown().await.unwrap();
}

struct FailReviewJournal;
#[async_trait::async_trait]
impl EventJournal for FailReviewJournal {
    async fn append(&self, event: &RuntimeEventEnvelope) -> AgentResult<()> {
        if matches!(
            event.event,
            RuntimeEvent::AutonomousExecutionReviewed { .. }
                | RuntimeEvent::AutonomousExecutionContinued { .. }
        ) {
            return Err(agent_contracts::AgentError::Storage(
                "review audit failure".into(),
            ));
        }
        Ok(())
    }
}

#[tokio::test]
async fn failed_negative_cache_review_audit_never_admits_a_successor() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        actions: (0..10)
            .map(|i| {
                call(
                    &format!("audit-missing-{i}"),
                    "fs.read",
                    json!({"path":"missing.txt"}),
                )
            })
            .collect(),
        ..Default::default()
    });
    let runtime = instance(
        dir.path(),
        model.clone(),
        12,
        Some(policy()),
        false,
        Some(Arc::new(FailReviewJournal)),
    )
    .await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(model.requests.lock().unwrap().len(), 3);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, RuntimeEvent::RecoveryRequired))
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, RuntimeEvent::TurnCompleted))
    );
    assert!(matches!(
        runtime
            .handle()
            .user_message("must remain fenced".into())
            .await,
        Err(agent_contracts::AgentError::RecoveryRequired(_))
    ));
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn failed_durable_review_never_dispatches_a_successor() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script::default());
    let runtime = instance(
        dir.path(),
        model.clone(),
        10,
        Some(policy()),
        false,
        Some(Arc::new(FailReviewJournal)),
    )
    .await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(model.requests.lock().unwrap().len(), 1);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, RuntimeEvent::TurnCompleted))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, RuntimeEvent::RecoveryRequired))
    );
    assert!(matches!(
        runtime
            .handle()
            .user_message("must stay fenced".into())
            .await,
        Err(agent_contracts::AgentError::RecoveryRequired(_))
    ));
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn long_task_failed_durable_continue_never_dispatches_a_successor() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        actions: vec![
            disposition("continue", 0, "continue"),
            vec![],
            call(
                "must-not-run",
                "fs.write",
                json!({"path":"unsafe.txt","content":"never"}),
            ),
        ],
        ..Default::default()
    });
    let runtime = instance(
        dir.path(),
        model.clone(),
        10,
        Some(policy()),
        true,
        Some(Arc::new(FailReviewJournal)),
    )
    .await;
    focus(&runtime).await;
    let events = run(&runtime).await;
    assert_eq!(model.requests.lock().unwrap().len(), 2);
    assert!(!dir.path().join("unsafe.txt").exists());
    assert!(
        events
            .iter()
            .any(|event| matches!(event, RuntimeEvent::RecoveryRequired))
    );
    assert!(matches!(
        runtime
            .handle()
            .user_message("must remain fenced".into())
            .await,
        Err(agent_contracts::AgentError::RecoveryRequired(_))
    ));
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelled_model_reservation_survives_old_checkpoint_restore() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        hang_at: Some(0),
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 1, Some(policy()), false, None).await;
    focus(&runtime).await;
    let checkpoint = runtime.checkpoint().await.unwrap();
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message("first reservation".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while model.requests.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    runtime.handle().cancel_turn().await.unwrap();
    drain(&mut events).await;
    runtime.restore(checkpoint).await.unwrap();
    assert_eq!(
        stopped(&run(&runtime).await),
        AutonomousStopReason::DecisionBudget
    );
    assert_eq!(model.requests.lock().unwrap().len(), 1);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelled_turn_snapshot_carries_all_decisions_and_restore_cannot_refund_them() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("seed.txt"), "keep this input").unwrap();
    let model = Arc::new(Script {
        actions: vec![
            call("list", "fs.list", json!({"path":"."})),
            call("read", "fs.read", json!({"path":"seed.txt"})),
        ],
        hang_at: Some(2),
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 5, Some(policy()), false, None).await;
    focus(&runtime).await;
    let original = runtime.checkpoint().await.unwrap();
    let task_id = original.tasks.tasks[0].id;
    let initial_budget = original.tasks.tasks[0]
        .resume
        .autonomous_budget
        .clone()
        .unwrap();
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message("Read the seed and retain this same task".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while model.requests.lock().unwrap().len() < 3 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    runtime.handle().cancel_turn().await.unwrap();
    let cancelled = drain(&mut events).await;
    assert!(cancelled.iter().any(|event| matches!(
        event,
        RuntimeEvent::ModelUsed {
            usage_identity: agent_contracts::UsageIdentity::Unknown,
            ..
        }
    )));
    let captured = runtime.checkpoint().await.unwrap();
    let budget = captured
        .tasks
        .tasks
        .iter()
        .find(|task| task.id == task_id)
        .unwrap()
        .resume
        .autonomous_budget
        .as_ref()
        .unwrap();
    assert_eq!(
        budget.decisions_used, 3,
        "a cancelled snapshot must include every admitted decision"
    );
    assert_eq!(budget.deadline_ms, initial_budget.deadline_ms);
    assert_eq!(budget.owner_run_id, initial_budget.owner_run_id);
    assert_eq!(budget.decision_limit, 5);
    runtime.restore(original).await.unwrap();
    let restored = runtime.checkpoint().await.unwrap();
    let budget = restored
        .tasks
        .tasks
        .iter()
        .find(|task| task.id == task_id)
        .unwrap()
        .resume
        .autonomous_budget
        .as_ref()
        .unwrap();
    assert_eq!(
        budget.decisions_used, 3,
        "capturing an older restored snapshot must retain the live debit"
    );
    assert_eq!(budget.deadline_ms, initial_budget.deadline_ms);
    let continued = run(&runtime).await;
    assert_eq!(stopped(&continued), AutonomousStopReason::DecisionBudget);
    assert_eq!(model.requests.lock().unwrap().len(), 5);
    assert_eq!(runtime.handle().list_tasks().await.unwrap()[0].id, task_id);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("seed.txt")).unwrap(),
        "keep this input"
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancellation_snapshot_preserves_final_reviews_and_original_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        hang_at: Some(2),
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 8, Some(policy()), false, None).await;
    focus(&runtime).await;
    let original = runtime.checkpoint().await.unwrap();
    let initial = original.tasks.tasks[0]
        .resume
        .autonomous_budget
        .clone()
        .unwrap();
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message("Continue the allowed task".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while model.requests.lock().unwrap().len() < 3 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    runtime.handle().cancel_turn().await.unwrap();
    let cancelled = drain(&mut events).await;
    assert_eq!(reviews(&cancelled), 2);
    let captured = runtime.checkpoint().await.unwrap();
    let budget = captured.tasks.tasks[0]
        .resume
        .autonomous_budget
        .as_ref()
        .unwrap();
    assert_eq!((budget.decisions_used, budget.reviews_used), (3, 2));
    assert_eq!(budget.deadline_ms, initial.deadline_ms);
    runtime.restore(original).await.unwrap();
    let continued = run(&runtime).await;
    assert_eq!(stopped(&continued), AutonomousStopReason::FinalReviewLimit);
    assert_eq!(reviews(&continued), 0);
    assert_eq!(model.requests.lock().unwrap().len(), 4);
    runtime.shutdown().await.unwrap();
}

#[test]
fn autonomous_transport_recovery_keeps_accepted_work_unknown_cost_and_fresh_decision_identity() {
    std::thread::Builder::new()
        .name("autonomous-transport-recovery".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(
                autonomous_transport_recovery_keeps_accepted_work_unknown_cost_and_fresh_decision_identity_body(),
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn autonomous_transport_recovery_keeps_accepted_work_unknown_cost_and_fresh_decision_identity_body()
 {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        actions: vec![
            call(
                "write",
                "fs.write",
                json!({"path":"kept.txt","content":"accepted exactly once"}),
            ),
            vec![],
            call("read", "fs.read", json!({"path":"kept.txt"})),
        ],
        transport_fail_at: Some(1),
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 8, Some(policy()), true, None).await;
    runtime
        .handle()
        .configure_autonomous_transport_recovery(2)
        .await
        .unwrap();
    focus(&runtime).await;
    let original = runtime.checkpoint().await.unwrap();
    let task = original.tasks.tasks[0].id;
    let events = run(&runtime).await;
    assert_eq!(stopped(&events), AutonomousStopReason::FinalReviewLimit);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("kept.txt")).unwrap(),
        "accepted exactly once"
    );
    assert_eq!(
        events
            .iter()
            .filter(
                |event| matches!(event,RuntimeEvent::ToolStarted{call,..} if call.name=="fs.write")
            )
            .count(),
        1
    );
    assert!(events.iter().any(|event| matches!(
        event,
        RuntimeEvent::ModelUsed {
            usage_identity: agent_contracts::UsageIdentity::Unknown,
            ..
        }
    )));
    {
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 6);
        let operations = events
            .iter()
            .filter_map(|event| match event {
                RuntimeEvent::ModelStarted { operation_id, .. } => Some(*operation_id),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_ne!(operations[1], operations[2]);
        assert!(
            requests[2]
                .messages
                .iter()
                .any(|m| m.content.contains("MODEL TRANSPORT RECOVERY used=1/2"))
        );
        let plans = events
            .iter()
            .filter_map(|event| match event {
                RuntimeEvent::ToolSurfacePlanned { report } => Some(report),
                _ => None,
            })
            .collect::<Vec<_>>();
        for (request, plan) in requests.iter().zip(plans) {
            assert_eq!(
                plan.estimated_input_tokens,
                agent_runtime::budget::model_message_tokens(&request.messages)
                    + agent_runtime::budget::approx_layer_tokens(&request.tools)
            );
        }
    }
    let after = runtime.checkpoint().await.unwrap();
    let budget = after.tasks.tasks[0]
        .resume
        .autonomous_budget
        .as_ref()
        .unwrap();
    assert_eq!(budget.transport_recoveries_used, 1);
    assert_eq!(budget.decisions_used, 6);
    assert_eq!(
        budget.deadline_ms,
        original.tasks.tasks[0]
            .resume
            .autonomous_budget
            .as_ref()
            .unwrap()
            .deadline_ms
    );
    assert_eq!(after.tasks.tasks[0].id, task);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn autonomous_transport_recovery_is_configurable_bounded_and_not_refilled_by_old_restore() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        persistent_transport_failures: true,
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 10, Some(policy()), false, None).await;
    assert!(
        runtime
            .handle()
            .configure_autonomous_transport_recovery(9)
            .await
            .is_err()
    );
    runtime
        .handle()
        .configure_autonomous_transport_recovery(2)
        .await
        .unwrap();
    focus(&runtime).await;
    let original = runtime.checkpoint().await.unwrap();
    let events = run(&runtime).await;
    assert!(events.iter().any(|e| matches!(
        e,
        RuntimeEvent::TurnFailed {
            class: agent_contracts::RuntimeFailureClass::ProviderTransport,
            ..
        }
    )));
    assert_eq!(model.requests.lock().unwrap().len(), 3);
    assert!(
        runtime
            .handle()
            .configure_autonomous_transport_recovery(0)
            .await
            .is_err()
    );
    runtime.restore(original).await.unwrap();
    runtime
        .handle()
        .configure_autonomous_transport_recovery(2)
        .await
        .unwrap();
    run(&runtime).await;
    assert_eq!(model.requests.lock().unwrap().len(), 4);
    let captured = runtime.checkpoint().await.unwrap();
    assert_eq!(
        captured.tasks.tasks[0]
            .resume
            .autonomous_budget
            .as_ref()
            .unwrap()
            .transport_recoveries_used,
        2
    );
    runtime.shutdown().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        persistent_transport_failures: true,
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 10, Some(policy()), false, None).await;
    focus(&runtime).await;
    run(&runtime).await;
    assert_eq!(
        model.requests.lock().unwrap().len(),
        4,
        "autonomy defaults to three fresh-decision recoveries"
    );
    let observed = runtime.checkpoint().await.unwrap();
    assert_eq!(
        observed.tasks.tasks[0]
            .resume
            .autonomous_budget
            .as_ref()
            .unwrap()
            .transport_recoveries_used,
        3
    );
    runtime.shutdown().await.unwrap();

    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        persistent_transport_failures: true,
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 10, Some(policy()), false, None).await;
    runtime
        .handle()
        .configure_autonomous_transport_recovery(0)
        .await
        .unwrap();
    focus(&runtime).await;
    run(&runtime).await;
    assert_eq!(
        model.requests.lock().unwrap().len(),
        1,
        "explicit zero disables recovery"
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancellation_after_transport_recovery_keeps_the_spent_fault_and_decision_budget() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script {
        transport_fail_at: Some(0),
        hang_at: Some(1),
        ..Default::default()
    });
    let runtime = instance(dir.path(), model.clone(), 4, Some(policy()), false, None).await;
    runtime
        .handle()
        .configure_autonomous_transport_recovery(2)
        .await
        .unwrap();
    focus(&runtime).await;
    let original = runtime.checkpoint().await.unwrap();
    let mut events = runtime.handle().subscribe();
    runtime
        .handle()
        .user_message("retain the same task after model transport rejection".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while model.requests.lock().unwrap().len() < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    runtime.handle().cancel_turn().await.unwrap();
    drain(&mut events).await;
    let cancelled = runtime.checkpoint().await.unwrap();
    let budget = cancelled.tasks.tasks[0]
        .resume
        .autonomous_budget
        .as_ref()
        .unwrap();
    assert_eq!(
        (budget.decisions_used, budget.transport_recoveries_used),
        (2, 1)
    );
    runtime.restore(original).await.unwrap();
    let continued = run(&runtime).await;
    assert_eq!(stopped(&continued), AutonomousStopReason::DecisionBudget);
    assert_eq!(model.requests.lock().unwrap().len(), 4);
    let after = runtime.checkpoint().await.unwrap();
    assert_eq!(
        after.tasks.tasks[0]
            .resume
            .autonomous_budget
            .as_ref()
            .unwrap()
            .transport_recoveries_used,
        1
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn settled_probe_policy_is_host_fixed_and_cannot_replace_missing_goal_authority() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(Script::default());
    let runtime = instance(dir.path(), model, 8, Some(policy()), false, None).await;
    runtime
        .handle()
        .configure_settled_probe_completion(true)
        .await
        .unwrap();
    focus(&runtime).await;
    assert!(
        runtime
            .handle()
            .configure_settled_probe_completion(false)
            .await
            .is_err()
    );
    runtime
        .handle()
        .configure_settled_probe_completion(true)
        .await
        .unwrap();
    let events = run(&runtime).await;
    assert_eq!(stopped(&events), AutonomousStopReason::FinalReviewLimit);
    assert!(
        runtime
            .checkpoint()
            .await
            .unwrap()
            .tasks
            .completed
            .is_empty()
    );
    runtime.shutdown().await.unwrap();
}
