//! The Actor owns continuation admission. A named session can recover its
//! original budget from the durable record and a matching checkpoint receipt.
use super::*;
use crate::autonomous_budget_store::{self, BudgetBinding, BudgetRecord};
use crate::autonomy::{
    AutonomousBudgetReceipt, AutonomousRecoveryPhase, AutonomousRecoveryView, AutonomousRunBudget,
    DispatchOrigin, MAX_AUTONOMOUS_DECISIONS, now_ms,
};
use agent_contracts::{
    AutonomousExecutionView, AutonomousStopReason, ExecutionDispositionKind,
    ExecutionDispositionReport, ModelAttemptState, ModelCallRole, RuntimeEventEnvelope,
    RuntimeFailureClass, UsageIdentity,
};

pub(super) struct BoundExecutionReport {
    report: ExecutionDispositionReport,
    // Only the exact answer from the admitted model call can reach the
    // ordinary turn commit. It is never checkpointed as an accepted reply.
    final_answer: Option<String>,
    final_answer_taken: bool,
    task_id: TaskId,
    anchor_revision: u64,
    directive_revision: u64,
    workspace_revision: u64,
    expected_steps: usize,
}

struct SubmittedAnswer {
    text: String,
    progress: Option<TaskProgressProposal>,
}

fn unobserved_draft(row: &agent_contracts::ValidationCheckView) -> bool {
    row.observation.is_none()
        && row.prior_observation.is_none()
        && row.unresolved.is_none()
        && row.basis.is_none()
        && row.proposal.runtime_target.is_none()
}

fn cites_invalidated_pass(turn: &ActiveTurn, report: &ExecutionDispositionReport) -> bool {
    if report.kind != ExecutionDispositionKind::ReadyForReview {
        return false;
    }
    for step in &turn.turn_frame.steps {
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            ..
        } = step
        else {
            continue;
        };
        if !output.ok
            || output.tool_name != "verify.run"
            || !report.evidence_call_ids.contains(&output.call_id)
        {
            continue;
        }
        let Some(probe) = facts.verification_probe() else {
            continue;
        };
        let Some(window) = facts.observation_window_ms() else {
            continue;
        };
        let Some(fact) = turn.execution.verifications.iter().rev().find(|fact| {
            fact.observation_window_ms == Some(window)
                && fact.evidence_ref == output.artifact_ref
                && fact
                    .recipe_observation
                    .as_ref()
                    .is_some_and(|obs| &obs.probe == probe)
        }) else {
            continue;
        };
        if !turn.execution.verification_fact_basis_is_current(fact) {
            return true;
        }
    }
    false
}

/// Only the original admitted model invocation can author the final reply
/// and any accompanying narrative progress.
fn submitted_disposition_answer(
    frame: &TurnFrame,
    scope: (RunId, TaskId, TurnId),
    output: &ToolOutput,
    admitted: Option<&ToolOperationIdentity>,
    revision: u64,
    report: &ExecutionDispositionReport,
) -> Result<Option<SubmittedAnswer>, String> {
    let batch = frame
        .steps
        .iter()
        .rev()
        .find_map(|step| match step {
            TurnFrameStep::AssistantToolCalls { calls, .. } => Some(calls.as_slice()),
            _ => None,
        })
        .unwrap_or_default();
    let Some(call) = batch
        .iter()
        .find(|c| c.id == output.call_id && c.name == "task.manage")
    else {
        return Ok(None);
    };
    let Some(value) = call.arguments.get("final_answer") else {
        return Ok(None);
    };
    let answer = value.as_str().ok_or("final_answer must be text")?;
    report.validate_final_answer(answer)?;
    if batch.len() != 1 {
        return Err(
            "send the final answer in a standalone task.manage call after other work has settled"
                .into(),
        );
    }
    super::tools::require_admitted_tool_result("task.manage", output, admitted)
        .map_err(|error| error.to_string())?;
    let (run_id, task_id, turn_id) = scope;
    if !admitted.is_some_and(|id| {
        id.run_id == run_id
            && id.task_id == Some(task_id)
            && id.turn_id == turn_id
            && id.argument_digest == agent_contracts::ArgumentDigest::from_json(&call.arguments)
    }) || call.arguments["base_anchor_revision"].as_u64() != Some(revision)
        || <ExecutionDispositionReport as serde::Deserialize>::deserialize(
            &call.arguments["execution_disposition"],
        )
        .ok()
        .as_ref()
            != Some(report)
    {
        return Err(
            "the submitted answer does not match this admitted task, turn and disposition".into(),
        );
    }
    let progress: TaskProgressProposal = serde::Deserialize::deserialize(&call.arguments)
        .map_err(|_| "invalid descriptive progress in the final answer call".to_owned())?;
    if progress.validation_checks.as_ref().is_some_and(|checks| {
        !checks.is_empty() || report.kind != ExecutionDispositionKind::ReadyForReview
    }) {
        return Err(
            "validation checks must be declared separately before a terminal report".into(),
        );
    }
    let has_progress = progress.validation_checks.is_some()
        || progress.current_interpretation.is_some()
        || progress.plan_progress.is_some()
        || progress.open_loops.is_some()
        || progress.next_action.is_some();
    Ok(Some(SubmittedAnswer {
        text: answer.to_owned(),
        progress: has_progress.then_some(progress),
    }))
}

pub(super) struct ContinueCursor {
    steps: usize,
    anchor_revision: u64,
    directive_revision: u64,
}

/// Live observation cursor only. The existing run-owned budget remains the
/// sole reservation authority, including across checkpoint rollback.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct NegativeReadCursor {
    anchor_revision: u64,
    directive_revision: u64,
    workspace_revision: u64,
}

#[derive(PartialEq, Eq)]
pub(super) struct ReadReviewBasis {
    anchor_revision: u64,
    directive_revision: u64,
    workspace_revision: u64,
    source: agent_contracts::ContentDigest,
    reads: std::collections::BTreeMap<String, String>,
}

pub(super) enum AutonomousBatchProgress {
    Other,
    CachedAbsence(NegativeReadCursor),
}

#[derive(Default)]
pub(super) struct BudgetRecovery {
    pub budgets: HashMap<TaskId, AutonomousRunBudget>,
    pub blocked: HashMap<TaskId, AutonomousRecoveryView>,
}

pub(super) async fn wait_execution_deadline(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

fn report_control(name: &str) -> bool {
    name.starts_with("task.") || name.starts_with("capability.") || name == "context.manage"
}

/// Find an exited native suite receipt after the latest confirmed edit.
fn suite_result_after_edit(frame: &TurnFrame) -> Option<bool> {
    let mut latest_recipe_result = None;
    for step in frame.steps.iter().rev() {
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            disposition: agent_contracts::ToolResultDisposition::PersistObservation,
            ..
        } = step
        else {
            continue;
        };
        if output.ok
            && facts.may_mutate_workspace() == Some(true)
            && facts
                .resource_touches()
                .iter()
                .any(|touch| touch.revision.is_some())
        {
            return latest_recipe_result;
        }
        let Some(process) = facts.process_outcome() else {
            continue;
        };
        if output.tool_name == "verify.run"
            && facts.verification_probe().is_some()
            && latest_recipe_result.is_none()
        {
            if process.state != agent_contracts::ExecutionProcessState::Exited
                || process.output_pending
                || facts.invocation().is_none()
                || facts.verification_source_digest().is_none()
            {
                return None;
            }
            latest_recipe_result = process
                .exit_code
                .map(|code| code == 0)
                .filter(|passed| process.success == Some(*passed) && output.ok == *passed);
            latest_recipe_result?;
        }
    }
    None
}

#[derive(Clone, Copy)]
enum OrdinarySuiteReceipt {
    CurrentPass,
    StalePass,
    CurrentFailure,
    OpenRequestedChecks,
}

/// Current-turn identifiers only, with a fixed four-row bound and no bodies or
/// arguments. Observed calls are not automatically verification or permission.
fn recent_report_evidence(frame: &agent_contracts::TurnFrame) -> serde_json::Value {
    let rows=frame.steps.iter().rev().filter_map(|step|match step {
        agent_contracts::TurnFrameStep::ToolResult{output,..} if !report_control(&output.tool_name)
            && !output.call_id.is_empty() && output.call_id.len()<=128 && !output.call_id.chars().any(char::is_control)=>
            Some(serde_json::json!({"call_id":output.call_id,"tool":agent_contracts::bounded_text_chars(&output.tool_name,128),"ok":output.ok})),
        _=>None,
    }).take(agent_contracts::MAX_EXECUTION_DISPOSITION_REFS).collect::<Vec<_>>();
    serde_json::json!({"observations":rows,"observations_are_not_authority":true})
}

/// Keep the original gap and its cause visible together. Repeating an exit-0
/// invocation cannot supply missing attribution or restore a terminated target.
fn readiness_gap_feedback(row: &agent_contracts::ValidationCheckView) -> Option<serde_json::Value> {
    let gap = row.delivery_followup()?;
    let runtime_gap = row.runtime_followup();
    let consumer_gap = row.consumer_followup();
    let observation = row.observation.as_ref();
    let report_missing = observation.is_some_and(|o| o.reported.is_none());
    let delivery_report_missing = consumer_gap == Some("consumer_unobserved");
    let action = if gap == "pending" {
        "observe_existing_invocation"
    } else if runtime_gap.is_some() {
        "resolve_runtime_binding"
    } else if observation.is_none() {
        "link_or_obtain_missing_observation"
    } else if observation.is_some_and(|o| {
        !o.ok
            || o.process.as_ref().is_some_and(|p| p.success == Some(false))
            || o.reported.as_ref().is_some_and(|r| r.needs_attention())
    }) {
        "inspect_observed_result"
    } else if report_missing {
        "repair_report_evidence"
    } else if row.source_basis_current == Some(false)
        || row.basis.as_ref().is_some_and(|b| b.invalidated.is_some())
    {
        "reestablish_changed_basis"
    } else if consumer_gap.is_some() {
        "repair_consumer_evidence"
    } else {
        "inspect_observed_result"
    };
    Some(serde_json::json!({
        "id":row.proposal.id,"gap":gap,"action":action,
        "observation_call_id":observation.map(|o|&o.call_id),
        "unresolved_call_id":row.unresolved.as_ref().map(|u|&u.observation.call_id),
        "runtime_gap":runtime_gap,"consumer_gap":consumer_gap,"report_missing":report_missing,
        "source_basis_current":row.source_basis_current,
        "invalidation":row.basis.as_ref().and_then(|b|b.invalidated.as_ref()),
        "required_coverage":row.proposal.required_coverage,
        "consumer_report_repair": delivery_report_missing.then(|| serde_json::json!({
            "pointer":"/delivery",
            "required_fields":["after_call_id","isolated","after_cleanup","coverage"],
            "latency_required":row.proposal.required_coverage.contains(&agent_contracts::ValidationCoverage::Latency),
            "after_call_id":"Use an observed completed preparation/cleanup call in this task/run; launch a separate consumer afterward.",
            "coverage":"Report only dimensions actually exercised by that final consumer; counts and phase=delivery alone are insufficient.",
            "grants_authority":false,
        })),
    }))
}

/// Prove closure of the latest pure model dispatch from the covered journal
/// suffix. Physical settlement only closes the transport; usage stays unknown.
fn closed_failed_dispatch(
    rows: &[RuntimeEventEnvelope],
    task_id: TaskId,
    operation_id: OperationId,
    origin: &DispatchOrigin,
    covered_through: u64,
) -> bool {
    let Some((start, started, turn_id, generation, model_round)) = rows
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, row)| match row.event {
            RuntimeEvent::ModelStarted {
                operation_id,
                turn_id,
                generation,
                model_round,
                ..
            } => Some((index, operation_id, turn_id, generation, model_round)),
            _ => None,
        })
    else {
        return false;
    };
    if started != operation_id
        || turn_id != origin.turn_id
        || model_round != origin.decision
        || rows[start].run_id != origin.run_id
        || rows.last().is_none_or(|row| row.seq < covered_through)
    {
        return false;
    }
    let mut sequence = rows[start].seq;
    let mut pending = None;
    let mut settled = 0u32;
    let mut fully_reported = 0u32;
    let mut ledger_closed = false;
    let mut terminal = false;
    for row in &rows[start + 1..] {
        if row.run_id != origin.run_id || sequence.checked_add(1) != Some(row.seq) {
            return false;
        }
        sequence = row.seq;
        match &row.event {
            RuntimeEvent::ModelAttempt { attempt, state } => {
                if ledger_closed
                    || attempt.operation_id != operation_id
                    || attempt.task_id != Some(task_id)
                    || attempt.turn_id != turn_id
                    || attempt.generation != generation
                    || settled.checked_add(1) != Some(attempt.number)
                {
                    return false;
                }
                match state {
                    ModelAttemptState::Admitted if pending.is_none() => pending = Some(attempt),
                    ModelAttemptState::Settled { usage } if pending == Some(attempt) => {
                        pending = None;
                        settled = attempt.number;
                        fully_reported += u32::from(usage.as_ref().is_some_and(|usage| {
                            usage.usage_identity() == UsageIdentity::Observed
                        }));
                    }
                    _ => return false,
                }
            }
            RuntimeEvent::ModelUsed {
                role: ModelCallRole::Main | ModelCallRole::EvidenceReview,
                usage,
                usage_identity,
                ..
            } => {
                if ledger_closed
                    || pending.is_some()
                    || *usage_identity != UsageIdentity::Unknown
                    || !usage
                        .as_ref()
                        .and_then(|usage| usage.attempt_accounting.as_ref())
                        .is_some_and(|book| {
                            book.operation_id == operation_id
                                && !book.audit_incomplete
                                && book.admitted == settled
                                && book.settled == settled
                                && book.fully_reported == fully_reported
                                && fully_reported < settled
                        })
                {
                    return false;
                }
                ledger_closed = true;
            }
            RuntimeEvent::TurnFailed {
                task_id: failed,
                turn_id: failed_turn,
                class,
                retryable,
            } => {
                if terminal
                    || !ledger_closed
                    || *failed != Some(task_id)
                    || *failed_turn != turn_id
                    || !class.is_provider_transport()
                    || !retryable
                    || row.seq > covered_through
                {
                    return false;
                }
                terminal = true;
            }
            RuntimeEvent::UserMessageAccepted { input }
                if !terminal
                    && input.task_id == Some(task_id)
                    && input.turn_id == Some(turn_id)
                    && input.lifecycle == agent_contracts::InputLifecycle::InterruptCommitted => {}
            RuntimeEvent::AutonomousDispatchAccounted { .. }
            | RuntimeEvent::AssistantMessage { .. }
            | RuntimeEvent::OperationAccepted { .. }
            | RuntimeEvent::ToolStarted { .. }
            | RuntimeEvent::ToolFinished { .. }
            | RuntimeEvent::TaskCompleted { .. }
            | RuntimeEvent::TurnCompleted
            | RuntimeEvent::UserMessageAccepted { .. }
            | RuntimeEvent::RecoveryRequired => return false,
            _ => {}
        }
    }
    terminal
}

