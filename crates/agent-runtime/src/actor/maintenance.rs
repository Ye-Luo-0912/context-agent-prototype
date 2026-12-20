//! Context maintenance continuations on the actor's existing operation lane.

use super::*;
use futures_util::FutureExt;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};

const MAINTENANCE_CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

/// Cleanup is a confirmation barrier: panic or timeout cannot acknowledge
/// rollback or cancellation, even when the original work already stopped.
async fn bounded_context_rollback<T>(
    phase: &'static str,
    work: impl std::future::Future<Output = AgentResult<T>>,
) -> AgentResult<T> {
    match tokio::time::timeout(
        MAINTENANCE_CLEANUP_TIMEOUT,
        AssertUnwindSafe(work).catch_unwind(),
    )
    .await
    {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err(AgentError::RecoveryRequired(format!(
            "{phase} panicked; rollback was not confirmed"
        ))),
        Err(_) => Err(AgentError::RecoveryRequired(format!(
            "{phase} exceeded cleanup deadline; rollback was not confirmed"
        ))),
    }
}

pub(super) enum TurnStartReply {
    Message(Reply<AgentResult<()>>),
    Continue(
        Reply<AgentResult<crate::work::ContinueOutcome>>,
        TaskId,
        TurnId,
    ),
    /// F5: an in-task steering correction that started its own turn. The
    /// receipt is settled after the same commit barrier every other turn-start
    /// reply waits for, so "applied" never precedes the durable transition.
    Steer(
        Reply<AgentResult<crate::work::SteeringOutcome>>,
        crate::work::SteeringOutcome,
    ),
    Work(
        Reply<AgentResult<crate::work::WorkSubmission>>,
        crate::work::WorkSubmission,
        crate::work::WorkSubmissionRecord,
    ),
}

pub(super) struct PendingTurnStart {
    pub(super) durable_edit: bool,
    pub(super) continuation: bool,
    pub(super) directive: Option<crate::TaskDirective>,
    /// The existing current source additionally rendered before a new
    /// control-only dialogue. It is not copied into persistent prior history.
    pub(super) retained_current: Option<crate::TaskDirective>,
    pub(super) directive_history: crate::TaskDirectiveHistory,
    pub(super) resolved_prior:
        Arc<std::sync::Mutex<Option<Vec<agent_contracts::UserDirectiveView>>>>,
    pub(super) reply: Option<TurnStartReply>,
}

pub(super) struct PendingDirectiveAdmission {
    reply: Option<TurnStartReply>,
}

pub(super) enum MaintenanceContinuation {
    UserInput(Box<PendingTurnStart>),
    BeforeModel,
    AfterTool {
        content: String,
    },
    AfterModel {
        evidence: Option<AssistantArtifactEvidence>,
    },
}

impl MaintenanceContinuation {
    fn trigger(&self) -> ContextMaintenanceTrigger {
        match self {
            Self::UserInput(_) => ContextMaintenanceTrigger::UserInput,
            Self::BeforeModel => ContextMaintenanceTrigger::BeforeModel,
            Self::AfterTool { .. } => ContextMaintenanceTrigger::AfterTool,
            Self::AfterModel { .. } => ContextMaintenanceTrigger::AfterModel,
        }
    }

    fn commit_phase(&self) -> Option<TurnCommitPhase> {
        match self {
            Self::AfterTool { .. } => Some(TurnCommitPhase::AfterToolMaintain),
            Self::AfterModel { .. } => Some(TurnCommitPhase::AfterModelMaintain),
            _ => None,
        }
    }
}

pub(super) struct PendingMaintenance {
    operation_id: OperationId,
    panic_usage_unknown: Arc<AtomicBool>,
    engine_work_started: Arc<AtomicBool>,
    continuation: MaintenanceContinuation,
    task: JoinHandle<()>,
    rollback_basis: Option<Arc<tokio::sync::Mutex<Option<serde_json::Value>>>>,
    ingested_through: Option<usize>,
    pressure_gc: Option<Arc<tokio::sync::Mutex<Option<agent_contracts::ContextGcReport>>>>,
}

/// EXEC-1: the round tail parked while a spawned materialization runs. The
/// plan carries exactly the prepared locals the tail consumes; the join
/// handle lets cancellation prove the engine future stopped before any new
/// state is admitted.
pub(super) struct PendingMaterialization {
    pub(super) plan: super::model::ModelRoundPlan,
    pub(super) foreground_budget: usize,
    task: JoinHandle<()>,
}

/// EXEC-1: bounded wait for an aborted materialization future. The engine's
/// `materialize` is a non-consuming preview — an aborted future releases the
/// gate/state locks and commits no consumption, so joining is all the
/// rollback there is; the timeout is the trustworthy-cancellation boundary.
const MATERIALIZATION_CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
/// Local, non-consuming Context preview; independent of provider generation
/// or compaction deadlines. Failure keeps the existing preparation fence.
const MATERIALIZATION_TIMEOUT: Duration = Duration::from_secs(30);

impl RuntimeActor {
    pub(super) fn preparing_user_input(&self) -> bool {
        self.state.maintenance.as_ref().is_some_and(|pending| {
            matches!(pending.continuation, MaintenanceContinuation::UserInput(_))
        }) || self.state.pending_directive_admission.is_some()
            || self.state.gc_work.as_ref().is_some_and(|pending| {
                matches!(
                    pending.continuation,
                    GcContinuation::DirectiveAdmission { .. }
                )
            })
    }

    pub(super) fn set_turn_start_reply(&mut self, reply: TurnStartReply) {
        let Some(PendingMaintenance {
            continuation: MaintenanceContinuation::UserInput(start),
            ..
        }) = self.state.maintenance.as_mut()
        else {
            unreachable!("a newly prepared turn has a UserInput continuation");
        };
        start.reply = Some(reply);
    }

    fn reply_to_turn_start(&mut self, reply: Option<TurnStartReply>, result: AgentResult<()>) {
        match reply {
            Some(TurnStartReply::Message(reply)) => {
                let _ = reply.send(result);
            }
            Some(TurnStartReply::Continue(reply, task_id, turn_id)) => {
                let _ = reply.send(
                    result.map(|()| crate::work::ContinueOutcome::Continued { task_id, turn_id }),
                );
            }
            Some(TurnStartReply::Steer(reply, outcome)) => {
                let _ = reply.send(result.map(|()| outcome));
            }
            Some(TurnStartReply::Work(reply, submission, record)) => {
                if result.is_ok() {
                    self.state.work_submissions.push_back(record);
                    while self.state.work_submissions.len()
                        > crate::work::MAX_PENDING_WORK_SUBMISSIONS
                    {
                        self.state.work_submissions.pop_front();
                    }
                }
                let _ = reply.send(result.map(|()| submission));
            }
            None => {}
        }
    }

