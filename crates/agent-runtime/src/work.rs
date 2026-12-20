//! Shared long-task submission — the common application-layer entry every
//! client (TUI `/work`, headless `--work`, and future platform clients)
//! drives. The whole flow (task create/resume focus, the `task.manage`
//! surface attach, the first user message) runs inside one serialized actor
//! command, so two clients can never interleave focus and message across
//! tasks (the F07 misdelivery race), and every admission returns a stable
//! receipt keyed by the caller's `client_request_id`.

use agent_contracts::{
    AgentError, AgentResult, RunId, RuntimeEvent, TaskAnchorView, TaskId, TurnId,
};

use crate::RuntimeHandle;
use crate::task::TaskInfo;
pub use agent_platform_protocol::{
    MAX_VERIFICATION_ACTIONS, WorkTurnOutcome, WorkTurnResult, WorkVerificationAction,
    WorkVerificationActionOutcome, WorkVerificationNoLaunch, project_verification_actions,
};

/// Bounded process-lifetime dedup ledger. A retried `client_request_id` older
/// than this window is simply unknown again — the submission is not durable
/// and no cross-restart exactly-once is promised.
pub const MAX_PENDING_WORK_SUBMISSIONS: usize = 256;

/// Add the long-task planning surface without replacing caller-owned demand.
/// This only builds declarative requirements: the actor still owns the CAS,
/// and Core still authorizes every operation. An existing entry is unchanged,
/// including an operator's stronger MustSurface demand. Full sets stay intact.
pub fn with_task_management_requirement(
    entries: &[agent_contracts::ToolSurfaceRequirement],
) -> AgentResult<Option<Vec<agent_contracts::ToolSurfaceRequirement>>> {
    if entries.iter().any(|entry| entry.tool_name == "task.manage") {
        return Ok(None);
    }
    if entries.len() >= agent_contracts::MAX_TASK_TOOL_REQUIREMENTS {
        return Err(agent_contracts::AgentError::InvalidRequest(
            "task tool requirements are at capacity; task.manage preference was not added".into(),
        ));
    }
    let mut desired = entries.to_vec();
    desired.push(agent_contracts::ToolSurfaceRequirement {
        tool_name: "task.manage".into(),
        demand: agent_contracts::ToolSurfaceDemand::PreferSurface,
        reason: "long-task checklist".into(),
    });
    Ok(Some(desired))
}

/// Bound shared with the wire contract so a legal id never trips one bound
/// while passing the other.
pub use agent_platform_protocol::MAX_CLIENT_REQUEST_ID_BYTES;

/// Whether the actor newly admitted and applied this submission, or found the
/// same `client_request_id` with the identical goal already admitted. Neither
/// outcome claims task completion; both return the focused task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkSubmissionDisposition {
    Accepted,
    AlreadyAccepted,
}

/// The stable acceptance receipt for one [`start_long_task`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkSubmission {
    pub disposition: WorkSubmissionDisposition,
    /// The task the goal was atomically applied to.
    pub task_id: TaskId,
    /// The turn accepted with this request, including idempotent replays.
    pub turn_id: TurnId,
    /// `task.manage` could not be attached within the bounded requirement set; the
    /// goal was still applied and the turn still started.
    pub task_manage_notice: Option<String>,
}

/// One admitted submission kept for idempotent-retry matching. Process-local
/// memory, deliberately not checkpoint authority: after a restart the same id
/// is unknown and the caller must query instead of assuming.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorkSubmissionRecord {
    pub(crate) client_request_id: String,
    pub(crate) goal: String,
    pub(crate) task_id: TaskId,
    pub(crate) turn_id: TurnId,
    /// Stable digest of the payload this id was admitted for. Kept so a
    /// conflicting retry can be classified as "same id, different content"
    /// without shipping or comparing the original goal text, and so the
    /// conflict answer stays truthful after the goal itself is no longer the
    /// evaluator (F06: goal text is never the idempotency key).
    pub(crate) payload_digest: String,
}

/// Stable, bounded digest of one submission payload. The identity of a
/// submission is its content, not its goal text as an idempotency key; the
/// digest is what a conflict comparison uses. Delegates to the shared wire
/// implementation so the host and its clients hash identically.
pub(crate) use agent_platform_protocol::submission_payload_digest;

/// What the runtime's own ledger can testify about one `client_request_id`
/// (PLATFORM-1 / F06). Every variant is a fact about evidence, never an
/// instruction: `Unknown` proves nothing in either direction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkSubmissionQuery {
    /// This run recorded the id. `matches` is whether the caller's own
    /// payload digest (when it supplied one) equals the recorded one; `None`
    /// means the caller named no payload, so only identity is proven.
    Recorded {
        task_id: TaskId,
        payload_digest: String,
        matches: Option<bool>,
    },
    /// No evidence in this run's bounded ledger — never seen, or already
    /// evicted. Not proof of non-execution.
    Unknown,
}