impl RuntimeActor {
    pub(super) fn configure_durable_autonomous_budget(
        &mut self,
        resume_with_unknown_usage: Option<TaskId>,
        resume_with_model_change: Option<TaskId>,
    ) -> AgentResult<()> {
        self.ensure_idle()?;
        if self.state.autonomous_policy.is_none() || !self.state.tasks.list().is_empty() {
            return Err(AgentError::InvalidRequest(
                "configure durable autonomy after enabling its policy and before creating or restoring tasks".into(),
            ));
        }
        if self.services.artifact_workspace().is_none() {
            return Err(Self::checkpoint_store_missing_error());
        }
        if self.services.event_journal().is_none() {
            return Err(AgentError::RecoveryRequired(
                "durable autonomous budget requires an event journal".into(),
            ));
        }
        if resume_with_unknown_usage.is_some() && resume_with_model_change.is_some() {
            return Err(AgentError::InvalidRequest(
                "choose either usage-gap recovery or a model change".into(),
            ));
        }
        if (resume_with_unknown_usage.is_some() || resume_with_model_change.is_some())
            && self
                .services
                .model_transport()
                .cumulative_budget_feedback()
                .is_some()
        {
            let action = if resume_with_unknown_usage.is_some() {
                "resuming with unknown usage"
            } else {
                "resuming with a model change"
            };
            return Err(AgentError::InvalidRequest(format!(
                "{action} requires a decision-and-time budget without a host cumulative usage ledger"
            )));
        }
        self.autonomous_budget_publisher()?;
        let authority = self.core.authority_checkpoint_marker()?.ok_or_else(|| {
            AgentError::RecoveryRequired("durable autonomous budget requires Core authority".into())
        })?;
        self.state.autonomous_budget_journal = Some(authority.journal_id);
        self.state.autonomous_resume_with_unknown_usage = resume_with_unknown_usage;
        self.state.autonomous_resume_with_model_change = resume_with_model_change;
        Ok(())
    }

    fn autonomous_budget_path(&self, task_id: TaskId) -> Option<std::path::PathBuf> {
        self.state.autonomous_budget_journal?;
        let workspace = self.services.artifact_workspace()?;
        Some(
            workspace
                .state_dir()
                .join(format!("autonomous-budget-{task_id}.json")),
        )
    }

    fn autonomous_budget_publisher(&self) -> AgentResult<autonomous_budget_store::Publisher> {
        self.services.state_file_publisher().ok_or_else(|| {
            AgentError::RecoveryRequired(
                "durable autonomous budget requires a host file publisher".into(),
            )
        })
    }

    pub(super) fn durable_autonomous_budget_needs_recovery(&self) -> bool {
        self.state.autonomous_budget_journal.is_some()
            && self
                .state
                .tasks
                .active()
                .is_some_and(|task_id| !self.state.autonomous_budgets.contains_key(&task_id))
    }