    pub(super) fn spawn_maintenance(
        &mut self,
        continuation: MaintenanceContinuation,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        let pressure_policy = self.services.context_pressure_policy();
        let deadline = self.active_execution_deadline();
        let turn = self
            .state
            .turn
            .as_mut()
            .expect("maintenance belongs to a turn");
        debug_assert!(turn.op.is_none() && self.state.maintenance.is_none());
        let turn_id = turn.turn_id;
        let operation_id = OperationId::new();
        let generation = self.state.generation;
        let run_id = self.core.run_id();
        let task_id = self.state.task_id;
        let scope_id = self.state.scope_id;
        let cancel = CancellationToken::new();
        turn.op = Some(InFlightOp {
            operation_id,
            turn_id,
            generation,
            kind: OpKind::Maintenance,
            scope_id: None,
            tool_identity: None,
            cancel: cancel.clone(),
            abort: None,
        });
        let context = self.services.context_engine();
        let trigger = continuation.trigger();
        let pressure_policy = pressure_policy.filter(|policy| {
            matches!(continuation, MaintenanceContinuation::BeforeModel)
                && turn.pressure_gc_passes < policy.max_passes_per_turn
                && turn.model_round.saturating_sub(turn.last_pressure_gc_round)
                    >= policy.min_model_round_interval
        });
        let pressure_gc = pressure_policy.map(|_| Arc::new(tokio::sync::Mutex::new(None)));
        let task_pressure_gc = pressure_gc.clone();
        let (settled_observations, ingested_through) =
            if matches!(continuation, MaintenanceContinuation::BeforeModel) {
                let pending = turn
                    .turn_frame
                    .steps
                    .iter()
                    .skip(turn.context_ingested_steps)
                    .filter_map(|step| match step {
                        TurnFrameStep::ToolResult {
                            output,
                            scope_id,
                            disposition: ToolResultDisposition::PersistObservation,
                            facts,
                        } => Some(ContextIngress::ToolObservation {
                            output: output.clone(),
                            scope_id: *scope_id,
                            facts: facts.clone(),
                        }),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                let end = (!pending.is_empty()).then_some(turn.turn_frame.steps.len());
                (pending, end)
            } else {
                (Vec::new(), None)
            };
        let rollback_basis = (matches!(continuation, MaintenanceContinuation::BeforeModel)
            || matches!(&continuation, MaintenanceContinuation::UserInput(start) if !start.continuation)
            || ingested_through.is_some()
            || pressure_policy.is_some())
        .then(|| Arc::new(tokio::sync::Mutex::new(None)));
        let task_basis = rollback_basis.clone();
        // Episode compaction can await inside ingest, before maintain is
        // reached. Keep both calls under the same abort/join and rollback
        // boundary. A continuation has no new input transaction to ingest.
        let ingress = match &continuation {
            MaintenanceContinuation::UserInput(start) if !start.continuation => {
                Some(ContextIngress::UserMessage {
                    content: turn.turn_frame.user_message.clone(),
                })
            }
            _ => None,
        };
        let op_tx = op_tx.clone();
        let task_services = self.services.clone();
        let prior_sources = match &continuation {
            MaintenanceContinuation::UserInput(start) => Some((
                start.directive_history.clone(),
                start.resolved_prior.clone(),
                self.state.task_id.expect("user input task"),
                start.retained_current.clone(),
            )),
            _ => None,
        };
        let panic_usage_unknown = Arc::new(AtomicBool::new(false));
        let task_panic_usage_unknown = panic_usage_unknown.clone();
        let engine_work_started = Arc::new(AtomicBool::new(false));
        let task_engine_work_started = engine_work_started.clone();
        // Receipt reuse can reach this from a settled tool batch. Move the
        // maintenance future onto the heap before passing it through spawn.
        let task = tokio::spawn(Box::pin(async move {
            let caught = AssertUnwindSafe(async {
                task_services.validate_task_workspace()?;
                if let Some((history, slot, task_id, retained_current)) = prior_sources {
                    let mut resolved = history
                        .resolve(task_id, task_services.artifact_workspace())
                        .await?;
                    if let Some(current) = retained_current {
                        // Availability and digest validation still apply when
                        // an older checkpoint's current source is itself only
                        // a control utterance. A preview is not an artifact.
                        let content = current
                            .resolve(task_id, task_services.artifact_workspace())
                            .await?;
                        if !crate::directive_history::continuation_only(&current) {
                            resolved.push(agent_contracts::UserDirectiveView {
                                input_id: current.input.input_id.expect("validated current source"),
                                content,
                            });
                        }
                    }
                    *slot.lock().expect("prepared directives poisoned") = Some(resolved);
                }
                if let Some(basis) = task_basis.as_ref() {
                    *basis.lock().await = Some(context.checkpoint().await?);
                }
                task_engine_work_started.store(true, Ordering::SeqCst);
                if let Some(ingress) = ingress {
                    context.ingest(ingress).await?;
                }
                for observation in settled_observations {
                    context.ingest(observation).await?;
                }
                let mut report = context.maintain(trigger).await?;
                if let Some(policy) = pressure_policy
                    && (report.diagnostics.resident_items > policy.resident_item_limit
                        || report.diagnostics.resident_bytes as u64 > policy.resident_byte_limit
                        || report.diagnostics.pending_items > 0)
                {
                    let gc = context.gc().await?;
                    report.diagnostics = gc.diagnostics.clone();
                    *task_pressure_gc
                        .as_ref()
                        .expect("pressure candidate owns report slot")
                        .lock()
                        .await = Some(gc);
                }
                Ok(report)
            })
            .catch_unwind();
            let caught = tokio::select! {
                biased;
                _ = autonomy::wait_execution_deadline(deadline) => {
                    if task_engine_work_started.load(Ordering::SeqCst) {
                        task_panic_usage_unknown.store(true, Ordering::SeqCst);
                    }
                    return;
                }
                outcome = caught => outcome,
            };
            let mut report = match caught {
                Ok(report) => report,
                Err(_) => {
                    // Ingest/maintain/GC may have called a compactor. A panic
                    // lost its report, so rollback cannot manufacture zero cost.
                    task_panic_usage_unknown.store(
                        task_engine_work_started.load(Ordering::SeqCst),
                        Ordering::SeqCst,
                    );
                    Err(AgentError::Internal("context maintenance panicked".into()))
                }
            };
            if report.is_err()
                && let Some(basis) = task_basis.as_ref()
            {
                let checkpoint = { basis.lock().await.clone() };
                if let Some(checkpoint) = checkpoint {
                    // Keep the basis until rollback settles: cancellation can
                    // interrupt this restore and must still have the full basis.
                    match bounded_context_rollback(
                        "context maintenance rollback",
                        context.restore(checkpoint),
                    )
                    .await
                    {
                        Ok(()) => {
                            basis.lock().await.take();
                        }
                        Err(error) => {
                            report = Err(AgentError::RecoveryRequired(format!(
                                "context maintenance rollback was not confirmed: {error}"
                            )));
                        }
                    }
                }
            }
            // A full completion channel cannot hold cancellation cleanup:
            // once the engine future ended, cancellation may drop this send.
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {}
                _ = op_tx.send(OperationCompletion {
                    operation: OperationResult {
                        run_id, turn_id, task_id, scope_id, operation_id, generation,
                        outcome: OperationOutcome::Completed,
                    },
                    kind: OpKind::Maintenance,
                    model_role: None,
                    malformed_model_tool_call: false,
                    effect: None, lease: None, effect_id: None, argument_digest: None,
                    attribution: None, verification_call: None, tool_identity: None,
                    value_completion_pending: false, recovery_required: None,
                    directive: None, disposition: ToolResultDisposition::PersistObservation,
                    context_ack: None, maintenance: Some(report),
                    materialization: None, gc: None, task_note_write: None,
                }) => {}
            }
        }));
        turn.op.as_mut().unwrap().abort = Some(task.abort_handle());
        self.state.maintenance = Some(PendingMaintenance {
            operation_id,
            panic_usage_unknown,
            engine_work_started,
            continuation,
            task,
            rollback_basis,
            ingested_through,
            pressure_gc,
        });
    }

    /// EXEC-1: run the round's context materialization as a spawned
    /// operation so the actor loop keeps receiving commands while the
    /// engine waits on its storage. Completion resumes the parked tail via
    /// `on_operation_completed`; cancellation aborts the future (the
    /// documented safe failure for a non-consuming preview) and joins it
    /// through `cancel_pending_materialization`.
    pub(super) fn spawn_materialization(
        &mut self,
        query: ContextQuery,
        plan: super::model::ModelRoundPlan,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        let turn = self
            .state
            .turn
            .as_mut()
            .expect("materialization belongs to a turn");
        debug_assert!(turn.op.is_none() && self.state.materialization.is_none());
        let turn_id = turn.turn_id;
        let operation_id = OperationId::new();
        let generation = self.state.generation;
        let run_id = self.core.run_id();
        let task_id = self.state.task_id;
        let scope_id = self.state.scope_id;
        let cancel = CancellationToken::new();
        turn.op = Some(InFlightOp {
            operation_id,
            turn_id,
            generation,
            kind: OpKind::Materialize,
            scope_id: None,
            tool_identity: None,
            cancel: cancel.clone(),
            abort: None,
        });
        let context = self.services.context_engine();
        let foreground_budget = query.foreground_budget_tokens();
        let op_tx = op_tx.clone();
        let task = tokio::spawn(async move {
            let result = match tokio::time::timeout(
                MATERIALIZATION_TIMEOUT,
                AssertUnwindSafe(context.materialize(query)).catch_unwind(),
            )
            .await
            {
                Ok(Ok(result)) => result,
                Ok(Err(_)) => Err(AgentError::Internal(
                    "context materialization panicked".into(),
                )),
                Err(_) => Err(AgentError::Internal(
                    "context materialization exceeded its 30s preparation deadline".into(),
                )),
            };
            // A full completion channel cannot hold cancellation cleanup:
            // once the engine future ended, cancellation may drop this send.
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {}
                _ = op_tx.send(OperationCompletion {
                    operation: OperationResult {
                        run_id, turn_id, task_id, scope_id, operation_id, generation,
                        outcome: OperationOutcome::Completed,
                    },
                    kind: OpKind::Materialize,
                    model_role: None,
                    malformed_model_tool_call: false,
                    effect: None, lease: None, effect_id: None, argument_digest: None,
                    attribution: None, verification_call: None, tool_identity: None,
                    value_completion_pending: false, recovery_required: None,
                    directive: None, disposition: ToolResultDisposition::PersistObservation,
                    context_ack: None, maintenance: None,
                    materialization: Some(result), gc: None, task_note_write: None,
                }) => {}
            }
        });
        turn.op.as_mut().unwrap().abort = Some(task.abort_handle());
        self.state.materialization = Some(PendingMaterialization {
            plan,
            foreground_budget,
            task,
        });
    }

    /// EXEC-1: cancellation boundary for a parked materialization. The
    /// caller has already cancelled/aborted the operation; joining proves
    /// the engine future actually stopped. An unconfirmed join cannot claim
    /// a trustworthy cancellation, so it fences like an interrupted commit.
    pub(super) async fn cancel_pending_materialization(&mut self) -> AgentResult<()> {
        let Some(pending) = self.state.materialization.take() else {
            return Ok(());
        };
        let PendingMaterialization { mut task, .. } = pending;
        let stopped = match tokio::time::timeout(MATERIALIZATION_CLEANUP_TIMEOUT, &mut task).await {
            Ok(Ok(())) => true,
            Ok(Err(error)) => error.is_cancelled(),
            Err(_) => false,
        };
        if !stopped {
            let reason = "materialization cleanup was not confirmed".to_string();
            self.state.recovery_required = true;
            self.state.turn = None;
            let audit = self
                .core
                .emit_events_durable(vec![
                    RuntimeEvent::TurnCommitFailed {
                        phase: "materialize_cancel_cleanup".into(),
                        message: reason.clone(),
                    },
                    RuntimeEvent::RecoveryRequired,
                ])
                .await;
            return Err(AgentError::RecoveryRequired(match audit {
                Ok(()) => reason,
                Err(error) => format!("{reason}; recovery audit barrier failed: {error}"),
            }));
        }
        // Nothing to roll back: the preview never returned, so no
        // consumption was committed and no cost was incurred.
        Ok(())
    }

    pub(super) async fn continue_after_maintenance(
        &mut self,
        report: AgentResult<ContextMaintenanceReport>,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        let pending = self
            .state
            .maintenance
            .take()
            .expect("current maintenance has a continuation");
        // The completion is sent only after the engine future returned.
        let report = if pending.panic_usage_unknown.load(Ordering::SeqCst)
            && !self.usage_already_accounted(pending.operation_id)
        {
            match self
                .record_model_usage(
                    pending.operation_id,
                    agent_contracts::ModelCallRole::Maintenance,
                    &agent_contracts::ModelUsage::default(),
                    false,
                )
                .await
            {
                Ok(()) => report,
                Err(error) => Err(AgentError::RecoveryRequired(format!(
                    "maintenance usage audit failed: {error}"
                ))),
            }
        } else {
            report
        };
        let ingested_through = pending.ingested_through;
        if report.is_ok()
            && let Some(slot) = pending.pressure_gc.as_ref()
            && let Some(gc) = slot.lock().await.take()
        {
            if let Some(turn) = self.state.turn.as_mut() {
                turn.pressure_gc_passes += 1;
                turn.last_pressure_gc_round = turn.model_round;
            }
            if let Err(error) = self
                .core
                .emit_event(RuntimeEvent::ContextGc { report: gc })
                .await
            {
                self.fail_round_preparation("pressure_gc_audit", error)
                    .await;
                return;
            }
        }
        match pending.continuation {
            MaintenanceContinuation::BeforeModel => {
                if report.is_ok()
                    && let Some(end) = ingested_through
                    && let Some(turn) = self.state.turn.as_mut()
                {
                    turn.context_ingested_steps = end;
                }
                self.continue_model_operation_after_maintenance(op_tx, report)
                    .await;
            }
            MaintenanceContinuation::UserInput(start) => {
                self.finish_turn_start(*start, report, op_tx).await;
            }
            MaintenanceContinuation::AfterTool { content } => {
                let report = match report {
                    Ok(report) => report,
                    Err(error) => {
                        return self
                            .commit_failed(TurnCommitPhase::AfterToolMaintain, error)
                            .await;
                    }
                };
                if let Err(error) = self
                    .emit_context_maintained(ContextMaintenanceTrigger::AfterTool, report)
                    .await
                {
                    return self
                        .commit_failed(TurnCommitPhase::AfterToolMaintainedEvent, error)
                        .await;
                }
                self.finalize_assistant_message(content, op_tx).await;
            }
            MaintenanceContinuation::AfterModel { evidence } => {
                let report = match report {
                    Ok(report) => report,
                    Err(error) => {
                        return self
                            .commit_failed(TurnCommitPhase::AfterModelMaintain, error)
                            .await;
                    }
                };
                if let Err(error) = self
                    .emit_context_maintained(ContextMaintenanceTrigger::AfterModel, report)
                    .await
                {
                    return self
                        .commit_failed(TurnCommitPhase::AfterModelMaintainedEvent, error)
                        .await;
                }
                // EXEC-7: finalize parks on the turn-final GC; the queued
                // input drains at the real end of the commit tail
                // (`finish_turn_final_gc`).
                self.finalize_after_model(evidence).await;
            }
        }
    }

