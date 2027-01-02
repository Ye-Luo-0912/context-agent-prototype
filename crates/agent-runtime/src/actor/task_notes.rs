use super::project_memory::guide::management;
use super::*;
use crate::checkpoint::CheckpointDebtReason;
use crate::execution::task_notes::TaskNotes;
use crate::execution::task_notes::observations::Key;
use agent_contracts::{TaskNote, TaskNoteAttention, TaskNoteBasis, TaskNoteRequest};
use std::sync::atomic::{AtomicU8, Ordering};
use tokio::time::Instant;
pub(super) mod inquiry;
pub(super) mod verified;

pub(super) fn offers_decision(spec: &agent_contracts::ToolSpec) -> bool {
    let properties = &spec.input_schema["properties"];
    spec.name == "task.notes"
        && properties["op"]["enum"]
            .as_array()
            .is_some_and(|ops| ops.iter().any(|op| op == "decision"))
        && properties.get("applies_when").is_some()
        && properties.get("rejected").is_some()
}

pub(super) struct TaskNoteListing {
    task_id: TaskId,
    directive_revision: u64,
    id: Option<String>,
    revision: Option<u64>,
    available_revisions: Vec<u64>,
    attention: std::collections::BTreeMap<String, TaskNoteAttention>,
    notes: TaskNotes,
    services: Arc<RuntimeServices>,
}

const CHECKING: u8 = 0;
const CANCELLED: u8 = 1;
const WRITING: u8 = 2;

#[derive(Default)]
struct NoteWriteGate(AtomicU8);

