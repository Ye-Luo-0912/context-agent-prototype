//! A read model over a verified named checkpoint and its covered event lineage.
mod failure_export;
mod failure_history;

pub use failure_export::{FailureExport, export_failure};
pub use failure_history::{FailureHistoryPage, read_failure_history};

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write;
use std::path::Path;

use agent_contracts::{
    AutonomousStopReason, ContentDigest, DirectiveSource, ExecutionProcessState, RunId,
    RuntimeCommitKind, RuntimeEvent, RuntimeEventEnvelope, RuntimeFailureClass, SuiteEvidence,
    TaskId, ToolOutput, TurnId, VerificationPassEquivalence, VerificationPassEventKind,
    VerificationProbe, VerificationSourceScope,
};
use agent_runtime::work::{
    MAX_VERIFICATION_ACTIONS, WorkTurnOutcome, WorkTurnResult, WorkVerificationAction,
    WorkVerificationActionOutcome, WorkVerificationNoLaunch, project_verification_actions,
};
use agent_runtime::{RuntimeCheckpoint, TaskRecordSnapshot, TaskStatus};
use agent_storage::FileEventJournal;
use agent_workspace::{ConfinedDir, TaskWorkspaceScope, Workspace};
use anyhow::Context;
use serde::Serialize;
use serde_json::{Value, json};
use tool_runtime::VerificationRecipes;

use super::NamedSession;

const MAX_RUNS: usize = 8;
const MAX_EVENTS: usize = 512;
const MAX_PATHS: usize = 32;
const MAX_CHECKS: usize = 32;
const MAX_FAILED_TURNS: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize)]
struct Position {
    run_id: RunId,
    sequence: u64,
}

#[derive(Clone, Serialize)]
struct FailedTurn {
    task_id: TaskId,
    turn_id: TurnId,
    position: Position,
    class: RuntimeFailureClass,
    retryable: bool,
}

impl FailedTurn {
    fn from_event(row: &RuntimeEventEnvelope, task: TaskId) -> Option<Self> {
        match row.event {
            RuntimeEvent::TurnFailed {
                task_id: Some(task_id),
                turn_id,
                class,
                retryable,
            } if task_id == task => Some(Self {
                task_id,
                turn_id,
                class,
                retryable,
                position: Position {
                    run_id: row.run_id,
                    sequence: row.seq,
                },
            }),
            _ => None,
        }
    }
}

#[derive(Serialize)]
struct Answer {
    position: Position,
    turn_id: TurnId,
    directive: Option<DirectiveSource>,
    addresses_current_instruction: bool,
    source: Option<AnswerSource>,
    text: String,
}