    async fn finish_turn_start(
        &mut self,
        start: PendingTurnStart,
        report: AgentResult<ContextMaintenanceReport>,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        let PendingTurnStart {
            durable_edit,
            continuation,
            directive,
            retained_current: _,
            directive_history,
            resolved_prior,
            reply,
        } = start;
        let targeted = self
            .state
            .turn
            .as_ref()
            .and_then(|turn| turn.applied_input.as_ref())
            .and_then(|input| self.steering_sequence(input.input_id))
            .is_some();
        let result = async {
            let report = report.map_err(|error| self.context_transition_failed(error))?;
            let turn = self.state.turn.as_ref().expect("current turn start");
            let applied = turn.applied_input.clone().expect("prepared input");
            let content = turn.turn_frame.user_message.clone();
            if !continuation
                && !targeted
                && let Err(error) = self.emit_user_input(applied).await
            {
                return Err(self.audit_gap_after_commit(error).await);
            }
            if let Err(error) = self
                .emit_context_maintained(ContextMaintenanceTrigger::UserInput, report)
                .await
            {
                return Err(self.audit_gap_after_commit(error).await);
            }
            if let Some(directive) = directive {
                self.state
                    .tasks
                    .apply_user_directive(&content, directive, directive_history);
                let management_revision = self
                    .state
                    .tasks
                    .active()
                    .and_then(|id| self.state.tasks.get(id))
                    .expect("the admitted directive belongs to the active task")
                    .directive_history
                    .management_revision;
                self.observe_user_direction_management_revision(management_revision);
                // Admission advances the directive/verification basis. The
                // prepared turn held the old resume only while rollback was
                // still possible; model/tool work must use the committed one.
                let execution = self
                    .state
                    .task_id
                    .and_then(|id| self.state.tasks.get(id))
                    .expect("the admitted directive belongs to the active task")
                    .resume
                    .clone();
                self.state
                    .turn
                    .as_mut()
                    .expect("current turn start")
                    .execution = execution;
            }
            let input_id = self
                .state
                .turn
                .as_ref()
                .and_then(|t| t.applied_input.as_ref())
                .and_then(|input| input.input_id);
            if let Some(sequence) = self.steering_sequence(input_id) {
                let turn = self.state.turn.as_mut().expect("admitted input");
                let turn_id = turn.turn_id;
                turn.execution.steering_turn = Some(turn_id);
                turn.execution.steering_sequence = Some(sequence);
                if let Some(task) = self
                    .state
                    .tasks
                    .active()
                    .and_then(|id| self.state.tasks.get_mut(id))
                {
                    task.resume.steering_sequence = Some(sequence);
                    task.resume.steering_turn = Some(turn_id);
                }
            }
            if continuation && let Some(task_id) = self.state.task_id {
                let anchor_revision = self
                    .state
                    .tasks
                    .get(task_id)
                    .map(|task| task.anchor.revision)
                    .unwrap_or_default();
                self.core
                    .emit_event(RuntimeEvent::TaskContinuationStarted {
                        task_id,
                        anchor_revision,
                    })
                    .await?;
            }
            self.state
                .turn
                .as_mut()
                .expect("current turn")
                .prior_user_directives = resolved_prior
                .lock()
                .expect("prepared directives poisoned")
                .take()
                .ok_or_else(|| {
                    AgentError::Internal("user directive projection was not resolved".into())
                })?;
            Ok(())
        }
        .await;
        if let Err(error) = &result {
            self.state.turn = None;
            if targeted {
                self.require_effect_recovery(format!(
                    "could not confirm application of a queued input: {error}"
                ))
                .await;
            }
            // Queued input has no waiting caller; its asynchronous failure
            // still needs a visible outcome.
            if reply.is_none() {
                let _ = self
                    .core
                    .emit_event(RuntimeEvent::Error {
                        message: crate::output::bound_error_message(format!(
                            "queued user input failed to start: {error}"
                        )),
                    })
                    .await;
            }
        }
        let succeeded = result.is_ok();
        if succeeded && !continuation && (self.state.durable_turn_admission || durable_edit) {
            if targeted {
                crate::crash::failpoint("steering-before-checkpoint");
            }
            self.accrue_checkpoint_debt(crate::checkpoint::CheckpointDebtReason::DirectiveApplied);
            self.safe_point_resume_commit().await;
            if self.state.gc_work.is_none() && self.state.checkpoint_prepare.is_some() {
                // Keep the reply and model edge on the existing checkpoint
                // relay; slow Context maintenance cannot occupy the command lane.
                self.relay_checkpoint_prepare(GcContinuation::DirectiveAdmission { reply }, op_tx)
                    .await;
                return;
            }
            self.finish_directive_admission(reply, op_tx).await;
        } else {
            if succeeded && let Err(error) = self.settle_applied_steer().await {
                self.require_effect_recovery(error.to_string()).await;
                self.reply_to_turn_start(reply, Err(error));
                return;
            }
            self.reply_to_turn_start(reply, result);
            if succeeded {
                self.advance_turn(op_tx).await;
            }
        }
        self.drain_queued_user_input(op_tx).await;
    }

    async fn finish_directive_admission(
        &mut self,
        reply: Option<TurnStartReply>,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        loop {
            if self.state.gc_work.is_some() {
                self.state.pending_directive_admission = Some(PendingDirectiveAdmission { reply });
                return;
            }
            if self.state.checkpoint_prepare.is_some() {
                self.relay_checkpoint_prepare(GcContinuation::DirectiveAdmission { reply }, op_tx)
                    .await;
                return;
            }
            if let Err(error) = self.await_pending_checkpoint().await {
                self.require_effect_recovery(format!(
                    "accepted directive checkpoint failed: {error}"
                ))
                .await;
                self.reply_to_turn_start(
                    reply,
                    Err(AgentError::RecoveryRequired(error.to_string())),
                );
                self.settle_aborted_turn().await;
                return;
            }
            // An older in-flight artifact cannot retire this directive's
            // newly accrued debt. Recapture after that owner settles.
            if !self
                .state
                .checkpoint_debt
                .contains(&crate::checkpoint::CheckpointDebtReason::DirectiveApplied)
            {
                break;
            }
            if self.state.turn.is_none() {
                self.reply_to_turn_start(reply, Err(AgentError::Cancelled));
                return;
            }
            self.safe_point_resume_commit().await;
            if self.state.gc_work.is_none() && self.state.checkpoint_prepare.is_some() {
                self.relay_checkpoint_prepare(GcContinuation::DirectiveAdmission { reply }, op_tx)
                    .await;
                return;
            }
        }
        if self.input_commit_in_progress()
            && let Err(error) = self.continuation_durability_gate().await
        {
            self.require_effect_recovery(error.to_string()).await;
            self.reply_to_turn_start(reply, Err(error));
            return;
        }
        if let Err(error) = self.settle_applied_steer().await {
            self.require_effect_recovery(error.to_string()).await;
            self.reply_to_turn_start(reply, Err(error));
            return;
        }
        self.reply_to_turn_start(reply, Ok(()));
        if let Some(reason) = self.state.commit_interrupt.take() {
            if let Err(error) = Box::pin(self.cancel_turn(reason, None)).await {
                self.require_effect_recovery(error.to_string()).await;
            }
            self.drain_queued_user_input(op_tx).await;
            return;
        }
        if self.state.turn.is_some() && !self.state.recovery_required {
            self.advance_turn(op_tx).await;
        }
    }