/// F5: the identity a multi-entry client expects the runtime to be on when it
/// asks for a precise operation. Every field is optional: naming nothing keeps
/// the historical "whatever is current" behaviour, naming a field asks the
/// actor to compare it against the live value inside the same serialized step
/// — never snapshot-then-unconditional-command.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TurnIdentityExpectation {
    pub task_id: Option<TaskId>,
    pub turn_id: Option<TurnId>,
}

impl TurnIdentityExpectation {
    pub const fn is_empty(&self) -> bool {
        self.task_id.is_none() && self.turn_id.is_none()
    }
}

/// F5: what an in-task steering/correction did. Steering is NOT a submission:
/// it never creates a task, never re-focuses, and refuses rather than guess a
/// target when the runtime is not on the task the caller named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteeringDisposition {
    /// Applied to the named task; a fresh turn carries it.
    Applied,
    /// A turn is already running, so the correction took that turn's single
    /// queued-input slot. It is admitted, not yet executed.
    Queued,
}

/// Why steering was refused. Each variant is a fact about the runtime's
/// current identity or capacity, never an instruction to resend blindly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteeringRejection {
    /// The caller named a task the runtime is not on.
    ExpectedTaskMismatch,
    /// Nothing is active; steering never mints a task (that is submission).
    NoActiveTask,
    /// The running turn's correction slot is already taken.
    QueueFull,
}

/// The receipt for one steering attempt: applied, queued or refused with the
/// live identity attached so the caller can re-target instead of retrying.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteeringOutcome {
    Accepted {
        disposition: SteeringDisposition,
        task_id: TaskId,
    },
    Rejected {
        rejection: SteeringRejection,
        active_task_id: Option<TaskId>,
    },
}

/// F5: the receipt for activating an existing task through the one
/// RuntimeActor. `already_active` distinguishes "nothing moved" from a real
/// focus switch; there is no second task table to consult.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskActivation {
    pub task_id: TaskId,
    pub previously_active: Option<TaskId>,
    pub already_active: bool,
}

/// F5: the receipt for suspending a task without completing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuspendOutcome {
    Suspended {
        task_id: TaskId,
    },
    /// Nothing was active — a fact, not a failure.
    NoActiveTask,
    /// The caller named a task the runtime is not on; nothing was suspended.
    ExpectedTaskMismatch {
        active_task_id: Option<TaskId>,
    },
}

/// F5: the receipt for continuing the active task's retained directive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContinueOutcome {
    Continued {
        task_id: TaskId,
        turn_id: TurnId,
    },
    /// The caller named a task the runtime is not on; NO turn was started.
    ExpectedTaskMismatch {
        active_task_id: Option<TaskId>,
    },
}

/// F5: the receipt for a precise cancel. `Acknowledged` carries Core's exact
/// truth (including `NoActiveTurn`). Refusals name what is still live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelOutcome {
    Acknowledged(agent_contracts::TurnCancelAck),
    ExpectedIdentityMismatch {
        active_task_id: Option<TaskId>,
        active_turn_id: Option<TurnId>,
    },
    CommitInProgress {
        task_id: Option<TaskId>,
        turn_id: TurnId,
    },
}

/// F5: why the runtime can (or cannot) continue the active task's retained
/// directive right now. A read-only projection of the very preconditions
/// `continue_active_task` enforces, so a non-GUI client can tell "not ready
/// yet" from "will never work without a fresh instruction".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContinueReason {
    Ready,
    NoActiveTask,
    TurnRunning,
    RecoveryRequired,
    /// Explicit cleanup or a terminal/failed-checkpoint commit is still pending.
    CleanupInFlight,
    /// The active task holds no directive body to replay.
    NoRetainedDirective,
    /// A legacy record sits exactly at the old anchor cap: a complete and a
    /// truncated instruction are indistinguishable, so continuation refuses.
    DirectiveMayBeTruncated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContinueReadiness {
    pub can_continue: bool,
    pub reason: ContinueReason,
}

/// Start (or resume) a long task the way `/work` and `--work` do. The actor
/// creates or resumes the task for `goal`, attaches the long-task checklist
/// surface when the requirement set is empty, and applies the goal once
/// through the normal user-message path — all inside one command.
pub async fn start_long_task(handle: &RuntimeHandle, goal: String) -> AgentResult<WorkSubmission> {
    let client_request_id = format!("work-{}", agent_contracts::OperationId::new());
    handle.start_work(goal, client_request_id).await
}

