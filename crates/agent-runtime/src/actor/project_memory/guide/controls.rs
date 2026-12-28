//! Only a consumed, explicit listing can name samples for a management
//! operation. A token cannot be used to open a publication or edit notes.
use super::*;
use crate::execution::task_notes::guide_learning::{Change, Sample};
use agent_contracts::GuideLearningAction;

pub(in crate::actor) struct Offer {
    operation: Option<OperationId>,
    digest: ContentDigest,
    revision: u64,
    through: usize,
    consumed: bool,
    rows: Vec<(String, Sample)>,
    settled: Option<(ToolOperationIdentity, u64)>,
}

fn enabled(spec: &ToolSpec) -> bool {
    spec.name == "task.notes"
        && spec.input_schema["properties"]["op"]["enum"]
            .as_array()
            .is_some_and(|ops| ops.iter().any(|op| op == "manage_learning"))
        && spec.input_schema["properties"]["action"]["enum"].is_array()
}

impl RuntimeActor {
    pub(in crate::actor) fn guide_controls(
        &self,
        input: &ModelInput,
    ) -> Option<(ModelMessage, Box<Offer>)> {
        let turn = self.state.turn.as_ref()?;
        let rev = turn.execution.directive_revision;
        if !self.services.deliberate_guides()
            || self.checkpoint_store().is_none()
            || turn.project_recall.directive_revision != Some(rev)
            || turn.turn_frame.user_message != input.turn_frame.user_message
            || turn.autonomous_review_pending
            || !input.tool_schemas.iter().any(enabled)
        {
            return None;
        }
        management::checked_list(turn, input)?;
        let samples = turn.execution.task_notes.samples(self.state.task_id?);
        if samples.is_empty() {
            return None;
        }
        let mut rows = Vec::new();
        let mut offered = Vec::new();
        let mut results = Vec::new();
        for sample in samples {
            let candidate = management::fresh_token();
            let key = sample.key;
            let state = sample
                .state
                .map(|s| json!(s))
                .unwrap_or_else(|| json!("active"));
            if sample.results != [0; 4] {
                let [worked, correction, passed, failed] = sample.results;
                results.push([
                    rows.len(),
                    worked as usize,
                    correction as usize,
                    passed as usize,
                    failed as usize,
                ]);
            }
            rows.push(json!([
                &key.memory_id.to_string()[..16],
                key.revision,
                state,
                sample.visits,
                sample.guide,
                sample.direct,
                candidate
            ]));
            offered.push((candidate, sample));
        }
        // Include every hold even after its samples age out. Tokens bind
        // full identities, never the abbreviated ID displayed for orientation.
        let mut listing = json!({
            "columns":["memory_prefix","revision","learning","visits","via_guide","direct","candidate"],
            "rows":rows, "tool":self.services.model_transport().model_tool_name("task.notes"),
            "op":"manage_learning",
            "optional":"Use one action and candidate alone now. Local limits these statistics to this task. Pause hides them and stops recording. Forget drops them and stays paused. Resume lets this session use retained and future samples. Notes, publications and audit history stay intact."
        });
        // Do not lose a management action to make room for statistics.
        if !results.is_empty() {
            listing["local_results"] = json!({
                "columns":["row_index","reported_worked","reported_needs_correction","prior_check_passed","prior_check_failed"],
                "rows":results,
                "optional":"Review these past replies before sharing their influence. A check exit does not grade a reply."
            });
            if listing.to_string().len() > 3072 {
                listing.as_object_mut()?.remove("local_results");
            }
        }
        let body = listing.to_string();
        if body.len() > 3072 {
            return None;
        }
        let digest = ContentDigest::sha256_bytes(body.as_bytes());
        let mut msg = ModelMessage::user(body);
        msg.name = Some("guide_learning".into());
        Some((
            msg,
            Box::new(Offer {
                operation: None,
                digest,
                revision: rev,
                through: turn.turn_frame.steps.len(),
                consumed: false,
                rows: offered,
                settled: None,
            }),
        ))
    }
}