    /// Called after the Core generation fence and abort are installed.
    /// Joining proves the old engine call cannot mutate a restored/new turn.
    /// `attempted_usage_op` names a maintenance operation for which
    /// `emit_cancelled_usage_row` already attempted usage accounting during the
    /// same cancellation so a failing usage journal is not hit twice (which
    /// would turn the cancelled `user_message` reply into `RecoveryRequired`
    /// while the caller still gets fenced by `usage_audit?`).
    pub(super) async fn cancel_pending_maintenance(
        &mut self,
        attempted_usage_op: Option<OperationId>,
    ) -> AgentResult<()> {
        let Some(pending) = self.state.maintenance.take() else {
            return Ok(());
        };
        let PendingMaintenance {
            operation_id,
            panic_usage_unknown,
            engine_work_started,
            continuation,
            mut task,
            rollback_basis,
            ..
        } = pending;
        let stopped = match tokio::time::timeout(MAINTENANCE_CLEANUP_TIMEOUT, &mut task).await {
            Ok(Ok(())) => true,
            Ok(Err(error)) => error.is_cancelled(),
            Err(_) => false,
        };
        let phase = continuation.commit_phase();
        let mut failure = if stopped {
            None
        } else {
            Some("maintenance task cleanup was not confirmed".to_string())
        };
        if (panic_usage_unknown.load(Ordering::SeqCst)
            || engine_work_started.load(Ordering::SeqCst)
            || !stopped)
            && attempted_usage_op != Some(operation_id)
            && !self.usage_already_accounted(operation_id)
            && let Err(error) = self
                .record_model_usage(
                    operation_id,
                    agent_contracts::ModelCallRole::Maintenance,
                    &agent_contracts::ModelUsage::default(),
                    false,
                )
                .await
        {
            failure.get_or_insert_with(|| format!("maintenance usage audit failed: {error}"));
        }
        if stopped
            && let Some(basis) = rollback_basis
            && let Some(checkpoint) = basis.lock().await.take()
        {
            match bounded_context_rollback(
                "incremental context rollback",
                self.services.context_engine().restore(checkpoint),
            )
            .await
            {
                Ok(()) => {}
                Err(error) => failure = Some(error.to_string()),
            }
        }
        if let MaintenanceContinuation::UserInput(start) = continuation {
            let start = *start;
            let reply_error = match &failure {
                Some(reason) => AgentError::RecoveryRequired(reason.clone()),
                None => AgentError::Cancelled,
            };
            self.reply_to_turn_start(start.reply, Err(reply_error));
            if let Some(turn) = self.state.turn.as_mut() {
                // New dialogue never crossed its applied audit boundary.
                if start.directive.is_some() {
                    turn.applied_input = None;
                }
            }
        }
        if phase.is_some() || failure.is_some() {
            // Post-effect maintenance is a mandatory commit step. Its
            // interruption cannot roll back effects or claim TurnCompleted.
            let phase = phase
                .map(TurnCommitPhase::as_str)
                .unwrap_or("maintenance_cancel_cleanup");
            let reason =
                failure.unwrap_or_else(|| format!("turn commit interrupted during {phase}"));
            self.state.recovery_required = true;
            self.state.turn = None;
            let audit = self
                .core
                .emit_events_durable(vec![
                    RuntimeEvent::TurnCommitFailed {
                        phase: phase.into(),
                        message: reason.clone(),
                    },
                    RuntimeEvent::RecoveryRequired,
                ])
                .await;
            return Err(AgentError::RecoveryRequired(match audit {
                Ok(()) => reason,
                Err(error) => format!("{reason}; recovery audit barrier failed: {error}"),
            }));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// EXEC-7 (R2-08): boundary work on the existing operation lane. Full-GC
// passes, the post-completion storage boundary, and checkpoint-trigger
// maintenance run as spawned operations so a slow engine (a gated store in
// tests, a real compactor in production) never occupies the actor's command
// branch. Turn-scoped work cancels like maintenance: aborting the future is
// the engine-documented safe failure (eviction is reversible and the pass
// never committed). Idle boundary work is joined by shutdown; landed
// physical deletes are durable facts and are never claimed back.
// ---------------------------------------------------------------------------

/// The engine result one spawned `OpKind::Gc` operation carries home.
pub(super) enum GcOutcome {
    /// Protection projection committed; post-commit GC still owns its lane.
    ProjectionCommitted,
    /// One full GC pass (turn-final boundary or an explicit collect).
    FullGc(AgentResult<agent_contracts::ContextGcReport>),
    /// The post-completion boundary: the full GC result and the storage
    /// boundary result, reported independently — a failed full pass never
    /// skipped the storage boundary, and neither rolls anything back.
    CompletionBoundary(
        AgentResult<agent_contracts::ContextGcReport>,
        AgentResult<agent_contracts::StorageGcReport>,
    ),
    /// Checkpoint-trigger maintenance ahead of an assembly resume.
    CheckpointMaintain(AgentResult<agent_contracts::ContextMaintenanceReport>),
    /// EXEC-7: a safe-point prepare task settled — the report rides home and
    /// the parked turn-commit tail (carried by the continuation) resumes
    /// after the prepare lands.
    SafepointPrepareSettled(AgentResult<agent_contracts::ContextMaintenanceReport>),
}

/// What to resume when a checkpoint-maintenance operation returns. The
/// assembly itself stays on the actor; only the slow engine call leaves the
/// command branch.
pub(super) enum CheckpointResume {
    /// The terminal commit's freeze half, parked with the whole prepared
    /// transaction. The runtime refuses new mutations while this is parked:
    /// the completion transaction must not apply over a moved task table.
    TerminalFreeze(Box<TerminalFreezePark>),
    /// A read-only capture (`Checkpoint` command): the reply is parked and
    /// answered by the resume, keeping status and other commands live
    /// during the maintenance.
    ReadOnlyCapture {
        reply: crate::actor::Reply<AgentResult<crate::checkpoint::RuntimeCheckpoint>>,
    },
}

/// Everything `commit_task_completion` needs once the terminal freeze's
/// checkpoint maintenance has run. The transaction is prepared but NOT
/// applied: a failure path rolls the context plane back and leaves the
/// TaskManager exactly as it was.
pub(super) struct TerminalFreezePark {
    pub(super) intent: CompletionIntent,
    pub(super) txn: crate::task::TaskTxn,
    pub(super) task_id: TaskId,
    pub(super) anchor_revision: u64,
    pub(super) event_summary: String,
    pub(super) prepared: crate::services::PreparedTaskCompletion,
    pub(super) next_focus_revision: u64,
    /// EXEC-8: the record's bounded evidence facts for the durable
    /// TaskCompleted event.
    pub(super) artifacts: Vec<String>,
    pub(super) final_output_digest: Option<String>,
    /// Freeze internals captured before the maintenance: the prospective
    /// terminal planes and the sequence/debt bookkeeping it owns.
    pub(super) terminal_tasks: crate::checkpoint::TaskManagerSnapshot,
    pub(super) terminal_focus_revision: u64,
    pub(super) sequence: u64,
    pub(super) prior_required_sequence: Option<u64>,
    pub(super) prior_debt: Vec<crate::checkpoint::CheckpointDebtReason>,
    pub(super) anchor: u64,
    pub(super) reply: Option<crate::actor::Reply<AgentResult<()>>>,
}

#[derive(Default)]
struct GcRollbackState {
    checkpoint: Option<serde_json::Value>,
    restore_started: bool,
}

type GcRollbackBasis = Option<Arc<tokio::sync::Mutex<GcRollbackState>>>;
type GcSpawnResult = Result<(), (GcContinuation, AgentError)>;

pub(super) struct PendingGc {
    pub(super) operation_id: OperationId,
    pub(super) continuation: GcContinuation,
    /// An idle management edit waits behind this existing boundary owner.
    /// Its reply stays parked until its own checkpoint actually lands.
    pub(super) user_direction_edit: Option<PendingUserDirectionEdit>,
    task: JoinHandle<()>,
    rollback_basis: GcRollbackBasis,
    cleanup_only: bool,
    joined: bool,
    checkpoint_resume: Option<CheckpointResume>,
    completion_reply: Option<Reply<AgentResult<()>>>,
    projection_committed: bool,
    queued_turn_gc: Option<QueuedTurnGc>,
}

struct QueuedTurnGc {
    turn_id: TurnId,
    generation: u64,
    continuation: GcContinuation,
    work: GcEngineWork,
}

pub(super) struct PendingUserDirectionEdit {
    pub(super) revision: u64,
    pub(super) reply: Reply<AgentResult<u64>>,
}

/// A failed model turn whose safe-point tail could not claim the single
/// boundary lane because an older idle GC/completion boundary owns it. This
/// is an actor-local continuation, not a second scheduler: the existing owner
/// remains authoritative and the tail is retried only from that owner's
/// completion path.
pub(super) struct PendingFailedTurnCheckpoint {
    pub(super) class: agent_contracts::RuntimeFailureClass,
    pub(super) retryable: bool,
    pub(super) captured: bool,
}

impl PendingGc {
    pub(super) fn cleanup_ready(&self) -> bool {
        self.cleanup_only && !self.joined && self.task.is_finished()
    }
    pub(super) fn cleanup_waiting(&self) -> bool {
        self.cleanup_only && !self.joined
    }
    pub(super) fn cleanup_worker_joined(&self) -> bool {
        self.cleanup_only && self.joined
    }
    pub(super) fn new(
        operation_id: OperationId,
        continuation: GcContinuation,
        task: JoinHandle<()>,
    ) -> Self {
        Self {
            operation_id,
            continuation,
            user_direction_edit: None,
            task,
            rollback_basis: None,
            cleanup_only: false,
            joined: false,
            checkpoint_resume: None,
            completion_reply: None,
            projection_committed: false,
            queued_turn_gc: None,
        }
    }
}

pub(super) enum GcContinuation {
    /// A capture joins the outstanding safe-point prepare before exporting
    /// its snapshot; idle polling alone cannot settle that parked report.
    ReadOnlyCaptureAfterPrepare {
        reply: crate::actor::Reply<AgentResult<crate::checkpoint::RuntimeCheckpoint>>,
    },
    /// An explicit source retirement is applied; settle its durable
    /// checkpoint before acknowledging the edit or admitting continuation.
    UserDirectionEditCheckpoint(PendingUserDirectionEdit),
    /// New directive applied, but its checkpoint must be durable before
    /// admission acknowledgement and the first provider/model call.
    DirectiveAdmission { reply: Option<TurnStartReply> },
    /// The turn-final full GC between the last model round and the commit
    /// barrier. The turn's `InFlightOp` fences it; cancellation aborts it.
    TurnFinal {
        evidence: Option<super::AssistantArtifactEvidence>,
    },
    /// A trusted directive asked for an explicit collect at operation-commit
    /// time. The turn's `InFlightOp` fences it; cancellation aborts it. The
    /// deferred model decision round resumes when the pass lands.
    ExplicitCollect,
    /// EXEC-7: the turn-commit tail parked behind a safe-point prepare (the
    /// TurnCompleted barrier must follow the resume checkpoint, but the
    /// actor's command branch must stay free while the engine runs). The
    /// relay completion carries the maintenance report; landing the prepare
    /// resumes this tail.
    SafepointCommit {
        /// The turn's final assistant message for the tail's evidence write.
        content: String,
    },
    /// Failed-turn terminal parked behind either a prior checkpoint or its
    /// own latest-directive snapshot. No new scheduler or task state owner.
    SafepointFailure {
        class: agent_contracts::RuntimeFailureClass,
        retryable: bool,
        captured: bool,
    },
    /// Post-completion boundary work. No turn owns it; cancellation never
    /// targets it, shutdown joins it bounded, and landed deletes stay facts.
    CompletionBoundary,
    /// Checkpoint-trigger maintenance before an assembly resumes.
    CheckpointMaintain(CheckpointResume),
}

impl PendingGc {
    pub(super) fn can_queue_capture(&self) -> bool {
        !self.cleanup_only
            && !matches!(
                self.checkpoint_resume,
                Some(CheckpointResume::TerminalFreeze(_))
            )
            && self.user_direction_edit.is_none()
            && matches!(
                self.continuation,
                GcContinuation::CompletionBoundary | GcContinuation::ExplicitCollect
            )
    }

    pub(super) fn is_commit_in_flight(&self) -> bool {
        // A failed projection may restore this snapshot. No independent
        // context mutation may interleave before its owner settles.
        (self.rollback_basis.is_some() && !self.projection_committed)
            || self.user_direction_edit.is_some()
            || self.checkpoint_resume.is_some()
            || matches!(
                self.continuation,
                GcContinuation::CheckpointMaintain(CheckpointResume::TerminalFreeze(_))
                    | GcContinuation::ReadOnlyCaptureAfterPrepare { .. }
                    | GcContinuation::SafepointCommit { .. }
                    | GcContinuation::SafepointFailure { .. }
                    | GcContinuation::DirectiveAdmission { .. }
                    | GcContinuation::UserDirectionEditCheckpoint(_)
            )
    }

    /// True when the completion belongs to this parked work.
    fn owns(&self, operation_id: OperationId) -> bool {
        // The parked slot is the single flight. Cancellation either settles
        // its worker/rollback or retains a cleanup-only owner; a late result
        // cannot resume either cancelled continuation.
        self.operation_id == operation_id
    }
}

/// Which engine call a spawned `OpKind::Gc` operation performs.
enum GcEngineWork {
    FullGc,
    CompletionBoundary,
    CheckpointMaintain,
}

impl RuntimeActor {
    /// EXEC-7: spawn one boundary operation. Turn-scoped continuations take
    /// the turn's `InFlightOp` (kind `Gc`) so the generic cancellation path
    /// sees them; idle continuations run without a turn. Exactly one boundary
    /// operation is parked at a time.
    fn spawn_gc_op<'a>(
        &'a mut self,
        continuation: GcContinuation,
        work: GcEngineWork,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = GcSpawnResult> + Send + 'a>> {
        // Keep boundary worker construction out of every caller's async
        // frame; the actor must fit the normal Windows thread stack.
        Box::pin(self.spawn_gc_op_inner(continuation, work))
    }

    async fn spawn_gc_op_inner(
        &mut self,
        continuation: GcContinuation,
        work: GcEngineWork,
    ) -> Result<(), (GcContinuation, AgentError)> {
        // EXEC-10 (R3-10): the boundary lane is a SINGLE slot with an
        // explicit vacancy check. Overwriting a parked entry would drop its
        // reply sender and JoinHandle without ever settling them — the
        // second request receives a deterministic busy refusal with its
        // continuation handed back, so every parked entry keeps a
        // determinate outcome and the refused resume is never lost.
        if self.state.gc_work.is_some() {
            return Err((
                continuation,
                AgentError::InvalidRequest(
                    "a boundary operation (checkpoint maintenance / gc pass) is already in \
                     flight; retry when it settles"
                        .into(),
                ),
            ));
        }
        let Some(op_tx) = self.op_tx() else {
            // No completion loop owns this actor (direct-call construction):
            // run the engine call inline and settle it synchronously — the
            // same behavior the pre-EXEC-7 inline waits had.
            let context = self.services.context_engine();
            let services = self.services.clone();
            let projections = if matches!(work, GcEngineWork::CheckpointMaintain) {
                Vec::new()
            } else {
                self.gc_projection_ingress(matches!(work, GcEngineWork::CompletionBoundary))
            };
            let basis = (!projections.is_empty())
                .then(|| Arc::new(tokio::sync::Mutex::new(GcRollbackState::default())));
            let outcome =
                run_gc_engine_work(context, services, work, projections, basis.clone(), None).await;
            let operation_id = OperationId::new();
            let generation = self.state.generation;
            let run_id = self.core.run_id();
            let task_id = self.state.task_id;
            let scope_id = self.state.scope_id;
            let turn_id = self.state.turn.as_ref().map(|turn| turn.turn_id);
            let (dummy_tx, _dummy_rx) = mpsc::channel(1);
            // The dispatch fences against the parked slot — park a completed
            // placeholder so the inline completion is owned and dispatched.
            self.state.gc_work = Some(PendingGc {
                operation_id,
                continuation,
                user_direction_edit: None,
                task: tokio::spawn(async {}),
                rollback_basis: basis,
                cleanup_only: false,
                joined: false,
                checkpoint_resume: None,
                completion_reply: None,
                projection_committed: false,
                queued_turn_gc: None,
            });
            self.continue_after_gc_work(
                OperationCompletion {
                    operation: OperationResult {
                        run_id,
                        turn_id: turn_id.unwrap_or_default(),
                        task_id,
                        scope_id,
                        operation_id,
                        generation,
                        outcome: OperationOutcome::Completed,
                    },
                    kind: OpKind::Gc,
                    model_role: None,
                    malformed_model_tool_call: false,
                    effect: None,
                    lease: None,
                    effect_id: None,
                    argument_digest: None,
                    attribution: None,
                    verification_call: None,
                    tool_identity: None,
                    value_completion_pending: false,
                    recovery_required: None,
                    directive: None,
                    disposition: ToolResultDisposition::PersistObservation,
                    context_ack: None,
                    maintenance: None,
                    materialization: None,
                    gc: Some(outcome),
                    task_note_write: None,
                },
                &dummy_tx,
            )
            .await;
            return Ok(());
        };
        let turn_scoped = self.state.turn.is_some()
            && matches!(
                continuation,
                GcContinuation::TurnFinal { .. } | GcContinuation::ExplicitCollect
            );
        let operation_id = OperationId::new();
        let generation = self.state.generation;
        let run_id = self.core.run_id();
        let task_id = self.state.task_id;
        let scope_id = self.state.scope_id;
        let turn_id = self.state.turn.as_ref().map(|turn| turn.turn_id);
        let cancel = CancellationToken::new();
        if turn_scoped {
            let turn = self
                .state
                .turn
                .as_mut()
                .expect("turn-scoped gc work belongs to a turn");
            turn.op = Some(InFlightOp {
                operation_id,
                turn_id: turn.turn_id,
                generation,
                kind: OpKind::Gc,
                scope_id: None,
                tool_identity: None,
                cancel: cancel.clone(),
                abort: None,
            });
        }
        let context = self.services.context_engine();
        let services = self.services.clone();
        let projections = if matches!(work, GcEngineWork::CheckpointMaintain) {
            Vec::new()
        } else {
            self.gc_projection_ingress(matches!(work, GcEngineWork::CompletionBoundary))
        };
        let basis = (!projections.is_empty())
            .then(|| Arc::new(tokio::sync::Mutex::new(GcRollbackState::default())));
        let worker_basis = basis.clone();
        let task = tokio::spawn(async move {
            let completion = |outcome| OperationCompletion {
                operation: OperationResult {
                    run_id,
                    turn_id: turn_id.unwrap_or_default(),
                    task_id,
                    scope_id,
                    operation_id,
                    generation,
                    outcome: OperationOutcome::Completed,
                },
                kind: OpKind::Gc,
                model_role: None,
                malformed_model_tool_call: false,
                effect: None,
                lease: None,
                effect_id: None,
                argument_digest: None,
                attribution: None,
                verification_call: None,
                tool_identity: None,
                value_completion_pending: false,
                recovery_required: None,
                directive: None,
                disposition: ToolResultDisposition::PersistObservation,
                context_ack: None,
                maintenance: None,
                materialization: None,
                gc: Some(outcome),
                task_note_write: None,
            };
            let projection_ready = matches!(work, GcEngineWork::CompletionBoundary)
                .then(|| (op_tx.clone(), completion(GcOutcome::ProjectionCommitted)));
            let outcome = run_gc_engine_work(
                context,
                services,
                work,
                projections,
                worker_basis,
                projection_ready,
            )
            .await;
            // A full completion channel cannot hold cancellation cleanup:
            // once the engine future ended, cancellation may drop this send.
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {}
                _ = op_tx.send(completion(outcome)) => {}
            }
        });
        if turn_scoped
            && let Some(operation) = self.state.turn.as_mut().and_then(|turn| turn.op.as_mut())
        {
            operation.abort = Some(task.abort_handle());
        }
        self.state.gc_work = Some(PendingGc {
            operation_id,
            continuation,
            user_direction_edit: None,
            task,
            rollback_basis: basis,
            cleanup_only: false,
            joined: false,
            checkpoint_resume: None,
            completion_reply: None,
            projection_committed: false,
            queued_turn_gc: None,
        });
        Ok(())
    }

    /// CTX-8 接线 (R3-08): is the engine's store-outage backpressure
    /// currently active? Drives the new-body-production limit while every
    /// control/query channel stays live.
    pub(super) fn store_backpressure_active(&self) -> bool {
        self.state
            .store_backpressure
            .as_ref()
            .is_some_and(|bp| bp.active)
    }

    async fn spawn_or_queue_turn_gc(
        &mut self,
        continuation: GcContinuation,
        work: GcEngineWork,
    ) -> GcSpawnResult {
        if let Some(pending) = self.state.gc_work.as_mut() {
            let Some(turn) = self.state.turn.as_ref() else {
                return Err((
                    continuation,
                    AgentError::InvalidRequest("queued GC has no current turn".into()),
                ));
            };
            if pending.queued_turn_gc.is_some() {
                return Err((
                    continuation,
                    AgentError::InvalidRequest(
                        "a turn GC already waits for this boundary owner".into(),
                    ),
                ));
            }
            pending.queued_turn_gc = Some(QueuedTurnGc {
                turn_id: turn.turn_id,
                generation: self.state.generation,
                continuation,
                work,
            });
            return Ok(());
        }
        self.spawn_gc_op(continuation, work).await
    }

    /// EXEC-7: park the turn-final full GC. The commit tail resumes from the
    /// completion; cancellation joins the pass and restores its projection
    /// basis before acknowledging the interrupted turn.
    pub(super) async fn begin_turn_final_gc(
        &mut self,
        evidence: Option<super::AssistantArtifactEvidence>,
    ) {
        if let Err((_, error)) = self
            .spawn_or_queue_turn_gc(GcContinuation::TurnFinal { evidence }, GcEngineWork::FullGc)
            .await
        {
            self.finish_turn_final_gc(Err(error), None).await;
        }
    }

    /// EXEC-7: park an explicit collect directive's full pass. The deferred
    /// model decision round resumes when the pass lands.
    pub(super) async fn begin_explicit_collect(&mut self) {
        if let Err(error) = self
            .spawn_or_queue_turn_gc(GcContinuation::ExplicitCollect, GcEngineWork::FullGc)
            .await
        {
            self.fail_round_preparation("context_collect_admission", error.1)
                .await;
        }
    }

    /// EXEC-7: park the post-completion boundary (full GC + root enumeration
    /// + storage GC). Post-commit: the outcome only ever becomes events.
    pub(super) async fn begin_completion_boundary(&mut self) {
        if let Err(error) = self
            .spawn_gc_op(
                GcContinuation::CompletionBoundary,
                GcEngineWork::CompletionBoundary,
            )
            .await
        {
            let _ = self
                .core
                .emit_warning(format!(
                    "post-completion GC could not claim the existing boundary lane: {}",
                    error.1
                ))
                .await;
        }
    }

    /// Preserve the existing sequencing of the explicit completion receipt:
    /// a caller may immediately focus its next task after awaiting it. The
    /// post-commit GC owner carries the reply while projections are pending.
    pub(super) fn settle_operator_completion_reply(
        &mut self,
        reply: Reply<AgentResult<()>>,
        result: AgentResult<()>,
    ) {
        if result.is_ok()
            && let Some(pending) = self.state.gc_work.as_mut()
            && matches!(pending.continuation, GcContinuation::CompletionBoundary)
            && !pending.projection_committed
        {
            pending.completion_reply = Some(reply);
        } else {
            let _ = reply.send(result);
        }
    }

    /// EXEC-7: park checkpoint maintenance ahead of one assembly resume.
    /// A Core recovery fence keeps the assembly pure — no maintenance claim —
    /// exactly like the inline path it replaces.
    ///
    /// EXEC-10 (R3-10): the lane is single-slot. When another boundary op
    /// still occupies it, one capture may wait behind that owner. Further
    /// captures and terminal transactions receive a typed busy refusal;
    /// no second engine call occupies the actor command lane.
    pub(super) async fn begin_checkpoint_maintain(&mut self, resume: CheckpointResume) {
        if let Some(pending) = self.state.gc_work.as_mut() {
            if pending.cleanup_only {
                self.reject_waiting_checkpoint(
                    resume,
                    AgentError::RecoveryRequired(
                        "checkpoint waits for unresolved GC cleanup".into(),
                    ),
                )
                .await;
            } else if pending.checkpoint_resume.is_none() {
                // Preserve the prepared terminal transaction or the read-only
                // reply under the existing owner; never run a second engine
                // pass inline and never discard a valid completion as busy.
                pending.checkpoint_resume = Some(resume);
            } else {
                self.finish_checkpoint_maintain(
                    resume,
                    Some(Err(AgentError::InvalidRequest(
                        "a checkpoint is already waiting for the boundary owner".into(),
                    ))),
                )
                .await;
            }
            return;
        }
        let fenced = matches!(
            self.core.recovery_status(),
            agent_contracts::AuthorityRecoveryStatus::RecoveryRequired { .. }
        );
        if fenced || self.durable_autonomous_budget_needs_recovery() {
            self.finish_checkpoint_maintain(resume, None).await;
            return;
        }
        if let Err((GcContinuation::CheckpointMaintain(resume), error)) = self
            .spawn_gc_op(
                GcContinuation::CheckpointMaintain(resume),
                GcEngineWork::CheckpointMaintain,
            )
            .await
        {
            self.finish_checkpoint_maintain(resume, Some(Err(error)))
                .await;
        }
    }

    /// Dispatch a finished `OpKind::Gc` completion against its parked
    /// continuation. A late result cannot resume a cancelled owner. Its
    /// engine cleanup and any projection rollback belong to cancellation;
    /// the storage boundary never claims landed deletes back.
    pub(super) fn continue_after_gc_work<'a>(
        &'a mut self,
        completion: OperationCompletion,
        op_tx: &'a mpsc::Sender<OperationCompletion>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(self.continue_after_gc_work_inner(completion, op_tx))
    }