/// One consistent typed status snapshot (P2). Read at a single point in the
/// serialized actor loop, so it can never interleave with a focus change or
/// a submission. `watermark` is the latest durable event sequence the state
/// reflects; a client whose live stream lags behind this value has a hole
/// and must rebuild instead of splicing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeStatusSnapshot {
    pub authority_recovery: agent_contracts::AuthorityRecoveryStatus,
    pub authority_recovery_operations: Vec<agent_contracts::OperationSnapshot>,
    pub autonomous_recovery: Option<crate::autonomy::AutonomousRecoveryView>,
    pub active_turn_id: Option<agent_contracts::TurnId>,
    /// The turn's cancellation receipt can be durable while this operation
    /// is still proving resource cleanup.
    pub pending_tool_cleanup_operation_id: Option<agent_contracts::OperationId>,
    /// Configured transport cache behavior, independent of task authority.
    pub model_cache_capabilities: Option<agent_contracts::ModelCacheCapabilities>,
    /// Atomic sample of live main-lane transport diagnostics. These counters
    /// may advance independently of the actor's durable event watermark.
    pub cache_diagnostics: agent_contracts::CacheDiagnosticsSnapshot,
    pub usage_audit_pending: bool,
    pub run_id: RunId,
    pub serving: bool,
    pub watermark: u64,
    pub focus_task_id: Option<TaskId>,
    pub focus_goal: String,
    /// The focused task's own anchor revision. Revisions are per-task and
    /// are never compared or maxed across tasks (F06).
    pub focus_anchor_revision: u64,
    /// Every task the runtime knows, with per-task revisions.
    pub tasks: Vec<TaskInfo>,
    /// EXEC-2: the task table's bounded hot-state facts (counts and
    /// retirement counters), so "is growth still bounded?" is observable.
    pub task_hot_state: crate::task::TaskHotStateSummary,
    /// EXEC-6 (R2-02): the predecessor runs whose sealed references the last
    /// restore could not admit into this run's lineage (typed degradation).
    /// A re-obtainable fact, not a fire-once event. Empty is complete only
    /// when restore_evidence_omitted_runs is also zero. Named failures stay
    /// bounded to the admission candidate set.
    pub restore_evidence_degraded: Vec<String>,
    /// Number of distinct typed artifact runs beyond the last restore's
    /// bounded admission candidate set. These references were not admitted;
    /// zero named failures alone does not prove complete recovery coverage.
    pub restore_evidence_omitted_runs: usize,
    /// CTX-8 接线 (R3-08): the engine's store-outage backpressure, observed
    /// at the last boundary pass and re-served here until the store
    /// recovers and a clean pass lands. A failing store keeps its items
    /// owned (pending externalize), so the honest runtime response is to
    /// limit NEW body production while every control/query channel stays
    /// live; `Some(false)`/`None` mean no backpressure is observed.
    pub store_backpressure: Option<crate::work::StoreBackpressure>,
    /// F5: the finite per-turn model-round budget the kernel is actually
    /// enforcing for this run. Read from the live authority config, so a
    /// client never has to infer the budget from a CLI string it did not send.
    pub max_model_rounds: usize,
    /// F5: whether the active task's retained directive can be continued right
    /// now, with the typed reason when it cannot.
    pub continue_readiness: ContinueReadiness,
    pub last_turn_result: Option<agent_platform_protocol::WorkTurnResult>,
}

/// CTX-8 接线 (R3-08): the observation itself. `active == true` means the
/// last boundary pass hit the retry-list cap (the store is failing and new
/// body production is throttled); `active == false` means a clean pass ran
/// after the outage — the throttle is lifted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreBackpressure {
    pub active: bool,
    pub externalize_deferred: u64,
    pub store_io_failures: u64,
}

/// EXEC-8 (R2-09): what the runtime can testify about one task's COMPLETED
/// outcome, hot or cold. A task that left the bounded hot window stays
/// reviewable from the durable journal; every answer is a fact about
/// evidence, never a guess.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskCompletionLookup {
    /// The task row is still in the hot table — `TaskDetail` (and the
    /// in-memory completion record) covers it.
    Hot,
    /// Retired from the hot window; the durable journal carried its
    /// completion. `artifacts` are the sealed evidence references the
    /// record carried (bounded, same set the hot record held).
    Retired {
        summary: String,
        anchor_revision: u64,
        artifacts: Vec<String>,
        final_output_digest: Option<String>,
    },
    /// The bounded journal window could not reach this task's era — an
    /// honestly bounded unknown, not "does not exist".
    BeyondJournalWindow,
    /// The window covered this task's era and nothing was journaled.
    Unknown,
}

