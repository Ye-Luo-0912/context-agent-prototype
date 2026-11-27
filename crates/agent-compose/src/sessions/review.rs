//! A read model over a verified named checkpoint and its covered event lineage.
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write;
use std::path::Path;

use agent_contracts::{
    AutonomousStopReason, ContentDigest, DirectiveSource, ExecutionProcessState, RunId,
    RuntimeCommitKind, RuntimeEvent, RuntimeEventEnvelope, TaskId, ToolOutput, TurnId,
    VerificationProbe,
};
use agent_runtime::work::{WorkTurnOutcome, WorkTurnResult};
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

#[derive(Clone, Copy, Serialize)]
struct Position {
    run_id: RunId,
    sequence: u64,
}

#[derive(Serialize)]
struct Answer {
    position: Position,
    turn_id: TurnId,
    directive: Option<DirectiveSource>,
    addresses_current_instruction: bool,
    text: String,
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
    source_status: SourceState,
    runner_evidence: agent_contracts::SuiteEvidence,
    call_id: String,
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

#[derive(Clone, Copy, Serialize)]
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
    original_goal: String,
    instruction: Option<String>,
    directive_revision: u64,
    checkpoint: Position,
    checkpoint_sequence: u64,
    system_policy_pin: Option<ContentDigest>,
    history: HistoryCoverage,
    rows_truncated: bool,
    answer: Option<Answer>,
    pending_answer: Option<PendingAnswer>,
    latest_turn: WorkTurnResult,
    autonomous_stop: Option<AutonomousStopReason>,
    writes: Vec<WriteRecord>,
    unresolved_write_scope: usize,
    checks: Vec<Check>,
    case_checks: Option<Vec<CaseCheck>>,
    case_checks_omitted: Option<usize>,
    answer_coverage_questions: Vec<Value>,
    unconfirmed_checks: usize,
    recipes_without_receipt_in_view: Vec<String>,
    open_items_from_task: Vec<String>,
    continuation: Value,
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
        for rows in segments.iter().rev() {
            projected.observe(rows, &task);
        }
        let needs_source = task.resume.comparisons.is_some()
            || projected.checks.values().any(|c| c.source_digest.is_some());
        let current_source = needs_source
            .then(|| Workspace::project_source_digest(&workspace).ok())
            .flatten();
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
            .filter(|r| !projected.checks.contains_key(&r.id))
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
            check.source_status = match (
                recipes.get(&check.recipe.recipe_id),
                check.source_digest,
                current_source,
            ) {
                (None, _, _) => SourceState::Unconfirmed,
                (Some(recipe), _, _) if recipes.fault_probe(recipe) != check.recipe => {
                    SourceState::RecipeChanged
                }
                (Some(_), Some(observed), Some(current)) if current != observed => {
                    SourceState::SourceChanged
                }
                (Some(_), Some(_), Some(_)) if matches_current(check.directive.as_ref(), &task) => {
                    SourceState::MatchesObservedInputs
                }
                (Some(_), Some(_), Some(_)) if check.directive.is_some() => {
                    SourceState::EarlierInstruction
                }
                _ => SourceState::Unconfirmed,
            };
        }
        let mut continuation = continuation(&name, &task, instruction.is_some(), effect_debt);
        if let Some(WorkTurnResult::Known {
            outcome: WorkTurnOutcome::Failed { class, .. },
            ..
        }) = projected.terminal.as_ref()
            && matches!(
                class,
                agent_contracts::RuntimeFailureClass::RunInputBudget
                    | agent_contracts::RuntimeFailureClass::RunOutputBudget
                    | agent_contracts::RuntimeFailureClass::RunRequestBudget
                    | agent_contracts::RuntimeFailureClass::RunCostBudget
                    | agent_contracts::RuntimeFailureClass::RunBudget
            )
        {
            continuation["operator_action"] = json!("inspect_admission_window");
            continuation["last_budget_refusal"] = json!(class);
        }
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
            latest_turn: projected.terminal.unwrap_or(WorkTurnResult::Unknown),
            autonomous_stop: projected.autonomous_stop,
            writes,
            unresolved_write_scope: projected.unresolved_write_scope,
            checks,
            case_checks,
            case_checks_omitted: task.resume.comparisons.as_ref().map(|h| h.omitted),
            answer_coverage_questions,
            unconfirmed_checks: projected.unconfirmed_checks,
            recipes_without_receipt_in_view,
            open_items_from_task: task.anchor.open_loops,
            continuation,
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