    async fn continue_after_gc_work_inner(
        &mut self,
        completion: OperationCompletion,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        let Some(outcome) = completion.gc else {
            return;
        };
        let owns = self
            .state
            .gc_work
            .as_ref()
            .is_some_and(|pending| pending.owns(completion.operation.operation_id));
        if !owns {
            return;
        }
        if self
            .state
            .gc_work
            .as_ref()
            .is_some_and(|pending| pending.cleanup_only)
        {
            if self
                .state
                .gc_work
                .as_ref()
                .is_some_and(PendingGc::cleanup_ready)
            {
                let _ = self.cancel_pending_gc_work().await;
            }
            return;
        }
        if matches!(outcome, GcOutcome::ProjectionCommitted) {
            let pending = self
                .state
                .gc_work
                .as_mut()
                .expect("ownership checked above");
            pending.projection_committed = true;
            if let Some(reply) = pending.completion_reply.take() {
                let _ = reply.send(Ok(()));
            }
            self.drain_queued_user_input(op_tx).await;
            return;
        }
        let pending = self.state.gc_work.take().expect("ownership checked above");
        let PendingGc {
            operation_id: _,
            continuation,
            user_direction_edit,
            task,
            rollback_basis: _,
            cleanup_only: _,
            joined: _,
            checkpoint_resume,
            completion_reply,
            projection_committed: _,
            queued_turn_gc,
        } = pending;
        let recovery = match &outcome {
            GcOutcome::FullGc(Err(AgentError::RecoveryRequired(reason)))
            | GcOutcome::CheckpointMaintain(Err(AgentError::RecoveryRequired(reason))) => {
                Some(reason.clone())
            }
            GcOutcome::CompletionBoundary(Err(AgentError::RecoveryRequired(reason)), _)
            | GcOutcome::CompletionBoundary(_, Err(AgentError::RecoveryRequired(reason))) => {
                Some(reason.clone())
            }
            _ => None,
        };
        if let Some(reason) = recovery {
            self.core.require_recovery(&reason);
            self.require_effect_recovery(reason).await;
        }
        let dispatch = async {
            match (continuation, outcome) {
                (
                    GcContinuation::ReadOnlyCaptureAfterPrepare { reply },
                    GcOutcome::SafepointPrepareSettled(report),
                ) => {
                    if let Some(prepare) = self.state.checkpoint_prepare.take() {
                        self.land_safepoint_write(
                            prepare.sequence,
                            prepare.anchor_revision,
                            prepare.captured_debt,
                            Some(report),
                        )
                        .await;
                    }
                    // The joined prepare just performed checkpoint
                    // maintenance. Capture that result without a second pass.
                    self.finish_checkpoint_maintain(
                        CheckpointResume::ReadOnlyCapture { reply },
                        None,
                    )
                    .await;
                }
                (
                    GcContinuation::UserDirectionEditCheckpoint(edit),
                    GcOutcome::SafepointPrepareSettled(report),
                ) => {
                    if let Some(prepare) = self.state.checkpoint_prepare.take() {
                        self.land_safepoint_write(
                            prepare.sequence,
                            prepare.anchor_revision,
                            prepare.captured_debt,
                            Some(report),
                        )
                        .await;
                    }
                    self.finish_user_direction_edit_checkpoint(edit, op_tx)
                        .await;
                }
                (GcContinuation::TurnFinal { evidence }, GcOutcome::FullGc(report)) => {
                    if let Some(turn) = self.state.turn.as_mut() {
                        turn.op = None;
                    }
                    self.finish_turn_final_gc(report, evidence).await;
                }
                (
                    GcContinuation::CompletionBoundary,
                    GcOutcome::CompletionBoundary(gc, storage),
                ) => {
                    self.finish_completion_boundary(gc, storage).await;
                }
                (
                    GcContinuation::CheckpointMaintain(resume),
                    GcOutcome::CheckpointMaintain(report),
                ) => {
                    self.finish_checkpoint_maintain(resume, Some(report)).await;
                }
                (GcContinuation::ExplicitCollect, GcOutcome::FullGc(report)) => {
                    if let Some(turn) = self.state.turn.as_mut() {
                        turn.op = None;
                    }
                    self.finish_explicit_collect(report).await;
                    // The collect landed; the deferred model decision round
                    // now assembles — with the eviction the model asked for
                    // in place.
                    self.spawn_model_operation(op_tx).await;
                }
                (
                    GcContinuation::DirectiveAdmission { reply },
                    GcOutcome::SafepointPrepareSettled(report),
                ) => {
                    if let Some(turn) = self.state.turn.as_mut() {
                        turn.op = None;
                    }
                    if let Some(prepare) = self.state.checkpoint_prepare.take() {
                        self.land_safepoint_write(
                            prepare.sequence,
                            prepare.anchor_revision,
                            prepare.captured_debt,
                            Some(report),
                        )
                        .await;
                    }
                    self.finish_directive_admission(reply, op_tx).await;
                    self.drain_queued_user_input(op_tx).await;
                }
                (
                    GcContinuation::SafepointCommit { content },
                    GcOutcome::SafepointPrepareSettled(report),
                ) => {
                    // Release the turn's operation slot: the tail (and any
                    // maintenance it spawns) needs it free.
                    if let Some(turn) = self.state.turn.as_mut() {
                        turn.op = None;
                    }
                    // Land the parked prepare with its own frozen
                    // bookkeeping, then resume the turn-commit tail that the
                    // TurnCompleted ordering barrier had to defer.
                    if let Some(prepare) = self.state.checkpoint_prepare.take() {
                        let _ = self
                            .land_safepoint_write(
                                prepare.sequence,
                                prepare.anchor_revision,
                                prepare.captured_debt,
                                Some(report),
                            )
                            .await;
                    }
                    self.finalize_turn_tail(content, op_tx).await;
                }
                (
                    GcContinuation::SafepointFailure {
                        class,
                        retryable,
                        captured,
                    },
                    GcOutcome::SafepointPrepareSettled(report),
                ) => {
                    if let Some(turn) = self.state.turn.as_mut() {
                        turn.op = None;
                    }
                    if let Some(prepare) = self.state.checkpoint_prepare.take() {
                        match report {
                            Ok(report) => {
                                self.land_safepoint_write(
                                    prepare.sequence,
                                    prepare.anchor_revision,
                                    prepare.captured_debt,
                                    Some(Ok(report)),
                                )
                                .await
                            }
                            Err(error) => {
                                self.restore_checkpoint_debt(&prepare.captured_debt);
                                self.emit_checkpoint_write_failed(error.to_string()).await;
                                self.require_effect_recovery(format!(
                                    "failed-turn checkpoint maintenance failed: {error}"
                                ))
                                .await;
                            }
                        }
                    }
                    self.resume_failed_turn_checkpoint(class, retryable, captured)
                        .await;
                    self.drain_queued_user_input(op_tx).await;
                }
                (continuation, outcome) => {
                    // A continuation/outcome pairing that cannot happen given
                    // the spawn sites — refuse to guess; park nothing.
                    let _ = (continuation, outcome);
                }
            }
        };
        dispatch.await;
        if let Some(resume) = checkpoint_resume {
            self.begin_checkpoint_maintain(resume).await;
        }
        if let Some(edit) = user_direction_edit {
            self.finish_user_direction_edit_checkpoint(edit, op_tx)
                .await;
        }
        // A failed-turn tail may have arrived while this boundary owned the
        // lane. Retry it only after the owner has been removed, so it can use
        // the normal relay path without blocking the actor on maintenance.
        if let Some(pending) = self.state.pending_failed_turn_checkpoint.take() {
            self.resume_failed_turn_checkpoint(pending.class, pending.retryable, pending.captured)
                .await;
        }
        if let Some(pending) = self.state.pending_directive_admission.take() {
            self.finish_directive_admission(pending.reply, op_tx).await;
        }
        // The spawned operation's future produced its completion, but its
        // task may still be returning — its captured services (and whatever
        // they hold) must be dropped before a caller can depend on those
        // resources being released (shutdown joins, journal locks).
        let _ = task.await;
        if let Some(reply) = completion_reply {
            // The task transaction was already durably committed. Post-commit
            // GC errors are events; they cannot reverse that task outcome.
            let _ = reply.send(Ok(()));
        }
        if let Some(queued) = queued_turn_gc
            && !self.state.recovery_required
            && queued.generation == self.state.generation
            && self
                .state
                .turn
                .as_ref()
                .is_some_and(|turn| turn.turn_id == queued.turn_id)
            && let Err((continuation, error)) = self
                .spawn_or_queue_turn_gc(queued.continuation, queued.work)
                .await
        {
            match continuation {
                GcContinuation::TurnFinal { evidence } => {
                    self.finish_turn_final_gc(Err(error), evidence).await
                }
                GcContinuation::ExplicitCollect => {
                    self.fail_round_preparation("context_collect_admission", error)
                        .await
                }
                _ => {
                    self.require_effect_recovery("invalid queued GC continuation".into())
                        .await
                }
            }
        }
        self.drain_queued_user_input(op_tx).await;
    }

