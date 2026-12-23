//! Request-local views of accepted notes, project effects and schema refusals.
//! A proposed call is never a receipt. Only match a result to its own batch.
pub(super) mod goal;
pub(super) mod history;

use super::ActiveTurn;
use agent_contracts::{
    ModelMessage, PROJECT_MEMORY_TOOL, ToolCall, ToolFailureClass, ToolOutput, TurnFrame,
    TurnFrameStep,
};
use serde_json::json;

fn note_id(call: &ToolCall) -> Option<&str> {
    let id = call.arguments.get("id")?.as_str()?;
    agent_contracts::validate_note_id(id).ok()?;
    Some(id)
}

fn put(call: &ToolCall) -> bool {
    call.name == "task.notes" && call.arguments["op"] == "put"
}

fn note_write(call: &ToolCall) -> bool {
    put(call)
        || call.name == "task.notes"
            && matches!(
                call.arguments["op"].as_str(),
                Some("decision" | "retain" | "plan")
            )
}

fn revise(call: &ToolCall) -> bool {
    call.name == PROJECT_MEMORY_TOOL && call.arguments["op"] == "revise"
}

fn project_receipt(call: &ToolCall, out: &ToolOutput) -> Option<(&'static str, u64)> {
    if call.name != PROJECT_MEMORY_TOOL
        || !out.ok
        || out.native_execution_facts().is_none()
        || out.metadata["memory_id"].as_str()?.is_empty()
    {
        return None;
    }
    let rev = out.metadata["note_revision"].as_u64()?;
    let expected = call.arguments.get("expected_revision");
    let action = match (
        call.arguments["op"].as_str()?,
        out.metadata["state"].as_str()?,
    ) {
        ("publish", "published") if expected?.as_u64()? == rev => "published",
        ("withdraw", "withdrawn") if expected?.as_u64()? == rev => "withdrawn",
        ("revise", "published") => {
            let base = out.metadata["replaces_revision"].as_u64()?;
            if base == 0
                || base.checked_add(1)? != rev
                || expected.is_some_and(|n| n.as_u64() != Some(base))
                || out.metadata["note_id"] != note_id(call)?
            {
                return None;
            }
            "published"
        }
        _ => return None,
    };
    Some((action, rev))
}

fn recent(frame: &TurnFrame) -> impl Iterator<Item = (&ToolCall, &ToolOutput)> {
    recent_steps(&frame.steps)
}

fn recent_steps(steps: &[TurnFrameStep]) -> impl Iterator<Item = (&ToolCall, &ToolOutput)> {
    // Never infer absence outside the observed part of this turn.
    let steps = &steps[steps.len().saturating_sub(128)..];
    steps.iter().enumerate().rev().filter_map(|(index, step)| {
        let TurnFrameStep::ToolResult { output, .. } = step else {
            return None;
        };
        if output.tool_name != "task.notes" && output.tool_name != PROJECT_MEMORY_TOOL {
            return None;
        }
        let calls = steps[..index].iter().rev().find_map(|s| match s {
            TurnFrameStep::AssistantToolCalls { calls, .. } => Some(calls),
            _ => None,
        })?;
        let mut matched = calls.iter().filter(|c| c.id == output.call_id);
        let call = matched.next()?;
        (matched.next().is_none() && call.name == output.tool_name).then_some((call, output))
    })
}

// Count the value itself, not the abbreviated diagnostic or its UTF-8 bytes.
fn excess<'a>(call: &'a ToolCall, output: &ToolOutput) -> Option<(&'a str, usize)> {
    if !put(call)
        || output.call_id != call.id
        || output.tool_name != call.name
        || output.ok
        || output.failure_class() != Some(ToolFailureClass::SchemaMismatch)
        || output.metadata["executed"] != false
    {
        return None;
    }
    let facts = output.native_execution_facts()?;
    let problem = facts.argument_schema_repair()?;
    if problem.pointer != "/text"
        || problem.max_length != Some(agent_contracts::MAX_TASK_NOTE_TEXT as u64)
    {
        return None;
    }
    let text = call.arguments["text"].as_str()?;
    let count = text.chars().count();
    (count > agent_contracts::MAX_TASK_NOTE_TEXT).then_some((text, count))
}