/// EXEC-8 残余 (R3-11): the pure cold half of a completion lookup over a
/// given set of journal partitions (current run first, then restored
/// ancestors newest-first). Durable restore events can extend that list
/// across cold starts. The newest matching fact wins; an incomplete
/// window answers BeyondJournalWindow, a backend without read support is
/// an honestly bounded unknown, and a corrupted row fails closed. Pure
/// reads: no actor state, no model, no tools, no checkpoint write.
pub(crate) async fn cold_completion_lookup_in(
    journal: &Option<std::sync::Arc<dyn agent_contracts::EventJournal>>,
    runs: &[RunId],
    task_id: TaskId,
) -> AgentResult<TaskCompletionLookup> {
    const LOOKUP_WINDOW_ROWS: usize = 4096;
    const MAX_TAIL_SCANS: usize = 65;
    let Some(journal) = journal else {
        return Ok(TaskCompletionLookup::BeyondJournalWindow);
    };
    let mut all_complete = true;
    let mut pending = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for &run in runs {
        all_complete &= enqueue_lookup_run(&mut pending, &mut seen, run);
    }
    let mut index = 0;
    let mut tail_scans = 0;
    while let Some(run) = pending.get(index).copied() {
        index += 1;
        if let Some(history) = journal.indexed_run_history(run, task_id).await? {
            if let Some(row) = history.completion {
                return indexed_completion(row, run, task_id);
            }
            for predecessor in history.predecessors {
                all_complete &= enqueue_lookup_run(&mut pending, &mut seen, predecessor);
            }
            continue;
        }
        if let Some(row) = journal.indexed_task_completion(run, task_id).await? {
            return indexed_completion(row, run, task_id);
        }
        // Compact projections can cover a much longer chain without getting
        // a correspondingly larger budget for expensive raw tail scans.
        if tail_scans == MAX_TAIL_SCANS {
            all_complete = false;
            continue;
        }
        tail_scans += 1;
        let (envelopes, window_complete) = match journal.read_tail(run, LOOKUP_WINDOW_ROWS).await {
            // A backend without read support: honestly bounded, never
            // "does not exist".
            Ok(None) => {
                all_complete = false;
                continue;
            }
            Ok(Some(pair)) => pair,
            // A corrupted journal row fails closed as a typed error —
            // never as "unknown", which would read as "never happened".
            Err(error) => return Err(error),
        };
        // A missing ancestor trace is a coverage gap, even if the
        // journal represents its absent file as an empty complete window.
        all_complete &= window_complete && (index == 1 || !envelopes.is_empty());
        for envelope in envelopes.into_iter().rev() {
            if envelope.run_id != run {
                return Err(AgentError::Storage(format!(
                    "trace partition {run} contains an event for a different run"
                )));
            }
            if let RuntimeEvent::RuntimeRestored {
                restored_run_id,
                current_run_id,
                ..
            } = envelope.event
            {
                if current_run_id != run {
                    return Err(AgentError::Storage(format!(
                        "trace partition {run} contains a restore for a different run"
                    )));
                }
                all_complete &= enqueue_lookup_run(&mut pending, &mut seen, restored_run_id);
            } else if let Some(completion) = retired_completion(envelope.event, task_id) {
                return Ok(completion);
            }
        }
    }
    if all_complete {
        Ok(TaskCompletionLookup::Unknown)
    } else {
        Ok(TaskCompletionLookup::BeyondJournalWindow)
    }
}

fn indexed_completion(
    row: agent_contracts::RuntimeEventEnvelope,
    run: RunId,
    task: TaskId,
) -> AgentResult<TaskCompletionLookup> {
    if row.run_id != run {
        return Err(AgentError::Storage(
            "indexed completion belongs to a different run".into(),
        ));
    }
    retired_completion(row.event, task).ok_or_else(|| {
        AgentError::Storage("indexed completion belongs to a different task or event".into())
    })
}

fn retired_completion(event: RuntimeEvent, task_id: TaskId) -> Option<TaskCompletionLookup> {
    match event {
        RuntimeEvent::TaskCompleted {
            task_id: completed,
            anchor_revision,
            summary,
            artifacts,
            final_output_digest,
        } if completed == task_id => Some(TaskCompletionLookup::Retired {
            summary,
            anchor_revision,
            artifacts,
            final_output_digest,
        }),
        _ => None,
    }
}

fn enqueue_lookup_run(
    pending: &mut Vec<RunId>,
    seen: &mut std::collections::HashSet<RunId>,
    run: RunId,
) -> bool {
    const MAX_LOOKUP_RUNS: usize = 4096;
    if seen.contains(&run) {
        return true;
    }
    seen.insert(run);
    if pending.len() >= MAX_LOOKUP_RUNS {
        return false;
    }
    pending.push(run);
    true
}

/// One task's full read-only detail (B3): its identity facts plus the
/// complete anchor projection the GUI renders as the task card. Assembled in
/// one serialized actor step; reading never mutates state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskDetailSnapshot {
    pub task: TaskInfo,
    pub anchor: TaskAnchorView,
}