    async fn reject_waiting_checkpoint(&mut self, resume: CheckpointResume, error: AgentError) {
        match resume {
            CheckpointResume::ReadOnlyCapture { reply } => {
                let _ = reply.send(Err(error));
            }
            CheckpointResume::TerminalFreeze(mut park) => {
                // A prepared terminal plane must not be rolled back over an
                // unconfirmed older worker. Preserve the recovery fence and
                // report failure; never manufacture completion or replay it.
                let reason = format!("terminal checkpoint owner did not settle: {error}");
                self.core.require_recovery(&reason);
                self.require_effect_recovery(reason.clone()).await;
                if let Some(reply) = park.reply.take() {
                    let _ = reply.send(Err(AgentError::RecoveryRequired(reason)));
                }
            }
        }
    }

    /// Cancellation boundary for turn-scoped boundary work. The caller
    /// already cancelled/aborted the operation; joining proves the engine
    /// future actually stopped. An unconfirmed join cannot claim a
    /// trustworthy cancellation, so it fences like an interrupted commit.
    pub(super) async fn cancel_pending_gc_work(&mut self) -> AgentResult<()> {
        if let Some(pending) = self.state.pending_directive_admission.take() {
            self.reply_to_turn_start(pending.reply, Err(AgentError::Cancelled));
        }
        let Some(mut pending) = self.state.gc_work.take() else {
            return Ok(());
        };
        // This continuation has not dispatched any engine work. Cancellation
        // revokes it with the current turn while the older idle owner stays.
        pending.queued_turn_gc = None;
        if pending.cleanup_only && pending.joined {
            self.state.gc_work = Some(pending);
            return Err(AgentError::RecoveryRequired(
                "GC rollback remains unresolved; automatic restore retry is fenced".into(),
            ));
        }
        if !pending.cleanup_only
            && let GcContinuation::DirectiveAdmission { reply } = pending.continuation
        {
            self.reply_to_turn_start(reply, Err(AgentError::Cancelled));
            return Ok(());
        }
        if !pending.cleanup_only
            && matches!(
                pending.continuation,
                GcContinuation::SafepointCommit { .. } | GcContinuation::SafepointFailure { .. }
            )
        {
            return Ok(());
        }
        if !matches!(
            pending.continuation,
            GcContinuation::TurnFinal { .. } | GcContinuation::ExplicitCollect
        ) && !pending.cleanup_only
        {
            self.state.gc_work = Some(pending);
            return Ok(());
        }
        pending.task.abort();
        let deadline = tokio::time::Instant::now() + MAINTENANCE_CLEANUP_TIMEOUT;
        let mut failure = None;
        if !pending.joined {
            match tokio::time::timeout_at(deadline, &mut pending.task).await {
                Ok(Ok(())) => pending.joined = true,
                Ok(Err(error)) => {
                    pending.joined = true;
                    if !error.is_cancelled() {
                        failure = Some(format!("boundary GC task failed: {error}"));
                    }
                }
                Err(_) => failure = Some("boundary GC task cleanup was not confirmed".into()),
            }
        }
        if pending.joined {
            // Joining and rollback share the original cleanup deadline.
            match tokio::time::timeout_at(
                deadline,
                restore_gc_basis(
                    self.services.context_engine().as_ref(),
                    &pending.rollback_basis,
                ),
            )
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(error)) => failure = Some(format!("boundary GC rollback failed: {error}")),
                Err(_) => {
                    failure = Some("boundary GC rollback exceeded the cleanup deadline".into())
                }
            }
        }
        if let Some(reason) = failure {
            self.core.require_recovery(&reason);
            pending.cleanup_only = true;
            if let Some(resume) = pending.checkpoint_resume.take() {
                self.reject_waiting_checkpoint(
                    resume,
                    AgentError::RecoveryRequired(reason.clone()),
                )
                .await;
            }
            self.state.gc_work = Some(pending);
            self.state.turn = None;
            self.require_effect_recovery(reason.clone()).await;
            let audit = self
                .core
                .emit_events_durable(vec![
                    RuntimeEvent::TurnCommitFailed {
                        phase: "gc_cancel_cleanup".into(),
                        message: reason.clone(),
                    },
                    RuntimeEvent::RecoveryRequired,
                ])
                .await;
            return Err(AgentError::RecoveryRequired(match audit {
                Ok(()) => reason,
                Err(error) => format!("{reason}; recovery audit barrier failed: {error}"),
            }));
        }
        if let Some(resume) = pending.checkpoint_resume {
            self.reject_waiting_checkpoint(resume, AgentError::Cancelled)
                .await;
        }
        Ok(())
    }

    /// Shutdown: one bounded drain for idle boundary work. A boundary that
    /// cannot finish inside the shutdown window is aborted, and its landed
    /// physical deletes remain the durable facts they already are.
    pub(super) async fn drain_gc_work_at_shutdown(
        &mut self,
        op_rx: &mut mpsc::Receiver<OperationCompletion>,
        op_tx: &mpsc::Sender<OperationCompletion>,
        proof_tx: &mpsc::Sender<turn::DeferredProofRefresh>,
    ) -> AgentResult<()> {
        if self.state.gc_work.is_none() {
            return Ok(());
        }
        if self
            .state
            .gc_work
            .as_ref()
            .is_some_and(|pending| pending.cleanup_only)
        {
            return self.cancel_pending_gc_work().await;
        }
        let deadline = tokio::time::Instant::now() + SHUTDOWN_OPERATION_DRAIN_TIMEOUT;
        // Drain EVERY boundary operation, including ones spawned while a
        // drained one resumed (a settling terminal commit spawns the
        // completion storage boundary behind it).
        while self.state.gc_work.is_some() {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, op_rx.recv()).await {
                Ok(Some(completion)) => {
                    self.on_operation_completed(completion, op_tx, proof_tx)
                        .await;
                }
                Ok(None) | Err(_) => break,
            }
        }
        if let Some(mut pending) = self.state.gc_work.take() {
            pending.task.abort();
            pending.cleanup_only = true;
            let message = format!(
                "boundary operation {} did not settle before the shutdown deadline; its pass was aborted and landed deletes remain durable facts",
                pending.operation_id
            );
            self.core.require_recovery(&message);
            self.state.recovery_required = true;
            if let Some(reply) = pending.completion_reply.take() {
                let _ = reply.send(Ok(()));
            }
            // The source edit was already applied. A shutdown deadline
            // cannot acknowledge persistence or silently drop its caller.
            if let Some(edit) = pending.user_direction_edit.take() {
                let _ = edit
                    .reply
                    .send(Err(AgentError::RecoveryRequired(message.clone())));
            }
            if let Some(resume) = pending.checkpoint_resume.take() {
                self.reject_waiting_checkpoint(
                    resume,
                    AgentError::RecoveryRequired(message.clone()),
                )
                .await;
            }
            let continuation = std::mem::replace(
                &mut pending.continuation,
                GcContinuation::CompletionBoundary,
            );
            if let GcContinuation::UserDirectionEditCheckpoint(edit) = continuation {
                let _ = edit
                    .reply
                    .send(Err(AgentError::RecoveryRequired(message.clone())));
            } else {
                pending.continuation = continuation;
            }
            self.state.gc_work = Some(pending);
            let _ = self
                .core
                .emit_event(RuntimeEvent::Error {
                    message: message.clone(),
                })
                .await;
            return Err(AgentError::RecoveryRequired(message));
        }
        Ok(())
    }
}