/// Source identity from a completed invocation in the answer's own turn.
/// The digest describes observed inputs, independently of the check's result.
#[derive(Clone, Serialize)]
struct AnswerSource {
    digest: ContentDigest,
    #[serde(skip_serializing_if = "VerificationSourceScope::is_project")]
    source_scope: VerificationSourceScope,
    position: Position,
    recipe: VerificationProbe,
    call_id: String,
    status: SourceState,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Delivery {
    Delivered,
    NotDelivered,
    Unconfirmed,
}

impl Delivery {
    fn from_turn(latest: &WorkTurnResult, answer: Option<&Answer>) -> Self {
        match latest {
            WorkTurnResult::Known {
                outcome: WorkTurnOutcome::Failed { .. } | WorkTurnOutcome::Cancelled { .. },
                ..
            } => Self::NotDelivered,
            WorkTurnResult::Known {
                run_id,
                turn_id,
                sequence,
                outcome: WorkTurnOutcome::Completed,
                ..
            } if answer.is_some_and(|answer| {
                answer.turn_id == *turn_id
                    && answer.position.run_id == *run_id
                    && answer.position.sequence == *sequence
            }) =>
            {
                Self::Delivered
            }
            _ => Self::Unconfirmed,
        }
    }
}

#[derive(Serialize)]
struct PendingAnswer {
    position: Position,
    turn_id: TurnId,
    directive: DirectiveSource,
    call_id: String,
    text: String,
    evidence_call_ids: Vec<String>,
    anchor_revision: Option<u64>,
    workspace_revision: Option<u64>,
    basis_status: &'static str,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum FileState {
    MatchesWrite,
    ChangedSinceWrite,
    Missing,
    Unconfirmed,
}

#[derive(Serialize)]
struct WriteRecord {
    position: Position,
    turn_id: TurnId,
    written_in_latest_turn: Option<bool>,
    last_matching_read_turn: Option<TurnId>,
    path: String,
    tool: String,
    written_digest: ContentDigest,
    status: FileState,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum SourceState {
    MatchesObservedInputs,
    SourceChanged,
    RecipeChanged,
    EarlierInstruction,
    Unconfirmed,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum SourceDigestState {
    MatchesObservedInputs,
    SourceChanged,
    Unconfirmed,
}

#[derive(Serialize)]
struct Check {
    position: Position,
    recipe: VerificationProbe,
    directive: Option<DirectiveSource>,
    passed: bool,
    exit_code: i32,
    coverage: Value,
    artifact: Option<String>,
    source_digest: Option<ContentDigest>,
    #[serde(skip_serializing_if = "VerificationSourceScope::is_project")]
    source_scope: VerificationSourceScope,
    source_status: SourceState,
    source_digest_status: SourceDigestState,
    runner_evidence: SuiteEvidence,
    call_id: String,
    #[serde(skip)]
    observed_executable: Option<String>,
}

#[derive(Serialize)]
struct CaseCheck {
    #[serde(flatten)]
    observation: agent_contracts::ComparisonObservation,
    source_status: SourceState,
    needs_recheck: bool,
    measurement_rechecked: bool,
    declared_example: agent_contracts::ExampleStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum HistoryCoverage {
    Complete,
    Bounded,
    Missing,
    Unreadable,
    UnknownBoundary,
}

#[derive(Default)]
struct ReviewRows {
    answer: Option<Answer>,
    answer_questions: Vec<Value>,
    draft: Option<PendingAnswer>,
    terminal: Option<WorkTurnResult>,
    autonomous_stop: Option<AutonomousStopReason>,
    changes: BTreeMap<String, WriteRecord>,
    checks: BTreeMap<String, Check>,
    unresolved_write_scope: usize,
    unconfirmed_checks: usize,
}

#[derive(Serialize)]
pub struct SessionReview {
    session: String,
    workspace: std::path::PathBuf,
    task_id: TaskId,
    task_status: TaskStatus,
    delivery: Delivery,
    latest_turn: WorkTurnResult,
    continuation: Continuation,
    failed_turns: Vec<FailedTurn>,
    workspace_source_digest: Option<ContentDigest>,
    answer: Option<Answer>,
    original_goal: String,
    instruction: Option<String>,
    directive_revision: u64,
    checkpoint: Position,
    checkpoint_sequence: u64,
    system_policy_pin: Option<ContentDigest>,
    history: HistoryCoverage,
    rows_truncated: bool,
    pending_answer: Option<PendingAnswer>,
    autonomous_stop: Option<AutonomousStopReason>,
    writes: Vec<WriteRecord>,
    unresolved_write_scope: usize,
    checks: Vec<Check>,
    verification_actions: Vec<WorkVerificationAction>,
    verification_actions_complete: bool,
    case_checks: Option<Vec<CaseCheck>>,
    case_checks_omitted: Option<usize>,
    answer_coverage_questions: Vec<Value>,
    unconfirmed_checks: usize,
    recipes_without_receipt_in_view: Vec<String>,
    open_items_from_task: Vec<String>,
}

pub async fn read(
    session: &NamedSession,
    scope: TaskWorkspaceScope,
    recipes: VerificationRecipes,
) -> anyhow::Result<SessionReview> {
    let plan = session.plan_with_scope(false, scope).await?;
    let checkpoint = plan
        .checkpoint
        .as_ref()
        .context("session has no verified checkpoint")?;
    let workspace = plan
        .binding()
        .map_or(&session.project, |row| &row.workspace_root);
    let state = plan
        .binding()
        .map_or(&session.state_dir, |row| &row.state_root);
    let position = Position {
        run_id: checkpoint.run_metadata.run_id,
        sequence: checkpoint.event_cover_seq,
    };
    let task = select_task(checkpoint)
        .context("verified checkpoint contains no task")?
        .clone();
    let name = session.name.clone();
    let (workspace, state) = (workspace.clone(), state.clone());
    let checkpoint_sequence = checkpoint.snapshot_sequence;
    let system_policy_pin = checkpoint.run_metadata.system_policy_pin;
    let effect_debt = !checkpoint.unresolved_ack_debts.is_empty();
    tokio::task::spawn_blocking(move || {
        let instruction = read_instruction(&state, &task);
        let mut projected = ReviewRows::default();
        let (segments, history) = trace_lineage(&state, position);
        let failed_turns = segments
            .iter()
            .flat_map(|rows| rows.iter().rev())
            .filter_map(|row| FailedTurn::from_event(row, task.id))
            .take(MAX_FAILED_TURNS)
            .collect();
        for rows in segments.iter().rev() {
            projected.observe(rows, &task);
        }
        let mut verification_actions = Vec::new();
        let mut verification_actions_complete = matches!(history, HistoryCoverage::Complete);
        for rows in &segments {
            let (actions, bounded) = project_verification_actions(rows, task.id);
            verification_actions_complete &= !bounded;
            verification_actions.extend(actions);
        }
        verification_actions_complete &= verification_actions.len() <= MAX_VERIFICATION_ACTIONS;
        verification_actions.truncate(MAX_VERIFICATION_ACTIONS);
        let needs_source = projected
            .answer
            .as_ref()
            .and_then(|answer| answer.source.as_ref())
            .is_some_and(|source| source.source_scope.is_project())
            || task.resume.comparisons.is_some()
            || projected
                .checks
                .values()
                .any(|check| check.source_digest.is_some() && check.source_scope.is_project());
        let current_source = needs_source
            .then(|| Workspace::project_source_digest(&workspace).ok())
            .flatten();
        let ctest_scope = VerificationSourceScope::CtestBuild;
        let needs_ctest_source = projected
            .answer
            .as_ref()
            .and_then(|answer| answer.source.as_ref())
            .is_some_and(|source| source.source_scope == ctest_scope)
            || projected
                .checks
                .values()
                .any(|check| check.source_scope == ctest_scope);
        let current_ctest_source = needs_ctest_source
            .then(|| Workspace::verification_source_digest(&workspace, ctest_scope).ok())
            .flatten();
        let source_in = |scope| match scope {
            VerificationSourceScope::Project => current_source,
            VerificationSourceScope::CtestBuild => current_ctest_source,
        };
        if let Some(source) = projected
            .answer
            .as_mut()
            .and_then(|answer| answer.source.as_mut())
        {
            source.status = match source_in(source.source_scope) {
                Some(current) if current == source.digest => SourceState::MatchesObservedInputs,
                Some(_) => SourceState::SourceChanged,
                None => SourceState::Unconfirmed,
            };
        }
        let mut recipes = recipes;
    if recipes.offline_python_review_enabled() {
        let python_candidates: Vec<(String, Option<String>)> = projected
            .checks
            .values()
            .filter(|check| {
                matches!(
                    check.recipe.recipe_id.as_str(),
                    "python.unittest" | "python.pytest"
                )
            })
            .map(|check| {
                (
                    check.recipe.recipe_id.clone(),
                    check.observed_executable.clone(),
                )
            })
            .collect();
        for (recipe_id, observed_exe) in python_candidates {
            if let Ok(updated) = recipes.clone().with_discovered_python_for_review(
                &workspace,
                &recipe_id,
                observed_exe.as_deref(),
            ) {
                recipes = updated;
            }
        }
    }
    let case_checks = task.resume.comparisons.as_deref().map(|history| {
            history
                .rows
                .iter()
                .map(|r| {
                    let source_status = if r.directive_revision != task.resume.directive_revision {
                        SourceState::EarlierInstruction
                    } else {
                        match (recipes.get(&r.recipe.recipe_id), current_source) {
                            (Some(recipe), _) if recipes.fault_probe(recipe) != r.recipe => {
                                SourceState::RecipeChanged
                            }
                            (Some(_), Some(digest)) if digest == r.source => {
                                SourceState::MatchesObservedInputs
                            }
                            (Some(_), Some(_)) => SourceState::SourceChanged,
                            _ => SourceState::Unconfirmed,
                        }
                    };
                    let measured = history.measurement_for(r);
                    let fresh = r.directive_revision == task.resume.directive_revision
                        && measured.is_some_and(|m| Some(m.source) == current_source)
                        && recipes
                            .get(&r.recipe.recipe_id)
                            .is_some_and(|recipe| recipes.fault_probe(recipe) == r.recipe);
                    let declared_example = if fresh {
                        measured
                            .map(|m| {
                                agent_contracts::declared_example_status(m, instruction.as_deref())
                            })
                            .unwrap_or(agent_contracts::ExampleStatus::Unconfirmed)
                    } else {
                        agent_contracts::ExampleStatus::Unconfirmed
                    };
                    CaseCheck {
                        observation: r.clone(),
                        measurement_rechecked: r.reassessed_by.is_some() && fresh,
                        declared_example,
                        needs_recheck: r.directive_revision == task.resume.directive_revision
                            && (!fresh || history.intent_needs_review(r, instruction.as_deref())),
                        source_status,
                    }
                })
                .collect()
        });
        let recipes_without_receipt_in_view = recipes
            .as_slice()
            .iter()
            .filter(|r| !projected.checks.contains_key(&r.id)
                && !verification_actions.iter().any(|action| action.recipe_id == r.id
                    && matches!(action.outcome, WorkVerificationActionOutcome::NotStarted { .. })))
            .map(|r| r.id.clone())
            .collect();
        let (mut writes, mut checks) = (
            projected.changes.into_values().collect::<Vec<_>>(),
            projected.checks.into_values().collect::<Vec<_>>(),
        );
        // Keep the latest observation per path/recipe, with an alphabetical
        // display cap and a visible overflow marker.
        let rows_truncated = writes.len() > MAX_PATHS || checks.len() > MAX_CHECKS;
        if rows_truncated {
            writes.truncate(MAX_PATHS);
            checks.truncate(MAX_CHECKS);
        }
        for write in &mut writes {
            write.status = match Workspace::inspect_project_file(&workspace, &write.path) {
                Ok(Some(digest)) if digest == write.written_digest => FileState::MatchesWrite,
                Ok(Some(_)) => FileState::ChangedSinceWrite,
                Ok(None) => FileState::Missing,
                Err(_) => FileState::Unconfirmed,
            };
        }
        for check in &mut checks {
            let current = source_in(check.source_scope);
            check.source_digest_status = match (check.source_digest, current) {
                (Some(observed), Some(current)) if current == observed => {
                    SourceDigestState::MatchesObservedInputs
                }
                (Some(_), Some(_)) => SourceDigestState::SourceChanged,
                _ => SourceDigestState::Unconfirmed,
            };
            check.source_status = match (
                recipes.get(&check.recipe.recipe_id),
                check.source_digest_status,
            ) {
                (Some(recipe), _) if recipes.fault_probe(recipe) != check.recipe => {
                    SourceState::RecipeChanged
                }
                (_, SourceDigestState::SourceChanged) => SourceState::SourceChanged,
                (Some(_), SourceDigestState::MatchesObservedInputs)
                    if matches_current(check.directive.as_ref(), &task) =>
                {
                    SourceState::MatchesObservedInputs
                }
                (Some(_), SourceDigestState::MatchesObservedInputs)
                    if check.directive.is_some() =>
                {
                    SourceState::EarlierInstruction
                }
                _ => SourceState::Unconfirmed,
            };
        }
        let latest_turn = projected.terminal.unwrap_or(WorkTurnResult::Unknown);
        if let WorkTurnResult::Known {run_id,turn_id,..}=&latest_turn {
            for write in &mut writes {
                write.written_in_latest_turn = Some(write.position.run_id==*run_id && write.turn_id==*turn_id);
            }
        }
        let needs_current_prerequisite = verification_actions_complete
            && projected.autonomous_stop == Some(AutonomousStopReason::FinalReviewLimit)
            && matches!(&latest_turn, WorkTurnResult::Known {
                run_id, turn_id, outcome: WorkTurnOutcome::Failed { class: RuntimeFailureClass::RunBudget, .. }, ..
            } if verification_actions.iter().any(|action|
                action.run_id == *run_id && action.turn_id == *turn_id
                && matches!(action.outcome, WorkVerificationActionOutcome::NotStarted {
                    reason: WorkVerificationNoLaunch::PrerequisiteChangedBeforeLaunch
                })
                // A subsequent execution of that recipe supersedes this refusal.
                && !verification_actions.iter().any(|newer| newer.run_id == *run_id
                    && newer.turn_id == *turn_id && newer.recipe_id == action.recipe_id
                    && newer.sequence > action.sequence
                    && matches!(newer.outcome, WorkVerificationActionOutcome::ProcessObserved { .. }))));
        let continuation = continuation(
            &name,
            &task,
            instruction.is_some(),
            effect_debt,
            &latest_turn,
            needs_current_prerequisite,
        );
        let delivery = Delivery::from_turn(&latest_turn, projected.answer.as_ref());
        if let Some(draft) = projected.draft.as_mut() {
            draft.basis_status = if !matches_current(Some(&draft.directive), &task) {
                "earlier_instruction"
            } else if draft
                .anchor_revision
                .is_some_and(|n| n != task.anchor.revision)
                || draft
                    .workspace_revision
                    .is_some_and(|n| n != task.resume.workspace_revision)
            {
                "state_changed"
            } else if draft.anchor_revision.is_some()
                && draft.workspace_revision.is_some()
                && !draft.evidence_call_ids.is_empty()
                && draft.evidence_call_ids.iter().all(|id| {
                    checks.iter().any(|c| {
                        c.call_id == *id
                            && c.position.run_id == draft.position.run_id
                            && c.passed
                            && matches!(c.source_status, SourceState::MatchesObservedInputs)
                    })
                })
            {
                "cited_checks_current"
            } else {
                "unconfirmed"
            };
        }
        let answer_coverage_questions = projected.answer_questions;
        SessionReview {
            session: name,
            workspace,
            task_id: task.id,
            task_status: task.status,
            delivery,
            latest_turn,
            continuation,
            failed_turns,
            workspace_source_digest: current_source,
            original_goal: task.goal,
            instruction,
            directive_revision: task.resume.directive_revision,
            checkpoint: position,
            checkpoint_sequence,
            system_policy_pin,
            history,
            rows_truncated,
            answer: projected.answer,
            pending_answer: projected.draft,
            autonomous_stop: projected.autonomous_stop,
            writes,
            unresolved_write_scope: projected.unresolved_write_scope,
            checks,
            verification_actions,
            verification_actions_complete,
            case_checks,
            case_checks_omitted: task.resume.comparisons.as_ref().map(|h| h.omitted),
            answer_coverage_questions,
            unconfirmed_checks: projected.unconfirmed_checks,
            recipes_without_receipt_in_view,
            open_items_from_task: task.anchor.open_loops,
        }
    })
    .await
    .context("read stored session review")
}

fn select_task(checkpoint: &RuntimeCheckpoint) -> Option<&TaskRecordSnapshot> {
    let records = &checkpoint.tasks.tasks;
    checkpoint
        .current_task_id
        .and_then(|id| records.iter().find(|row| row.id == id))
        .or_else(|| {
            records
                .iter()
                .max_by_key(|row| (row.last_active_ms, row.created_at_ms))
        })
}

fn read_instruction(state: &Path, task: &TaskRecordSnapshot) -> Option<String> {
    let directive = task.current_directive.as_ref()?;
    let input = &directive.input;
    if let Some(reference) = &input.body_ref {
        let body = Workspace::read_session_input(state, reference).ok()?;
        (body.len() as u64 == input.bytes
            && input.digest.as_deref()
                == Some(
                    ContentDigest::sha256_bytes(body.as_bytes())
                        .to_string()
                        .as_str(),
                ))
        .then_some(body)
    } else {
        // The checkpoint validator has already checked an inline directive.
        directive.inline_body.clone()
    }
}

fn matches_current(source: Option<&DirectiveSource>, task: &TaskRecordSnapshot) -> bool {
    source
        .zip(task.current_directive.as_ref())
        .is_some_and(|(source, directive)| {
            source.task_id == task.id
                && source.revision == task.resume.directive_revision
                && directive.input.input_id == Some(source.input_id)
                && directive.input.digest.as_deref() == Some(source.digest.to_string().as_str())
        })
}

fn verification_exit<'a>(
    output: &ToolOutput,
    facts: &'a agent_contracts::ToolExecutionFacts,
    position: Position,
    turn_id: TurnId,
    task_id: Option<TaskId>,
) -> Option<(&'a VerificationProbe, i32)> {
    if output.tool_name != "verify.run" {
        return None;
    }
    let recipe = facts
        .verification_probe()
        .filter(|probe| probe.is_valid())?;
    let process = facts.process_outcome()?;
    let exit_code = process.exit_code?;
    let invocation = &facts.invocation()?.identity;
    (process.state == ExecutionProcessState::Exited
        && !process.output_pending
        && process.success == Some(output.ok)
        && (exit_code == 0) == output.ok
        && invocation.run_id == position.run_id
        && invocation.turn_id == turn_id
        && invocation.task_id == task_id
        && invocation.call_id == output.call_id
        && invocation.tool_name == output.tool_name)
        .then_some((recipe, exit_code))
}

fn verification_passed(output: &ToolOutput, evidence: &SuiteEvidence) -> bool {
    output.ok
        && evidence.confirms_execution(
            output.metadata["recipe_id"].as_str().unwrap_or_default(),
            output.metadata["recipe_revision"]
                .as_str()
                .unwrap_or_default(),
        )
}

fn invalidates_source(
    output: &ToolOutput,
    facts: Option<&agent_contracts::ToolExecutionFacts>,
) -> bool {
    !matches!(
        output.tool_name.as_str(),
        "task.manage" | "task.complete" | "context.manage" | "capability.manage"
    ) && facts.is_none_or(|facts| {
        (facts.may_mutate_workspace() != Some(false) || output.tool_name == "verify.run")
            && !facts
                .failure_diagnosis()
                .is_some_and(|d| d.class.nothing_executed())
    })
}

#[derive(PartialEq, Eq)]
struct ExactPassIdentity<'a> {
    arguments: &'a str,
    verifier: &'a str,
    anchor: u64,
    directive: u64,
    workspace: u64,
}

fn exact_pass_identity(
    event: &RuntimeEvent,
    expected: VerificationPassEventKind,
) -> Option<ExactPassIdentity<'_>> {
    match event {
        RuntimeEvent::ExecutionVerificationPass {
            kind,
            equivalence: VerificationPassEquivalence::Exact,
            tool_name,
            argument_digest,
            verification_identity,
            anchor_revision,
            directive_revision,
            workspace_revision,
        } if *kind == expected && tool_name == "verify.run" => Some(ExactPassIdentity {
            arguments: argument_digest,
            verifier: verification_identity,
            anchor: *anchor_revision,
            directive: *directive_revision,
            workspace: *workspace_revision,
        }),
        _ => None,
    }
}

/// Preserve an established same-turn source across an audited exact reuse.
/// The caller only offers a still-current observation from its own turn.
fn exact_reuse_of_source(
    rows: &[RuntimeEventEnvelope],
    index: usize,
    observed: Position,
    turn: TurnId,
    directive: &DirectiveSource,
) -> Option<()> {
    let current = rows.get(index)?;
    let reused_index = index.checked_sub(1)?;
    let reused = rows.get(reused_index)?;
    let observed_index = usize::try_from(observed.sequence.checked_sub(rows.first()?.seq)?).ok()?;
    let recorded_index = observed_index.checked_add(1)?;
    if recorded_index >= reused_index {
        return None;
    }
    let native = rows.get(observed_index)?;
    let recorded = rows.get(recorded_index)?;
    if [current, reused, recorded, native]
        .iter()
        .any(|row| row.run_id != observed.run_id)
        || native.seq != observed.sequence
        || native.seq.checked_add(1) != Some(recorded.seq)
        || reused.seq.checked_add(1) != Some(current.seq)
    {
        return None;
    }
    let RuntimeEvent::ToolFinished {
        output: prior_output,
        facts: Some(facts),
    } = &native.event
    else {
        return None;
    };
    let RuntimeEvent::ToolFinished {
        output,
        facts: None,
    } = &current.event
    else {
        return None;
    };
    let (recipe, _) = verification_exit(
        prior_output,
        &facts.facts,
        observed,
        turn,
        Some(directive.task_id),
    )?;
    let capture =
        agent_contracts::ArtifactLocator::parse_sealed(prior_output.artifact_ref.as_deref()?)
            .ok()?;
    let origin = exact_pass_identity(&recorded.event, VerificationPassEventKind::Recorded)?;
    let pass = exact_pass_identity(&reused.event, VerificationPassEventKind::Reused)?;
    (facts.validate().is_ok()
        && verification_passed(
            prior_output,
            &SuiteEvidence::for_recipe(
                &recipe.recipe_id,
                &recipe.recipe_revision,
                &prior_output.model_content,
            ),
        )
        && facts.facts.verification_source_digest().is_some()
        && output.tool_name == "verify.run"
        && output.ok
        && output.artifact_ref == prior_output.artifact_ref
        && capture.run_id() == observed.run_id
        && capture.owner() == "process"
        && origin == pass
        && origin.verifier.parse::<ContentDigest>().is_ok()
        && origin.directive == directive.revision
        && origin.arguments
            == facts
                .facts
                .invocation()?
                .identity
                .argument_digest
                .to_string())
    .then_some(())
}

fn trace_lineage(
    state: &Path,
    mut cursor: Position,
) -> (Vec<Vec<RuntimeEventEnvelope>>, HistoryCoverage) {
    let mut segments = Vec::new();
    let traces = match open_traces(state) {
        Ok(directory) => directory,
        Err(gap) => return (segments, gap),
    };
    let mut seen = HashSet::new();
    for _ in 0..MAX_RUNS {
        if cursor.sequence == 0 || !seen.insert((cursor.run_id, cursor.sequence)) {
            return (segments, HistoryCoverage::UnknownBoundary);
        }
        let (mut events, complete) = match read_trace_window(&traces, cursor, MAX_EVENTS) {
            Ok(window) => window,
            Err(gap) => return (segments, gap),
        };
        let edge = events
            .iter()
            .rposition(|row| matches!(row.event, RuntimeEvent::RuntimeRestored { .. }));
        if let Some(index) = edge {
            let row = &events[index];
            let RuntimeEvent::RuntimeRestored {
                restored_run_id,
                current_run_id,
                source_event_cover_seq,
                ..
            } = row.event
            else {
                unreachable!()
            };
            let parent = source_event_cover_seq
                .filter(|&seq| seq > 0 && (restored_run_id != current_run_id || seq < row.seq));
            segments.push(events.split_off(index + 1));
            let Some(sequence) = parent.filter(|_| current_run_id == cursor.run_id) else {
                return (segments, HistoryCoverage::UnknownBoundary);
            };
            cursor = Position {
                run_id: restored_run_id,
                sequence,
            };
        } else {
            let full = complete && events.first().is_some_and(|row| row.seq == 1);
            segments.push(events);
            return (
                segments,
                if full {
                    HistoryCoverage::Complete
                } else {
                    HistoryCoverage::Bounded
                },
            );
        }
    }
    (segments, HistoryCoverage::Bounded)
}

fn open_traces(state: &Path) -> Result<ConfinedDir, HistoryCoverage> {
    ConfinedDir::open_root(state)
        .and_then(|directory| directory.child_directory("traces".as_ref()))
        .map_err(|error| trace_io_coverage(&error))
}

fn read_trace_window(
    traces: &ConfinedDir,
    at: Position,
    limit: usize,
) -> Result<(Vec<RuntimeEventEnvelope>, bool), HistoryCoverage> {
    let filename = format!("{}.jsonl", at.run_id);
    let file = traces
        .child_file(filename.as_ref())
        .map_err(|error| trace_io_coverage(&error))?;
    let past_scan_limit = file
        .metadata()
        .map_err(|error| trace_io_coverage(&error))?
        .len()
        > agent_storage::MAX_TAIL_SCAN_BYTES;
    let (rows, complete) = FileEventJournal::inspect_open_through(
        file,
        traces.display().join(filename),
        at.sequence,
        limit,
    )
    .map_err(|_| HistoryCoverage::Unreadable)?
    .ok_or(if past_scan_limit {
        HistoryCoverage::Bounded
    } else {
        HistoryCoverage::Missing
    })?;
    if rows.iter().any(|row| row.run_id != at.run_id)
        || rows.first().is_none_or(|row| row.seq == 0)
        || rows
            .windows(2)
            .any(|pair| pair[0].seq.checked_add(1) != Some(pair[1].seq))
        || rows.last().is_none_or(|row| row.seq != at.sequence)
    {
        return Err(HistoryCoverage::Unreadable);
    }
    Ok((rows, complete))
}

fn trace_io_coverage(error: &std::io::Error) -> HistoryCoverage {
    match error.kind() {
        std::io::ErrorKind::NotFound => HistoryCoverage::Missing,
        _ => HistoryCoverage::Unreadable,
    }
}

impl ReviewRows {
    fn observe(&mut self, rows: &[RuntimeEventEnvelope], task: &TaskRecordSnapshot) {
        let mut dispatch = None;
        let mut active = None;
        let mut pending_answer = None;
        let mut answer_source: Option<AnswerSource> = None;
        let mut admitted_draft = None;
        let mut authored_draft = None;
        let mut ended = false;
        for (index, row) in rows.iter().enumerate() {
            // Legacy or interrupted success without an adjacent, attributed
            // barrier cannot carry a delivery verdict forward.
            if ended
                && !matches!(
                    &row.event,
                    RuntimeEvent::RuntimeCommitBarrier {
                        kind: RuntimeCommitKind::Turn,
                        turn: Some(_),
                        ..
                    }
                )
            {
                self.terminal = None;
                self.autonomous_stop = None;
            }
            let position = Position {
                run_id: row.run_id,
                sequence: row.seq,
            };
            match &row.event {
                RuntimeEvent::ModelDispatchRecordedV1 { context, directive } => {
                    dispatch = Some((context.turn_id, context.operation_id, directive.as_ref()));
                }
                RuntimeEvent::ModelStarted {
                    turn_id,
                    operation_id,
                    ..
                } => {
                    let source = dispatch.take().and_then(|(turn, operation, source)| {
                        (turn == *turn_id && operation == *operation_id)
                            .then_some(source)
                            .flatten()
                    });
                    if active != Some((*turn_id, source)) {
                        answer_source = None;
                        if source.is_some_and(|source| source.task_id == task.id) {
                            self.terminal = None;
                            self.autonomous_stop = None;
                        }
                    }
                    active = Some((*turn_id, source));
                    pending_answer = None;
                    admitted_draft = None;
                    authored_draft = None;
                }
                RuntimeEvent::OperationAccepted { snapshot }
                    if snapshot.identity.tool_name == "task.manage" =>
                {
                    let id = &snapshot.identity;
                    admitted_draft = (snapshot.validate().is_ok()
                        && id.run_id == row.run_id
                        && id.task_id == Some(task.id)
                        && active.is_some_and(|(turn, _)| turn == id.turn_id))
                    .then_some(id);
                }
                RuntimeEvent::ToolStarted { call } if call.name == "task.manage" => {
                    authored_draft = admitted_draft
                        .take()
                        .filter(|id| {
                            id.call_id == call.id
                                && id.argument_digest
                                    == agent_contracts::ArgumentDigest::from_json(&call.arguments)
                        })
                        .and_then(|_| {
                            let report: agent_contracts::ExecutionDispositionReport =
                                serde_json::from_value(
                                    call.arguments.get("execution_disposition")?.clone(),
                                )
                                .ok()?;
                            let text = call.arguments.get("final_answer")?.as_str()?;
                            report.validate_final_answer(text).ok()?;
                            Some((&call.id, text, report))
                        });
                }
                RuntimeEvent::AssistantMessage { content } if !content.trim().is_empty() => {
                    if let Some((turn, source)) = active {
                        pending_answer = Some((turn, source, content, answer_source.clone()));
                    }
                }
                RuntimeEvent::ToolFinished { output, facts }
                    if facts.as_ref().is_none_or(|f| f.validate().is_ok())
                        && active.is_some_and(|(_, source)| {
                            source.is_some_and(|source| source.task_id == task.id)
                        }) =>
                {
                    let (turn, source) = active.expect("matched active turn");
                    if output.tool_name == "task.manage"
                        && let Some((id, text, report)) = authored_draft.take()
                        && *id == output.call_id
                        && output.ok
                        && output.metadata["final_answer_submitted"] == true
                        && output.metadata["execution_disposition_accepted"] == true
                        && let Some(directive) = source
                    {
                        let basis = &output.metadata["draft_basis"];
                        self.draft = Some(PendingAnswer {
                            position,
                            turn_id: turn,
                            directive: directive.clone(),
                            call_id: id.clone(),
                            text: text.into(),
                            evidence_call_ids: report.evidence_call_ids,
                            anchor_revision: basis["anchor_revision"].as_u64(),
                            workspace_revision: basis["workspace_revision"].as_u64(),
                            basis_status: "unconfirmed",
                        });
                    }
                    let reuse =
                        answer_source
                            .as_ref()
                            .zip(source)
                            .is_some_and(|(evidence, directive)| {
                                exact_reuse_of_source(
                                    rows,
                                    index,
                                    evidence.position,
                                    turn,
                                    directive,
                                )
                                .is_some()
                            });
                    if !reuse && invalidates_source(output, facts.as_ref().map(|row| &row.facts)) {
                        answer_source = None;
                    }
                    if let Some(facts) = facts {
                        self.tool_row(
                            output,
                            &facts.facts,
                            position,
                            turn,
                            source,
                            &mut answer_source,
                        );
                    }
                }
                RuntimeEvent::ToolFinished {
                    facts: Some(facts), ..
                } if facts.validate().is_err() => {
                    answer_source = None;
                }
                RuntimeEvent::RuntimeCommitBarrier {
                    kind: RuntimeCommitKind::Turn,
                    turn: Some(identity),
                    ..
                } if identity.task_id == task.id && ended => {
                    self.terminal = Some(WorkTurnResult::Known {
                        task_id: task.id,
                        run_id: position.run_id,
                        turn_id: identity.turn_id,
                        sequence: row.seq,
                        outcome: WorkTurnOutcome::Completed,
                    });
                    if let Some((turn_id, directive, text, source)) = pending_answer.take()
                        && turn_id == identity.turn_id
                        && directive.is_none_or(|source| source.task_id == task.id)
                    {
                        self.answer_questions.clear();
                        for c in self.checks.values().filter(|c| {
                            directive.is_some()
                                && c.directive.as_ref() == directive
                                && c.source_digest.is_some()
                        }) {
                            for name in c.runner_evidence.coverage_questions(text) {
                                self.answer_questions.push(json!({"reported_test":name,"call_id":c.call_id,"position":c.position,
                                    "source":c.source_digest,"artifact":c.artifact,"status":"compare_claim_with_test_body"}));
                            }
                        }
                        self.answer = Some(Answer {
                            position,
                            turn_id,
                            directive: directive.cloned(),
                            addresses_current_instruction: matches_current(directive, task),
                            source,
                            text: text.clone(),
                        });
                        self.draft = None;
                    }
                    active = None;
                }
                RuntimeEvent::RuntimeCommitBarrier {
                    kind: RuntimeCommitKind::Turn,
                    turn,
                    ..
                } if turn
                    .as_ref()
                    .is_none_or(|identity| identity.task_id == task.id) =>
                {
                    self.terminal = None;
                    self.autonomous_stop = None;
                }
                RuntimeEvent::AutonomousExecutionStopped {
                    task_id, reason, ..
                } if *task_id == task.id => {
                    self.autonomous_stop = Some(*reason);
                }
                RuntimeEvent::TurnFailed {
                    task_id,
                    turn_id,
                    class,
                    retryable,
                } => {
                    if *task_id == Some(task.id) {
                        self.terminal = Some(WorkTurnResult::Known {
                            task_id: task.id,
                            run_id: position.run_id,
                            turn_id: *turn_id,
                            sequence: row.seq,
                            outcome: WorkTurnOutcome::Failed {
                                class: *class,
                                retryable: *retryable,
                            },
                        });
                    } else if task_id.is_none() {
                        self.terminal = None;
                        self.autonomous_stop = None;
                    }
                    active = None;
                    pending_answer = None;
                }
                RuntimeEvent::TurnCancelled {
                    task_id,
                    turn_id,
                    reason,
                    ..
                } => {
                    if *task_id == Some(task.id) {
                        self.terminal = Some(WorkTurnResult::Known {
                            task_id: task.id,
                            run_id: position.run_id,
                            turn_id: *turn_id,
                            sequence: row.seq,
                            outcome: WorkTurnOutcome::Cancelled { reason: *reason },
                        });
                    } else if task_id.is_none() {
                        self.terminal = None;
                        self.autonomous_stop = None;
                    }
                    active = None;
                    pending_answer = None;
                }
                RuntimeEvent::TurnCommitFailed { .. } => {
                    self.terminal = None;
                    self.autonomous_stop = None;
                    active = None;
                    pending_answer = None;
                }
                RuntimeEvent::FocusChanged { .. } | RuntimeEvent::FocusCleared => {
                    active = None;
                    pending_answer = None;
                }
                _ => {}
            }
            ended = matches!(row.event, RuntimeEvent::TurnCompleted);
        }
        if ended {
            self.terminal = None;
            self.autonomous_stop = None;
        }
    }