    pub(super) fn ensure_autonomous_budget_recovered(&self) -> AgentResult<()> {
        if self.durable_autonomous_budget_needs_recovery() {
            return Err(AgentError::RecoveryRequired(
                "autonomous budget recovery is required before continuing this task".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn autonomous_recovery_view(&self) -> Option<AutonomousRecoveryView> {
        let task_id = self.state.task_id?;
        self.state
            .autonomous_recovery_blocks
            .get(&task_id)
            .cloned()
            .or_else(|| {
                self.state
                    .autonomous_budgets
                    .get(&task_id)
                    .map(|budget| budget.recovery_view(task_id))
            })
    }

    pub(super) fn autonomous_budget_binding(&self) -> AgentResult<BudgetBinding> {
        let journal = self.state.autonomous_budget_journal.ok_or_else(|| {
            AgentError::RecoveryRequired("durable autonomous budget requires Core authority".into())
        })?;
        Ok(BudgetBinding {
            journal,
            provider_profile: self
                .services
                .provider_profile_digest()
                .unwrap_or_default()
                .into(),
            transport_recovery_limit: self.state.autonomous_transport_recovery_limit,
            verified_completion: self.state.autonomous_require_verified_completion,
            cumulative_usage_limited: Some(
                self.services
                    .model_transport()
                    .cumulative_budget_feedback()
                    .is_some(),
            ),
        })
    }

    async fn install_autonomous_budget(
        &mut self,
        task_id: TaskId,
        budget: AutonomousRunBudget,
    ) -> AgentResult<()> {
        if budget.durable_receipt.is_some() {
            let path = self.autonomous_budget_path(task_id).ok_or_else(|| {
                AgentError::RecoveryRequired(
                    "durable autonomous budget store is unavailable".into(),
                )
            })?;
            let record =
                BudgetRecord::new(task_id, self.autonomous_budget_binding()?, budget.clone());
            autonomous_budget_store::persist(path, record, self.autonomous_budget_publisher()?)
                .await?;
        }
        self.state.autonomous_budgets.insert(task_id, budget);
        self.sync_autonomous_budget();
        Ok(())
    }

    pub(super) async fn recover_autonomous_budgets(
        &self,
        checkpoint: &RuntimeCheckpoint,
    ) -> AgentResult<BudgetRecovery> {
        let mut recovery = BudgetRecovery::default();
        let Some(policy) = self.state.autonomous_policy else {
            return Ok(recovery);
        };
        for task in &checkpoint.tasks.tasks {
            if task.status == crate::task::TaskStatus::Completed
                || self.state.autonomous_budgets.contains_key(&task.id)
            {
                continue;
            }
            let Some(observed) = task.resume.autonomous_budget.as_deref() else {
                continue;
            };
            let Some(path) = self.autonomous_budget_path(task.id) else {
                continue;
            };
            if observed.durable_receipt.is_none() {
                continue;
            }
            let mut blocked = observed.recovery_view(task.id);
            blocked.phase = AutonomousRecoveryPhase::EvidenceUnavailable;
            match autonomous_budget_store::load(path.clone(), task.id).await {
                Ok(Some(mut record)) => {
                    blocked = record.budget.recovery_view(task.id);
                    let binding = self.autonomous_budget_binding()?;
                    if !record.binding.same_budget_scope(&binding)
                        || record.budget.decision_limit != self.services.max_tool_rounds()
                        || record.budget.review_limit != policy.max_final_reviews
                        || record.budget.deadline_ms - record.budget.started_at_ms
                            != policy.max_duration_ms
                    {
                        blocked.phase = AutonomousRecoveryPhase::PolicyMismatch;
                        recovery.blocked.insert(task.id, blocked);
                        continue;
                    }
                    if record.binding.provider_profile != binding.provider_profile {
                        if checkpoint.tasks.active == Some(task.id)
                            && self.state.autonomous_resume_with_model_change == Some(task.id)
                            && record.allows_model_change(&binding, observed)
                        {
                            // Keep the same spent budget. The new provider binding is
                            // persisted by the normal admission path, after restore.
                            self.core
                                .emit_event_durable(RuntimeEvent::AutonomousModelChangeAuthorized {
                                    task_id: task.id,
                                    checkpoint_sequence: checkpoint.snapshot_sequence,
                                    previous_profile: record.binding.provider_profile,
                                    current_profile: binding.provider_profile,
                                    decisions_used: record.budget.decisions_used,
                                    deadline_ms: record.budget.deadline_ms,
                                })
                                .await?;
                            record.budget.stop_reason = observed.stop_reason;
                            recovery.budgets.insert(task.id, record.budget);
                        } else {
                            blocked.phase = AutonomousRecoveryPhase::PolicyMismatch;
                            recovery.blocked.insert(task.id, blocked);
                        }
                        continue;
                    }
                    let retained_usage = self
                        .authorized_usage_gap(&record, observed, checkpoint)
                        .await;
                    if record.covers(observed)
                        || retained_usage.is_some()
                        || self
                            .dispatch_has_terminal_accounting(
                                &record,
                                observed,
                                checkpoint.snapshot_sequence,
                            )
                            .await
                    {
                        if record.budget.decisions_used == observed.decisions_used {
                            record.budget.stop_reason = observed.stop_reason;
                        }
                        if let Some(event) = retained_usage {
                            self.core.emit_event_durable(event).await?;
                            recovery.budgets.insert(task.id, record.budget);
                            continue;
                        }
                        let receipt = record
                            .budget
                            .durable_receipt
                            .as_mut()
                            .expect("validated receipt");
                        let writeback = receipt.pending_usage;
                        receipt.pending_usage = false;
                        let budget = record.budget.clone();
                        if writeback
                            && let Err(error) = autonomous_budget_store::persist(
                                path,
                                record,
                                self.autonomous_budget_publisher()?,
                            )
                            .await
                        {
                            tracing::warn!(task_id = %task.id, %error, "reconciled budget could not be published");
                            blocked.phase = AutonomousRecoveryPhase::EvidenceUnavailable;
                        } else {
                            recovery.budgets.insert(task.id, budget);
                            continue;
                        }
                    } else if matches!(
                        blocked.phase,
                        AutonomousRecoveryPhase::Reserved | AutonomousRecoveryPhase::UsageAccounted
                    ) {
                        blocked.phase = AutonomousRecoveryPhase::CheckpointMismatch;
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(task_id = %task.id, %error, "autonomous budget evidence is unavailable")
                }
            }
            recovery.blocked.insert(task.id, blocked);
        }
        Ok(recovery)
    }

    async fn authorized_usage_gap(
        &self,
        record: &BudgetRecord,
        observed: &AutonomousRunBudget,
        checkpoint: &RuntimeCheckpoint,
    ) -> Option<RuntimeEvent> {
        if checkpoint.tasks.active != Some(record.task_id)
            || self.state.autonomous_resume_with_unknown_usage != Some(record.task_id)
        {
            return None;
        }
        let (receipt, origin) = record.matching_usage_gap(observed)?;
        let operation_id = receipt.last_dispatch?;
        if receipt.pending_usage {
            if checkpoint.run_metadata.run_id != origin.run_id {
                return None;
            }
            let journal = self.services.event_journal()?;
            const FAILED_DISPATCH_WINDOW: usize = 128;
            let rows = match journal
                .read_tail(origin.run_id, FAILED_DISPATCH_WINDOW)
                .await
            {
                Ok(Some((rows, _))) => rows,
                Ok(None) => return None,
                Err(error) => {
                    tracing::warn!(%operation_id, %error, "cannot verify failed dispatch terminal");
                    return None;
                }
            };
            if !closed_failed_dispatch(
                &rows,
                record.task_id,
                operation_id,
                origin,
                checkpoint.event_cover_seq,
            ) {
                return None;
            }
        }
        Some(RuntimeEvent::AutonomousUsageGapResumeAuthorized {
            task_id: record.task_id,
            last_accounted_operation_id: (!receipt.pending_usage).then_some(operation_id),
            last_failed_operation_id: receipt.pending_usage.then_some(operation_id),
            checkpoint_sequence: checkpoint.snapshot_sequence,
            decisions_used: record.budget.decisions_used,
            deadline_ms: record.budget.deadline_ms,
        })
    }

    pub(super) async fn dispatch_has_terminal_accounting(
        &self,
        record: &BudgetRecord,
        observed: &AutonomousRunBudget,
        snapshot_sequence: u64,
    ) -> bool {
        let Some((operation_id, origin)) = record.settlement_candidate(observed, snapshot_sequence)
        else {
            return false;
        };
        let Some(journal) = self.services.event_journal() else {
            return false;
        };
        // A later mutating row can mean the response already affected the task.
        // Only non-mutating preparation/diagnostic rows may follow the exact
        // settlement edge before the next dispatch or checkpoint.
        const SETTLEMENT_TAIL_WINDOW: usize = 64;
        match journal
            .read_tail(origin.run_id, SETTLEMENT_TAIL_WINDOW)
            .await
        {
            Ok(Some((rows, _))) => {
                for row in rows.iter().rev() {
                    if row.run_id != origin.run_id {
                        return false;
                    }
                    match &row.event {
                        RuntimeEvent::AutonomousDispatchAccounted {
                            task_id,
                            turn_id,
                            operation_id: accounted,
                            decision,
                        } => {
                            return *task_id == record.task_id
                                && *turn_id == origin.turn_id
                                && *accounted == operation_id
                                && *decision == origin.decision;
                        }
                        RuntimeEvent::Warning { .. }
                        | RuntimeEvent::ContextMaintained { .. }
                        | RuntimeEvent::ContextPrepared { .. }
                        | RuntimeEvent::ContextDegraded { .. }
                        | RuntimeEvent::ContextGc { .. }
                        | RuntimeEvent::ContextFrameShadow { .. }
                        | RuntimeEvent::ToolSurfacePlanned { .. }
                        | RuntimeEvent::ProtocolBodyCacheStats { .. }
                        | RuntimeEvent::ModelDispatchRecordedV1 { .. } => {}
                        _ => return false,
                    }
                }
                false
            }
            Ok(None) => false,
            Err(error) => {
                tracing::warn!(%operation_id, %error, "cannot reconcile autonomous dispatch accounting");
                false
            }
        }
    }

    pub(super) async fn admit_durable_autonomous_dispatch(
        &mut self,
        turn_id: TurnId,
        operation_id: OperationId,
    ) -> AgentResult<()> {
        let Some(task_id) = self.state.task_id else {
            return Ok(());
        };
        let Some(mut budget) = self.state.autonomous_budgets.get(&task_id).cloned() else {
            return Ok(());
        };
        let Some(receipt) = budget.durable_receipt.as_mut() else {
            return Ok(());
        };
        let checkpoint_sequence = self
            .state
            .durable_sequence
            .unwrap_or(self.state.snapshot_sequence);
        // A settled read-only evidence review does not write an intermediate
        // checkpoint. Preserve the checkpoint baseline `previous_dispatch` so
        // the immediately following main dispatch on the same checkpoint can
        // still reconcile cleanly after a crash.
        let previous_dispatch = match (&receipt.origin, receipt.pending_usage) {
            (Some(prev_origin), false)
                if prev_origin.checkpoint_sequence == checkpoint_sequence
                    && receipt
                        .last_dispatch
                        .is_some_and(|op| self.is_evidence_review_operation(op)) =>
            {
                prev_origin.previous_dispatch
            }
            _ => receipt.last_dispatch,
        };
        receipt.earlier_usage_unknown |= receipt.pending_usage;
        receipt.origin = Some(DispatchOrigin {
            run_id: self.core.run_id(),
            turn_id,
            decision: budget.decisions_used,
            checkpoint_sequence,
            previous_dispatch,
        });
        receipt.last_dispatch = Some(operation_id);
        receipt.pending_usage = true;
        self.install_autonomous_budget(task_id, budget).await
    }

    pub(super) fn pending_durable_autonomous_dispatch(
        &self,
        operation_id: OperationId,
    ) -> Option<(TaskId, RuntimeEvent)> {
        self.state
            .autonomous_budgets
            .iter()
            .find_map(|(task_id, budget)| {
                let receipt = budget.durable_receipt.as_ref()?;
                let origin = receipt.origin.as_ref()?;
                (receipt.pending_usage && receipt.last_dispatch == Some(operation_id)).then_some((
                    *task_id,
                    RuntimeEvent::AutonomousDispatchAccounted {
                        task_id: *task_id,
                        turn_id: origin.turn_id,
                        operation_id,
                        decision: origin.decision,
                    },
                ))
            })
    }

    pub(super) async fn settle_durable_autonomous_dispatch(
        &mut self,
        task_id: TaskId,
    ) -> AgentResult<()> {
        let mut budget = self.state.autonomous_budgets[&task_id].clone();
        if let Some(receipt) = budget.durable_receipt.as_mut() {
            receipt.pending_usage = false;
            self.install_autonomous_budget(task_id, budget).await?;
        }
        Ok(())
    }

    pub(super) fn configure_autonomous_transport_recovery(&mut self, limit: u8) -> AgentResult<()> {
        self.ensure_idle()?;
        if limit > crate::autonomy::MAX_AUTONOMOUS_TRANSPORT_RECOVERIES {
            return Err(AgentError::InvalidRequest(format!(
                "model transport recovery limit must be 0..={}",
                crate::autonomy::MAX_AUTONOMOUS_TRANSPORT_RECOVERIES
            )));
        }
        if self.state.autonomous_transport_recovery_limit == limit {
            return Ok(());
        }
        if self.state.autonomous_policy.is_none() || !self.state.tasks.list().is_empty() {
            return Err(AgentError::InvalidRequest("model transport recovery must be configured after enabling autonomy and before creating/restoring tasks".into()));
        }
        self.state.autonomous_transport_recovery_limit = limit;
        Ok(())
    }

    pub(super) async fn reserve_autonomous_transport_recovery(&mut self) -> AgentResult<bool> {
        if !self.autonomous_enabled()
            || self.state.recovery_required
            || self.state.pending_tool_cleanup.is_some()
            || !self.state.unresolved_ack_debts.is_empty()
            || !matches!(
                self.core.recovery_status(),
                agent_contracts::AuthorityRecoveryStatus::Ready
            )
        {
            return Ok(false);
        }
        let Some(turn) = self.state.turn.as_ref() else {
            return Ok(false);
        };
        if !turn.pending_tools.is_empty() || turn.model_round >= self.decision_round_limit() {
            return Ok(false);
        }
        let Some(task_id) = self.state.task_id else {
            return Ok(false);
        };
        let Some(mut budget) = self.state.autonomous_budgets.get(&task_id).cloned() else {
            return Ok(false);
        };
        let now = now_ms();
        if now < budget.observed_at_ms
            || now >= budget.deadline_ms
            || budget.decisions_used >= budget.decision_limit
            || budget.transport_recoveries_used >= self.state.autonomous_transport_recovery_limit
        {
            return Ok(false);
        }
        budget.transport_recoveries_used += 1;
        budget.observed_at_ms = budget.observed_at_ms.max(now);
        self.install_autonomous_budget(task_id, budget).await?;
        Ok(true)
    }

    pub(super) fn autonomous_batch_progress(&self) -> Option<AutonomousBatchProgress> {
        if !self.autonomous_enabled() {
            return None;
        }
        let turn = self.state.turn.as_ref()?;
        let batch = turn.action_batch.as_ref()?;
        // The Runtime dispatch ledger, not a producer's executed=false claim,
        // proves this entire batch was reused without starting an operation.
        if batch.requested == 0
            || batch.terminal != batch.requested
            || batch.reused != batch.requested
            || batch.spawned != 0
            || batch.refused != 0
        {
            return Some(AutonomousBatchProgress::Other);
        }
        let boundary = turn.turn_frame.steps.iter().rposition(|step| {
            matches!(
                step,
                agent_contracts::TurnFrameStep::AssistantToolCalls { .. }
            )
        })?;
        let outputs: Vec<_> = turn.turn_frame.steps[boundary + 1..]
            .iter()
            .filter_map(|step| match step {
                agent_contracts::TurnFrameStep::ToolResult { output, .. } => Some(output),
                _ => None,
            })
            .collect();
        if outputs.len() != batch.requested {
            return Some(AutonomousBatchProgress::Other);
        }
        for output in outputs {
            let Some(path) = output.metadata["path"].as_str() else {
                return Some(AutonomousBatchProgress::Other);
            };
            if path.is_empty()
                || output.tool_name != "fs.read"
                || output.ok
                || output.metadata["executed"] != false
                || output.metadata["negative_fact_reused"] != true
                || output.failure_class() != Some(agent_contracts::ToolFailureClass::PathNotFound)
            {
                return Some(AutonomousBatchProgress::Other);
            }
        }
        let task = self.state.tasks.get(self.state.task_id?)?;
        Some(AutonomousBatchProgress::CachedAbsence(NegativeReadCursor {
            anchor_revision: task.anchor.revision,
            directive_revision: turn.execution.directive_revision,
            workspace_revision: turn.execution.workspace_revision,
        }))
    }

    /// Repeated, unchanged negative-cache-only batches share the same bounded
    /// review allowance as final/continue. No tool or replacement action is
    /// synthesized, no permission is expanded, and no debit is refunded.
    pub(super) fn review_autonomous_batch<'a>(
        &'a mut self,
        batch: AutonomousBatchProgress,
        op_tx: &'a mpsc::Sender<OperationCompletion>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>> {
        Box::pin(async move {
            let Some(turn) = self.state.turn.as_mut() else {
                return false;
            };
            let AutonomousBatchProgress::CachedAbsence(cursor) = batch else {
                turn.autonomous_negative_cursor = None;
                return false;
            };
            let repeated = turn.autonomous_negative_cursor.as_ref() == Some(&cursor);
            turn.autonomous_negative_cursor = Some(cursor);
            if !repeated {
                return false;
            }
            let Some(task_id) = self.state.task_id else {
                return false;
            };
            let Some(mut budget) = self.state.autonomous_budgets.get(&task_id).cloned() else {
                return false;
            };
            if budget.reviews_used >= budget.review_limit {
                if self
                    .record_autonomous_stop(AutonomousStopReason::FinalReviewLimit, None)
                    .await
                    .is_err()
                {
                    self.require_effect_recovery(
                        "negative-cache stop audit could not be committed".into(),
                    )
                    .await;
                    self.settle_failed_turn(RuntimeFailureClass::Runtime, false)
                        .await;
                } else {
                    self.finalize_turn("Runtime stopped repeated unchanged missing-file requests at the shared review limit. The task remains open; no tool was replayed and no effect was cleaned up.".into(), op_tx).await;
                }
                return true;
            }
            budget.reviews_used += 1;
            budget.observed_at_ms = budget.observed_at_ms.max(now_ms());
            let (review, review_limit, decisions_used) = (
                budget.reviews_used,
                budget.review_limit,
                budget.decisions_used,
            );
            if let Err(error) = self.install_autonomous_budget(task_id, budget).await {
                self.fail_round_preparation("autonomous_review_budget", error)
                    .await;
                return true;
            }
            let turn = self.state.turn.as_mut().expect("active turn");
            turn.autonomous_review_pending = true;
            let event = RuntimeEvent::AutonomousExecutionReviewed {
                task_id,
                turn_id: turn.turn_id,
                review,
                review_limit,
                decisions_used,
            };
            if let Err(error) = self.core.emit_event_durable(event).await {
                self.require_effect_recovery(format!(
                    "negative-cache review audit failed: {error}"
                ))
                .await;
                self.settle_failed_turn(RuntimeFailureClass::Runtime, false)
                    .await;
                return true;
            }
            false
        })
    }

    fn continue_has_new_work(&self) -> bool {
        let Some(turn) = self.state.turn.as_ref() else {
            return false;
        };
        let Some(cursor) = turn.autonomous_continue_cursor.as_ref() else {
            return true;
        };
        let anchor_revision = self
            .state
            .task_id
            .and_then(|id| self.state.tasks.get(id))
            .map(|task| task.anchor.revision);
        if anchor_revision != Some(cursor.anchor_revision)
            || turn.execution.directive_revision != cursor.directive_revision
        {
            return true;
        }
        turn.turn_frame
            .steps
            .get(cursor.steps..)
            .is_some_and(|steps| {
                steps.iter().any(|step| {
                    matches!(step, agent_contracts::TurnFrameStep::ToolResult {output,..}
                if output.tool_name != "task.manage" && output.metadata["executed"] != false)
                })
            })
    }
    pub(super) fn configure_autonomous_execution(
        &mut self,
        policy: crate::AutonomousExecutionPolicy,
        require_verified_completion: bool,
    ) -> AgentResult<()> {
        self.ensure_idle()?;
        policy.validate().map_err(AgentError::InvalidRequest)?;
        if self.state.autonomous_policy == Some(policy)
            && self.state.autonomous_require_verified_completion == require_verified_completion
        {
            return Ok(());
        }
        if self.state.autonomous_policy.is_some() || !self.state.tasks.list().is_empty() {
            return Err(AgentError::InvalidRequest("autonomous execution must be enabled before creating or restoring tasks; its budget cannot be reset".into()));
        }
        if !(1..=MAX_AUTONOMOUS_DECISIONS).contains(&self.services.max_tool_rounds())
            || !self.services.project_task_progress()
            || !self.services.model_capabilities().tool_calls
        {
            return Err(AgentError::InvalidRequest(
                "autonomous execution needs bounded model rounds, tool calls and TaskProgress projection"
                    .into(),
            ));
        }
        if self.state.autonomous_policy.is_none() {
            self.state.autonomous_transport_recovery_limit =
                crate::autonomy::DEFAULT_AUTONOMOUS_TRANSPORT_RECOVERIES;
        }
        self.state.autonomous_policy = Some(policy);
        self.state.autonomous_require_verified_completion = require_verified_completion;
        Ok(())
    }

    pub(super) async fn register_autonomous_task(&mut self, task_id: TaskId) -> AgentResult<()> {
        let Some(policy) = self.state.autonomous_policy else {
            return Ok(());
        };
        let now = now_ms();
        let durable_receipt = if let Some(path) = self.autonomous_budget_path(task_id) {
            if autonomous_budget_store::load(path, task_id)
                .await?
                .is_some()
            {
                return Err(AgentError::RecoveryRequired(
                    "task already has a durable autonomous budget; restore its checkpoint".into(),
                ));
            }
            Some(AutonomousBudgetReceipt::default())
        } else {
            None
        };
        let budget = AutonomousRunBudget {
            owner_run_id: self.core.run_id(),
            decision_limit: self.services.max_tool_rounds(),
            decisions_used: 0,
            review_limit: policy.max_final_reviews,
            reviews_used: 0,
            transport_recoveries_used: 0,
            started_at_ms: now,
            deadline_ms: now.saturating_add(policy.max_duration_ms),
            observed_at_ms: now,
            stop_reason: None,
            durable_receipt,
        };
        self.install_autonomous_budget(task_id, budget.clone())
            .await?;
        if let Some(task) = self.state.tasks.get_mut(task_id) {
            task.resume.autonomous_budget = Some(Box::new(budget.clone()));
        }
        Ok(())
    }

    /// The existing task catalog bounds the hot budget table. Durable
    /// per-task receipts stay searchable when their live rows retire.
    pub(super) fn retire_completed_autonomous_budgets(&mut self) {
        let tasks = &self.state.tasks;
        let keep = |id| {
            tasks
                .get(id)
                .is_some_and(|task| task.status != crate::task::TaskStatus::Completed)
        };
        self.state.autonomous_budgets.retain(|id, _| keep(*id));
        self.state
            .autonomous_recovery_blocks
            .retain(|id, _| keep(*id));
    }

    pub(super) fn autonomous_enabled(&self) -> bool {
        self.state.autonomous_policy.is_some() && self.state.turn.is_some()
    }

    pub(super) fn restore_live_autonomous_budget(
        &self,
        execution: &mut crate::execution::ExecutionState,
    ) -> usize {
        if self.state.autonomous_policy.is_none() {
            return 0;
        }
        if let Some(budget) = self
            .state
            .task_id
            .and_then(|id| self.state.autonomous_budgets.get(&id))
        {
            execution.autonomous_budget = Some(Box::new(budget.clone()));
            budget.decisions_used
        } else {
            0
        }
    }

    pub(super) fn decision_round_limit(&self) -> usize {
        let configured = self.services.max_tool_rounds();
        if !self.autonomous_enabled() {
            return configured;
        }
        let total = self
            .state
            .task_id
            .and_then(|id| self.state.autonomous_budgets.get(&id))
            .map_or(configured, |budget| configured.min(budget.decision_limit));
        // Limit the initial turn only. A new directive arriving in flight
        // can use the remaining allocation, just like a cold continuation.
        // Small tasks need at least as much room to investigate as to resume.
        if total >= 6
            && self
                .state
                .turn
                .as_ref()
                .is_some_and(|turn| turn.initial_handoff && turn.execution.directive_revision <= 1)
        {
            total - 3
        } else {
            total
        }
    }

    pub(super) fn sync_autonomous_budget(&mut self) {
        if !self.autonomous_enabled() {
            return;
        }
        if let Some(budget) = self
            .state
            .task_id
            .and_then(|id| self.state.autonomous_budgets.get(&id))
            .cloned()
            && let Some(turn) = self.state.turn.as_mut()
        {
            turn.execution.autonomous_budget = Some(Box::new(budget));
        }
    }

    pub(super) fn autonomous_view(&self) -> Option<Box<AutonomousExecutionView>> {
        if !self.autonomous_enabled() {
            return None;
        }
        let turn = self.state.turn.as_ref()?;
        let budget = self.state.autonomous_budgets.get(&self.state.task_id?)?;
        let current_report = turn
            .autonomous_report
            .as_ref()
            .filter(|bound| self.execution_report_is_current(bound));
        let (validation_checks, gaps) = self.autonomous_validation_gaps();
        let cumulative_budget = self
            .services
            .model_transport()
            .cumulative_budget_feedback()
            .map(|feedback| Box::new(feedback.sanitized()));
        let limit = self.decision_round_limit();
        let mut convergence = if limit < budget.decision_limit {
            let mut turn_budget = budget.clone();
            turn_budget.decision_limit = limit;
            turn_budget.closeout_reasons(now_ms())
        } else {
            budget.closeout_reasons(now_ms())
        };
        use agent_contracts::AutonomousConvergenceReason as Reason;
        if let Some(feedback) = &cumulative_budget {
            match feedback.state {
                agent_contracts::CumulativeBudgetState::Awaiting => {}
                agent_contracts::CumulativeBudgetState::Unavailable => {
                    convergence.push(Reason::BudgetUnavailable)
                }
                agent_contracts::CumulativeBudgetState::Current => {
                    if let Some(snapshot) = &feedback.snapshot {
                        let headroom = agent_contracts::CLOSEOUT_REQUEST_HEADROOM;
                        if snapshot.remaining_forwards() <= headroom {
                            convergence.push(Reason::ForwardHeadroom);
                        }
                        if snapshot.input_remaining().is_some_and(|remaining| {
                            remaining
                                <= snapshot
                                    .observed_input_reservation_peak
                                    .saturating_mul(headroom)
                        }) {
                            convergence.push(Reason::InputHeadroom);
                        }
                        if snapshot.output_remaining().is_some_and(|remaining| {
                            remaining
                                <= snapshot
                                    .observed_output_reservation_peak
                                    .saturating_mul(headroom)
                        }) {
                            convergence.push(Reason::OutputHeadroom);
                        }
                        if snapshot.admission_closed {
                            convergence.push(Reason::BudgetClosed);
                        }
                    }
                }
            }
        }
        Some(Box::new(AutonomousExecutionView {
            decisions_used: budget.decisions_used,
            decision_limit: budget.decision_limit,
            reviews_used: budget.reviews_used,
            review_limit: budget.review_limit,
            remaining_ms: budget.deadline_ms.saturating_sub(now_ms()),
            final_review_pending: turn.autonomous_review_pending,
            require_verified_task_completion: self.state.autonomous_require_verified_completion,
            reported_disposition: current_report.map(|row| row.report.kind),
            disposition_stale: turn.autonomous_report.is_some() && current_report.is_none(),
            validation_checks,
            validation_gaps: gaps.len(),
            cumulative_budget,
            convergence: (!convergence.is_empty()).then(|| {
                Box::new(agent_contracts::AutonomousConvergenceView {
                    reasons: convergence,
                })
            }),
        }))
    }

    fn execution_report_is_current(&self, bound: &BoundExecutionReport) -> bool {
        let Some(task_id) = self.state.task_id else {
            return false;
        };
        let Some(turn) = self.state.turn.as_ref() else {
            return false;
        };
        let Some(task) = self.state.tasks.get(task_id) else {
            return false;
        };
        bound.task_id == task_id
            && bound.anchor_revision == task.anchor.revision
            && bound.directive_revision == turn.execution.directive_revision
            && bound.workspace_revision == turn.execution.workspace_revision
            && bound.expected_steps == turn.turn_frame.steps.len()
    }

    pub(super) fn take_disposition_answer(&mut self) -> Option<String> {
        let turn = self.state.turn.as_ref()?;
        let bound = turn.autonomous_report.as_ref()?;
        let batch = turn.action_batch.as_ref()?;
        if bound.final_answer.is_none()
            || self.state.recovery_required
            || !turn.pending_tools.is_empty()
            || turn.pending_completion.is_some()
            || batch.requested != 1
            || batch.terminal != 1
            || batch.succeeded != 1
            || batch.failed != 0
            || !self.execution_report_is_current(bound)
        {
            return None;
        }
        let turn = self.state.turn.as_mut()?;
        let bound = turn.autonomous_report.as_mut()?;
        let answer = bound.final_answer.take()?;
        bound.final_answer_taken = true;
        if bound.report.kind == ExecutionDispositionKind::ReadyForReview {
            turn.note_route_submission();
        }
        Some(answer)
    }

    /// Existing Runtime observations qualify only the currently proposed
    /// checks. Retired branches and next_action text do not become blockers,
    /// and an empty proposal does not become verified full-goal coverage.
    fn autonomous_validation_gaps(&self) -> (usize, Vec<serde_json::Value>) {
        let Some(task) = self.state.task_id.and_then(|id| self.state.tasks.get(id)) else {
            return (0, Vec::new());
        };
        let Some(turn) = self.state.turn.as_ref() else {
            return (0, Vec::new());
        };
        let checks = turn
            .execution
            .project_validation_checks(&task.anchor.validation_checks);
        let gaps = checks
            .iter()
            .filter(|row| !row.detached)
            .filter_map(|row| {
                let mut feedback=readiness_gap_feedback(row)?;
                if let Some(invalidation)=row.basis.as_ref().and_then(|basis|basis.invalidated.as_ref())
                    && invalidation.reason==agent_contracts::ValidationInvalidationReason::OpaqueStateChange
                    && let Some(by)=checks.iter().find(|other| !other.detached && other.proposal.id!=row.proposal.id
                        && other.observation.as_ref().is_some_and(|observation|Some(&observation.call_id)==invalidation.call_id.as_ref()))
                {
                    feedback["opaque_check_interference"]=serde_json::json!({
                        "by_check":by.proposal.id,"by_call_id":invalidation.call_id,
                        "strategy":"single_composite_final_consumer",
                        "guidance":"Sequential opaque validators invalidate earlier results. Revise one existing stable check id into a composite final check covering all original requirements and retire redundant current proposals, then run preparation and a distinct final consumer with the full delivery report. Reusing an id keeps retained evidence within the shared node cap. Do not mark arbitrary processes read-only.",
                        "grants_authority":false,
                    });
                }
                Some(feedback)
            })
            .collect();
        (task.anchor.validation_checks.len(), gaps)
    }

    pub(super) fn autonomous_admission_stop_reason(
        &self,
        current_decision_reserved: bool,
    ) -> Option<AutonomousStopReason> {
        if !self.autonomous_enabled() {
            return None;
        }
        let now = now_ms();
        let reason = match self
            .state
            .task_id
            .and_then(|id| self.state.autonomous_budgets.get(&id))
        {
            None => Some(AutonomousStopReason::BudgetRecoveryRequired),
            Some(budget) if now < budget.observed_at_ms || now >= budget.deadline_ms => {
                Some(AutonomousStopReason::Deadline)
            }
            Some(budget)
                if budget
                    .decisions_used
                    .saturating_sub(usize::from(current_decision_reserved))
                    >= self.decision_round_limit() =>
            {
                Some(AutonomousStopReason::DecisionBudget)
            }
            Some(_) => None,
        };
        reason.or_else(|| {
            self.services
                .model_transport()
                .cumulative_budget_feedback()
                .map(|feedback| feedback.sanitized())
                .filter(|feedback| {
                    feedback.state == agent_contracts::CumulativeBudgetState::Current
                })
                .and_then(|feedback| feedback.snapshot)
                .filter(|snapshot| snapshot.exhausted())
                .map(|_| AutonomousStopReason::CumulativeBudget)
        })
    }

    async fn stop_autonomous_without_answer(
        &mut self,
        reason: AutonomousStopReason,
        message: String,
    ) {
        if self.record_autonomous_stop(reason, None).await.is_err() {
            self.require_effect_recovery("autonomous stop audit could not be committed".into())
                .await;
            self.settle_failed_turn(RuntimeFailureClass::Runtime, false)
                .await;
            return;
        }
        let class = if reason == AutonomousStopReason::BudgetRecoveryRequired {
            RuntimeFailureClass::Runtime
        } else {
            RuntimeFailureClass::RunBudget
        };
        let _ = self
            .core
            .emit_event(RuntimeEvent::Failure {
                class,
                retryable: false,
                message,
            })
            .await;
        self.settle_failed_turn(class, false).await;
    }

    /// Gate a new decision or recheck its reserved admission after preparation.
    /// A dispatch recheck credits only the current reservation for comparison
    /// with the decision limit. The stored debit is never refunded.
    // Box the failure boundary to keep it off the ordinary operation stack.
    pub(super) fn stop_autonomous_admission_if_needed(
        &mut self,
        current_decision_reserved: bool,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + '_>> {
        Box::pin(async move {
            let Some(reason) = self.autonomous_admission_stop_reason(current_decision_reserved)
            else {
                return false;
            };
            self.stop_autonomous_admission(reason).await;
            true
        })
    }

    /// Use the reason observed at the admission boundary. Reading the live
    /// budget again while settling could lose a refusal or change its cause.
    pub(super) async fn stop_autonomous_admission(&mut self, reason: AutonomousStopReason) {
        self.stop_autonomous_without_answer(
            reason,
            format!("Autonomous execution stopped before an answer could be delivered ({reason:?}). The task remains open."),
        )
        .await;
    }

    /// Reserve before preparation/provider dispatch. Failed preparations and
    /// cancellations do not refund this conservative live-process debit.
    pub(super) async fn reserve_autonomous_decision(&mut self) -> AgentResult<()> {
        if !self.autonomous_enabled() {
            return Ok(());
        }
        if let Some(task_id) = self.state.task_id
            && let Some(mut budget) = self.state.autonomous_budgets.get(&task_id).cloned()
        {
            budget.decisions_used = budget.decisions_used.saturating_add(1);
            budget.observed_at_ms = budget.observed_at_ms.max(now_ms());
            budget.stop_reason = None;
            let durable = budget.durable_receipt.is_some();
            self.install_autonomous_budget(task_id, budget).await?;
            if durable {
                crate::crash::failpoint("autonomous-after-decision-reservation");
            }
        }
        Ok(())
    }

    pub(super) async fn apply_execution_disposition(
        &mut self,
        output: &mut ToolOutput,
        revision: u64,
        report: ExecutionDispositionReport,
        admitted: Option<&ToolOperationIdentity>,
    ) -> bool {
        let (_, readiness_gaps) = self.autonomous_validation_gaps();
        let continue_uses_review_budget =
            report.kind == ExecutionDispositionKind::Continue && !self.continue_has_new_work();
        let checked = (|| -> Result<_, String> {
            if !self.autonomous_enabled() || output.tool_name != "task.manage" || !output.ok {
                return Err(
                    "autonomous execution disposition is not enabled for this operation".into(),
                );
            }
            report.validate()?;
            let task_id = self.state.task_id.ok_or("no active task")?;
            let task = self.state.tasks.get(task_id).ok_or("task unavailable")?;
            let turn = self.state.turn.as_ref().ok_or("no active turn")?;
            let final_answer = submitted_disposition_answer(
                &turn.turn_frame,
                (self.core.run_id(), task_id, turn.turn_id),
                output,
                admitted,
                revision,
                &report,
            )?;
            let retire_drafts = final_answer
                .as_ref()
                .and_then(|answer| answer.progress.as_ref())
                .is_some_and(|proposal| proposal.validation_checks.is_some());
            if retire_drafts && !self.can_retire_drafts_with_reply(task, turn, &report) {
                return Err("validation_checks: [] with a final answer requires unobserved drafts and the latest current exact recipe receipt. Review the active checks and use a separate progress update if needed.".into());
            }
            if !retire_drafts
                && report.kind == ExecutionDispositionKind::ReadyForReview
                && !readiness_gaps.is_empty()
            {
                let link_help = if readiness_gaps.iter().any(|gap| gap["gap"] == "unobserved") {
                    let current_recipe = !self.state.autonomous_require_verified_completion
                        && self
                            .state
                            .task_id
                            .and_then(|id| self.state.tasks.get(id))
                            .is_some_and(|task| task.anchor.acceptance_criteria.is_empty())
                        && self.state.turn.as_ref().is_some_and(|turn| {
                            turn.execution.verifications.iter().any(|fact| {
                                fact.source_tool_name == "verify.run"
                                    && turn.execution.is_current_exact_evidence(fact)
                            })
                        });
                    if current_recipe {
                        " The current host recipe has its own evidence. For a proposal that only duplicates this result, submit a separate task.manage update with base_anchor_revision and validation_checks. Preserve checks needed for unmet requirements. Use [] only when none remain. Omit execution_disposition and final_answer in the update, then submit the answer with the observed recipe call ID."
                    } else {
                        " An unobserved check needs its validation_check_id on a supported invocation before it runs. Citing an earlier untagged recipe receipt in evidence_call_ids does not link it."
                    }
                } else {
                    ""
                };
                return Err(format!(
                    "ready_for_review lacks current final-consumer evidence for declared checks: {}.{link_help} Resolve the named evidence gap before repeating checks. For pending work observe the existing invocation; an unchanged rerun cannot repair missing report fields or runtime attribution. Continue concrete feasible work or report an observed blocker; a plan or exit code is not delivery validation.",
                    serde_json::to_string(&readiness_gaps).expect("bounded check facts")
                ));
            }
            if task.status == crate::task::TaskStatus::Completed {
                return Err("execution disposition targets a completed task".into());
            }
            if task.anchor.revision != revision {
                return Err(format!(
                    "execution disposition base_anchor_revision={revision} is stale. Current anchor_revision={}. Check the current task progress before resubmitting the standalone report.",
                    task.anchor.revision
                ));
            }
            if report.kind == ExecutionDispositionKind::ReadyForReview
                && self.state.autonomous_require_verified_completion
            {
                return Err(
                    if task.anchor.completion_policy
                        == crate::task::TaskCompletionPolicy::EvidenceRequired
                    {
                        "This execution requires verified durable Task completion. ready_for_review is only a delivery claim. When current evidence is ready, call task.complete through its normal Core gate. If user input or an observed external blocker is required, report that boundary; no authority or budget is added.".into()
                    } else {
                        "This execution requests verified Task completion, but the current Task policy reserves closure to the operator. ready_for_review cannot satisfy this target. Request user input for the missing closure authority; do not infer permission from this execution target.".into()
                    },
                );
            }
            let mut observed_failure = false;
            let mut observed_approval_refusal = false;
            for id in &report.evidence_call_ids {
                let observation = turn.turn_frame.steps.iter().find_map(|step| match step {
                    agent_contracts::TurnFrameStep::ToolResult { output, .. }
                        if &output.call_id == id =>
                    {
                        Some(output)
                    }
                    _ => None,
                });
                let Some(observation) = observation else {
                    return Err(format!(
                        "Execution disposition references an unobserved current-turn call. Copy an applicable call_id from these observations, omit optional evidence_call_ids, or send the user-facing answer directly. Recent work observations: {}",
                        recent_report_evidence(&turn.turn_frame)
                    ));
                };
                if report.kind == ExecutionDispositionKind::ReadyForReview
                    && report_control(&observation.tool_name)
                {
                    return Err(format!(
                        "ready_for_review evidence must refer to work observations, not control-report feedback. Recent work observations: {}",
                        recent_report_evidence(&turn.turn_frame)
                    ));
                }
                if !observation.ok {
                    // Core supplies this typed carrier independently of producer
                    // text and strips forged native facts from foreign output.
                    let approval_refusal = observation.failure_class()
                        == Some(agent_contracts::ToolFailureClass::ApprovalDenied)
                        && observation
                            .native_execution_facts()
                            .is_some_and(|facts| facts.approval_refusal().is_some());
                    observed_approval_refusal |= approval_refusal;
                    // A refused model control report cannot manufacture the
                    // external failure needed by its next blocked report.
                    observed_failure |= observation.tool_name != "task.manage" || approval_refusal;
                }
            }
            if report.kind == ExecutionDispositionKind::Blocked && !observed_failure {
                return Err("blocked requires a failed current-turn tool observation from work outside task.manage control feedback. Continue feasible authorized work or observe an existing pending operation before reporting a blocker.".into());
            }
            if report.blocker == Some(agent_contracts::ExecutionBlockerKind::Permission)
                && !observed_approval_refusal
            {
                return Err("permission blocker requires an observed Core approval refusal. Missing paths, invalid arguments and failed validation require reconciliation within the current grants.".into());
            }
            if final_answer.is_some()
                && (!turn.pending_tools.is_empty()
                    || turn
                        .action_batch
                        .as_ref()
                        .is_none_or(|b| b.requested != 1 || b.terminal != 0)
                    || turn.pending_completion.is_some())
            {
                return Err(
                    "the final answer requires a standalone batch with no other pending action"
                        .into(),
                );
            }
            let (final_answer, progress) = final_answer
                .map(|submission| (Some(submission.text), submission.progress))
                .unwrap_or_default();
            Ok((
                BoundExecutionReport {
                    report: report.clone(),
                    final_answer,
                    final_answer_taken: false,
                    task_id,
                    anchor_revision: revision,
                    directive_revision: turn.execution.directive_revision,
                    workspace_revision: turn.execution.workspace_revision,
                    expected_steps: turn.turn_frame.steps.len() + 1,
                },
                progress,
            ))
        })();
        match checked {
            Ok((mut bound, progress)) => {
                if let Some(proposal) = progress {
                    self.apply_task_progress_proposal(output, proposal, true, admitted)
                        .await;
                    if !output.ok {
                        output.metadata["execution_disposition_accepted"] = false.into();
                        output.model_content = output.summary.clone();
                        return false;
                    }
                    // Keep the report bound to the revision of its explicit
                    // progress update, including any validated draft retirement.
                    bound.anchor_revision = self
                        .state
                        .tasks
                        .get(bound.task_id)
                        .expect("the active task was just updated")
                        .anchor
                        .revision;
                }
                let answer_submitted = bound.final_answer.is_some();
                if answer_submitted {
                    output.metadata["draft_basis"] = serde_json::json!({"anchor_revision":bound.anchor_revision,
                        "directive_revision":bound.directive_revision,"workspace_revision":bound.workspace_revision,
                        "evidence_call_ids":bound.report.evidence_call_ids});
                }
                if let Some(turn) = self.state.turn.as_mut() {
                    turn.autonomous_report = Some(Box::new(bound));
                    turn.autonomous_review_pending = false;
                }
                output.summary="execution disposition recorded as a model claim; no task closure or new authority".into();
                let guidance = if answer_submitted {
                    "The supplied final_answer is pending the ordinary turn commit."
                } else {
                    match report.kind {
                        ExecutionDispositionKind::Continue => {
                            "Prefer the next concrete tool batch. A continue/final cycle without new work uses the existing final-review allowance."
                        }
                        ExecutionDispositionKind::ReadyForReview => {
                            "Give the user the result and verification evidence in your final reply. This report applies while its basis is current."
                        }
                        ExecutionDispositionKind::NeedsUserInput
                        | ExecutionDispositionKind::Blocked => {
                            "Explain the remaining gap to the user in your final reply. This report applies while its basis is current."
                        }
                    }
                };
                output.model_content=serde_json::json!({"accepted":true,"model_report":report,"task_completed":false,"grants_authority":false,
                    "continue_uses_review_budget":continue_uses_review_budget,
                    "continuation_guidance":guidance}).to_string();
                output.metadata["execution_disposition_accepted"] = true.into();
                output.metadata["continue_uses_review_budget"] = continue_uses_review_budget.into();
                if answer_submitted {
                    output.metadata["final_answer_submitted"] = true.into();
                }
                answer_submitted
            }
            Err(reason) => {
                output.ok = false;
                output.summary = "execution disposition refused".into();
                output.model_content = reason;
                output.metadata["execution_disposition_accepted"] = false.into();
                if report.kind == ExecutionDispositionKind::ReadyForReview {
                    output.metadata["readiness_gaps"] = readiness_gaps.into();
                    output.metadata["verified_task_completion_required"] =
                        self.state.autonomous_require_verified_completion.into();
                }
                false
            }
        }
    }

    /// An ordinary reply may carry an explicit withdrawal of untouched model
    /// proposals. Native verification and check history remain independent.
    fn can_retire_drafts_with_reply(
        &self,
        task: &crate::task::TaskRecord,
        turn: &ActiveTurn,
        report: &ExecutionDispositionReport,
    ) -> bool {
        let execution = &turn.execution;
        let proposals = &task.anchor.validation_checks;
        if self.state.autonomous_require_verified_completion
            || task.anchor.completion_policy
                != crate::task::TaskCompletionPolicy::OperatorClosureOnly
            || !task.anchor.acceptance_criteria.is_empty()
            || proposals.is_empty()
            || execution.validation_association_overflow
        {
            return false;
        }
        let projected = execution.project_validation_checks(proposals);
        let mut active = projected.iter().filter(|row| !row.detached);
        if active.clone().count() != proposals.len() || !active.all(unobserved_draft) {
            return false;
        }
        let Some(output) = turn
            .turn_frame
            .steps
            .iter()
            .rev()
            .find_map(|step| match step {
                TurnFrameStep::ToolResult { output, .. }
                    if output.tool_name == "verify.run"
                        && output.ok
                        && output.metadata["verification_identity_stable"] == true =>
                {
                    Some(output)
                }
                _ => None,
            })
        else {
            return false;
        };
        let Some(facts) = output.native_execution_facts() else {
            return false;
        };
        let mut current_recipes = execution.verifications.iter().filter(|fact| {
            fact.source_tool_name == "verify.run" && execution.is_current_exact_evidence(fact)
        });
        let cited = if report.evidence_call_ids.is_empty() {
            current_recipes.clone().count() == 1
        } else {
            report.evidence_call_ids.contains(&output.call_id)
        };
        cited
            && facts.may_mutate_workspace() == Some(false)
            && facts.observation_window_ms().is_some()
            && output.artifact_ref.is_some()
            && current_recipes.any(|fact| {
                fact.evidence_ref == output.artifact_ref
                    && fact.observation_window_ms == facts.observation_window_ms()
                    && fact
                        .recipe_observation
                        .as_ref()
                        .is_some_and(|recipe| facts.verification_probe() == Some(&recipe.probe))
            })
    }

    pub(super) fn active_execution_deadline(&self) -> Option<tokio::time::Instant> {
        self.state.turn.as_ref().and_then(|turn| {
            (turn.turn_state != TurnState::Committing)
                .then_some(turn.autonomous_deadline)
                .flatten()
        })
    }

    pub(super) async fn expire_active_execution(&mut self) -> bool {
        if !self
            .active_execution_deadline()
            .is_some_and(|deadline| deadline <= tokio::time::Instant::now())
        {
            return false;
        }
        // Disarm before cleanup so an unresolved resource cannot retrigger
        // the same cancellation or advance authority twice.
        self.state
            .turn
            .as_mut()
            .expect("active deadline")
            .autonomous_deadline = None;
        if self.state.effect_commit.is_some() || self.input_commit_in_progress() {
            self.state.commit_interrupt = Some(TurnCancellationReason::Deadline);
            return true;
        }
        if self.defer_task_note_interrupt(Some(TurnCancellationReason::Deadline)) {
            return true;
        }
        if let Err(error) = Box::pin(self.cancel_turn(TurnCancellationReason::Deadline, None)).await
        {
            self.require_effect_recovery(format!("autonomous deadline cleanup failed: {error}"))
                .await;
        }
        true
    }

    pub(super) async fn record_autonomous_stop(
        &mut self,
        reason: AutonomousStopReason,
        report: Option<ExecutionDispositionReport>,
    ) -> AgentResult<()> {
        let Some(task_id) = self.state.task_id else {
            return Ok(());
        };
        let reason = if reason == AutonomousStopReason::DecisionBudget
            && self
                .state
                .autonomous_budgets
                .get(&task_id)
                .is_some_and(|budget| {
                    budget.decisions_used < budget.decision_limit
                        && budget.decisions_used >= self.decision_round_limit()
                }) {
            AutonomousStopReason::HandoffReserve
        } else {
            reason
        };
        if let Some(b) = self.state.autonomous_budgets.get_mut(&task_id) {
            b.stop_reason = Some(reason);
        }
        self.sync_autonomous_budget();
        let Some(turn) = self.state.turn.as_ref() else {
            return Ok(());
        };
        let budget = turn.execution.autonomous_budget.as_deref();
        self.core
            .emit_event_durable(RuntimeEvent::AutonomousExecutionStopped {
                task_id,
                turn_id: turn.turn_id,
                reason,
                model_report: report.map(Box::new),
                decisions_used: budget.map_or(turn.model_round, |b| b.decisions_used),
                decision_limit: budget
                    .map_or(self.services.max_tool_rounds(), |b| b.decision_limit),
                reviews_used: budget.map_or(0, |b| b.reviews_used),
            })
            .await
    }

    fn ordinary_suite_receipt(
        &self,
        task_id: TaskId,
        scope: Option<&agent_contracts::TaskVerificationView>,
    ) -> Option<OrdinarySuiteReceipt> {
        let task = self.state.tasks.get(task_id)?;
        let turn = self.state.turn.as_ref()?;
        if self.state.autonomous_require_verified_completion
            || task.anchor.completion_policy
                != crate::task::TaskCompletionPolicy::OperatorClosureOnly
            || !task.anchor.acceptance_criteria.is_empty()
            || !task.anchor.validation_checks.is_empty()
        {
            return None;
        }
        if let Some(scope) = scope {
            if scope.requested_recipes().next().is_some() {
                return scope
                    .requested_recipes()
                    .any(|row| row.state != agent_contracts::VerificationProgressState::Current)
                    .then_some(OrdinarySuiteReceipt::OpenRequestedChecks);
            }
            if scope.has_deferred_recipe_scope() {
                return None;
            }
        }
        if turn
            .execution
            .verifications
            .iter()
            .any(|row| turn.execution.is_current_exact_evidence(row))
        {
            return None;
        }
        let result = suite_result_after_edit(&turn.turn_frame)?;
        let row = turn
            .execution
            .verifications
            .iter()
            .rev()
            .find(|row| row.recipe_observation.is_some())?;
        if row.ok != result
            || row.directive_revision != turn.execution.directive_revision
            || row.anchor_revision != turn.execution.verification.spec_revision
        {
            return None;
        }
        let current = turn.execution.verification_fact_basis_is_current(row);
        match (row.ok, current) {
            (true, true) => Some(OrdinarySuiteReceipt::CurrentPass),
            (true, false) => Some(OrdinarySuiteReceipt::StalePass),
            (false, true)
                if row
                    .recipe_observation
                    .as_ref()
                    .is_some_and(|obs| obs.source_read_only) =>
            {
                Some(OrdinarySuiteReceipt::CurrentFailure)
            }
            _ => None,
        }
    }

    async fn ordinary_read_review_basis(
        &self,
        task_id: TaskId,
        answer: &str,
    ) -> Option<ReadReviewBasis> {
        let task = self.state.tasks.get(task_id)?;
        let turn = self.state.turn.as_ref()?;
        if self.state.autonomous_require_verified_completion
            || task.anchor.completion_policy
                != crate::task::TaskCompletionPolicy::OperatorClosureOnly
            || !task.anchor.acceptance_criteria.is_empty()
            || !task.anchor.validation_checks.is_empty()
            || !task.anchor.open_loops.is_empty()
        {
            return None;
        }
        let mut reads = std::collections::BTreeMap::new();
        for step in &turn.turn_frame.steps {
            let TurnFrameStep::ToolResult { output, facts, .. } = step else {
                continue;
            };
            if report_control(&output.tool_name) {
                continue;
            }
            let facts = facts.as_deref()?;
            if !output.ok || facts.may_mutate_workspace() != Some(false) {
                return None;
            }
            if output.tool_name == "fs.read" {
                for touch in facts.resource_touches() {
                    let revision = touch.revision.as_ref()?;
                    agent_contracts::file_body_identity(&touch.path, revision)?;
                    reads.insert(touch.path.clone(), revision.clone());
                }
            }
        }
        if reads.len() > 8 || !reads.keys().any(|path| answer.contains(path)) {
            return None;
        }
        let workspace = self.services.artifact_workspace()?;
        let oracle = self.services.resource_version_oracle()?;
        let root = workspace.root().to_owned();
        let source = tokio::time::timeout(super::revalidation::REVALIDATION_TIMEOUT, async {
            for (path, version) in &reads {
                if oracle.revision(path).await.ok().flatten().as_ref() != Some(version) {
                    return None;
                }
            }
            tokio::task::spawn_blocking(move || {
                agent_workspace::Workspace::project_source_digest(&root)
            })
            .await
            .ok()?
            .ok()
        })
        .await
        .ok()??;
        Some(ReadReviewBasis {
            anchor_revision: task.anchor.revision,
            directive_revision: turn.execution.directive_revision,
            workspace_revision: turn.execution.workspace_revision,
            source,
            reads,
        })
    }

    async fn cited_suite_source_matches(&self, report: &ExecutionDispositionReport) -> bool {
        let Some(turn) = self.state.turn.as_ref() else {
            return false;
        };
        let citation = turn
            .turn_frame
            .steps
            .iter()
            .rev()
            .find_map(|step| match step {
                TurnFrameStep::ToolResult {
                    output,
                    facts: Some(f),
                    ..
                } if output.tool_name == "verify.run" && f.verification_probe().is_some() => {
                    Some((output, f))
                }
                _ => None,
            });
        let Some((out, facts)) = citation else {
            return false;
        };
        if !out.ok
            || !report.evidence_call_ids.contains(&out.call_id)
            || !facts.invocation().is_some_and(|i| {
                i.identity.call_id == out.call_id
                    && i.identity.turn_id == turn.turn_id
                    && i.identity.task_id == self.state.task_id
            })
            || !facts.process_outcome().is_some_and(|p| {
                p.state == agent_contracts::ExecutionProcessState::Exited
                    && p.exit_code == Some(0)
                    && p.success == Some(true)
                    && !p.output_pending
            })
        {
            return false;
        }
        let Some(observed) = facts.verification_source_digest() else {
            return false;
        };
        let Some(root) = self.services.verification_source_root() else {
            return false;
        };
        let root = root.to_owned();
        let source_scope = facts.verification_source_scope();
        matches!(tokio::time::timeout(super::revalidation::REVALIDATION_TIMEOUT,
            tokio::task::spawn_blocking(move||agent_workspace::Workspace::verification_source_digest(&root, source_scope))).await,Ok(Ok(Ok(current))) if current==observed)
    }

    async fn refresh_reply_recipe_sources(
        &mut self,
        scopes: std::collections::HashSet<agent_contracts::VerificationSourceScope>,
    ) {
        let sources = super::revalidation::scan_recipe_sources(
            self.services.verification_source_root(),
            scopes,
            tokio::time::Instant::now() + super::revalidation::REVALIDATION_TIMEOUT,
            super::RecipeScanWait::UntilDeadline,
        )
        .await;
        if let Some(turn) = self.state.turn.as_mut() {
            for (scope, digest) in sources {
                turn.execution.revalidate_recipe_sources(scope, digest);
            }
        }
    }

    async fn stop_unconfirmed_reply(&mut self, message: String) {
        if let Some(reason) = self.autonomous_admission_stop_reason(false) {
            self.stop_autonomous_without_answer(reason, message).await;
        } else {
            let _ = self
                .core
                .emit_event(RuntimeEvent::Failure {
                    class: RuntimeFailureClass::Runtime,
                    retryable: false,
                    message,
                })
                .await;
            self.settle_failed_turn(RuntimeFailureClass::Runtime, false)
                .await;
        }
    }

    /// An earlier receipt cannot substantiate a new write. Give the model
    /// one chance to correct the statement or do permitted work, never
    /// issue a write here or automatically replay an uncertain operation.
    pub(super) async fn check_handoff_claim(
        &mut self,
        content: &str,
        retry: Option<&mpsc::Sender<OperationCompletion>>,
    ) -> bool {
        if let Some(issue) = self.unsupported_delivery_claim(content).await {
            if let Some(op_tx) = retry
                && !self.state.recovery_required
                && self.autonomous_admission_stop_reason(false).is_none()
                && self
                    .state
                    .turn
                    .as_ref()
                    .is_some_and(|t| self.handoff_decisions_used(t) < self.decision_round_limit())
                && let Some(turn) = self.state.turn.as_mut()
                && turn.reply_evidence.disputed_receipt.is_none()
                && turn.reply_evidence.disputed_output.is_none()
                && turn.pending_tools.is_empty()
            {
                turn.reply_evidence.disputed_receipt = Some(issue);
                self.advance_turn(op_tx).await;
            } else {
                self.stop_unconfirmed_reply(issue).await;
            }
            return true;
        }
        let Some(path) = self.unsupported_handoff_write(content) else {
            return false;
        };
        if let Some(op_tx) = retry
            && self.autonomous_admission_stop_reason(false).is_none()
            && self
                .state
                .task_id
                .and_then(|id| self.state.autonomous_budgets.get(&id))
                .is_some_and(|b| b.reviews_used < b.review_limit)
            && let Some(turn) = self.state.turn.as_mut()
            && turn.reply_evidence.disputed_output.is_none()
            && !turn.turn_frame.steps.iter().any(|step| {
                matches!(step,
                TurnFrameStep::ToolResult{output,..} if output.may_mutate_workspace())
            })
        {
            turn.reply_evidence.disputed_output = Some(path);
            self.advance_turn(op_tx).await;
        } else {
            self.stop_unconfirmed_reply(format!(
                "This turn has no confirmed write receipt for {}. The reported update was withheld.",
                serde_json::json!(path)
            )).await;
        }
        true
    }

    /// Recheck after the turn-end checkpoint and maintenance barriers, before
    /// issuing an assistant observation or naming its sealed evidence.
    pub(super) async fn stop_publication_if_evidence_unconfirmed(&mut self) -> bool {
        if let Some(turn) = self.state.turn.as_ref() {
            let scopes = turn
                .reply_evidence
                .receipt_scopes()
                .chain(
                    turn.suite_reply_basis
                        .as_ref()
                        .map(model::SuiteReplyBasis::source_scope),
                )
                .collect::<std::collections::HashSet<_>>();
            if !scopes.is_empty() {
                self.refresh_reply_recipe_sources(scopes).await;
                self.recheck_suite_reply_basis();
                if let Some(turn) = self.state.turn.as_mut() {
                    turn.reply_evidence.recheck_receipts(&turn.execution);
                }
            }
        }
        self.recheck_reply_files().await;
        let Some(message) = self.unconfirmed_reply_message() else {
            return false;
        };
        self.stop_unconfirmed_reply(message).await;
        true
    }

    pub(super) fn review_non_autonomous_reply_evidence<'a>(
        &'a mut self,
        op_tx: &'a mpsc::Sender<OperationCompletion>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>> {
        Box::pin(async move {
            if self.autonomous_enabled() {
                return false;
            }
            let has_checks = self
                .state
                .turn
                .as_ref()
                .is_some_and(|turn| turn.reply_evidence.has_reply_checks());
            if !has_checks {
                return false;
            }
            let files_changed = self.recheck_reply_files().await;
            let Some(message) = self.unconfirmed_reply_message() else {
                return false;
            };
            let within_rounds = self
                .state
                .turn
                .as_ref()
                .is_some_and(|turn| turn.model_round < self.decision_round_limit());
            let indirect_replan = within_rounds
                && self
                    .state
                    .turn
                    .as_mut()
                    .is_some_and(|turn| turn.reply_evidence.claim_indirect_replan());
            if (files_changed || indirect_replan) && within_rounds {
                self.advance_turn(op_tx).await;
            } else {
                self.stop_unconfirmed_reply(message).await;
            }
            true
        })
    }

    /// true means this final was consumed by a review/failure; false lets
    /// the caller use the existing ordinary-final commit path.
    pub(super) fn review_autonomous_final<'a>(
        &'a mut self,
        content: &'a str,
        response_state: Option<&'a agent_contracts::ModelResponseState>,
        op_tx: &'a mpsc::Sender<OperationCompletion>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>> {
        Box::pin(async move {
            if !self.autonomous_enabled() {
                return false;
            }
            let Some(task_id) = self.state.task_id else {
                return false;
            };
            let (mut report, final_answer_taken) = self
                .state
                .turn
                .as_mut()
                .and_then(|turn| turn.autonomous_report.take())
                .filter(|bound| self.execution_report_is_current(bound))
                .map(|bound| (Some(bound.report), bound.final_answer_taken))
                .unwrap_or_default();
            // An operator can edit while the model is producing its final.
            let Some(turn) = self.state.turn.as_ref() else {
                return false;
            };
            self.refresh_reply_recipe_sources(turn.execution.recipe_source_scopes(false))
                .await;
            let suite_changed = self.recheck_suite_reply_basis();
            let receipts_changed = self
                .state
                .turn
                .as_mut()
                .is_some_and(|turn| turn.reply_evidence.recheck_receipts(&turn.execution));
            let files_changed = self.recheck_reply_files().await;
            if let Some(message) = self.unconfirmed_reply_message() {
                let admission_ok = self.autonomous_admission_stop_reason(false).is_none();
                let indirect_replan = admission_ok
                    && self
                        .state
                        .turn
                        .as_mut()
                        .is_some_and(|turn| turn.reply_evidence.claim_indirect_replan());
                if (suite_changed || receipts_changed || files_changed || indirect_replan)
                    && admission_ok
                {
                    // Offer the model one normal decision with the missing
                    // evidence identified. A second plain final cannot clear
                    // an unresolved obligation or spend the rest of the
                    // budget just by repeating the earlier answer.
                    if files_changed && !final_answer_taken {
                        self.queue_reply_source_refresh();
                    }
                    self.advance_turn(op_tx).await;
                } else {
                    self.stop_unconfirmed_reply(message).await;
                }
                return true;
            }
            if self.check_handoff_claim(content, Some(op_tx)).await {
                return true;
            }
            let Some(turn) = self.state.turn.as_ref() else {
                return false;
            };
            let unresolved_procedure = self.unresolved_procedural_verification();
            if turn.suite_reply_basis.is_some() && !unresolved_procedure {
                let reason = match turn.model_finalization {
                    Some(crate::surface::TextOnlyFinalizationReason::DecisionBudgetExhausted) => {
                        AutonomousStopReason::DecisionBudget
                    }
                    Some(crate::surface::TextOnlyFinalizationReason::LastProviderRequest) => {
                        AutonomousStopReason::CumulativeBudget
                    }
                    Some(crate::surface::TextOnlyFinalizationReason::AuthorityGrantExhausted) => {
                        AutonomousStopReason::AuthorityBoundary
                    }
                    Some(crate::surface::TextOnlyFinalizationReason::CompletionRepairTerminal) => {
                        AutonomousStopReason::CompletionRepair
                    }
                    _ => AutonomousStopReason::ModelReadyForReview,
                };
                if self.record_autonomous_stop(reason, None).await.is_err() {
                    self.require_effect_recovery(
                        "suite observation reply audit could not be committed".into(),
                    )
                    .await;
                    self.settle_failed_turn(RuntimeFailureClass::Runtime, false)
                        .await;
                    return true;
                }
                return false;
            }
            let scope = self.state.tasks.get(task_id).and_then(|task| {
                let (directive, prior) = turn.verification_directives(task);
                crate::task::project_task_verification(
                    task,
                    &turn.execution,
                    self.services.verification_coverage_declarations(),
                    directive,
                    prior,
                    self.services.verification_recipe_probes(),
                    Some(turn.turn_id),
                )
            });
            // Preserve the historical process result, but do not fast-close a
            // ready report on a cited capture whose source is no longer current.
            let stale_report = report
                .as_ref()
                .is_some_and(|r| cites_invalidated_pass(turn, r));
            let stale_final_answer = stale_report && final_answer_taken;
            if stale_report {
                report = None;
            }
            let scope = scope.as_deref();
            let mut suite = self.ordinary_suite_receipt(task_id, scope);
            if matches!(suite, Some(OrdinarySuiteReceipt::StalePass))
                && let Some(r) = report.as_ref()
                && self.cited_suite_source_matches(r).await
            {
                suite = Some(OrdinarySuiteReceipt::CurrentPass);
            }
            let budget = self.state.autonomous_budgets.get(&task_id);
            if unresolved_procedure
                && report
                    .as_ref()
                    .is_some_and(|r| r.kind == ExecutionDispositionKind::ReadyForReview)
            {
                report = None;
            }
            let material_gap = unresolved_procedure
                || matches!(suite, Some(OrdinarySuiteReceipt::OpenRequestedChecks))
                || self.state.turn.as_ref().is_some_and(|turn| {
                    crate::prompt::latest_reported_suite(&turn.turn_frame, scope)
                        .is_some_and(|suite| !suite.evidence.coverage_questions(content).is_empty())
                        || turn.execution.comparisons.as_ref().is_some_and(|h| {
                            h.rows.iter().any(|r| {
                                r.directive_revision == turn.execution.directive_revision
                                    && h.intent_needs_review(r, Some(&turn.turn_frame.user_message))
                            })
                        })
                });
            let transport = self.services.model_transport();
            let mut feedback = transport
                .cumulative_budget_feedback()
                .map(|f| f.sanitized());
            let plain_handoff_reply = report.is_none()
                && !stale_report
                && !material_gap
                && suite.is_none()
                && !content.trim().is_empty()
                && self.received_read_only_handoff();
            if (report.is_some() || plain_handoff_reply)
                && feedback
                    .as_ref()
                    .is_some_and(|f| f.state != agent_contracts::CumulativeBudgetState::Current)
            {
                let cancel = CancellationToken::new();
                if let Ok(Some(f)) = tokio::time::timeout(
                    std::time::Duration::from_millis(220),
                    transport.refresh_closeout_budget(&cancel),
                )
                .await
                {
                    feedback = Some(f.sanitized());
                }
                cancel.cancel();
            }
            // Do not turn a model-selected, nonempty reply into a new draft
            // when no settled request remains for the discretionary review.
            let no_review_slot =
                plain_handoff_reply && feedback.clone().is_some_and(Self::no_handoff_review_slot);
            let tight_input = feedback.is_some_and(|f| {
                // No current ledger capacity is a reason to avoid a discretionary
                // extra call on an already authored, evidenced final, never to
                // treat an unknown usage reservation as settled.
                if f.state != agent_contracts::CumulativeBudgetState::Current {
                    return true;
                }
                f.snapshot.is_some_and(|s| {
                    s.unknown_requests == 0
                        && !s.admission_closed
                        && (s.remaining_forwards() <= agent_contracts::CLOSEOUT_REQUEST_HEADROOM
                            || s.input_remaining().is_some_and(|left| {
                                s.observed_input_reservation_peak > 0
                                    && left <= s.observed_input_reservation_peak.saturating_mul(2)
                            }))
                })
            });
            let tail_decisions = budget.is_some_and(|b| {
                self.decision_round_limit().saturating_sub(b.decisions_used)
                    <= agent_contracts::CLOSEOUT_REQUEST_HEADROOM as usize
            });
            // Optional review must leave room for the review and its final.
            // A material evidence gap still gets the ordinary bounded review.
            if report
                .as_ref()
                .is_some_and(|report| report.kind == ExecutionDispositionKind::ReadyForReview)
                && suite.is_some()
                && (material_gap
                    || !(tight_input || tail_decisions)
                    || !matches!(suite, Some(OrdinarySuiteReceipt::CurrentPass)))
                && budget.is_some_and(|budget| {
                    budget.reviews_used == 0
                        && budget.review_limit > 0
                        && self
                            .decision_round_limit()
                            .saturating_sub(budget.decisions_used)
                            >= if material_gap { 1 } else { 3 }
                })
            {
                report = None;
            }
            let read_review = if !stale_final_answer
                && report.is_none()
                && suite.is_none()
                && budget.is_some_and(|b| b.reviews_used < b.review_limit)
            {
                self.ordinary_read_review_basis(task_id, content).await
            } else {
                None
            };
            let repeated_read_review = read_review.as_ref().is_some_and(|basis| {
                self.state
                    .turn
                    .as_ref()
                    .and_then(|turn| turn.autonomous_read_review.as_ref())
                    == Some(basis)
            });
            // A reviewed plain reply can deliver against current evidence.
            // No model disposition or durable Task closure is synthesized.
            let deliver_reviewed_reply = !stale_final_answer
                && !unresolved_procedure
                && report.is_none()
                && (matches!(suite, Some(OrdinarySuiteReceipt::CurrentPass))
                    || repeated_read_review)
                && budget.is_some_and(|budget| budget.reviews_used > 0)
                && self
                    .state
                    .turn
                    .as_ref()
                    .is_some_and(|turn| turn.autonomous_review_pending);
            let evidence_already_reviewed_under_budget = !stale_final_answer
                && !material_gap
                && report.is_none()
                && self.report_only_directive().is_some()
                && self.state.tasks.get(task_id).is_some_and(|task| {
                    task.anchor.open_loops.is_empty()
                        && task.anchor.acceptance_criteria.is_empty()
                        && task.anchor.validation_checks.is_empty()
                        && task.anchor.completion_policy
                            == crate::task::TaskCompletionPolicy::OperatorClosureOnly
                        && !self.state.autonomous_require_verified_completion
                })
                && transport
                    .cumulative_budget_feedback()
                    .is_some_and(|feedback| {
                        self.review_parent_has_no_room_for_optional_repeat(&feedback.sanitized())
                    });
            let requested_continue = report
                .as_ref()
                .is_some_and(|report| report.kind == ExecutionDispositionKind::Continue);
            let explicit_continue = requested_continue && self.continue_has_new_work();
            let now = now_ms();
            let boundary = self
                .state
                .turn
                .as_ref()
                .and_then(|turn| turn.model_finalization)
                .and_then(|reason| {
                    Some(match reason {
                        crate::surface::TextOnlyFinalizationReason::CompletionRepairTerminal => {
                            AutonomousStopReason::CompletionRepair
                        }
                        crate::surface::TextOnlyFinalizationReason::AuthorityGrantExhausted => {
                            AutonomousStopReason::AuthorityBoundary
                        }
                        crate::surface::TextOnlyFinalizationReason::DecisionBudgetExhausted => {
                            AutonomousStopReason::DecisionBudget
                        }
                        crate::surface::TextOnlyFinalizationReason::LastProviderRequest => {
                            AutonomousStopReason::CumulativeBudget
                        }
                        crate::surface::TextOnlyFinalizationReason::SuiteObservationReply => {
                            return None;
                        }
                    })
                });
            let reason = boundary.or_else(|| match self.state.autonomous_budgets.get(&task_id) {
                None => Some(AutonomousStopReason::BudgetRecoveryRequired),
                Some(b) if now < b.observed_at_ms || now >= b.deadline_ms => {
                    Some(AutonomousStopReason::Deadline)
                }
                Some(b) if b.decisions_used >= self.decision_round_limit() => {
                    Some(AutonomousStopReason::DecisionBudget)
                }
                Some(_) if no_review_slot => Some(AutonomousStopReason::CumulativeBudget),
                Some(_) if deliver_reviewed_reply || evidence_already_reviewed_under_budget => {
                    Some(AutonomousStopReason::ModelReadyForReview)
                }
                Some(_) => report.as_ref().and_then(|r| match r.kind {
                    ExecutionDispositionKind::Continue => None,
                    ExecutionDispositionKind::ReadyForReview => {
                        Some(AutonomousStopReason::ModelReadyForReview)
                    }
                    ExecutionDispositionKind::NeedsUserInput => {
                        Some(AutonomousStopReason::ModelNeedsUserInput)
                    }
                    ExecutionDispositionKind::Blocked => Some(AutonomousStopReason::ModelBlocked),
                }),
            });
            let reason = reason.or_else(|| {
                self.state
                    .autonomous_budgets
                    .get(&task_id)
                    .filter(|b| !explicit_continue && b.reviews_used >= b.review_limit)
                    .map(|_| AutonomousStopReason::FinalReviewLimit)
            });
            if let Some(reason) = reason {
                if self.record_autonomous_stop(reason, report).await.is_err() {
                    self.require_effect_recovery(
                        "autonomous stop audit could not be committed".into(),
                    )
                    .await;
                    self.settle_failed_turn(RuntimeFailureClass::Runtime, false)
                        .await;
                    return true;
                }
                if stale_final_answer || unresolved_procedure {
                    let class = match reason {
                        AutonomousStopReason::FinalReviewLimit
                        | AutonomousStopReason::DecisionBudget
                        | AutonomousStopReason::CumulativeBudget
                        | AutonomousStopReason::Deadline => RuntimeFailureClass::RunBudget,
                        _ => RuntimeFailureClass::Runtime,
                    };
                    let message = if unresolved_procedure {
                        "The requested conditional verification still lacks a required result. The task remains open."
                    } else {
                        "The submitted answer's verification no longer applies to the current source. Recheck the source before submitting an answer."
                    };
                    let _ = self
                        .core
                        .emit_event(RuntimeEvent::Failure {
                            class,
                            retryable: false,
                            message: message.into(),
                        })
                        .await;
                    self.settle_failed_turn(class, false).await;
                    return true;
                }
                return false;
            }
            let mut b = self
                .state
                .autonomous_budgets
                .get(&task_id)
                .expect("checked live budget")
                .clone();
            if !explicit_continue {
                b.reviews_used += 1;
            }
            b.observed_at_ms = b.observed_at_ms.max(now);
            let (review, limit, used) = (b.reviews_used, b.review_limit, b.decisions_used);
            if let Err(error) = self.install_autonomous_budget(task_id, b).await {
                self.fail_round_preparation("autonomous_review_budget", error)
                    .await;
                return true;
            }
            let anchor_revision = self
                .state
                .tasks
                .get(task_id)
                .map(|t| t.anchor.revision)
                .unwrap_or_default();
            let turn = self.state.turn.as_mut().expect("active turn");
            turn.autonomous_review_pending = !explicit_continue;
            turn.autonomous_read_review = read_review;
            turn.turn_frame.push_model_response(
                content.to_owned(),
                Vec::new(),
                response_state.cloned(),
            );
            if !explicit_continue && !content.trim().is_empty() {
                turn.note_route_review();
            }
            if requested_continue {
                turn.autonomous_continue_cursor = Some(ContinueCursor {
                    steps: turn.turn_frame.steps.len(),
                    anchor_revision,
                    directive_revision: turn.execution.directive_revision,
                });
            }
            let event = if explicit_continue {
                RuntimeEvent::AutonomousExecutionContinued {
                    task_id,
                    turn_id: turn.turn_id,
                    decisions_used: used,
                    decision_limit: self.decision_round_limit(),
                }
            } else {
                RuntimeEvent::AutonomousExecutionReviewed {
                    task_id,
                    turn_id: turn.turn_id,
                    review,
                    review_limit: limit,
                    decisions_used: used,
                }
            };
            if let Err(error) = self.core.emit_event_durable(event).await {
                self.require_effect_recovery(format!("autonomous review audit failed: {error}"))
                    .await;
                self.settle_failed_turn(RuntimeFailureClass::Runtime, false)
                    .await;
                return true;
            }
            self.advance_turn(op_tx).await;
            true
        })
    }
}

#[cfg(test)]
mod feedback_tests {
    #[test]
    fn coverage_review_uses_the_latest_exited_suite_after_a_confirmed_edit() {
        use super::*;
        use agent_contracts::{
            ArgumentDigest, ContentDigest, ExecutionProcessOutcome, ExecutionProcessState,
            NativeInvocation, ToolExecutionFacts, VerificationProbe,
        };

        let mut frame = TurnFrame::default();
        let output = |tool_name: &str| ToolOutput {
            call_id: format!("test-{tool_name}"),
            tool_name: tool_name.into(),
            ok: true,
            summary: String::new(),
            model_content: String::new(),
            artifact_ref: None,
            metadata: serde_json::json!({}),
        };
        let push_edit = |frame: &mut TurnFrame| {
            frame.push_tool_result(
                output("fs.write"),
                None,
                ToolExecutionFacts::from_resource_touches([("src/lib.rs", Some("new".into()))])
                    .with_mutation_bound(true),
            );
        };
        let mut native = ToolExecutionFacts::empty()
            .with_process_outcome(ExecutionProcessOutcome {
                state: ExecutionProcessState::Exited,
                exit_code: Some(0),
                success: Some(true),
                output_pending: false,
            })
            .with_invocation(Some(NativeInvocation {
                identity: ToolOperationIdentity {
                    run_id: RunId::new(),
                    task_id: Some(TaskId::new()),
                    turn_id: TurnId::new(),
                    scope_id: None,
                    operation_id: OperationId::new(),
                    generation: 1,
                    call_id: "project-check".into(),
                    tool_name: "verify.run".into(),
                    argument_digest: ArgumentDigest::from_json(
                        &serde_json::json!({"recipe_id":"test"}),
                    ),
                },
                resolved_program: "runtime".into(),
                cwd: ".".into(),
                paths_partial: false,
            }));
        let suite = native
            .clone()
            .with_verification_probe(VerificationProbe {
                recipe_id: "test".into(),
                recipe_revision: "1".into(),
                definition_digest: "example".into(),
            })
            .with_verification_source_digest(Some(ContentDigest::sha256_bytes(b"checked")));
        let push_result = |frame: &mut TurnFrame, tool: &str, facts: ToolExecutionFacts| {
            frame.push_tool_result(output(tool), None, facts);
        };
        push_result(&mut frame, "verify.run", suite.clone());
        assert_eq!(suite_result_after_edit(&frame), None);
        push_edit(&mut frame);
        assert_eq!(suite_result_after_edit(&frame), None);
        push_result(&mut frame, "verify.run", suite.clone());
        assert_eq!(suite_result_after_edit(&frame), Some(true));
        let mut invocation = native.invocation().unwrap().clone();
        invocation.identity.tool_name = "process.run".into();
        native = native.with_invocation(Some(invocation));
        push_result(&mut frame, "process.run", native);
        assert_eq!(suite_result_after_edit(&frame), Some(true));
        let mut failed = output("verify.run");
        failed.ok = false;
        frame.push_tool_result(
            failed,
            None,
            suite.with_process_outcome(ExecutionProcessOutcome {
                state: ExecutionProcessState::Exited,
                exit_code: Some(1),
                success: Some(false),
                output_pending: false,
            }),
        );
        assert_eq!(suite_result_after_edit(&frame), Some(false));
        push_edit(&mut frame);
        assert_eq!(suite_result_after_edit(&frame), None);
    }

    #[test]
    fn compound_retirement_preserves_observed_and_runtime_bound_checks() {
        use super::unobserved_draft;
        use agent_contracts::{ContextItemId, ValidationCheckView, ValidationObservationView};

        let draft = ValidationCheckView::default();
        assert!(unobserved_draft(&draft));
        assert!(!unobserved_draft(&ValidationCheckView {
            observation: Some(ValidationObservationView::default()),
            ..draft.clone()
        }));
        assert!(!unobserved_draft(&ValidationCheckView {
            prior_observation: Some(ValidationObservationView::default()),
            ..draft.clone()
        }));
        let mut bound = draft;
        bound.proposal.runtime_target = Some(ContextItemId::new());
        assert!(!unobserved_draft(&bound));
    }
    use super::*;
    use agent_contracts::*;

    #[test]
    fn final_answer_requires_the_original_model_arguments_and_current_admitted_identity() {
        let scope = (RunId::new(), TaskId::new(), TurnId::new());
        let report = ExecutionDispositionReport {
            kind: ExecutionDispositionKind::ReadyForReview,
            reason: "control claim".into(),
            blocker: None,
            evidence_call_ids: vec![],
        };
        let call = ToolCall {
            id: "finish".into(),
            name: "task.manage".into(),
            arguments: serde_json::json!({
                "base_anchor_revision":2,"execution_disposition":report,"final_answer":"  actual answer\n"
            }),
        };
        let id = ToolOperationIdentity {
            run_id: scope.0,
            task_id: Some(scope.1),
            turn_id: scope.2,
            scope_id: None,
            operation_id: OperationId::new(),
            generation: 1,
            call_id: call.id.clone(),
            tool_name: call.name.clone(),
            argument_digest: ArgumentDigest::from_json(&call.arguments),
        };
        let out = ToolOutput {
            call_id: call.id.clone(),
            tool_name: call.name.clone(),
            ok: true,
            summary: "claim".into(),
            model_content: "handler text".into(),
            artifact_ref: None,
            metadata: serde_json::json!({"final_answer":"handler-authored reply"}),
        };
        let mut frame = TurnFrame::default();
        frame.push_tool_calls(vec![call.clone()]);
        let check = |admitted, revision, r: &ExecutionDispositionReport| {
            submitted_disposition_answer(&frame, scope, &out, admitted, revision, r)
        };
        assert_eq!(
            check(Some(&id), 2, &report)
                .unwrap()
                .as_ref()
                .map(|submission| submission.text.as_str()),
            Some("  actual answer\n")
        );
        let wrong_digest = ToolOperationIdentity {
            argument_digest: ArgumentDigest::from_json(&serde_json::json!({})),
            ..id.clone()
        };
        let wrong_turn = ToolOperationIdentity {
            turn_id: TurnId::new(),
            ..id.clone()
        };
        assert!(check(None, 2, &report).is_err());
        assert!(check(Some(&wrong_digest), 2, &report).is_err());
        assert!(check(Some(&wrong_turn), 2, &report).is_err());
        assert!(check(Some(&id), 3, &report).is_err());
        assert!(
            check(
                Some(&id),
                2,
                &ExecutionDispositionReport {
                    kind: ExecutionDispositionKind::NeedsUserInput,
                    ..report.clone()
                }
            )
            .is_err()
        );
        let mut only_report = call;
        only_report
            .arguments
            .as_object_mut()
            .unwrap()
            .remove("final_answer");
        let mut fresh = TurnFrame::default();
        fresh.push_tool_calls(vec![only_report]);
        assert!(
            submitted_disposition_answer(&fresh, scope, &out, Some(&id), 2, &report)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn unresolved_history_does_not_hide_attribution_or_missing_report() {
        let observation = ValidationObservationView {
            call_id: "latest-check".into(),
            tool_name: "process.run".into(),
            ok: true,
            declared_scope: Some(ValidationScope {
                phase: ValidationPhase::Delivery,
                target: "consumer".into(),
                recheck_of: None,
            }),
            process: Some(ExecutionProcessOutcome {
                state: ExecutionProcessState::Exited,
                exit_code: Some(0),
                success: Some(true),
                output_pending: false,
            }),
            reported: Some(ReportedValidation {
                reports: 1,
                passed: 1,
                positive_passed: 1,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut row = ValidationCheckView {
            observation: Some(observation),
            unresolved: Some(UnresolvedValidationObservation {
                definition: "prior-definition".into(),
                observation: ValidationObservationView {
                    call_id: "earlier-failure".into(),
                    ..Default::default()
                },
                proposal: None,
            }),
            ..Default::default()
        };
        let feedback = readiness_gap_feedback(&row).unwrap();
        assert_eq!(feedback["gap"], "unresolved");
        assert_eq!(feedback["action"], "repair_consumer_evidence");
        assert_eq!(feedback["consumer_gap"], "consumer_unobserved");
        assert_eq!(feedback["unresolved_call_id"], "earlier-failure");
        row.observation.as_mut().unwrap().reported = None;
        assert_eq!(
            readiness_gap_feedback(&row).unwrap()["action"],
            "repair_report_evidence"
        );
        row.observation.as_mut().unwrap().ok = false;
        assert_eq!(
            readiness_gap_feedback(&row).unwrap()["action"],
            "inspect_observed_result"
        );
    }

    #[test]
    fn pending_checker_is_observed_and_terminated_target_needs_binding() {
        let mut row = ValidationCheckView {
            observation: Some(ValidationObservationView {
                call_id: "checker".into(),
                tool_name: "process.run".into(),
                ok: true,
                process: Some(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Running,
                    exit_code: None,
                    success: None,
                    output_pending: true,
                }),
                ..Default::default()
            }),
            basis: Some(ValidationEvidenceBasis {
                origin_world_revision: 0,
                invalidated: None,
                consumer_after: None,
                runtime_target: Some(ValidationRuntimeBasis {
                    status: ValidationRuntimeStatus::Terminated,
                    ..Default::default()
                }),
            }),
            ..Default::default()
        };
        assert_eq!(
            readiness_gap_feedback(&row).unwrap()["action"],
            "observe_existing_invocation"
        );
        row.observation.as_mut().unwrap().process = Some(ExecutionProcessOutcome {
            state: ExecutionProcessState::Exited,
            exit_code: Some(0),
            success: Some(true),
            output_pending: false,
        });
        let feedback = readiness_gap_feedback(&row).unwrap();
        assert_eq!(feedback["action"], "resolve_runtime_binding");
        assert_eq!(feedback["runtime_gap"], "runtime_terminated");
        assert!(
            row.delivery_followup().is_some(),
            "diagnostics never clear the gate"
        );
    }
}