impl NoteWriteGate {
    fn begin_write(&self) -> bool {
        self.0
            .compare_exchange(CHECKING, WRITING, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    fn cancel_before_write(&self) -> bool {
        self.0
            .compare_exchange(CHECKING, CANCELLED, Ordering::AcqRel, Ordering::Acquire)
            != Err(WRITING)
    }

    fn writing(&self) -> bool {
        self.0.load(Ordering::Acquire) == WRITING
    }
}

pub(super) struct PendingTaskNote {
    operation_id: OperationId,
    gate: Arc<NoteWriteGate>,
    interrupt: Option<TurnCancellationReason>,
    checkpoint: Option<Box<TaskNoteCheckpoint>>,
}

struct TaskNoteCheckpoint {
    completion: Box<OperationCompletion>,
    change: NoteChange,
    sequence: Option<u64>,
}

/// A note and its optional task-local preference use the same admission,
/// cancellation gate and checkpoint. A preference alone never revises text.
pub(super) enum NoteChange {
    Note(Box<ContentChange>),
    Guide(Box<management::Change>),
    Learning(Box<crate::execution::task_notes::guide_learning::Change>),
}

impl NoteChange {
    fn changed(&self) -> bool {
        match self {
            Self::Note(c) => c.note_changed || c.attention_changed,
            Self::Guide(_) | Self::Learning(_) => true,
        }
    }
}

pub(super) struct ContentChange {
    review_pair: Option<Box<super::project_memory::reconciliation::Pair>>,
    consulted: Vec<Key>,
    replacement: Option<Box<super::project_memory::guide::renew::Renewal>>,
    note: TaskNote,
    decision: bool,
    verification: bool,
    put: bool,
    note_changed: bool,
    attention: Option<TaskNoteAttention>,
    attention_changed: bool,
    retained_guide: bool,
    guide_reply: bool,
}

/// Bound only after the actual note checkpoint lands. Never deserialize
/// a submission from a tool result or recover one from a saved guide.
pub(super) struct GuideReply {
    identity: ToolOperationIdentity,
    directive: u64,
    sequence: u64,
    saved: Saved,
}

enum Saved {
    Guide { note_id: String, revision: u64 },
    Trial,
}

pub(super) fn offers_guide_reply(spec: &ToolSpec) -> bool {
    spec.name == "task.notes"
        && spec.input_schema["properties"]["reply"]["type"] == "string"
        && inquiry::guide_offered(spec)
        && verified::offered(spec)
}

impl PendingTaskNote {
    pub(super) fn writing(&self) -> bool {
        self.gate.writing()
    }
}

impl RuntimeActor {
    /// This path submits an ordinary draft to the existing final review
    /// after one successful tool. It never makes a task.manage report.
    pub(super) fn take_guide_reply(&mut self) -> Option<String> {
        let receipt = self
            .state
            .turn
            .as_mut()?
            .project_recall
            .guide_reply
            .take()?;
        if !self.guide_reply_available()
            || matches!(receipt.saved, Saved::Trial)
                && (!self.services.learning_review() || !self.after_learning_control())
            || self.state.durable_sequence != Some(receipt.sequence)
            || self.state.checkpoint_write_failed
            || self.state.pending_task_note.is_some()
            || self.state.task_id != receipt.identity.task_id
            || self.core.run_id() != receipt.identity.run_id
            || self.state.generation != receipt.identity.generation
        {
            return None;
        }
        let turn = self.state.turn.as_mut()?;
        let batch = turn.action_batch.as_ref()?;
        if turn.turn_id != receipt.identity.turn_id
            || turn.execution.directive_revision != receipt.directive
            || !turn.pending_tools.is_empty()
            || turn.op.is_some()
            || batch.requested != 1
            || batch.terminal != 1
            || batch.succeeded != 1
            || batch.failed != 0
        {
            return None;
        }
        let [
            ..,
            TurnFrameStep::AssistantToolCalls { calls, .. },
            TurnFrameStep::ToolResult { output, .. },
        ] = turn.turn_frame.steps.as_slice()
        else {
            return None;
        };
        let [call] = calls.as_slice() else {
            return None;
        };
        if !output.ok
            || output.tool_name != "task.notes"
            || output.call_id != call.id
            || call.name != "task.notes"
            || call.id != receipt.identity.call_id
            || ArgumentDigest::from_json(&call.arguments) != receipt.identity.argument_digest
        {
            return None;
        }
        let answer = call.arguments["reply"].as_str()?.to_owned();
        match receipt.saved {
            Saved::Guide { note_id, revision } => {
                let note = turn.execution.task_notes.get(&note_id)?;
                if note.revision != revision
                    || note.directive_revision != receipt.directive
                    || Some(note.task_id) != receipt.identity.task_id
                {
                    return None;
                }
                turn.reply_evidence.bind_guide_versions(note);
            }
            Saved::Trial => turn.submit_trial_answer(receipt.identity.operation_id)?,
        }
        Some(answer)
    }

    pub(super) fn capture_task_note_listing(&self, call: &ToolCall) -> Option<TaskNoteListing> {
        if call.name != "task.notes" || call.arguments["op"] != "list" {
            return None;
        }
        let task_id = self.state.tasks.active()?;
        let execution = &self.state.turn.as_ref()?.execution;
        let id = call.arguments["id"].as_str();
        let revision = call.arguments["expected_revision"].as_u64();
        let available_revisions = id.map_or_else(Vec::new, |id| {
            execution
                .task_notes
                .get(id)
                .into_iter()
                .chain(execution.task_notes.earlier_revisions(id))
                .map(|row| row.revision)
                .collect()
        });
        let attention = execution
            .task_notes
            .entries
            .iter()
            .filter(|note| {
                self.services.memory_autonomy
                    && id.is_none_or(|id| id == note.id)
                    && revision.is_none_or(|r| r == note.revision)
            })
            .filter_map(|note| {
                let mode = execution.task_notes.attention(note);
                (mode != TaskNoteAttention::Auto).then(|| (note.id.clone(), mode))
            })
            .collect();
        Some(TaskNoteListing {
            attention,
            task_id,
            directive_revision: execution.directive_revision,
            id: id.map(str::to_owned),
            revision,
            available_revisions,
            notes: execution.task_notes.listing_snapshot(id, revision),
            services: self.services.clone(),
        })
    }

    pub(super) fn prepare_task_note(
        &self,
        request: TaskNoteRequest,
    ) -> AgentResult<(TaskNote, bool)> {
        request.validate().map_err(AgentError::InvalidRequest)?;
        let task_id = self
            .state
            .tasks
            .active()
            .ok_or_else(|| AgentError::InvalidRequest("no active task".into()))?;
        let turn = self.state.turn.as_ref().ok_or_else(|| {
            AgentError::InvalidRequest("task notes require an active turn".into())
        })?;
        let (request, plan) = match request {
            TaskNoteRequest::Plan {
                id,
                expected_revision,
                text,
                attention,
                evidence_paths,
                plan,
            } => {
                if matches!(plan.as_ref(), agent_contracts::TaskNotePlan::Guide { .. })
                    && (!self.services.transfer()
                        || !turn.tool_surface.as_ref().is_some_and(|surface| {
                            surface.specs.iter().any(inquiry::guide_offered)
                        }))
                {
                    return Err(AgentError::InvalidRequest(
                        "a guide was not offered for this decision".into(),
                    ));
                }
                let (kind, scope) = plan.kind_and_scope();
                (
                    TaskNoteRequest::Put {
                        id,
                        expected_revision,
                        kind,
                        scope,
                        text,
                        attention,
                        evidence_paths,
                        evidence_call_ids: Vec::new(),
                    },
                    Some(plan),
                )
            }
            other => (other, None),
        };
        match request {
            TaskNoteRequest::Plan { .. }
            | TaskNoteRequest::AssessGuide { .. }
            | TaskNoteRequest::ManageLearning { .. }
            | TaskNoteRequest::Retain { .. }
            | TaskNoteRequest::Decision { .. }
            | TaskNoteRequest::Attention { .. }
            | TaskNoteRequest::List { .. } => Err(AgentError::InvalidRequest(
                "creating a task note requires a put operation".into(),
            )),
            TaskNoteRequest::Put {
                attention: _,
                id,
                expected_revision,
                kind,
                scope,
                text,
                evidence_call_ids,
                evidence_paths,
            } => {
                let directive = self
                    .state
                    .tasks
                    .get(task_id)
                    .and_then(|task| task.current_directive.as_ref())
                    .map(|directive| &directive.input);
                let evidence_call_ids = if evidence_paths.is_empty() {
                    evidence_call_ids
                } else {
                    crate::execution::task_notes::resolve_source_paths(
                        &turn.turn_frame,
                        &evidence_paths,
                    )
                    .map_err(AgentError::InvalidRequest)?
                };
                let evidence = crate::execution::task_notes::bind_evidence(
                    &turn.turn_frame,
                    self.core.run_id(),
                    turn.turn_id,
                    &evidence_call_ids,
                    turn.execution.task_notes.get(&id),
                )
                .map_err(AgentError::InvalidRequest)?;
                let note = turn
                    .execution
                    .task_notes
                    .prepare(
                        TaskNote {
                            task_id,
                            id,
                            revision: 0,
                            kind,
                            text,
                            directive_revision: turn.execution.directive_revision,
                            evidence,
                            basis: Some(TaskNoteBasis {
                                scope,
                                plan,
                                directive_id: directive.and_then(|input| input.input_id),
                                directive_digest: directive
                                    .and_then(|input| input.digest.as_deref())
                                    .and_then(|digest| digest.parse().ok()),
                            }),
                        },
                        expected_revision,
                    )
                    .map_err(AgentError::InvalidRequest)?;
                let changed = note.revision != expected_revision;
                Ok((note, changed))
            }
        }
    }

    fn prepare_note_change(
        &self,
        request: TaskNoteRequest,
        identity: &ToolOperationIdentity,
    ) -> AgentResult<NoteChange> {
        let turn = self
            .state
            .turn
            .as_ref()
            .ok_or_else(|| AgentError::InvalidRequest("no active note turn".into()))?;
        let notes = &turn.execution.task_notes;
        let review_pair = if let TaskNoteRequest::Decision {
            candidate: Some(token),
            evidence_paths,
            ..
        } = &request
        {
            if !self.services.learning_review()
                || !self.guide_reply_available()
                || identity.generation != self.state.generation
            {
                return Err(AgentError::InvalidRequest(
                    "Publication review is not available here.".into(),
                ));
            }
            let stale = || {
                AgentError::InvalidRequest(
                "Use the latest publication_review candidate and all original paths in one call.".into()
            )
            };
            Some(
                turn.reviewed_pair(token, evidence_paths)
                    .ok_or_else(stale)?,
            )
        } else {
            None
        };
        let verification = matches!(&request, TaskNoteRequest::Retain { .. })
            && self.services.verification_notes()
            && turn.project_recall.verification_offer.is_some();
        let lesson = if self.services.learning() && !verification {
            turn.retain_lesson(&request)
        } else {
            None
        };
        let guide_reply = matches!(&request, TaskNoteRequest::Retain { reply: Some(_), .. });
        let retained_guide = self.guide_reply_available()
            && matches!(&lesson, Some(TaskNoteRequest::Plan {plan,..})
                if matches!(plan.as_ref(), agent_contracts::TaskNotePlan::Guide{..}));
        if guide_reply
            && (!retained_guide
                || !turn
                    .tool_surface
                    .as_ref()
                    .is_some_and(|s| s.specs.iter().any(offers_guide_reply)))
        {
            return Err(AgentError::InvalidRequest(
                "reply needs a standalone retain of the guide offered on this decision".into(),
            ));
        }
        let planned = matches!(&request, TaskNoteRequest::Plan { .. })
            || matches!(&lesson, Some(TaskNoteRequest::Plan { .. }));
        if planned
            && (!self.services.inquiry()
                || identity.generation != self.state.generation
                || !turn
                    .tool_surface
                    .as_ref()
                    .is_some_and(|surface| surface.specs.iter().any(inquiry::offered)))
        {
            return Err(AgentError::InvalidRequest(
                "a plan was not offered for this decision".into(),
            ));
        }
        let decision = !verification
            && matches!(
                &request,
                TaskNoteRequest::Plan { .. }
                    | TaskNoteRequest::Decision { .. }
                    | TaskNoteRequest::Retain { .. }
            );
        if decision
            && (!self.services.decision_notes()
                || !turn
                    .tool_surface
                    .as_ref()
                    .is_some_and(|surface| surface.specs.iter().any(offers_decision)))
        {
            return Err(AgentError::InvalidRequest(
                "decision was not offered for this operation".into(),
            ));
        }
        let attention = match &request {
            TaskNoteRequest::Attention { attention, .. } => Some(*attention),
            TaskNoteRequest::Plan { attention, .. }
            | TaskNoteRequest::Retain { attention, .. }
            | TaskNoteRequest::Decision { attention, .. }
            | TaskNoteRequest::Put { attention, .. } => *attention,
            TaskNoteRequest::List { .. }
            | TaskNoteRequest::AssessGuide { .. }
            | TaskNoteRequest::ManageLearning { .. } => None,
        };
        // Check both directions. A dispatcher cannot turn an attention-only
        // operation into a content write by dropping the optional field.
        if self.services.memory_autonomy || attention.is_some() {
            let offered = turn.tool_surface.as_ref().is_some_and(|surface| {
                surface.specs.iter().any(|spec| {
                    spec.name == "task.notes"
                        && spec.input_schema["properties"].get("attention").is_some()
                })
            });
            let calls = turn
                .turn_frame
                .steps
                .iter()
                .rev()
                .find_map(|step| match step {
                    TurnFrameStep::AssistantToolCalls { calls, .. } => Some(calls),
                    _ => None,
                })
                .ok_or_else(|| AgentError::InvalidRequest("missing note operation".into()))?;
            let mut matched = calls.iter().filter(|c| c.id == identity.call_id);
            let bound = matched.next().is_some_and(|call| {
                call.name == "task.notes"
                    && ArgumentDigest::from_json(&call.arguments) == identity.argument_digest
                    && TaskNoteRequest::from_tool_arguments(&call.arguments)
                        .is_ok_and(|decoded| decoded == request)
            }) && matched.next().is_none();
            if (attention.is_some() && (!self.services.memory_autonomy || !offered))
                || !bound
                || identity.task_id.is_none()
                || identity.task_id != self.state.tasks.active()
                || identity.turn_id != turn.turn_id
                || identity.run_id != self.core.run_id()
            {
                return Err(AgentError::InvalidRequest(
                    "note change does not match its admitted operation and surface".into(),
                ));
            }
        }
        if let TaskNoteRequest::ManageLearning { reply, .. } = &request {
            if reply.is_some()
                && (!self.services.learning_review() || !self.guide_reply_available())
            {
                return Err(AgentError::InvalidRequest(
                    "A trial reply is not available on this request.".into(),
                ));
            }
            if !self.services.deliberate_guides()
                || self.checkpoint_store().is_none()
                || identity.generation != self.state.generation
            {
                return Err(AgentError::InvalidRequest(
                    "learning control was not offered".into(),
                ));
            }
            let owner = identity
                .task_id
                .ok_or_else(|| AgentError::InvalidRequest("missing task".into()))?;
            let change = turn.prepare_learning_control(owner, &request, identity.operation_id)?;
            if let Some(sources) = change.verify_rule.as_deref()
                && !self
                    .current_review_rule(owner, change.sample.key)
                    .is_some_and(|p| {
                        p.sources == *sources && change.strategy.is_some_and(|e| p.matches(e))
                    })
            {
                return Err(AgentError::InvalidRequest(
                    "The review comparisons changed. List again before distilling a rule.".into(),
                ));
            }
            if let Some(edit) = change.strategy
                && edit.unless.is_some()
                && change.action == agent_contracts::GuideLearningAction::GeneralizeMethod
                && !self
                    .owner_method_review(owner, change.sample.key)
                    .and_then(|v| v.strategy.offer)
                    .is_some_and(|o| o.method_id == edit.method_id && o.basis == edit.basis)
            {
                return Err(AgentError::InvalidRequest(
                    "The independent comparisons changed. List again before generalizing.".into(),
                ));
            }
            if let Some(review) = change.method_review
                && self
                    .current_method_attention(owner, change.sample.key)
                    .map(|a| a.basis)
                    != Some(review.basis)
            {
                return Err(AgentError::InvalidRequest(
                    "The observations changed. List again before keeping the method.".into(),
                ));
            }
            if let Some(control) = change.method_control
                && let agent_contracts::GuideMethodState::Merged { peer } = control.state
                && self.method_merge_target(owner, change.sample.key) != Some(peer)
            {
                return Err(AgentError::InvalidRequest(
                    "The equivalent method changed. List again.".into(),
                ));
            }
            return Ok(NoteChange::Learning(Box::new(change)));
        }
        if let TaskNoteRequest::AssessGuide { candidate, verdict } = &request {
            if !self.services.deliberate_guides() || identity.generation != self.state.generation {
                return Err(AgentError::InvalidRequest(
                    "guide assessment was not offered".into(),
                ));
            }
            let owner = identity
                .task_id
                .ok_or_else(|| AgentError::InvalidRequest("missing guide task".into()))?;
            let change = turn.prepare_assessment(owner, candidate, *verdict)?;
            return Ok(NoteChange::Guide(Box::new(change)));
        }
        let (consulted, replacement) = if lesson.is_some() {
            turn.proposal_basis()
        } else {
            Default::default()
        };
        let request = if verification {
            turn.project_recall
                .verification_offer
                .as_ref()
                .and_then(|offer| offer.accept(turn, request))
                .ok_or_else(|| {
                    AgentError::InvalidRequest(
                        "no matching verification candidate in the consumed request".into(),
                    )
                })?
        } else if let Some(lesson) = lesson {
            lesson
        } else if matches!(request, TaskNoteRequest::Retain { .. }) {
            self.services
                .rule_candidates()
                .then(|| turn.evidence_review.retain_candidate(turn, request))
                .flatten()
                .ok_or_else(|| {
                    AgentError::InvalidRequest(
                        "no matching candidate in the consumed request".into(),
                    )
                })?
        } else {
            request
        };
        let request = if decision && !planned {
            request
                .decision_finding()
                .map_err(AgentError::InvalidRequest)?
        } else {
            request
        };
        let (note, note_changed, put) = if let TaskNoteRequest::Attention {
            ref id,
            expected_revision,
            ..
        } = request
        {
            request.validate().map_err(AgentError::InvalidRequest)?;
            let current = notes
                .get(id)
                .filter(|note| Some(note.task_id) == identity.task_id)
                .ok_or_else(|| AgentError::InvalidRequest("unknown task note".into()))?;
            if current.revision != expected_revision {
                return Err(AgentError::InvalidRequest(format!(
                    "note {id} has revision {}; expected {expected_revision}",
                    current.revision
                )));
            }
            (current.clone(), false, false)
        } else {
            let (note, changed) = self.prepare_task_note(request)?;
            (note, changed, true)
        };
        if guide_reply && !note_changed {
            return Err(AgentError::InvalidRequest(
                "reply requires saving a new local guide".into(),
            ));
        }
        if attention == Some(TaskNoteAttention::Watch)
            && crate::execution::task_notes::source_paths(&note)
                .next()
                .is_none()
        {
            return Err(AgentError::InvalidRequest(
                "watch requires a versioned file or an observed absence".into(),
            ));
        }
        if decision {
            let seen = &turn.view_usage.pressure;
            let steps = turn
                .turn_frame
                .steps
                .get(..seen.consumed_steps())
                .unwrap_or(&[]);
            for (index, source) in note.evidence.iter().enumerate() {
                let visible = source.observed_body.as_ref().is_some_and(|w| {
                    w.complete && w.covers_file && seen.previous().contains(w)
                        && steps.iter().any(|step|matches!(step,
                            TurnFrameStep::ToolResult {output, facts:Some(facts),..}
                            if output.call_id == source.call_id &&
                               super::evidence_review::admitted_file_window(output, facts).as_ref() == Some(w)))
                });
                let guide_visible = self.services.transfer()
                    && matches!(note.basis.as_ref().and_then(|b|b.plan.as_deref()),
                        Some(agent_contracts::TaskNotePlan::Guide {ranges})
                            if ranges.get(index).is_some_and(|r|turn.visible_guide_excerpt(source,r)));
                if !visible && !guide_visible {
                    return Err(AgentError::InvalidRequest(
                        "decision requires complete current-turn files visible at the deciding request".into(),
                    ));
                }
            }
        }
        let attention_changed = attention.is_some_and(|mode| notes.attention(&note) != mode);
        Ok(NoteChange::Note(Box::new(ContentChange {
            review_pair,
            retained_guide,
            guide_reply,
            consulted,
            replacement,
            note,
            decision,
            verification,
            note_changed,
            put,
            attention,
            attention_changed,
        })))
    }

    /// Park an admitted tool while it checks the note's evidence and waits
    /// for the Core journal. The Actor alone applies a confirmed note.
    pub(super) fn park_task_note_write(
        &mut self,
        mut completion: OperationCompletion,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) -> Option<OperationCompletion> {
        let Some(RuntimeDirective::TaskNotes(request)) = completion.directive.take() else {
            unreachable!("only task notes reach the note write path")
        };
        let OperationOutcome::ToolOutput(output) = &mut completion.operation.outcome else {
            return Some(completion);
        };
        let prepared = tools::require_admitted_tool_result(
            "task.notes",
            output,
            completion.tool_identity.as_ref(),
        )
        .and_then(|()| {
            self.prepare_note_change(
                request,
                completion.tool_identity.as_ref().expect("admitted note"),
            )
        });
        let change = match prepared {
            Ok(change) if change.changed() => change,
            Ok(change) => {
                format_change_response(
                    output,
                    &change,
                    self.checkpoint_store().is_some(),
                    None,
                    self.services.project_memory_workspace().is_some(),
                    self.services.decision_checks,
                );
                return Some(completion);
            }
            Err(error) => {
                refuse_note_request(output, error);
                return Some(completion);
            }
        };
        let scan = match &change {
            NoteChange::Learning(edit)
                if edit.action == agent_contracts::GuideLearningAction::TestNamedFirst =>
            {
                self.state.turn.as_ref().and_then(|turn| {
                    let state = &turn.execution;
                    let stamp = state
                        .task_notes
                        .guide_outcomes
                        .row(edit.sample.owner, edit.sample.key, edit.trial?.basis_turn)?
                        .scan_stamp()?;
                    management::retained_scan(state, stamp).cloned()
                })
            }
            _ => None,
        };
        let operation = self
            .state
            .turn
            .as_ref()
            .and_then(|turn| turn.op.as_ref())
            .expect("current admitted tool");
        let gate = Arc::new(NoteWriteGate::default());
        self.state.pending_task_note = Some(PendingTaskNote {
            operation_id: operation.operation_id,
            gate: gate.clone(),
            interrupt: None,
            checkpoint: None,
        });
        let cancel = operation.cancel.clone();
        let core = self.core.clone();
        let workspace = self.services.artifact_workspace().cloned();
        let services = self.services.clone();
        let op_tx = op_tx.clone();
        tokio::spawn(async move {
            let verify = async {
                let change = match &change {
                    NoteChange::Learning(edit) => {
                        if edit.action == agent_contracts::GuideLearningAction::TestNamedFirst {
                            let Some(observed) = scan.as_ref() else {
                                return Err(AgentError::InvalidRequest(
                                    "The original search is no longer retained.".into(),
                                ));
                            };
                            if !management::confirm_scan(&services, observed).await {
                                return Err(AgentError::InvalidRequest(
                                    "Search inputs changed or could not be confirmed.".into(),
                                ));
                            }
                        }
                        if let Some(expected) = edit.verify_check
                            && !super::project_memory::current_check(&services, expected).await
                        {
                            return Err(AgentError::InvalidRequest("The failed check needs the same registered recipe and project inputs.".into()));
                        }
                        if let Some(sources) = edit.verify_rule.as_deref()
                            && !management::confirmed_comparisons(&services, *sources, None).await
                        {
                            return Err(AgentError::InvalidRequest("The review rule needs two distinct publications with current sources. Recheck the originals.".into()));
                        }
                        if let Some(expected) = edit.verify_inputs
                            && management::confirmed_inputs(&services, edit.sample.key).await
                                != Some(expected)
                        {
                            return Err(AgentError::InvalidRequest(
                                "Learning needs the same published guide and confirmed source versions. Recheck the originals.".into(),
                            ));
                        }
                        return Ok(());
                    }
                    NoteChange::Guide(choice)
                        if choice.assessment.verdict == agent_contracts::GuideVerdict::Reset =>
                    {
                        return Ok(());
                    }
                    NoteChange::Guide(choice) => {
                        return management::confirm(&services, &[choice.assessment.visit.key])
                            .await;
                    }
                    NoteChange::Note(note) => note,
                };
                if change.note_changed {
                    let references = change
                        .note
                        .evidence
                        .iter()
                        .filter_map(|source| source.artifact_ref.as_deref())
                        .collect::<Vec<_>>();
                    verify_note_artifacts(workspace.as_ref(), core.run_id(), &references).await?;
                }
                if let Some(pair) = &change.review_pair {
                    pair.confirm(services.project_memory_workspace(), &change.note)
                        .await?;
                }
                if change.decision {
                    confirm_decision_sources(&services, &change.note).await?;
                }
                if change.verification {
                    verified::recheck(&services, &change.note).await?;
                }
                if !change.consulted.is_empty() {
                    management::confirm(&services, &change.consulted).await?;
                }
                if let Some(renewal) = &change.replacement {
                    renewal.confirm_save(&services, &change.note).await?;
                }
                Ok(())
            };
            let verified = tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(AgentError::Cancelled),
                result = verify => result,
            };
            let result = match verified {
                Err(error) => Err(error),
                Ok(()) if !gate.begin_write() => Err(AgentError::Cancelled),
                Ok(()) => {
                    let written = persist_task_note(core, &mut completion, &change).await;
                    if let Err(error) = &written {
                        completion.recovery_required = Some(crate::output::bound_error_message(
                            format!("task note audit failed: {error}"),
                        ));
                    }
                    written.map(|()| change)
                }
            };
            completion.task_note_write = Some(Box::new(result));
            let _ = op_tx.send(completion).await;
        });
        None
    }

    pub(super) async fn finish_task_note_write(
        &mut self,
        mut completion: Box<OperationCompletion>,
    ) -> Option<(Box<OperationCompletion>, Option<TurnCancellationReason>)> {
        let result = completion
            .task_note_write
            .take()
            .expect("task note write receipt");
        if !self
            .state
            .pending_task_note
            .as_ref()
            .is_some_and(|pending| pending.operation_id == completion.operation.operation_id)
        {
            if matches!(&*result, Err(AgentError::Cancelled)) && self.is_stale(&completion) {
                return Some((completion, None));
            }
            completion.recovery_required =
                Some("task note receipt did not match its pending operation".into());
            return Some((completion, None));
        }
        let mut pending = self
            .state
            .pending_task_note
            .take()
            .expect("matched note receipt");
        if self.is_stale(&completion) {
            if pending.writing() {
                completion.recovery_required =
                    Some("a task note audit settled after the operation lost ownership".into());
            }
            return Some((completion, None));
        }
        let OperationOutcome::ToolOutput(output) = &mut completion.operation.outcome else {
            return Some((completion, pending.interrupt));
        };
        match *result {
            Ok(change) => {
                match &change {
                    NoteChange::Learning(change) => {
                        let turn = self.state.turn.as_mut().expect("current note turn");
                        change.install(&mut turn.execution.task_notes);
                        change.install(
                            &mut self
                                .state
                                .tasks
                                .get_mut(change.sample.owner)
                                .expect("current note task")
                                .resume
                                .task_notes,
                        );
                    }
                    NoteChange::Guide(choice) => {
                        let owner = choice.assessment.visit.owner;
                        let turn = self.state.turn.as_mut().expect("current note turn");
                        turn.execution.task_notes.guide_preferences = choice.updated.clone();
                        self.state
                            .tasks
                            .get_mut(owner)
                            .expect("current note task")
                            .resume
                            .task_notes
                            .guide_preferences = choice.updated.clone();
                    }
                    NoteChange::Note(content) => {
                        if content.note_changed {
                            self.install_task_note(&content.note);
                        }
                        if let Some(mode) = content.attention {
                            let turn = self.state.turn.as_mut().expect("current note turn");
                            turn.execution.task_notes.set_attention(&content.note, mode);
                            self.state
                                .tasks
                                .get_mut(content.note.task_id)
                                .expect("current note task")
                                .resume
                                .task_notes
                                .set_attention(&content.note, mode);
                        }
                    }
                }
                if self.checkpoint_store().is_some() {
                    self.accrue_checkpoint_debt(CheckpointDebtReason::TaskNotesChanged);
                    pending.checkpoint = Some(Box::new(TaskNoteCheckpoint {
                        completion,
                        change,
                        sequence: None,
                    }));
                    self.state.pending_task_note = Some(pending);
                    return self.continue_task_note_checkpoint(Ok(())).await;
                }
                format_change_response(
                    output,
                    &change,
                    false,
                    None,
                    self.services.project_memory_workspace().is_some(),
                    self.services.decision_checks,
                );
            }
            Err(error) => refuse_note_request(output, error),
        }
        Some((completion, pending.interrupt))
    }

    pub(super) fn install_task_note(&mut self, note: &TaskNote) {
        use crate::execution::task_notes::{EarlierTaskNote, TaskNoteQuery};

        let turn = self.state.turn.as_mut().expect("current note turn");
        let directive_revision = turn.execution.directive_revision;
        turn.earlier_named_task_notes
            .retain(|previous| previous.directive_revision == directive_revision);
        if let Some(previous) = turn.execution.task_notes.get(&note.id)
            && previous.revision < note.revision
            && !turn
                .earlier_named_task_notes
                .iter()
                .any(|earlier| earlier.id == note.id)
            && TaskNoteQuery::new(&turn.turn_frame.user_message).names(previous)
        {
            turn.earlier_named_task_notes.push(EarlierTaskNote {
                id: previous.id.clone(),
                revision: previous.revision,
                directive_revision,
                claim: previous.text.clone(),
            });
        }
        turn.execution.task_notes.install(note.clone());
        self.state
            .tasks
            .get_mut(note.task_id)
            .expect("current note task")
            .resume
            .task_notes
            .install(note.clone());
    }

    pub(super) fn task_note_checkpoint_pending(&self) -> bool {
        self.state
            .pending_task_note
            .as_ref()
            .is_some_and(|note| note.checkpoint.is_some())
    }

    /// Keep the tool operation and its cancellation gate until the exact
    /// snapshot that contains its note is published. An older safe point
    /// can retire its own debt first, but cannot acknowledge this write.
    pub(super) async fn continue_task_note_checkpoint(
        &mut self,
        progress: AgentResult<()>,
    ) -> Option<(Box<OperationCompletion>, Option<TurnCancellationReason>)> {
        use super::safepoint::SafepointCapture;

        let mut pending = self.state.pending_task_note.take().expect("parked note");
        let mut checkpoint = pending.checkpoint.take().expect("note checkpoint");
        if progress.is_ok()
            && !self.checkpoint_work_pending()
            && checkpoint.sequence.is_none()
            && let SafepointCapture::Captured {
                sequence,
                debt_basis,
            } = self.safe_point_resume_commit().await
            && debt_basis.contains(&CheckpointDebtReason::TaskNotesChanged)
        {
            checkpoint.sequence = Some(sequence);
        }
        if progress.is_ok() && self.checkpoint_work_pending() {
            pending.checkpoint = Some(checkpoint);
            self.state.pending_task_note = Some(pending);
            return None;
        }
        let disposition = progress.and_then(|()| {
            checkpoint
                .sequence
                .filter(|sequence| {
                    !self.state.checkpoint_write_failed
                        && self.state.durable_sequence == Some(*sequence)
                })
                .ok_or_else(|| AgentError::Storage("task note checkpoint did not land".into()))
        });
        let TaskNoteCheckpoint {
            mut completion,
            change,
            ..
        } = *checkpoint;
        let OperationOutcome::ToolOutput(output) = &mut completion.operation.outcome else {
            unreachable!("parked note has a tool response")
        };
        match disposition {
            Ok(sequence) => {
                format_change_response(
                    output,
                    &change,
                    true,
                    Some(sequence),
                    self.services.project_memory_workspace().is_some(),
                    self.services.decision_checks,
                );
                if pending.interrupt.is_none()
                    && output.ok
                    && let Some(identity) = completion.tool_identity.as_ref()
                    && identity.operation_id == pending.operation_id
                    && let Some(turn) = self.state.turn.as_mut()
                {
                    match &change {
                        NoteChange::Learning(edit) => {
                            turn.confirm_learning_control(identity, sequence);
                            if self.services.learning_review()
                                && turn.begin_trial_accounting(edit, identity)
                            {
                                turn.project_recall.guide_reply = Some(Box::new(GuideReply {
                                    identity: identity.clone(),
                                    sequence,
                                    directive: turn.execution.directive_revision,
                                    saved: Saved::Trial,
                                }));
                            }
                        }
                        NoteChange::Note(saved) if saved.guide_reply && saved.note_changed => {
                            turn.project_recall.guide_reply = Some(Box::new(GuideReply {
                                identity: identity.clone(),
                                sequence,
                                directive: saved.note.directive_revision,
                                saved: Saved::Guide {
                                    note_id: saved.note.id.clone(),
                                    revision: saved.note.revision,
                                },
                            }));
                        }
                        _ => {}
                    }
                }
            }
            Err(error) => {
                completion.recovery_required = Some(crate::output::bound_error_message(format!(
                    "task note checkpoint failed: {error}"
                )));
                refuse_note_request(output, error);
            }
        }
        Some((completion, pending.interrupt))
    }

    /// Once writing starts, preserve the operation generation until Core's
    /// durable result arrives. Inbox steering is decided from live receipts
    /// after settlement, while explicit cancellations retain their reason.
    pub(super) fn defer_task_note_interrupt(
        &mut self,
        reason: Option<TurnCancellationReason>,
    ) -> bool {
        let Some(pending) = self.state.pending_task_note.as_mut() else {
            return false;
        };
        if !self
            .state
            .turn
            .as_ref()
            .and_then(|turn| turn.op.as_ref())
            .is_some_and(|operation| operation.operation_id == pending.operation_id)
        {
            return false;
        }
        if pending.gate.cancel_before_write() {
            return false;
        }
        if let Some(reason) = reason {
            pending.interrupt.get_or_insert(reason);
        }
        true
    }

    pub(super) fn task_note_writing(&self) -> bool {
        self.state
            .pending_task_note
            .as_ref()
            .is_some_and(PendingTaskNote::writing)
    }
}

async fn confirm_decision_sources(services: &RuntimeServices, note: &TaskNote) -> AgentResult<()> {
    let unavailable = || {
        AgentError::InvalidRequest(
            "decision source changed or was not confirmed. Read current sources before revising."
                .into(),
        )
    };
    let oracle = services.resource_version_oracle().ok_or_else(unavailable)?;
    let pages = note
        .evidence
        .iter()
        .map(|e| e.observed_body.as_ref().ok_or_else(unavailable))
        .collect::<AgentResult<Vec<_>>>()?;
    let checks = crate::execution::check_resource_revisions_until(
        oracle,
        pages.iter().map(|w| w.path.clone()).collect(),
        Instant::now() + super::revalidation::REVALIDATION_TIMEOUT,
    )
    .await;
    if pages.is_empty()
        || pages.iter().any(|w| {
            !matches!(checks.get(&w.path),
        Some(Ok(Some(digest))) if Some(digest) == w.revision.as_ref())
        })
    {
        return Err(unavailable());
    }
    Ok(())
}

async fn persist_task_note(
    core: Arc<dyn CorePort>,
    completion: &mut OperationCompletion,
    change: &NoteChange,
) -> AgentResult<()> {
    if completion.value_completion_pending {
        completion.value_completion_pending = false;
        let digest = completion.argument_digest.ok_or_else(|| {
            AgentError::Internal("task note operation lost its argument identity".into())
        })?;
        core.finish_value_operation(
            completion.operation.operation_id,
            digest,
            completion.operation.generation,
        )?;
    }
    let change = match change {
        NoteChange::Learning(change) => {
            let sample = change.sample;
            return core
                .emit_event_durable(RuntimeEvent::GuideLearningChanged {
                    task_id: sample.owner,
                    memory_id: sample.key.memory_id,
                    revision: sample.key.revision,
                    binding: sample.key.binding,
                    action: change.action,
                    visits: sample.visits,
                    replies: sample.replies(),
                    trial: change.trial,
                    method: change.method,
                    method_decision: change.method_decision,
                    method_control: change.method_control.map(Box::new),
                    method_review: change.method_review.map(Box::new),
                    strategy: change.strategy.map(Box::new),
                })
                .await;
        }
        NoteChange::Guide(choice) => {
            let a = &choice.assessment;
            return core
                .emit_event_durable(RuntimeEvent::GuideAssessed {
                    task_id: a.visit.owner,
                    memory_id: a.visit.key.memory_id,
                    revision: a.visit.key.revision,
                    verdict: a.verdict,
                })
                .await;
        }
        NoteChange::Note(c) => c,
    };
    let note = &change.note;
    if !change.note_changed {
        return core
            .emit_event_durable(RuntimeEvent::TaskNoteAttentionChanged {
                task_id: note.task_id,
                note_id: note.id.clone(),
                revision: note.revision,
                attention: change.attention.expect("changed presentation"),
            })
            .await;
    }
    core.emit_event_durable(RuntimeEvent::TaskNoteRecorded {
        task_id: note.task_id,
        note_id: note.id.clone(),
        revision: note.revision,
    })
    .await
}

fn format_change_response(
    output: &mut ToolOutput,
    change: &NoteChange,
    durable: bool,
    checkpoint_sequence: Option<u64>,
    project_memory_available: bool,
    decision_checks: bool,
) {
    let persistence = if durable { "checkpoint" } else { "memory_only" };
    let change = match change {
        NoteChange::Learning(change) => {
            let sample = change.sample;
            output.summary = "Updated this task's guide learning".into();
            output.metadata = serde_json::json!({
                "action":change.action, "memory_id":sample.key.memory_id, "revision":sample.key.revision,
                "storage_scope":"task_local","persistence":persistence,"checkpoint_sequence":checkpoint_sequence,
                "paused":matches!(change.action,agent_contracts::GuideLearningAction::Pause|agent_contracts::GuideLearningAction::Forget),
                "session_eligible":change.action == agent_contracts::GuideLearningAction::Resume,
                "previous_visits":sample.visits, "previous_replies":sample.replies(),
                "publication_changed":false, "notes_changed":false,"audit_history_preserved":true,
            });
            if let Some(control) = change.method_control {
                use agent_contracts::GuideMethodState as State;
                let active = control.state == State::Active;
                output.metadata["method_control"] = serde_json::json!({
                    "revision":control.revision, "active":active, "merged":matches!(control.state,State::Merged{..}),
                    "history_preserved":true,"other_tasks_changed":false
                });
                if control.state == State::Shelved {
                    output.metadata["method_control"]["shelved"] = serde_json::json!(true);
                }
                if control.case_scope.is_some() {
                    output.metadata["method_control"]["case_only"] = serde_json::json!(true);
                    output.metadata["method_control"]["sibling_history_preserved"] =
                        serde_json::json!(true);
                }
                output.metadata["session_eligible"] =
                    serde_json::json!(active && sample.state.is_none());
            }
            if let Some(edit) = change.strategy {
                output.metadata["strategy"] = serde_json::json!({"revision":edit.revision,"withdrawn":edit.unless.is_none(),
                    "unless":edit.unless,"other_tasks_changed":false,"operator_feedback_changed":false});
                if matches!(
                    change.action,
                    agent_contracts::GuideLearningAction::DistillReviewRule
                        | agent_contracts::GuideLearningAction::WithdrawReviewRule
                ) {
                    output.metadata["strategy"]["scope"] = serde_json::json!("review_comparisons");
                }
                output.metadata["session_eligible"] =
                    serde_json::json!(edit.unless.is_some() && sample.state.is_none());
            }
            if let Some(review) = change.method_review {
                output.metadata["method_review"] = serde_json::json!({
                    "revision":review.revision, "kept":true, "method_changed":false,
                    "operator_feedback_changed":false,"other_tasks_changed":false
                });
                if let Some(n) = review.review_after {
                    output.metadata["method_review"]["review_after"] = serde_json::json!(n);
                }
                output.metadata["session_eligible"] = serde_json::json!(sample.state.is_none());
            }
            if let Some(decision) = change.method_decision {
                output.metadata["method_decision"] = serde_json::json!({
                    "basis":decision.basis,"disposition":decision.disposition,
                    "method_saved":false,"operator_feedback_changed":false,
                });
            }
            if let Some(method) = change.method {
                let retired = change.action == agent_contracts::GuideLearningAction::RetireMethod;
                output.metadata["method"] = serde_json::json!({
                    "revision":method.edit.revision, "revised":!retired && method.edit.replaces.is_some(),
                    "retired":retired, "check":method.check, "basis":method.basis, "private_claim":true
                });
                output.metadata["paused"] = serde_json::json!(matches!(
                    sample.state,
                    Some(crate::execution::task_notes::guide_learning::State::Paused)
                ));
                output.metadata["session_eligible"] =
                    serde_json::json!(sample.state.is_none() && !retired);
            }
            if let Some(edit) = change.trial {
                use agent_contracts::GuideLearningAction as Action;
                let skipped = matches!(change.action, Action::SkipBatch | Action::SkipNamedFirst);
                output.metadata["trial"] = serde_json::json!({
                    "revision":edit.revision, "revised":edit.replaces.is_some(),
                    "withdrawn":change.action==agent_contracts::GuideLearningAction::WithdrawTrial,
                    "prediction_only":!skipped
                });
                if skipped {
                    output.metadata["trial"]["skipped"] = serde_json::json!(true);
                }
                let paused = matches!(
                    sample.state,
                    Some(crate::execution::task_notes::guide_learning::State::Paused)
                );
                output.metadata["paused"] = serde_json::json!(paused);
                output.metadata["session_eligible"] = serde_json::json!(
                    sample.state.is_none() && !skipped && change.action != Action::WithdrawTrial
                );
            }
            output.model_content = output.metadata.to_string();
            return;
        }
        NoteChange::Guide(choice) => {
            let a = &choice.assessment;
            output.summary = "Guide preference recorded for this task".into();
            output.metadata = serde_json::json!({
                "guide_assessment":a.verdict,"memory_id":a.visit.key.memory_id,"revision":a.visit.key.revision,
                "storage_scope":"task_local","persistence":persistence,"checkpoint_sequence":checkpoint_sequence,
                "publication_changed":false,"interpretation_verified":false,
                "basis":{"reads":a.visit.reads,"outside_lines":a.visit.outside,"missing":a.visit.missing,"reached":a.visit.reached}
            });
            output.model_content = output.metadata.to_string();
            return;
        }
        NoteChange::Note(c) => c,
    };
    let note = &change.note;
    let changed = change.note_changed;
    if !change.put {
        output.summary = format!(
            "Task-local attention for {} at revision {}",
            note.id, note.revision
        );
        output.metadata = serde_json::json!({"note_id":note.id,"revision":note.revision,
            "attention":change.attention, "attention_changed":change.attention_changed,
            "changed":false,"storage_scope":"task_local","persistence":persistence,"checkpoint_sequence":checkpoint_sequence});
        output.model_content = output.metadata.to_string();
        return;
    }
    output.summary = format!("task note {} at revision {}", note.id, note.revision);
    let mut body = serde_json::json!({
        "note":note,"changed":changed,"note_text_is_model_claim":true,
        "persistence":persistence,"checkpoint_sequence":checkpoint_sequence,
        "storage_scope":"task_local",
    });
    let candidate = !note.evidence.is_empty()
        && matches!(
            note.kind,
            agent_contracts::TaskNoteKind::Finding | agent_contracts::TaskNoteKind::Failure
        )
        && note
            .basis
            .as_ref()
            .is_some_and(|basis| basis.scope == agent_contracts::TaskNoteScope::Sources);
    if decision_checks || change.decision || change.verification {
        body["reusable_candidate"] = serde_json::json!(candidate);
        body["interpretation_verified"] = serde_json::json!(false);
    }
    if change.retained_guide && changed && durable && checkpoint_sequence.is_some() {
        body["retain_complete"] = serde_json::json!(true);
        if !change.guide_reply {
            body["guidance"] = serde_json::json!(
                "Guide saved in this task. This candidate is spent. Give your answer directly when ready. No second retain is needed."
            );
        }
    }
    if project_memory_available
        && !change.verification
        && ((!decision_checks && !change.decision) || candidate)
    {
        body["project_publication"] = serde_json::json!({
            "performed_by_this_call": false,
            "guidance": "Cross-task visibility requires a separate publication receipt for this exact note revision.",
            "tool": agent_contracts::PROJECT_MEMORY_TOOL,
            "arguments": {"op":"publish","id":note.id,"expected_revision":note.revision},
            "requires_project_authorization": true,
        });
    }
    output.metadata = serde_json::json!({
        "note_id":note.id,"revision":note.revision,"changed":changed,
        "persistence":persistence,"checkpoint_sequence":checkpoint_sequence,
        "storage_scope":"task_local",
    });
    if change.review_pair.is_some() {
        for data in [&mut body, &mut output.metadata] {
            data["reviewed_publications"] = serde_json::json!(2);
            data["publication_changed"] = serde_json::json!(false);
        }
    }
    if let Some(mode) = change.attention {
        for data in [&mut body, &mut output.metadata] {
            data["attention"] = serde_json::json!(mode);
            data["attention_changed"] = serde_json::json!(change.attention_changed);
        }
    }
    output.model_content = body.to_string();
}

/// Read-only query on the admitted tool operation. The actor still fences
/// its result by operation, turn and generation before giving it to the model.
pub(super) async fn resolve_task_note_listing(
    listing: Option<TaskNoteListing>,
    output: &mut ToolOutput,
    identity: &ToolOperationIdentity,
    id: Option<&str>,
    revision: Option<u64>,
    cancel: &CancellationToken,
    execution_deadline: Option<Instant>,
) {
    let result = match tools::require_admitted_tool_result("task.notes", output, Some(identity)) {
        Err(error) => Err(error),
        Ok(()) => tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(AgentError::Cancelled),
            result = render_task_note_listing(listing, output, id, revision, execution_deadline) => result,
        },
    };
    if let Err(error) = result {
        refuse_note_request(output, error);
    }
}