fn trace_lineage(
    state: &Path,
    mut cursor: Position,
) -> (Vec<Vec<RuntimeEventEnvelope>>, HistoryCoverage) {
    let mut segments = Vec::new();
    let traces = match ConfinedDir::open_root(state)
        .and_then(|directory| directory.child_directory("traces".as_ref()))
    {
        Ok(directory) => directory,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (segments, HistoryCoverage::Missing);
        }
        Err(_) => return (segments, HistoryCoverage::Unreadable),
    };
    let mut seen = HashSet::new();
    for _ in 0..MAX_RUNS {
        if cursor.sequence == 0 || !seen.insert((cursor.run_id, cursor.sequence)) {
            return (segments, HistoryCoverage::UnknownBoundary);
        }
        let filename = format!("{}.jsonl", cursor.run_id);
        let file = match traces.child_file(filename.as_ref()) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return (segments, HistoryCoverage::Missing);
            }
            Err(_) => return (segments, HistoryCoverage::Unreadable),
        };
        let result = FileEventJournal::inspect_open_through(
            file,
            traces.display().join(filename),
            cursor.sequence,
            MAX_EVENTS,
        );
        let (mut events, complete) = match result {
            Ok(Some(window)) => window,
            Ok(None) => return (segments, HistoryCoverage::Missing),
            Err(_) => return (segments, HistoryCoverage::Unreadable),
        };
        if events.iter().any(|e| e.run_id != cursor.run_id)
            || events
                .windows(2)
                .any(|pair| pair[0].seq.checked_add(1) != Some(pair[1].seq))
        {
            return (segments, HistoryCoverage::Unreadable);
        }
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