/// The engine call one boundary operation performs, shared by the spawned
/// task and the inline fallback.
async fn restore_gc_basis(
    context: &dyn agent_contracts::ContextEngine,
    basis: &GcRollbackBasis,
) -> AgentResult<()> {
    if let Some(basis) = basis {
        let snapshot = {
            let mut state = basis.lock().await;
            match &state.checkpoint {
                None => None,
                Some(_) if state.restore_started => {
                    return Err(AgentError::RecoveryRequired(
                        "GC rollback already started without a confirmed receipt; automatic retry is fenced".into(),
                    ));
                }
                Some(snapshot) => {
                    let snapshot = snapshot.clone();
                    // Set before await: cancellation cannot turn an interrupted
                    // restore into permission to dispatch it again.
                    state.restore_started = true;
                    Some(snapshot)
                }
            }
        };
        if let Some(snapshot) = snapshot {
            bounded_context_rollback("boundary GC rollback", context.restore(snapshot)).await?;
            basis.lock().await.checkpoint = None;
        }
    }
    Ok(())
}

fn gc_work_failure(work: GcEngineWork, error: AgentError) -> GcOutcome {
    match work {
        GcEngineWork::FullGc => GcOutcome::FullGc(Err(error)),
        GcEngineWork::CheckpointMaintain => GcOutcome::CheckpointMaintain(Err(error)),
        GcEngineWork::CompletionBoundary => {
            let message =
                format!("storage GC skipped because its protection projection failed: {error}");
            GcOutcome::CompletionBoundary(Err(error), Err(AgentError::Context(message)))
        }
    }
}

async fn run_gc_engine_work(
    context: Arc<dyn agent_contracts::ContextEngine>,
    services: Arc<RuntimeServices>,
    work: GcEngineWork,
    projections: Vec<ContextIngress>,
    basis: GcRollbackBasis,
    projection_ready: Option<(mpsc::Sender<OperationCompletion>, OperationCompletion)>,
) -> GcOutcome {
    if !projections.is_empty() {
        let checkpoint = match context.checkpoint().await {
            Ok(snapshot) => snapshot,
            Err(error) => return gc_work_failure(work, error),
        };
        if let Some(basis) = &basis {
            basis.lock().await.checkpoint = Some(checkpoint);
        }
        for ingress in projections {
            if let Err(error) = context.ingest(ingress).await {
                let error = match restore_gc_basis(context.as_ref(), &basis).await {
                    Ok(()) => error,
                    Err(rollback) => AgentError::RecoveryRequired(format!(
                        "GC projection failed ({error}); rollback failed ({rollback})"
                    )),
                };
                return gc_work_failure(work, error);
            }
        }
    }
    match work {
        GcEngineWork::FullGc => {
            let mut report = context.gc().await;
            if report.is_err() {
                if let Err(error) = restore_gc_basis(context.as_ref(), &basis).await {
                    report = Err(AgentError::RecoveryRequired(format!(
                        "GC state rollback failed: {error}"
                    )));
                }
            } else if let Some(basis) = &basis {
                basis.lock().await.checkpoint = None;
            }
            GcOutcome::FullGc(report)
        }
        GcEngineWork::CheckpointMaintain => GcOutcome::CheckpointMaintain(
            context
                .maintain(ContextMaintenanceTrigger::Checkpoint)
                .await,
        ),
        GcEngineWork::CompletionBoundary => {
            // Projection is complete. From here, landed physical deletes
            // remain facts: no cancellation or failure restores old storage.
            if let Some(basis) = &basis {
                basis.lock().await.checkpoint = None;
            }
            if let Some((sender, ready)) = projection_ready {
                let _ = sender.send(ready).await;
            }
            let gc = context.gc().await;
            if matches!(&gc, Err(AgentError::RecoveryRequired(_))) {
                return GcOutcome::CompletionBoundary(
                    gc,
                    Err(AgentError::Context(
                        "storage GC skipped because the preceding pass requires recovery".into(),
                    )),
                );
            }
            let (roots, roots_complete) = collect_checkpoint_recovery_roots_for(&services).await;
            let storage = services
                .context_storage_gc_protecting(&roots, roots_complete)
                .await;
            GcOutcome::CompletionBoundary(gc, storage)
        }
    }
}