async fn render_task_note_listing(
    listing: Option<TaskNoteListing>,
    output: &mut ToolOutput,
    id: Option<&str>,
    revision: Option<u64>,
    execution_deadline: Option<Instant>,
) -> AgentResult<()> {
    let mut listing = listing
        .filter(|listing| listing.id.as_deref() == id && listing.revision == revision)
        .ok_or_else(|| AgentError::InvalidRequest("no matching active task note query".into()))?;
    if let Some(id) = id {
        agent_contracts::validate_note_id(id).map_err(AgentError::InvalidRequest)?;
        if let Some(oracle) = listing.services.resource_version_oracle() {
            let deadline = Instant::now() + super::revalidation::REVALIDATION_TIMEOUT;
            let deadline = execution_deadline.map_or(deadline, |end| end.min(deadline));
            listing
                .notes
                .check_sources(
                    oracle,
                    Default::default(),
                    "",
                    listing.directive_revision,
                    deadline,
                )
                .await;
        }
    }
    let views = listing.notes.views(listing.directive_revision);
    let rows = if id.is_some() {
        serde_json::json!(views)
    } else {
        serde_json::json!(
            views
                .iter()
                .map(|row| serde_json::json!({
                    "id":row.note.id,"revision":row.note.revision,"kind":row.note.kind,
                    "text":bounded_text_chars(&row.note.text.replace(char::is_control, " "),160),
                    "validity":row.validity,
                    "evidence_count":row.note.evidence.len(),
                    "coverage":row.coverage,"applicability":row.applicability,
                }))
                .collect::<Vec<_>>()
        )
    };
    output.summary = format!("{} task note(s)", views.len());
    let mut response = serde_json::json!({
        "task_id":listing.task_id,"notes":rows,"note_text_is_model_claim":true,
    });
    if !listing.attention.is_empty() {
        response["attention"] = serde_json::json!(listing.attention);
    }
    let active_revision = listing.available_revisions.first().copied();
    if revision.is_some() {
        response["revision_status"] = serde_json::json!(if views.is_empty() {
            "unavailable"
        } else if revision == active_revision {
            "current"
        } else {
            "superseded"
        });
    }
    if revision.is_some() || active_revision.is_some_and(|head| head > 1) {
        response["available_revisions"] = serde_json::json!(listing.available_revisions);
        response["earlier_revisions_not_retained"] = serde_json::json!(
            active_revision
                .unwrap_or(0)
                .saturating_sub(listing.available_revisions.len() as u64)
        );
    }
    output.model_content = response.to_string();
    output.metadata = serde_json::json!({"task_id":listing.task_id,"count":views.len()});
    // An admitted list is read-only even when it names no local entries.
    // This does not certify that a project catalog is empty or up to date.
    let dependencies = views
        .iter()
        .map(|row| crate::execution::task_notes::reply_dependency(&row.note))
        .collect();
    output.set_native_execution_facts(
        agent_contracts::ToolExecutionFacts::empty()
            .with_mutation_bound(false)
            .with_note_dependencies(dependencies),
    );
    Ok(())
}