impl ReviewRows {
    fn observe(&mut self, rows: &[RuntimeEventEnvelope], task: &TaskRecordSnapshot) {
        let mut dispatch = None;
        let mut active = None;
        let mut pending_answer = None;
        let mut admitted_draft = None;
        let mut authored_draft = None;
        let mut ended = false;
        for row in rows {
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
                        pending_answer = Some((turn, source, content));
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
                    if let Some(facts) = facts {
                        self.tool_row(output, &facts.facts, position, turn, source);
                    }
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
                    if let Some((turn_id, directive, text)) = pending_answer.take()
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
                            text: text.clone(),
                        });
                        self.draft = None;
                    }
                    active = None;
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
                    }
                    active = None;
                    pending_answer = None;
                }
                RuntimeEvent::FocusChanged { .. }
                | RuntimeEvent::FocusCleared
                | RuntimeEvent::TurnCommitFailed { .. } => {
                    active = None;
                    pending_answer = None;
                }
                _ => {}
            }
            ended = matches!(row.event, RuntimeEvent::TurnCompleted);
        }
    }

    fn tool_row(
        &mut self,
        output: &ToolOutput,
        facts: &agent_contracts::ToolExecutionFacts,
        position: Position,
        turn: TurnId,
        directive: Option<&DirectiveSource>,
    ) {
        let verification = output.tool_name == "verify.run";
        if verification {
            let exit = facts
                .process_outcome()
                .filter(|row| row.state == ExecutionProcessState::Exited && !row.output_pending)
                .and_then(|row| row.exit_code.zip(row.success));
            let invocation = facts.invocation().is_some_and(|row| {
                let id = &row.identity;
                id.run_id == position.run_id
                    && id.turn_id == turn
                    && id.task_id == directive.map(|source| source.task_id)
                    && id.call_id == output.call_id
                    && id.tool_name == output.tool_name
            });
            if let (Some(recipe), Some((exit_code, passed))) = (facts.verification_probe(), exit)
                && invocation
                && output.ok == passed
                && (exit_code == 0) == passed
            {
                self.checks.insert(
                    recipe.recipe_id.clone(),
                    Check {
                        position,
                        recipe: recipe.clone(),
                        directive: directive.cloned(),
                        passed,
                        exit_code,
                        coverage: output
                            .metadata
                            .get("recipe_coverage")
                            .cloned()
                            .unwrap_or(Value::Null),
                        artifact: output.artifact_ref.clone(),
                        source_digest: facts.verification_source_digest(),
                        source_status: SourceState::Unconfirmed,
                        runner_evidence: agent_contracts::SuiteEvidence::read(
                            &recipe.recipe_id,
                            &output.model_content,
                        ),
                        call_id: output.call_id.clone(),
                    },
                );
            } else {
                self.unconfirmed_checks += 1;
            }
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

fn continuation(
    name: &str,
    task: &TaskRecordSnapshot,
    has_instruction: bool,
    effect_debt: bool,
) -> Value {
    let budget = task.resume.autonomous_budget.as_deref();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        });
    let reason = if task.status != TaskStatus::Active {
        "no_active_task"
    } else if effect_debt {
        "effect_recovery_required"
    } else if !has_instruction {
        "instruction_unavailable"
    } else if budget.is_some_and(|b| b.has_unconfirmed_usage()) {
        "usage_needs_reconciliation"
    } else if budget.is_some_and(|b| b.deadline_ms <= now) {
        "deadline_expired"
    } else if budget.is_some_and(|b| b.decisions_used >= b.decision_limit) {
        "decision_budget_exhausted"
    } else {
        "runtime_recovery_checks_required"
    };
    json!({
        "reason": reason,
        "command": (reason == "runtime_recovery_checks_required").then(|| format!("agent-session --session={name} --continue")),
        "checkpoint_budget": budget.map(|b| json!({"used": b.decisions_used, "limit": b.decision_limit, "deadline_ms": b.deadline_ms}))
    })
}

impl SessionReview {
    pub fn text(&self) -> String {
        let mut out = format!(
            "Session {}  Task {} ({})\nCheckpoint {} / event {}  History {}\n",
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
        }
        if self.unresolved_write_scope > 0 {
            let _ = writeln!(
                out,
                "{} operations have an unconfirmed write scope.",
                self.unresolved_write_scope
            );
        }
        for row in &self.checks {
            let outcome = if row.passed { "passed" } else { "failed" };
            let _ = writeln!(
                out,
                "Check {}@{}  {outcome}  {}  {}",
                visible(&row.recipe.recipe_id),
                visible(&row.recipe.recipe_revision),
                label(row.source_status),
                row.coverage
            );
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
        match &self.latest_turn {
            WorkTurnResult::Known {
                outcome: WorkTurnOutcome::Failed { class, .. },
                ..
            } => {
                let _ = writeln!(out, "Latest turn failed  {}", label(class));
            }
            WorkTurnResult::Known {
                outcome: WorkTurnOutcome::Cancelled { reason },
                ..
            } => {
                let _ = writeln!(out, "Latest turn cancelled  {}", label(reason));
            }
            _ => {}
        }
        let _ = writeln!(
            out,
            "\nContinuation  {}",
            self.continuation["reason"].as_str().unwrap_or_default()
        );
        if self.continuation["operator_action"] == "inspect_admission_window" {
            out.push_str("Check the current operator allocation and outstanding usage before continuing this Task. Prior decisions and charges remain recorded.\n");
        }
        if let Some(command) = self.continuation["command"].as_str() {
            let _ = writeln!(out, "{command}");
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