pub(crate) async fn verification_action_history(
    journal: Option<&dyn agent_contracts::EventJournal>,
    task_id: TaskId,
    mut run: RunId,
) -> AgentResult<agent_platform_protocol::WorkTaskVerificationActionsResponse> {
    let mut result = agent_platform_protocol::WorkTaskVerificationActionsResponse {
        task_id,
        complete: false,
        actions: Vec::new(),
    };
    let Some(journal) = journal else {
        return Ok(result);
    };
    let mut through = None;
    let mut complete = true;
    let mut visited = std::collections::HashSet::new();
    for _ in 0..8 {
        if !visited.insert((run, through)) {
            break;
        }
        let window = match through {
            Some(seq) => journal.read_tail_through(run, seq, 512).await?,
            None => journal.read_tail(run, 512).await?,
        };
        let Some((rows, window_complete)) = window else {
            break;
        };
        if rows.iter().any(|row| row.run_id != run)
            || rows
                .windows(2)
                .any(|p| p[0].seq.checked_add(1) != Some(p[1].seq))
            || through.is_some_and(|n| rows.last().map(|row| row.seq) != Some(n))
        {
            return Err(AgentError::Storage(
                "verification action history has an invalid boundary".into(),
            ));
        }
        let restore = rows
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, row)| match row.event {
                RuntimeEvent::RuntimeRestored {
                    restored_run_id,
                    source_event_cover_seq,
                    current_run_id,
                    ..
                } => Some((
                    index,
                    restored_run_id,
                    source_event_cover_seq,
                    current_run_id,
                )),
                _ => None,
            });
        let (mut actions, bounded) = project_verification_actions(
            restore.map_or(rows.as_slice(), |(index, _, _, _)| &rows[index + 1..]),
            task_id,
        );
        if through.is_some() {
            for action in &mut actions {
                if action.outcome == WorkVerificationActionOutcome::AwaitingDispatch {
                    action.outcome = WorkVerificationActionOutcome::Unconfirmed;
                }
            }
        }
        result.actions.extend(actions);
        complete &= window_complete && !bounded && result.actions.len() <= MAX_VERIFICATION_ACTIONS;
        result.actions.truncate(MAX_VERIFICATION_ACTIONS);
        match restore {
            None => {
                result.complete = complete;
                break;
            }
            Some((index, previous, Some(seq), current))
                if current == run && seq > 0 && (previous != run || seq < rows[index].seq) =>
            {
                run = previous;
                through = Some(seq);
            }
            Some(_) => break,
        }
    }
    Ok(result)
}

pub(crate) async fn task_verification_view(
    task: &crate::task::TaskRecord,
    services: &crate::services::RuntimeServices,
    active_turn: Option<TurnId>,
) -> agent_platform_protocol::WorkTaskVerificationResponse {
    use agent_platform_protocol::{
        WorkTaskVerificationResponse, WorkVerificationCheck, WorkVerificationCriterion,
        WorkVerificationSource as Source,
    };
    let workspace = services.artifact_workspace();
    let directive = match &task.current_directive {
        Some(source) => source.resolve(task.id, workspace).await.ok(),
        None => None,
    };
    let prior = task.directive_history.resolve(task.id, workspace).await;
    // Build the read-only view from the same scoped observation the actor
    // uses before decisions. Historical process outcomes remain available.
    let mut execution = task.resume.clone();
    let scopes = execution
        .verifications
        .iter()
        .filter_map(|fact| fact.recipe_observation.as_ref())
        .filter(|row| row.source_digest.is_some() || row.source_read_only)
        .map(|row| row.source_scope)
        .collect();
    let digests = crate::actor::scan_recipe_sources(
        services.verification_source_root(),
        scopes,
        tokio::time::Instant::now() + crate::actor::REVALIDATION_TIMEOUT,
        crate::actor::RecipeScanWait::ReturnPending,
    )
    .await;
    for &(scope, digest) in &digests {
        execution.revalidate_recipe_sources(scope, digest);
    }
    let source_status = |scope, observed| match digests
        .iter()
        .find(|(key, _)| *key == scope)
        .and_then(|(_, digest)| *digest)
    {
        Some(digest) if observed == digest => Source::MatchesObservedInputs,
        Some(_) => Source::SourceChanged,
        None => Source::Unconfirmed,
    };
    let scope = crate::task::project_task_verification(
        task,
        &execution,
        services.verification_coverage_declarations(),
        directive.as_deref().unwrap_or_default(),
        prior.as_deref().unwrap_or_default(),
        services.verification_recipe_probes(),
        active_turn,
    );
    let mut checks = Vec::new();
    let mut criteria = Vec::new();
    if let Some(scope) = scope {
        let basis = crate::task::VerificationBasis {
            task_id: task.id,
            verification_revision: task.anchor.verification_revision,
            directive_revision: task.resume.directive_revision,
            workspace_revision: task.resume.workspace_revision,
        };
        for (row, criterion) in scope
            .criteria
            .into_iter()
            .zip(&task.anchor.acceptance_criteria)
        {
            let proof = {
                // Retain the identity of a formerly current proof so the view
                // can explain why the live criterion is now stale.
                [&execution, &task.resume].into_iter().find_map(|state| {
                    crate::task::acceptance_criterion_fact(
                        state,
                        task,
                        &basis,
                        row.index as usize,
                        criterion,
                    )
                })
            }
            .and_then(|fact| fact.recipe_observation.as_deref())
            .and_then(|observation| {
                observation
                    .source_digest
                    .map(|digest| (observation.source_scope, digest))
            });
            criteria.push(WorkVerificationCriterion {
                index: row.index,
                description: criterion.description.clone(),
                domain: row.domain,
                state: row.state,
                source: proof.map_or(Source::Unconfirmed, |(scope, digest)| {
                    source_status(scope, digest)
                }),
            });
        }
        for row in scope.recipes {
            let fact = execution.latest_recipe_fact(&row.recipe_id);
            let observation = fact.and_then(|fact| fact.recipe_observation.as_deref());
            checks.push(WorkVerificationCheck {
                recipe_id: row.recipe_id,
                revision: observation
                    .map_or(row.revision, |proof| proof.probe.recipe_revision.clone()),
                role: row.role,
                state: row.state,
                source: observation
                    .and_then(|row| {
                        row.source_digest
                            .map(|digest| source_status(row.source_scope, digest))
                    })
                    .unwrap_or(Source::Unconfirmed),
                source_digest: observation.and_then(|proof| proof.source_digest),
                artifact: fact
                    .and_then(|fact| fact.evidence_ref.clone())
                    .filter(|reference| {
                        agent_contracts::ArtifactLocator::parse_sealed(reference).is_ok()
                    }),
                reported_selection: observation.and_then(|proof| proof.reported_selection.clone()),
                reported_counts: observation.and_then(|proof| proof.reported_counts),
            });
        }
    }

    WorkTaskVerificationResponse {
        task_id: task.id,
        directive_resolved: directive.is_some() && prior.is_ok(),
        checks,
        criteria: Some(criteria),
    }
}