    fn tool_row(
        &mut self,
        output: &ToolOutput,
        facts: &agent_contracts::ToolExecutionFacts,
        position: Position,
        turn: TurnId,
        directive: Option<&DirectiveSource>,
        answer_source: &mut Option<AnswerSource>,
    ) {
        let verification = output.tool_name == "verify.run";
        if verification {
            if let Some((recipe, exit_code)) = verification_exit(
                output,
                facts,
                position,
                turn,
                directive.map(|source| source.task_id),
            ) {
                if let Some(digest) = facts.verification_source_digest() {
                    *answer_source = Some(AnswerSource {
                        digest,
                        source_scope: facts.verification_source_scope(),
                        position,
                        recipe: recipe.clone(),
                        call_id: output.call_id.clone(),
                        status: SourceState::Unconfirmed,
                    });
                }
                let runner_evidence = SuiteEvidence::for_recipe(
                    &recipe.recipe_id,
                    &recipe.recipe_revision,
                    &output.model_content,
                );
                self.checks.insert(
                    recipe.recipe_id.clone(),
                    Check {
                        position,
                        recipe: recipe.clone(),
                        directive: directive.cloned(),
                        passed: verification_passed(output, &runner_evidence),
                        exit_code,
                        coverage: output
                            .metadata
                            .get("recipe_coverage")
                            .cloned()
                            .unwrap_or(Value::Null),
                        artifact: output.artifact_ref.clone(),
                        source_digest: facts.verification_source_digest(),
                        source_scope: facts.verification_source_scope(),
                        source_status: SourceState::Unconfirmed,
                        source_digest_status: SourceDigestState::Unconfirmed,
                        runner_evidence,
                        call_id: output.call_id.clone(),
                        observed_executable: facts
                            .invocation()
                            .map(|inv| inv.resolved_program.as_str())
                            .filter(|program| !program.is_empty())
                            .or_else(|| {
                                output
                                    .metadata
                                    .get("argv")
                                    .and_then(Value::as_array)
                                    .and_then(|argv| argv.first())
                                    .and_then(Value::as_str)
                            })
                            .map(str::to_owned),
                    },
                );
            } else if facts.approval_refusal().is_none() {
                self.unconfirmed_checks += 1;
            }
        }
        if output.ok
            && output.tool_name == "fs.read"
            && facts.may_mutate_workspace() == Some(false)
            && let [touch] = facts.resource_touches()
            && let Some(write) = self.changes.get_mut(&touch.path)
            && let Some(window) = agent_contracts::file_read_window_from_output(output, touch)
            && window.complete
            && window.covers_file
            && window
                .revision
                .as_deref()
                .and_then(|s| s.parse::<ContentDigest>().ok())
                == Some(write.written_digest)
        {
            write.last_matching_read_turn = Some(turn);
        }
        if facts.may_mutate_workspace() != Some(true) {
            return;
        }
        let file_tool = matches!(
            output.tool_name.as_str(),
            "fs.write" | "edit.replace" | "edit.patch" | "edit.append" | "edit.json"
        );
        if !file_tool || !output.ok || facts.resource_touches().is_empty() {
            if !(verification && facts.verification_source_digest().is_some())
                && !facts
                    .failure_diagnosis()
                    .is_some_and(|row| row.class.nothing_executed())
            {
                self.unresolved_write_scope += 1;
            }
            return;
        }
        if output.tool_name == "edit.patch"
            && output.metadata["files"]
                .as_array()
                .is_some_and(|files| files.len() > facts.resource_touches().len())
        {
            self.unresolved_write_scope += 1;
        }
        for touch in facts.resource_touches() {
            if let Some(digest) = touch
                .revision
                .as_deref()
                .and_then(|value| value.parse().ok())
            {
                self.changes.insert(
                    touch.path.clone(),
                    WriteRecord {
                        position,
                        turn_id: turn,
                        written_in_latest_turn: None,
                        last_matching_read_turn: None,
                        path: touch.path.clone(),
                        tool: output.tool_name.clone(),
                        written_digest: digest,
                        status: FileState::Unconfirmed,
                    },
                );
            } else {
                self.unresolved_write_scope += 1;
            }
        }
    }
}

#[derive(Serialize)]
struct Continuation {
    reason: &'static str,
    operator_action: RecoveryAction,
    command: Option<String>,
    checkpoint_budget: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_budget_refusal: Option<RuntimeFailureClass>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum RecoveryAction {
    SelectTask,
    ReconcileEffects,
    RecoverInstruction,
    ReconcileUsage,
    CheckClock,
    ReviewTaskBudget,
    InspectAdmissionWindow,
    ContinueAfterOutputLimit,
    ContinueAfterOutputFormat,
    RecheckVerificationAndContinue,
    ContinueTask,
}

impl RecoveryAction {
    fn guidance(self) -> &'static str {
        match self {
            Self::SelectTask => "Select an active Task or give the session a new instruction.",
            Self::ReconcileEffects => {
                "Reconcile outstanding tool effects and confirm cleanup before continuing."
            }
            Self::RecoverInstruction => {
                "Restore the retained instruction or give this session an explicit replacement."
            }
            Self::ReconcileUsage => {
                "Inspect the unconfirmed dispatch and reconcile its usage before continuing."
            }
            Self::CheckClock => {
                "Check the host clock against the checkpoint before using its deadline."
            }
            Self::ReviewTaskBudget => {
                "Review this Task's deadline and remaining decisions before assigning more work."
            }
            Self::InspectAdmissionWindow => {
                "Check the current operator allocation and outstanding usage before continuing this Task."
            }
            Self::ContinueAfterOutputLimit => {
                "Continue the same Task with a fresh response. If clipping repeats, check the output limit or request smaller steps."
            }
            Self::ContinueAfterOutputFormat => {
                "Continue the same Task with a fresh response. If malformed output repeats, check the model protocol settings."
            }
            Self::RecheckVerificationAndContinue => {
                "Continue the same Task to verify the prerequisite on the current source."
            }
            Self::ContinueTask => "Continue from this Task's checkpoint and retained instruction.",
        }
    }

