//! Reserve a last ordinary reply only after the local save has settled.
//! Reading a note or seeing an old persistence label cannot trigger it.
use super::*;
use agent_contracts::{TaskNoteKind, TaskNotePlan, TaskNoteRequest, ToolCall};

fn one_call(steps: &[TurnFrameStep]) -> Option<(&ToolCall, &ToolOutput)> {
    let [
        TurnFrameStep::AssistantToolCalls { calls, .. },
        TurnFrameStep::ToolResult { output, .. },
    ] = steps
    else {
        return None;
    };
    let [call] = calls.as_slice() else {
        return None;
    };
    (call.name == "task.notes"
        && output.tool_name == call.name
        && !call.id.is_empty()
        && call.id == output.call_id
        && output.artifact_ref.is_none())
    .then_some((call, output))
}

fn rejected_attempt(steps: &[TurnFrameStep], id: &str) -> bool {
    let Some((call, output)) = one_call(steps) else {
        return false;
    };
    if output.ok || !matches!(call.arguments["op"].as_str(), Some("put" | "retain")) {
        return false;
    }
    // Invalid arguments never executed. For a stale expected revision
    // require the actor's binding refusal for the very same local id.
    super::super::refusals::invalid_note_arguments(&steps[1], call)
        || (output.metadata["refused"] == "task_note_binding"
            && matches!(TaskNoteRequest::from_tool_arguments(&call.arguments),
                Ok(TaskNoteRequest::Put { id: ref failed, expected_revision: 1.., .. }) if failed == id))
}

impl RuntimeActor {
    pub(super) fn after_local_source_note(&self) -> bool {
        if !self.guide_reply_available()
            || self.state.checkpoint_write_failed
            || self.state.pending_task_note.is_some()
        {
            return false;
        }
        self.state.turn.as_ref().is_some_and(|turn| {
            let Some(owner) = self.state.task_id else {
                return false;
            };
            let Some(steps) = turn
                .turn_frame
                .steps
                .get(turn.project_recall.lesson_start..)
            else {
                return false;
            };
            if !(4..=96).contains(&steps.len()) {
                return false;
            }
            let (mut prefix, last) = steps.split_at(steps.len() - 2);
            let Some((call, output)) = one_call(last) else {
                return false;
            };
            let receipt = &output.metadata;
            if !output.ok
                || receipt["changed"] != true
                || receipt["revision"] != 1
                || receipt["storage_scope"] != "task_local"
                || receipt["persistence"] != "checkpoint"
                || !receipt["checkpoint_sequence"]
                    .as_u64()
                    .zip(self.state.durable_sequence)
                    .is_some_and(|(saved, durable)| saved != 0 && saved <= durable)
            {
                return false;
            }
            let Some(id) = receipt["note_id"].as_str() else {
                return false;
            };
            let Some(note) = turn.execution.task_notes.get(id) else {
                return false;
            };
            let Some(basis) = &note.basis else {
                return false;
            };
            let eligible = match TaskNoteRequest::from_tool_arguments(&call.arguments) {
                Ok(TaskNoteRequest::Retain {
                    id: key,
                    reply: None,
                    ..
                }) => {
                    key == id && matches!(basis.plan.as_deref(), Some(TaskNotePlan::Guide { .. }))
                }
                Ok(TaskNoteRequest::Put {
                    id: key,
                    expected_revision: 0,
                    scope: TaskNoteScope::Sources,
                    kind: TaskNoteKind::Finding,
                    ..
                }) => key == id,
                _ => false,
            };
            if !eligible
                || note.task_id != owner
                || note.revision != 1
                || note.kind != TaskNoteKind::Finding
                || note.directive_revision != turn.execution.directive_revision
                || basis.scope != TaskNoteScope::Sources
                || self
                    .state
                    .tasks
                    .get(owner)
                    .and_then(|t| t.resume.task_notes.get(id))
                    != Some(note)
                || note.evidence.is_empty()
                || !note.evidence.iter().all(|e| turn.consumed_original(e))
            {
                return false;
            }
            while prefix.len() >= 2 && rejected_attempt(&prefix[prefix.len() - 2..], id) {
                prefix = &prefix[..prefix.len() - 2];
            }
            only_inspection(prefix, false)
        })
    }
}