pub(super) fn length_feedback(
    turn: &ActiveTurn,
    call: &ToolCall,
    output: &ToolOutput,
    decision_checks: bool,
) -> Option<String> {
    let (text, count) = excess(call, output)?;
    let id = note_id(call)?;
    let limit = agent_contracts::MAX_TASK_NOTE_TEXT;
    let current = turn.execution.task_notes.get(id).map(|n| n.revision);
    let mut fact = json!({"tool":"task.notes","op":"put","id":id,"executed":false,"field":"/text",
        "characters":count,"limit":limit,"over_by":count-limit,
        "current_task_revision":current});
    // Length was the actual no-dispatch failure. A mismatched base is an
    // observation, not another Core decision or a replacement argument.
    if decision_checks
        && let Some(submitted) = call.arguments["expected_revision"].as_u64()
        && submitted != current.unwrap_or(0)
    {
        fact["submitted_revision"] = json!(submitted);
        fact["revision_mismatch"] = json!(true);
    }
    // The schema can reject length before the operation-specific required
    // fields are checked. Report absence, never supply a write revision.
    let missing = ["expected_revision", "kind"]
        .into_iter()
        .filter(|key| {
            call.arguments
                .get(*key)
                .is_none_or(serde_json::Value::is_null)
        })
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        fact["missing_put_fields"] = json!(missing);
    }
    // Filling in a missing base does not itself shorten the text. Never
    // treat it as the same call or compare two different explicit bases.
    if let Some((previous, result)) =
        recent(&turn.turn_frame).find(|(c, _)| put(c) && note_id(c) == Some(id))
        && let Some((prior, prior_count)) = excess(previous, result)
    {
        let before = previous.arguments.get("expected_revision");
        let now = call.arguments.get("expected_revision");
        let added = before.is_none() && now.and_then(|v| v.as_u64()) == Some(current.unwrap_or(0));
        if before == now || added {
            fact["previous_characters"] = json!(prior_count);
            fact["same_text"] = json!(prior == text);
            fact["same_arguments"] = json!(previous.arguments == call.arguments);
            if added {
                fact["expected_revision_added"] = json!(true);
            }
        }
    }
    Some(format!("argument_schema_repair: {fact}"))
}

#[derive(Debug)]
pub(super) struct NoteOutcome<'a> {
    pub(super) id: &'a str,
    pub(super) revision: Option<u64>,
    last_put: &'static str,
    persistence: Option<&'a str>,
    project: &'static str,
}

impl NoteOutcome<'_> {
    pub(super) fn confirmed_local(&self) -> bool {
        self.last_put == "task_local" && self.persistence.is_some() && self.revision.is_some()
    }

    /// A pronoun is ambiguous across multiple requested notes, a later
    /// failed update, or a history beyond the inspected part of the turn.
    pub(super) fn single_lesson(&self, turn: &ActiveTurn) -> bool {
        self.confirmed_local()
            && turn.turn_frame.steps.len() <= 128
            && turn.execution.task_notes.get(self.id).is_some_and(|n| {
                matches!(
                    n.kind,
                    agent_contracts::TaskNoteKind::Finding | agent_contracts::TaskNoteKind::Failure
                ) && n.directive_revision == turn.execution.directive_revision
            })
            && recent(&turn.turn_frame)
                .filter(|(c, _)| note_write(c) || revise(c))
                .all(|(c, _)| note_id(c) == Some(self.id))
    }

    pub(super) fn message(&self) -> ModelMessage {
        let mut message = ModelMessage::user(
            json!({
                "note_id":self.id,"current_task_revision":self.revision,
                "present_in_task":self.revision.is_some(),
                "last_put_this_turn":self.last_put,"persistence_receipt":self.persistence,
                "project_receipt_for_this_revision_this_turn":self.project
            })
            .to_string(),
        );
        message.name = Some("note_receipt".into());
        message
    }
}

pub(super) fn outcome(turn: &ActiveTurn) -> Option<NoteOutcome<'_>> {
    let (call, _) = recent(&turn.turn_frame).find(|(c, _)| {
        note_write(c)
            || c.name == PROJECT_MEMORY_TOOL
                && matches!(
                    c.arguments["op"].as_str(),
                    Some("publish" | "withdraw" | "revise")
                )
    })?;
    let id = note_id(call)?;
    let revision = turn.execution.task_notes.get(id).map(|note| note.revision);
    let mut result = NoteOutcome {
        id,
        revision,
        last_put: "not_observed",
        persistence: None,
        project: "not_confirmed",
    };
    for (c, o) in recent(&turn.turn_frame).filter(|(c, _)| note_id(c) == Some(id)) {
        let shared = project_receipt(c, o).filter(|(_, rev)| Some(*rev) == revision);
        if let Some((state, _)) = shared
            && result.project == "not_confirmed"
        {
            result.project = state;
        }
        if !note_write(c) && !revise(c) {
            continue;
        }
        let stored = if revise(c) {
            shared.is_some()
        } else {
            o.ok && revision.is_some()
                && o.metadata["storage_scope"] == "task_local"
                && o.metadata["note_id"] == id
                && o.metadata["revision"].as_u64() == revision
        };
        // The current head may still be durable after a later edit failed.
        // Its receipt must not make that later proposal look successful.
        if result.last_put == "not_observed" {
            result.last_put = if stored {
                "task_local"
            } else if !o.ok && o.metadata["executed"] == false {
                "not_executed"
            } else {
                "unconfirmed"
            };
        }
        if stored && result.persistence.is_none() {
            result.persistence = if revise(c) {
                Some("project_catalog")
            } else {
                o.metadata["persistence"]
                    .as_str()
                    .filter(|p| matches!(*p, "checkpoint" | "memory_only"))
            };
        }
    }
    Some(result)
}