    fn can_suggest_continue(self) -> bool {
        matches!(
            self,
            Self::ContinueTask
                | Self::ContinueAfterOutputLimit
                | Self::ContinueAfterOutputFormat
                | Self::RecheckVerificationAndContinue
        )
    }
}

fn continuation(
    name: &str,
    task: &TaskRecordSnapshot,
    has_instruction: bool,
    effect_debt: bool,
    latest: &WorkTurnResult,
    needs_current_prerequisite: bool,
) -> Continuation {
    use RecoveryAction as Action;
    let budget = task.resume.autonomous_budget.as_deref();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        });
    let failure = match latest {
        WorkTurnResult::Known {
            outcome: WorkTurnOutcome::Failed { class, .. },
            ..
        } => Some(*class),
        _ => None,
    };
    let recheck = needs_current_prerequisite && budget.is_some();
    let last_budget_refusal = failure.filter(|class| {
        matches!(
            class,
            RuntimeFailureClass::RunInputBudget
                | RuntimeFailureClass::RunOutputBudget
                | RuntimeFailureClass::RunRequestBudget
                | RuntimeFailureClass::RunCostBudget
                | RuntimeFailureClass::RunBudget
        )
    });
    let (reason, action) = if task.status != TaskStatus::Active {
        ("no_active_task", Action::SelectTask)
    } else if effect_debt {
        ("effect_recovery_required", Action::ReconcileEffects)
    } else if !has_instruction {
        ("instruction_unavailable", Action::RecoverInstruction)
    } else if budget.is_some_and(|b| b.has_unconfirmed_usage()) {
        ("usage_needs_reconciliation", Action::ReconcileUsage)
    } else if budget.is_some_and(|b| now < b.observed_at_ms) {
        ("clock_unconfirmed", Action::CheckClock)
    } else if budget.is_some_and(|b| b.deadline_ms <= now) {
        ("deadline_expired", Action::ReviewTaskBudget)
    } else if budget.is_some_and(|b| b.decisions_used >= b.decision_limit) {
        ("decision_budget_exhausted", Action::ReviewTaskBudget)
    } else if recheck {
        (
            "verification_prerequisite_requires_recheck",
            Action::RecheckVerificationAndContinue,
        )
    } else {
        let action = if last_budget_refusal.is_some() {
            Action::InspectAdmissionWindow
        } else {
            match failure {
                Some(RuntimeFailureClass::ModelOutputLimit) => Action::ContinueAfterOutputLimit,
                Some(RuntimeFailureClass::ModelOutputFormat) => Action::ContinueAfterOutputFormat,
                _ => Action::ContinueTask,
            }
        };
        ("runtime_recovery_checks_required", action)
    };
    Continuation {
        reason,
        operator_action: action,
        command: action.can_suggest_continue().then(|| format!("agent-session --session={name} --continue")),
        checkpoint_budget: budget.map(|b| json!({"used": b.decisions_used, "limit": b.decision_limit, "deadline_ms": b.deadline_ms})),
        last_budget_refusal: if matches!(action, Action::RecheckVerificationAndContinue) {
            None
        } else {
            last_budget_refusal
        },
    }
}