impl RuntimeActor {
    /// The setting can be confirmed after its durable receipt. Only the
    /// immediate list -> change sequence may reserve the last text reply.
    pub(in crate::actor::project_memory) fn after_learning_control(&self) -> bool {
        if !self.guide_reply_available()
            || self.state.checkpoint_write_failed
            || self.state.pending_task_note.is_some()
        {
            return false;
        }
        let Some(turn) = &self.state.turn else {
            return false;
        };
        let Some(offer) = &turn.project_recall.learning_controls else {
            return false;
        };
        let Some((identity, sequence)) = &offer.settled else {
            return false;
        };
        if !offer.consumed
            || offer.revision != turn.execution.directive_revision
            || turn.project_recall.directive_revision != Some(offer.revision)
            || turn.project_recall.lesson_start.checked_add(2) != Some(offer.through)
            || identity.turn_id != turn.turn_id
            || identity.task_id != self.state.task_id
            || identity.run_id != self.core.run_id()
            || identity.generation != self.state.generation
            || self.state.durable_sequence.is_none_or(|s| s < *sequence)
        {
            return false;
        }
        let Some(
            [
                TurnFrameStep::AssistantToolCalls { calls, .. },
                TurnFrameStep::ToolResult { output, .. },
            ],
        ) = turn.turn_frame.steps.get(offer.through..)
        else {
            return false;
        };
        matches!(calls.as_slice(),[call] if call.id==identity.call_id && call.name=="task.notes"
            && ArgumentDigest::from_json(&call.arguments)==identity.argument_digest
            && output.ok && output.tool_name==call.name && output.call_id==call.id)
    }
}

impl ActiveTurn {
    pub(in crate::actor) fn confirm_learning_control(
        &mut self,
        identity: &ToolOperationIdentity,
        sequence: u64,
    ) {
        if let Some(offer) = self.project_recall.learning_controls.as_mut() {
            offer.settled = Some((identity.clone(), sequence));
        }
    }

    pub(in crate::actor) fn stage_controls(
        &mut self,
        input: &ModelInput,
        operation: OperationId,
        option: Option<Box<Offer>>,
    ) {
        self.project_recall.learning_controls = option
            .filter(|offer| {
                input.current_state_frame.iter().any(|m| {
                    m.name.as_deref() == Some("guide_learning")
                        && ContentDigest::sha256_bytes(m.content.as_bytes()) == offer.digest
                })
            })
            .map(|mut offer| {
                offer.operation = Some(operation);
                offer
            });
    }

    pub(in crate::actor) fn consume_controls(&mut self, operation: OperationId) {
        if let Some(offer) = self.project_recall.learning_controls.as_mut() {
            offer.consumed = offer.operation == Some(operation)
                && offer.through == self.turn_frame.steps.len()
                && offer.revision == self.execution.directive_revision;
        }
    }

    pub(in crate::actor) fn prepare_learning_control(
        &self,
        owner: TaskId,
        candidate: &str,
        action: GuideLearningAction,
    ) -> AgentResult<Change> {
        let missing = || {
            AgentError::InvalidRequest(
                "manage_learning needs one current guide_learning candidate from your latest list"
                    .into(),
            )
        };
        let offer = self
            .project_recall
            .learning_controls
            .as_ref()
            .ok_or_else(missing)?;
        if !offer.consumed
            || offer.revision != self.execution.directive_revision
            || self.project_recall.directive_revision != Some(offer.revision)
            || !self
                .tool_surface
                .as_ref()
                .is_some_and(|s| s.specs.iter().any(enabled))
            || !matches!(self.turn_frame.steps.get(offer.through..),
                Some([TurnFrameStep::AssistantToolCalls { calls, .. }]) if calls.len()==1)
        {
            return Err(missing());
        }
        let mut matches = offer
            .rows
            .iter()
            .filter(|(token, row)| token == candidate && row.owner == owner);
        let (_, sample) = matches.next().ok_or_else(missing)?;
        if matches.next().is_some() {
            return Err(missing());
        }
        self.execution.task_notes.prepare_learning(*sample, action).ok_or_else(|| AgentError::InvalidRequest(
            "Inapplicable action, changed samples or eight held guides. List again to inspect the current task.".into()))
    }
}