#[cfg(test)]
mod review_completion_lookup_tests {
    use super::*;
    use agent_contracts::{EventJournal, RuntimeEvent, RuntimeEventEnvelope};
    use std::sync::{Arc, Mutex};

    struct Journal {
        rows: std::collections::HashMap<RunId, Vec<RuntimeEventEnvelope>>,
        reads: Mutex<Vec<RunId>>,
    }
    #[async_trait::async_trait]
    impl EventJournal for Journal {
        async fn append(&self, _: &RuntimeEventEnvelope) -> AgentResult<()> {
            panic!("lookup must be read-only")
        }
        async fn flush(&self) -> AgentResult<()> {
            Ok(())
        }
        async fn read_tail(
            &self,
            run: RunId,
            _: usize,
        ) -> AgentResult<Option<(Vec<RuntimeEventEnvelope>, bool)>> {
            self.reads.lock().unwrap().push(run);
            Ok(Some((
                self.rows.get(&run).cloned().unwrap_or_default(),
                true,
            )))
        }
    }
    fn completed(run_id: RunId, task_id: TaskId, seq: u64, summary: &str) -> RuntimeEventEnvelope {
        RuntimeEventEnvelope {
            run_id,
            seq,
            timestamp_ms: seq,
            event: RuntimeEvent::TaskCompleted {
                task_id,
                anchor_revision: seq,
                summary: summary.into(),
                artifacts: Vec::new(),
                final_output_digest: Some(summary.into()),
            },
        }
    }

    fn restored(run_id: RunId, predecessor: RunId) -> RuntimeEventEnvelope {
        RuntimeEventEnvelope {
            run_id,
            seq: 1,
            timestamp_ms: 1,
            event: RuntimeEvent::RuntimeRestored {
                checkpoint_version: crate::checkpoint::RUNTIME_CHECKPOINT_VERSION,
                restored_run_id: predecessor,
                source_event_cover_seq: None,
                current_run_id: run_id,
                focus_revision: agent_contracts::RestoreRevision {
                    old: 0,
                    restored: 1,
                    effective: 1,
                },
                surface_revision: agent_contracts::RestoreRevision {
                    old: 0,
                    restored: 1,
                    effective: 1,
                },
                rebased_tasks: 0,
                rebased_task_sample: Vec::new(),
                capabilities_applied: false,
            },
        }
    }