impl SessionReview {
    pub fn include_settings_path(&mut self, settings: &Path) {
        if self.continuation.command.is_none() {
            return;
        }
        let settings = settings
            .canonicalize()
            .unwrap_or_else(|_| settings.to_owned());
        let argument = format!("--settings={}", settings.display());
        let quoted = if cfg!(windows) {
            argument.replace('\'', "''")
        } else {
            argument.replace('\'', "'\"'\"'")
        };
        self.continuation.command = Some(format!(
            "agent-session '{quoted}' --session={} --continue",
            self.session,
        ));
    }

    pub fn text(&self) -> String {
        let mut out = format!("Latest turn delivery  {}", label(self.delivery));
        match &self.latest_turn {
            WorkTurnResult::Known {
                turn_id, outcome, ..
            } => {
                match outcome {
                    WorkTurnOutcome::Completed => out.push_str("  completed"),
                    WorkTurnOutcome::Failed { class, .. } => {
                        let _ = write!(out, "  failed ({})", label(class));
                    }
                    WorkTurnOutcome::Cancelled { reason } => {
                        let _ = write!(out, "  cancelled ({})", label(reason));
                    }
                }
                let _ = write!(out, "  turn {turn_id}");
            }
            WorkTurnResult::Unknown => out.push_str("  terminal unavailable"),
        }
        out.push('\n');
        if let Some(answer) = &self.answer {
            let _ = write!(out, "Last committed answer  turn {}", answer.turn_id);
            if let Some(source) = &answer.source {
                let _ = writeln!(
                    out,
                    "  observed source sha256:{}  {}",
                    source.digest,
                    label(source.status)
                );
            } else {
                out.push_str("  source unconfirmed\n");
            }
        } else {
            out.push_str("Last committed answer  unavailable in reviewed history\n");
        }
        if let Some(source) = self.workspace_source_digest {
            let _ = writeln!(out, "Current workspace source  sha256:{source}");
        }
        let _ = writeln!(out, "Continuation  {}", self.continuation.reason);
        let _ = write!(
            out,
            "Next action  {}",
            self.continuation.operator_action.guidance()
        );
        if self.continuation.command.is_some()
            && self
                .answer
                .as_ref()
                .and_then(|answer| answer.source.as_ref())
                .is_some_and(|source| matches!(source.status, SourceState::SourceChanged))
        {
            out.push_str(" Recheck the current source before reusing the previous result.");
        }
        out.push('\n');
        if let Some(command) = &self.continuation.command {
            let _ = writeln!(out, "{command}");
        }
        for failure in &self.failed_turns {
            let _ = writeln!(
                out,
                "Failed turn  {}  {}",
                failure.turn_id,
                label(failure.class)
            );
        }
        let _ = writeln!(
            out,
            "\nSession {}  Task {} ({})\nCheckpoint {} / event {}  History {}",
            self.session,
            self.task_id,
            label(self.task_status),
            self.checkpoint_sequence,
            self.checkpoint.sequence,
            label(self.history)
        );
        let _ = writeln!(out, "\nOriginal goal\n{}", visible(&self.original_goal));
        if let Some(instruction) = &self.instruction {
            if instruction != &self.original_goal {
                let _ = writeln!(
                    out,
                    "\nCurrent instruction (revision {})\n{}",
                    self.directive_revision,
                    visible(instruction)
                );
            }
        } else {
            out.push_str("\nCurrent instruction body unavailable.\n");
        }
        if let Some(answer) = &self.answer {
            let scope = if answer.addresses_current_instruction {
                "current instruction"
            } else {
                "earlier or unconfirmed instruction"
            };
            let _ = writeln!(
                out,
                "\nLast committed answer ({scope})\n{}",
                visible(&answer.text)
            );
        } else {
            out.push_str("\nNo committed answer found in the reviewed history.\n");
        }
        if let Some(draft) = &self.pending_answer {
            let _ = writeln!(
                out,
                "\nPending model draft (uncommitted, basis {}, call {})\n{}",
                draft.basis_status,
                visible(&draft.call_id),
                visible(&draft.text)
            );
        }
        if let Some(cases) = &self.case_checks {
            for check in cases {
                let r = &check.observation;
                let _ = writeln!(
                    out,
                    "Case {} {} {} {} source={} call={} reassessment={} user_example={} needs_review={}",
                    visible(&r.case.target),
                    r.case.input,
                    r.case.mode,
                    label(r.case.outcome),
                    label(check.source_status),
                    visible(&r.call_id),
                    r.reassessed_by
                        .as_ref()
                        .map_or("none", |x| x.call_id.as_str()),
                    label(check.declared_example),
                    check.needs_recheck
                );
            }
            if let Some(omitted) = self.case_checks_omitted.filter(|n| *n > 0) {
                let _ = writeln!(out, "Additional case observations omitted: {omitted}");
            }
        }
        for question in &self.answer_coverage_questions {
            let _ = writeln!(
                out,
                "Coverage claim needs checking against reported test {}",
                visible(&question.to_string())
            );
        }
        for row in &self.writes {
            let _ = writeln!(out, "Write {}  {}", visible(&row.path), label(row.status));
            let _ = writeln!(
                out,
                "  Recorded in turn {} ({})",
                row.turn_id,
                match row.written_in_latest_turn {
                    Some(true) => "latest turn",
                    Some(false) => "earlier turn",
                    None => "latest turn unknown",
                }
            );
            if let Some(turn) = row.last_matching_read_turn {
                let _ = writeln!(out, "  Last full read of that version in turn {turn}");
            }
        }
        if self.unresolved_write_scope > 0 {
            let _ = writeln!(
                out,
                "{} operations have an unconfirmed write scope.",
                self.unresolved_write_scope
            );
        }
        for row in &self.checks {
            let outcome = match row.runner_evidence.reported_counts {
                Some(counts) if counts.has_inconclusive() && row.exit_code == 0 => {
                    "inconclusive_tests"
                }
                Some(counts) if counts.executed == 0 && !counts.has_inconclusive() => {
                    "no_tests_executed"
                }
                _ if row.passed => "passed",
                _ => "failed",
            };
            let _ = writeln!(
                out,
                "Check {}@{}  {outcome}  {}  {}  exit={}",
                visible(&row.recipe.recipe_id),
                visible(&row.recipe.recipe_revision),
                label(row.source_status),
                row.coverage,
                row.exit_code
            );
            if matches!(row.source_status, SourceState::Unconfirmed)
                && matches!(
                    row.source_digest_status,
                    SourceDigestState::MatchesObservedInputs
                )
            {
                let _ = writeln!(
                    out,
                    "  Source matches the receipt. Applicability remains unconfirmed."
                );
            }
            if row.source_scope == VerificationSourceScope::CtestBuild {
                let _ = writeln!(
                    out,
                    "  Source scope  CTest build inputs, excluding the runner's generated reports"
                );
            }
            if let Some(counts) = row.runner_evidence.reported_counts {
                let _ = writeln!(out, "  Runner counts  {counts}");
            }
            if !row.runner_evidence.reported_tests.is_empty() {
                let _ = writeln!(
                    out,
                    "  Runner reported {} (call {})",
                    visible(&row.runner_evidence.reported_tests.join(", ")),
                    visible(&row.call_id)
                );
            }
            for summary in &row.runner_evidence.reported_summaries {
                let _ = writeln!(
                    out,
                    "  Reported at {}  {}",
                    visible(&row.call_id),
                    visible(summary)
                );
            }
        }
        for action in &self.verification_actions {
            use WorkVerificationActionOutcome as Outcome;
            let label = match &action.outcome {
                Outcome::NotStarted { reason } => format!("not started ({})", reason.description()),
                Outcome::AwaitingDispatch => "awaiting dispatch confirmation".into(),
                Outcome::Unconfirmed => "process outcome unconfirmed".into(),
                Outcome::ProcessObserved { process } => match process.exit_code {
                    Some(code) => format!("process exit={code}"),
                    None => format!("process {}", label(process.state)),
                },
            };
            let _ = writeln!(
                out,
                "Verification action {}  {}  call {}",
                visible(&action.recipe_id),
                label,
                visible(&action.call_id),
            );
            if let Some(recipe) = &action.prerequisite_recipe_id {
                let _ = writeln!(out, "  Prerequisite {}", visible(recipe));
            }
        }
        if !self.verification_actions_complete {
            out.push_str("Verification action history is incomplete.\n");
        }
        if self.unconfirmed_checks > 0 {
            let _ = writeln!(
                out,
                "{} check requests lack a matching native exit receipt.",
                self.unconfirmed_checks
            );
        }
        for recipe in &self.recipes_without_receipt_in_view {
            let _ = writeln!(
                out,
                "Check {}  receipt unavailable in reviewed history",
                visible(recipe)
            );
        }
        for item in &self.open_items_from_task {
            let _ = writeln!(out, "Open item recorded by task  {}", visible(item));
        }
        if self.rows_truncated {
            out.push_str("Some paths or checks were omitted by the display limit.\n");
        }
        out
    }
}