pub(super) fn refuse_note_request(output: &mut ToolOutput, error: AgentError) {
    output.ok = false;
    let diagnostic = format!("task.notes refused: {error}");
    output.summary = bounded_text_chars(&diagnostic, 400);
    output.model_content = bounded_text_chars(&diagnostic, 1600);
    output.metadata = serde_json::json!({"refused":"task_note_binding"});
}

// A producer's locator becomes a retained lineage reference only after
// the current run can read its sealed bytes. The whole check is bounded.
pub(super) async fn verify_note_artifacts(
    workspace: Option<&agent_workspace::Workspace>,
    run_id: RunId,
    references: &[&str],
) -> AgentResult<()> {
    if references.is_empty() {
        return Ok(());
    }
    let workspace = workspace.ok_or_else(|| {
        AgentError::InvalidRequest("task note artifact requires a configured workspace".into())
    })?;
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut verified = HashSet::new();
        for reference in references {
            if verified.insert(reference) {
                workspace.open_artifact_for_run(reference, run_id).await?;
            }
        }
        Ok(())
    })
    .await
    .map_err(|_| AgentError::InvalidRequest("task note artifact verification timed out".into()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interruption_and_task_note_write_have_an_exclusive_boundary() {
        let checking = NoteWriteGate::default();
        assert!(checking.cancel_before_write());
        assert!(!checking.begin_write());

        let writing = NoteWriteGate::default();
        assert!(writing.begin_write());
        assert!(!writing.cancel_before_write());
        assert!(writing.writing());
    }

    #[tokio::test]
    async fn task_note_artifacts_require_existing_run_access_and_intact_bytes() {
        let directory = tempfile::tempdir().unwrap();
        let workspace = agent_workspace::Workspace::open(directory.path())
            .await
            .unwrap();
        let source_run = RunId::new();
        let current_run = RunId::new();
        let reference = workspace
            .write_artifact(source_run, "verify", "txt", b"failure reason")
            .await
            .unwrap();
        verify_note_artifacts(None, current_run, &[]).await.unwrap();
        assert!(
            verify_note_artifacts(None, current_run, &[&reference])
                .await
                .is_err()
        );
        assert!(
            verify_note_artifacts(Some(&workspace), current_run, &[&reference])
                .await
                .is_err()
        );
        workspace
            .admit_artifact_run_lineage(current_run, source_run, &[])
            .await
            .unwrap();
        verify_note_artifacts(Some(&workspace), current_run, &[&reference, &reference])
            .await
            .unwrap();
        let path = workspace
            .artifact_relative_path_for_run(&reference, source_run)
            .unwrap();
        std::fs::write(workspace.root().join(path), b"replaced content").unwrap();
        assert!(
            verify_note_artifacts(Some(&workspace), current_run, &[&reference])
                .await
                .is_err()
        );
    }
}