/// The retained-checkpoint recovery-root enumeration, usable from the
/// spawned boundary task (it needs only the services, not actor state).
/// Decodes and validates every candidate before anything is read from it,
/// exactly like the actor-side collector this shares a contract with.
/// EXEC-9 (R3-01): the single shared implementation — the actor-side
/// collector delegates here, so in-process and spawned-boundary callers
/// (and the service engine behind the adapter) always answer identically.
pub(super) async fn collect_checkpoint_recovery_roots_for(
    services: &RuntimeServices,
) -> (Vec<agent_contracts::ContextItemId>, bool) {
    let Some(workspace) = services.artifact_workspace() else {
        return (Vec::new(), true);
    };
    let store = crate::CheckpointStore::new(workspace.state_dir().join("checkpoints"));
    let Ok(listed) = store
        .list_with_status(crate::checkpoint::MAX_CHECKPOINT_LIST_ROWS)
        .await
    else {
        return (Vec::new(), false);
    };
    let mut complete = listed.complete;
    let mut roots = std::collections::HashSet::new();
    for row in listed.rows {
        let payload = match store.load_verified(&row.artifact).await {
            Ok(payload) => payload,
            Err(_) => {
                complete = false;
                continue;
            }
        };
        let Ok(checkpoint) = crate::checkpoint::decode_checkpoint_bytes(&payload) else {
            complete = false;
            continue;
        };
        // EXEC-9 (R3-01): an enumeration failure (the engine behind a
        // process boundary cannot parse or reach its own payload) marks the
        // window INCOMPLETE — deletion defers — instead of an empty set
        // that would read as "nothing retained".
        match services
            .context_checkpoint_recovery_item_ids(&checkpoint.context)
            .await
        {
            Ok(ids) => roots.extend(ids),
            Err(_) => complete = false,
        }
    }
    (roots.into_iter().collect(), complete)
}

impl RuntimeActor {
    /// EXEC-7: the checkpoint-maintenance resume. The report (or its
    /// failure) is applied per parked resume kind; a fenced spawn already
    /// resumed inline with no report.
    /// Boxed like the operation pump: the resume chain can recurse back
    /// into boundary spawns, and the actor loop's future must stay sized.
    pub(super) fn finish_checkpoint_maintain<'a>(
        &'a mut self,
        resume: CheckpointResume,
        report: Option<AgentResult<agent_contracts::ContextMaintenanceReport>>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(self.finish_checkpoint_maintain_inner(resume, report))
    }

    async fn finish_checkpoint_maintain_inner(
        &mut self,
        resume: CheckpointResume,
        report: Option<AgentResult<agent_contracts::ContextMaintenanceReport>>,
    ) {
        match resume {
            CheckpointResume::TerminalFreeze(park) => {
                let _ = self.finish_terminal_freeze(*park, report).await;
            }
            CheckpointResume::ReadOnlyCapture { reply } => {
                let outcome = match report {
                    Some(Ok(maintain_report)) => {
                        if let Err(error) = self
                            .emit_context_maintained(
                                ContextMaintenanceTrigger::Checkpoint,
                                maintain_report,
                            )
                            .await
                        {
                            Err(error)
                        } else {
                            self.capture_checkpoint().await
                        }
                    }
                    Some(Err(error)) => Err(error),
                    None => self.capture_checkpoint().await,
                };
                let _ = reply.send(outcome);
            }
        }
    }

    /// EXEC-7: a read-only checkpoint capture parks its reply behind the
    /// spawned maintenance, so monitoring/status traffic stays live during
    /// a slow engine while the reply still carries the same authoritative
    /// snapshot the inline path produced.
    pub(super) async fn begin_read_only_capture(
        &mut self,
        reply: crate::actor::Reply<AgentResult<RuntimeCheckpoint>>,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        if self.state.checkpoint_prepare.is_some() && self.state.gc_work.is_none() {
            let parked = self
                .relay_checkpoint_prepare(
                    GcContinuation::ReadOnlyCaptureAfterPrepare { reply },
                    op_tx,
                )
                .await;
            debug_assert!(
                parked,
                "checked single Actor-owned prepare and vacant boundary lane"
            );
            return;
        }
        self.begin_checkpoint_maintain(CheckpointResume::ReadOnlyCapture { reply })
            .await;
    }
}

#[cfg(test)]
mod review_recovery_roots_tests {
    use super::*;
    use agent_contracts::{
        ContextAction, ContextEngine, ModelCapabilities, ModelOutput, ModelRequest, ModelTransport,
        ToolDispatcher, ToolExecutionRequest, ToolOutcome, ToolOutput, ToolSpec,
    };
    use context_simple::{SimpleContextConfig, SimpleContextEngine};

    struct UnusedServices;
    #[async_trait::async_trait]
    impl ModelTransport for UnusedServices {
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }
        async fn complete(&self, _: ModelRequest) -> AgentResult<ModelOutput> {
            panic!("no model request belongs to this storage regression")
        }
    }
    #[async_trait::async_trait]
    impl ToolDispatcher for UnusedServices {
        fn specs(&self) -> Vec<ToolSpec> {
            Vec::new()
        }
        async fn execute(&self, _: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
            panic!("no tool dispatch belongs to this storage regression")
        }
    }

    #[tokio::test]
    async fn review_unreadable_checkpoint_keeps_its_recovery_blob() {
        unreadable_checkpoint_keeps_its_recovery_blob(false).await;
    }

    #[tokio::test]
    async fn unparseable_context_in_verified_checkpoint_defers_blob_deletion() {
        unreadable_checkpoint_keeps_its_recovery_blob(true).await;
    }

    async fn unreadable_checkpoint_keeps_its_recovery_blob(corrupt_context: bool) {
        let temp = tempfile::tempdir().unwrap();
        let workspace = Arc::new(agent_workspace::Workspace::open(temp.path()).await.unwrap());
        let blob_dir = temp.path().join("context-store");
        let engine = Arc::new(SimpleContextEngine::new(SimpleContextConfig {
            gc_buffer_capacity: 1,
            gc_reactivate_per_pass: 8,
            context_store_dir: Some(blob_dir.clone()),
            ..Default::default()
        }));
        let task_id = TaskId::new();
        engine
            .ingest(ContextIngress::FocusChanged {
                focus: FocusState::for_task(task_id, "service layer"),
            })
            .await
            .unwrap();
        engine
            .ingest(ContextIngress::UserMessage {
                content: "work on AuthService.rs".into(),
            })
            .await
            .unwrap();
        for i in 0..2 {
            engine
                .ingest(ContextIngress::ToolObservation {
                    output: ToolOutput {
                        call_id: format!("observation-{i}"),
                        tool_name: "shell.exec".into(),
                        ok: true,
                        summary: "read".into(),
                        model_content: format!("step {i}: AuthService.rs {}", "x".repeat(160)),
                        artifact_ref: None,
                        metadata: serde_json::json!({"path":"AuthService.rs"}),
                    },
                    scope_id: None,
                    facts: None,
                })
                .await
                .unwrap();
        }
        engine
            .maintain(ContextMaintenanceTrigger::AfterModel)
            .await
            .unwrap();
        assert!(engine.gc().await.unwrap().externalized > 0);
        let snapshot = engine.checkpoint().await.unwrap();
        let ids = engine
            .checkpoint_recovery_item_ids(&snapshot)
            .await
            .unwrap();
        let id = ids[0];
        let captured_blob = std::fs::read_dir(&blob_dir)
            .unwrap()
            .filter_map(Result::ok)
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(&format!("{id}."))
            })
            .expect("the captured version has a physical body")
            .path();
        let expected_body = engine.fetch_external(id).await.unwrap().unwrap().content;
        let checkpoint: RuntimeCheckpoint = serde_json::from_value(serde_json::json!({
            "version":crate::checkpoint::RUNTIME_CHECKPOINT_VERSION,
            "run_metadata":{"run_id":RunId::new(),"created_at_ms":0},
            "tasks":{"active":task_id,"tasks":[{"id":task_id,"goal":"service layer","status":crate::TaskStatus::Active,
                "created_at_ms":0,"last_active_ms":0,"anchor":crate::TaskAnchor { original_goal:"service layer".into(), ..Default::default() }}]},
            "current_task_id":task_id,"context":snapshot,
        })).unwrap();
        checkpoint.validate().unwrap();
        let store = crate::CheckpointStore::new(workspace.state_dir().join("checkpoints"));
        let mut retained = checkpoint.clone();
        if corrupt_context {
            retained.context["turn"] = serde_json::json!("invalid counter");
            assert!(engine.restore(retained.context.clone()).await.is_err());
            assert!(
                engine
                    .checkpoint_recovery_item_ids(&retained.context)
                    .await
                    .is_err()
            );
        }
        let stored = store
            .write_atomic(&serde_json::to_vec(&retained).unwrap())
            .await
            .unwrap();
        let file = workspace
            .state_dir()
            .join("checkpoints")
            .join(&stored.artifact);
        let original = std::fs::read(&file).unwrap();
        engine
            .ingest(ContextIngress::ContextDirective {
                action: ContextAction::Admit {
                    item_id: id,
                    reason: "current task needs the body".into(),
                },
            })
            .await
            .unwrap();
        // A temporarily damaged header is still an unknown retained owner.
        // Replacing it with the original after reconciliation must work.
        if !corrupt_context {
            std::fs::write(&file, b"unreadable envelope header\n").unwrap();
        }
        let services = RuntimeServices::new(
            agent_core::CoreAuthorityConfig::default(),
            engine.clone(),
            Arc::new(UnusedServices),
            Arc::new(UnusedServices),
            Arc::new(agent_core::PolicyApprovalGate::read_only()),
            None,
        )
        .with_artifact_workspace(workspace);
        let (roots, complete) = collect_checkpoint_recovery_roots_for(&services).await;
        let report = engine
            .reconcile_store_protecting(&roots, complete)
            .await
            .unwrap();
        assert!(
            !complete,
            "unreadable retained owners cannot produce a complete root set"
        );
        assert_eq!(
            report.deleted_stale, 0,
            "unknown recovery ownership must defer deletion"
        );
        assert!(captured_blob.exists());
        if corrupt_context {
            // Replace the unknown retained owner with a valid envelope.
            // Only this test's private checkpoint is removed.
            std::fs::remove_file(&file).unwrap();
            store
                .write_atomic(&serde_json::to_vec(&checkpoint).unwrap())
                .await
                .unwrap();
        } else {
            std::fs::write(&file, original).unwrap();
        }
        let (roots, complete) = collect_checkpoint_recovery_roots_for(&services).await;
        assert!(complete);
        assert!(roots.contains(&id));
        engine.restore(checkpoint.context).await.unwrap();
        assert_eq!(
            engine.fetch_external(id).await.unwrap().unwrap().content,
            expected_body
        );
    }
}