    #[tokio::test]
    async fn retired_completion_survives_two_cold_restores() {
        let task = TaskId::new();
        let current = RunId::new();
        let predecessor = RunId::new();
        let original = RunId::new();
        let backend = Arc::new(Journal {
            reads: Mutex::new(Vec::new()),
            rows: std::collections::HashMap::from([
                (current, vec![restored(current, predecessor)]),
                (predecessor, vec![restored(predecessor, original)]),
                (
                    original,
                    vec![completed(original, task, 3, "original proof")],
                ),
            ]),
        });
        let journal: Option<Arc<dyn EventJournal>> = Some(backend.clone());
        let result = cold_completion_lookup_in(&journal, &[current, predecessor], task)
            .await
            .unwrap();
        assert!(
            matches!(result, TaskCompletionLookup::Retired { summary, .. } if summary == "original proof"),
            "older completion was lost after the cold restore"
        );
        assert_eq!(
            *backend.reads.lock().unwrap(),
            vec![current, predecessor, original]
        );
    }

    #[tokio::test]
    async fn missing_ancestor_trace_is_incomplete_even_with_duplicate_links() {
        let current = RunId::new();
        let missing = RunId::new();
        let backend = Arc::new(Journal {
            reads: Mutex::new(Vec::new()),
            rows: std::collections::HashMap::from([(
                current,
                vec![
                    restored(current, missing),
                    restored(current, missing),
                    restored(current, current),
                ],
            )]),
        });
        let journal: Option<Arc<dyn EventJournal>> = Some(backend.clone());
        assert_eq!(
            cold_completion_lookup_in(&journal, &[current], TaskId::new())
                .await
                .unwrap(),
            TaskCompletionLookup::BeyondJournalWindow
        );
        assert_eq!(*backend.reads.lock().unwrap(), vec![current, missing]);
    }

    #[tokio::test]
    async fn restore_ancestry_search_stays_within_its_partition_budget() {
        let predecessors: Vec<_> = std::iter::repeat_with(RunId::new).take(66).collect();
        let backend = Arc::new(Journal {
            reads: Mutex::new(Vec::new()),
            rows: predecessors
                .windows(2)
                .map(|pair| (pair[0], vec![restored(pair[0], pair[1])]))
                .collect(),
        });
        let journal: Option<Arc<dyn EventJournal>> = Some(backend.clone());
        assert_eq!(
            cold_completion_lookup_in(&journal, &predecessors[..1], TaskId::new())
                .await
                .unwrap(),
            TaskCompletionLookup::BeyondJournalWindow
        );
        assert_eq!(
            backend.reads.lock().unwrap().as_slice(),
            &predecessors[..65]
        );
    }
    #[tokio::test]
    async fn review_newest_run_completion_wins_over_ancestor_records() {
        let task = TaskId::new();
        let current = RunId::new();
        let ancestor = RunId::new();
        let backend = Arc::new(Journal {
            reads: Mutex::new(Vec::new()),
            rows: std::collections::HashMap::from([
                (
                    current,
                    vec![
                        completed(current, task, 1, "first"),
                        completed(current, task, 2, "latest"),
                    ],
                ),
                (ancestor, vec![completed(ancestor, task, 100, "old")]),
            ]),
        });
        let journal: Option<Arc<dyn EventJournal>> = Some(backend.clone());
        let result = cold_completion_lookup_in(&journal, &[current, ancestor], task)
            .await
            .unwrap();
        assert!(
            matches!(result, TaskCompletionLookup::Retired { summary, final_output_digest: Some(digest), .. }
            if summary == "latest" && digest == "latest")
        );
        assert_eq!(*backend.reads.lock().unwrap(), vec![current]);
    }

    /// Toggle the compact read while sharing the same immutable source to
    /// compare the old bounded traversal with the indexed traversal.
    struct CountedFileJournal {
        journal: agent_storage::FileEventJournal,
        compact: bool,
        tail_scans: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl EventJournal for CountedFileJournal {
        async fn append(&self, _: &RuntimeEventEnvelope) -> AgentResult<()> {
            panic!("completion lookup must be read-only")
        }

        async fn indexed_run_history(
            &self,
            run: RunId,
            task: TaskId,
        ) -> AgentResult<Option<agent_contracts::IndexedRunHistory>> {
            if self.compact {
                self.journal.indexed_run_history(run, task).await
            } else {
                Ok(None)
            }
        }

        async fn indexed_task_completion(
            &self,
            run: RunId,
            task: TaskId,
        ) -> AgentResult<Option<RuntimeEventEnvelope>> {
            self.journal.indexed_task_completion(run, task).await
        }

        async fn read_tail(
            &self,
            run: RunId,
            limit: usize,
        ) -> AgentResult<Option<(Vec<RuntimeEventEnvelope>, bool)>> {
            self.tail_scans
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.journal.read_tail(run, limit).await
        }
    }