fn label(value: impl Serialize) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn visible(text: &str) -> String {
    text.chars().filter(|&ch| ch == '\n' || (!ch.is_control()
        && !matches!(ch, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_execution_keeps_the_native_exit_but_is_not_a_passing_suite() {
        let run = RunId::new();
        let turn = TurnId::new();
        let recipe = VerificationProbe {
            recipe_id: "cmake.ctest".into(),
            recipe_revision: "r2".into(),
            definition_digest: format!("sha256-{}", ContentDigest::sha256_bytes(b"recipe")),
        };
        let output = ToolOutput {
            call_id: "ctest-skip".into(),
            tool_name: "verify.run".into(),
            ok: true,
            summary: "raw exit 0".into(),
            model_content: "1/1 Test #1: only ...........................***Skipped   0.00 sec\n100% tests passed, 0 tests failed out of 1\n".into(),
            artifact_ref: None,
            metadata: json!({}),
        };
        let facts = agent_contracts::ToolExecutionFacts::empty()
            .with_invocation(Some(agent_contracts::NativeInvocation {
                identity: agent_contracts::ToolOperationIdentity {
                    run_id: run,
                    task_id: None,
                    turn_id: turn,
                    scope_id: None,
                    operation_id: agent_contracts::OperationId::new(),
                    generation: 1,
                    call_id: output.call_id.clone(),
                    tool_name: output.tool_name.clone(),
                    argument_digest: agent_contracts::ArgumentDigest::from_json(&json!({})),
                },
                resolved_program: "ctest".into(),
                cwd: ".".into(),
                paths_partial: false,
            }))
            .with_verification_probe(recipe)
            .with_process_outcome(agent_contracts::ExecutionProcessOutcome {
                state: ExecutionProcessState::Exited,
                exit_code: Some(0),
                success: Some(true),
                output_pending: false,
            });
        let mut rows = ReviewRows::default();
        rows.tool_row(
            &output,
            &facts,
            Position {
                run_id: run,
                sequence: 1,
            },
            turn,
            None,
            &mut None,
        );
        assert_eq!(rows.unconfirmed_checks, 0);
        let check = &rows.checks["cmake.ctest"];
        assert!(!check.passed);
        assert_eq!(check.exit_code, 0);
        assert_eq!(
            check.runner_evidence.reported_counts,
            Some(agent_contracts::SuiteCounts {
                collected: 1,
                executed: 0,
                skipped: 1,
                ..Default::default()
            })
        );
    }

    #[test]
    fn requires_the_native_receipt_and_matching_exact_reuse_events() {
        use agent_contracts::{
            ArgumentDigest, ExecutionFactsEnvelope, ExecutionProcessOutcome, NativeInvocation,
            OperationId, RuntimeInputId, ToolExecutionFacts, ToolOperationIdentity,
        };
        let run_id = RunId::new();
        let turn_id = TurnId::new();
        let task_id = TaskId::new();
        let digest = ContentDigest::sha256_bytes(b"native source");
        let arguments = ArgumentDigest::from_json(&json!({"recipe_id": "review.source"}));
        let directive = DirectiveSource {
            task_id,
            input_id: RuntimeInputId::new(),
            revision: 3,
            digest,
        };
        let origin = ToolOutput {
            call_id: "verify-first".into(),
            tool_name: "verify.run".into(),
            ok: true,
            summary: "verified".into(),
            model_content: String::new(),
            artifact_ref: Some(format!("artifact://v1/{run_id}/process/{digest}")),
            metadata: json!({}),
        };
        let facts = ToolExecutionFacts::empty()
            .with_invocation(Some(NativeInvocation {
                identity: ToolOperationIdentity {
                    run_id,
                    task_id: Some(task_id),
                    turn_id,
                    scope_id: None,
                    operation_id: OperationId::new(),
                    generation: 1,
                    call_id: origin.call_id.clone(),
                    tool_name: origin.tool_name.clone(),
                    argument_digest: arguments,
                },
                resolved_program: "verifier".into(),
                cwd: ".".into(),
                paths_partial: false,
            }))
            .with_process_outcome(ExecutionProcessOutcome {
                state: ExecutionProcessState::Exited,
                exit_code: Some(0),
                success: Some(true),
                output_pending: false,
            })
            .with_verification_probe(VerificationProbe {
                recipe_id: "review.source".into(),
                recipe_revision: "r1".into(),
                definition_digest: format!("sha256-{digest}"),
            })
            .with_verification_source_digest(Some(digest));
        let pass = |kind| RuntimeEvent::ExecutionVerificationPass {
            kind,
            equivalence: VerificationPassEquivalence::Exact,
            tool_name: "verify.run".into(),
            argument_digest: arguments.to_string(),
            verification_identity: digest.to_string(),
            anchor_revision: 2,
            directive_revision: 3,
            workspace_revision: 4,
        };
        let reused = ToolOutput {
            call_id: "verify-reuse".into(),
            metadata: json!({"verification_pass_reused": true}),
            ..origin.clone()
        };
        let mut rows = [
            RuntimeEvent::ToolFinished {
                output: origin,
                facts: Some(ExecutionFactsEnvelope::new(facts)),
            },
            pass(VerificationPassEventKind::Recorded),
            pass(VerificationPassEventKind::Reused),
            RuntimeEvent::ToolFinished {
                output: reused,
                facts: None,
            },
        ]
        .into_iter()
        .enumerate()
        .map(|(index, event)| RuntimeEventEnvelope {
            run_id,
            seq: 10 + index as u64,
            timestamp_ms: 1,
            event,
        })
        .collect::<Vec<_>>();
        let observed = Position {
            run_id,
            sequence: 10,
        };
        assert!(exact_reuse_of_source(&rows, 3, observed, turn_id, &directive).is_some());
        assert!(exact_reuse_of_source(&rows, 3, observed, TurnId::new(), &directive).is_none());
        let newer = DirectiveSource {
            revision: directive.revision + 1,
            ..directive.clone()
        };
        assert!(exact_reuse_of_source(&rows, 3, observed, turn_id, &newer).is_none());
        if let RuntimeEvent::ExecutionVerificationPass { equivalence, .. } = &mut rows[2].event {
            *equivalence = VerificationPassEquivalence::DomainEquivalent {
                domain_id: "review".into(),
            };
        }
        assert!(exact_reuse_of_source(&rows, 3, observed, turn_id, &directive).is_none());
        rows[2].event = RuntimeEvent::Warning {
            message: "verification_pass_reused".into(),
        };
        assert!(exact_reuse_of_source(&rows, 3, observed, turn_id, &directive).is_none());
    }

    fn task() -> TaskRecordSnapshot {
        serde_json::from_value(json!({
            "id": TaskId::new(), "goal": "Check the project", "status": "active",
            "created_at_ms": 1, "last_active_ms": 1
        }))
        .unwrap()
    }

    #[test]
    fn delivery_requires_the_current_turns_committed_answer() {
        let task = task();
        let old = Answer {
            position: Position {
                run_id: RunId::new(),
                sequence: 20,
            },
            turn_id: TurnId::new(),
            directive: None,
            addresses_current_instruction: true,
            source: None,
            text: "The old answer still belongs to this instruction.".into(),
        };
        let failed = WorkTurnResult::Known {
            task_id: task.id,
            run_id: RunId::new(),
            turn_id: TurnId::new(),
            sequence: 13,
            outcome: WorkTurnOutcome::Failed {
                class: RuntimeFailureClass::ModelOutputFormat,
                retryable: false,
            },
        };
        let original = WorkTurnResult::Known {
            task_id: task.id,
            run_id: old.position.run_id,
            turn_id: old.turn_id,
            sequence: old.position.sequence,
            outcome: WorkTurnOutcome::Completed,
        };
        assert!(matches!(
            Delivery::from_turn(&original, Some(&old)),
            Delivery::Delivered
        ));
        assert!(matches!(
            Delivery::from_turn(&failed, Some(&old)),
            Delivery::NotDelivered
        ));
        assert!(matches!(
            Delivery::from_turn(&original, None),
            Delivery::Unconfirmed
        ));

        let mut rows = ReviewRows {
            answer: Some(old),
            terminal: Some(original),
            ..Default::default()
        };
        rows.observe(
            &[RuntimeEventEnvelope {
                run_id: RunId::new(),
                seq: 21,
                timestamp_ms: 1,
                event: RuntimeEvent::TurnCompleted,
            }],
            &task,
        );
        assert!(rows.terminal.is_none());
        assert!(rows.answer.is_some());
    }

    #[test]
    fn blocked_recovery_has_no_continue_command() {
        let task = task();
        let failed = |class| WorkTurnResult::Known {
            task_id: task.id,
            run_id: RunId::new(),
            turn_id: TurnId::new(),
            sequence: 13,
            outcome: WorkTurnOutcome::Failed {
                class,
                retryable: false,
            },
        };
        let clipped = failed(RuntimeFailureClass::ModelOutputLimit);
        let ready = continuation("review", &task, true, false, &clipped, false);
        assert!(matches!(
            ready.operator_action,
            RecoveryAction::ContinueAfterOutputLimit
        ));
        assert!(ready.command.is_some());
        let blocked = continuation("review", &task, true, true, &clipped, false);
        assert!(matches!(
            blocked.operator_action,
            RecoveryAction::ReconcileEffects
        ));
        assert!(blocked.command.is_none());
        let budget = failed(RuntimeFailureClass::RunRequestBudget);
        let blocked = continuation("review", &task, true, false, &budget, false);
        assert!(matches!(
            blocked.operator_action,
            RecoveryAction::InspectAdmissionWindow
        ));
        assert!(blocked.command.is_none());
    }
}