    async fn open_lookup(
        directory: &std::path::Path,
        compact: bool,
    ) -> (Arc<CountedFileJournal>, Option<Arc<dyn EventJournal>>) {
        let counted = Arc::new(CountedFileJournal {
            journal: agent_storage::FileEventJournal::open(directory)
                .await
                .unwrap(),
            compact,
            tail_scans: std::sync::atomic::AtomicUsize::new(0),
        });
        let journal: Arc<dyn EventJournal> = counted.clone();
        (counted, Some(journal))
    }

    #[tokio::test]
    async fn long_cold_history_spans_indexed_and_legacy_runs_without_tail_scans() {
        use std::sync::atomic::Ordering::Relaxed;

        const RUNS: usize = 320;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let task = TaskId::new();
        let chain: Vec<_> = std::iter::repeat_with(RunId::new).take(RUNS).collect();
        let journal = agent_storage::FileEventJournal::open(path).await.unwrap();
        for (i, &run) in chain.iter().enumerate() {
            let first = if i == 0 {
                completed(run, task, 1, "oldest run proof")
            } else {
                restored(run, chain[i - 1])
            };
            if i % 7 == 1 {
                // A legacy or crash-closed trace without any index or seal.
                let mut encoded = serde_json::to_vec(&first).unwrap();
                encoded.push(b'\n');
                std::fs::write(path.join(format!("{run}.jsonl")), encoded).unwrap();
                continue;
            }
            journal.append(&first).await.unwrap();
            let mut seq = 1;
            if matches!(i, 0 | 100) {
                // The completion and a restore link precede the ordinary
                // 8 MiB tail window in different runs.
                let manifest = "x".repeat(512 * 1024);
                for _ in 0..18 {
                    seq += 1;
                    journal
                        .append(&RuntimeEventEnvelope {
                            run_id: run,
                            seq,
                            timestamp_ms: seq,
                            event: RuntimeEvent::ContextFrameShadow {
                                manifest: manifest.clone(),
                            },
                        })
                        .await
                        .unwrap();
                }
            }
            seq += 1;
            journal
                .append(&RuntimeEventEnvelope {
                    run_id: run,
                    seq,
                    timestamp_ms: seq,
                    event: RuntimeEvent::RunCompleted,
                })
                .await
                .unwrap();
        }
        // A valid but unrelated completion must never join this lineage.
        let unrelated = RunId::new();
        journal
            .append(&completed(unrelated, task, 1, "different lineage"))
            .await
            .unwrap();
        journal.flush().await.unwrap();
        drop(journal);

        let roots = [chain[RUNS - 1]];
        let (legacy, raw) = open_lookup(path, false).await;
        assert_eq!(
            cold_completion_lookup_in(&raw, &roots, task).await.unwrap(),
            TaskCompletionLookup::BeyondJournalWindow
        );
        assert_eq!(legacy.tail_scans.load(Relaxed), 65);

        let (indexed, lookup) = open_lookup(path, true).await;
        let started = std::time::Instant::now();
        for _ in 0..5 {
            let result = cold_completion_lookup_in(&lookup, &roots, task)
                .await
                .unwrap();
            assert!(
                matches!(result, TaskCompletionLookup::Retired { summary, .. } if summary == "oldest run proof")
            );
        }
        eprintln!(
            "{RUNS} partitions, five indexed queries in {:?}, {} raw tail scans",
            started.elapsed(),
            indexed.tail_scans.load(Relaxed)
        );
        assert_eq!(indexed.tail_scans.load(Relaxed), 0);
        assert_eq!(
            cold_completion_lookup_in(&lookup, &roots, TaskId::new())
                .await
                .unwrap(),
            TaskCompletionLookup::Unknown
        );

        // A corrupted summary cannot make the long partition look like it
        // has no restore links. Its bounded tail is still incomplete.
        let summary_path = path
            .join(".completion-index-v1")
            .join(chain[100].to_string())
            .join("run-history-v1.json");
        let original = std::fs::read(&summary_path).unwrap();
        let mut altered: serde_json::Value = serde_json::from_slice(&original).unwrap();
        altered["history"]["entries"]["restores"] = serde_json::json!({});
        std::fs::write(&summary_path, serde_json::to_vec(&altered).unwrap()).unwrap();
        assert_eq!(
            cold_completion_lookup_in(&lookup, &roots, task)
                .await
                .unwrap(),
            TaskCompletionLookup::BeyondJournalWindow
        );
        std::fs::write(summary_path, original).unwrap();

        // A missing source breaks the lineage, even with a sealed index on disk.
        std::fs::remove_file(path.join(format!("{}.jsonl", chain[100]))).unwrap();
        assert_eq!(
            cold_completion_lookup_in(&lookup, &roots, task)
                .await
                .unwrap(),
            TaskCompletionLookup::BeyondJournalWindow
        );
    }
}
