//! Reversible, outgoing-only projections of rejected note arguments.
//! No successful result, pending call or provider continuation is rewritten.
use super::{excess, note_id};
use crate::RejectedNoteHistory;
use agent_contracts::{ToolCall, TurnFrame, TurnFrameStep};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;

const MAX_STEPS: usize = 64;
const MAX_CHARS: usize = 2048;

struct Refusal<'a> {
    index: usize,
    call: &'a ToolCall,
    text: &'a str,
}

fn refusal(steps: &[TurnFrameStep], index: usize) -> Option<Refusal<'_>> {
    let TurnFrameStep::AssistantToolCalls {
        calls,
        response_state: None,
        ..
    } = steps.get(index)?
    else {
        return None;
    };
    let [call] = calls.as_slice() else {
        return None;
    };
    if call.name != "task.notes" || call.id.is_empty() || call.id.len() > 128 {
        return None;
    }
    note_id(call)?;
    let TurnFrameStep::ToolResult {
        output,
        facts: Some(facts),
        ..
    } = steps.get(index + 1)?
    else {
        return None;
    };
    if matches!(steps.get(index + 2), Some(TurnFrameStep::ToolResult { .. }))
        || facts.may_mutate_workspace() != Some(false)
    {
        return None;
    }
    let (text, len) = excess(call, output)?;
    let native = output.native_execution_facts()?;
    if len > MAX_CHARS
        || native.may_mutate_workspace() != Some(false)
        || facts.argument_schema_repair() != native.argument_schema_repair()
    {
        return None;
    }
    Some(Refusal { index, call, text })
}

fn same_target(previous: &ToolCall, current: &ToolCall) -> bool {
    let (Some(a), Some(b)) = (
        previous.arguments.as_object(),
        current.arguments.as_object(),
    ) else {
        return false;
    };
    // Filling a missing base is a visible change. Two distinct explicit
    // revisions, a removed base or different source selectors end the run.
    let base = "expected_revision";
    (a.get(base) == b.get(base)
        || (!a.contains_key(base) && b.get(base).is_some_and(Value::is_u64)))
        && a.iter()
            .filter(|(k, _)| k.as_str() != "text" && k.as_str() != base)
            .eq(b
                .iter()
                .filter(|(k, _)| k.as_str() != "text" && k.as_str() != base))
}

// A literal is the old text no longer present at this location. Each span
// copies Unicode scalar values from the next complete rejection in this run.
// No delta ever points to a delta. Keep the original when no space is saved.
fn delta(old: &str, latest: &Refusal<'_>) -> Option<Value> {
    const MIN: usize = 12;
    let base: Vec<_> = latest.text.chars().collect();
    let prior: Vec<_> = old.chars().collect();
    let mut offsets = HashMap::new();
    for (i, chunk) in base.windows(MIN).enumerate() {
        offsets.entry(chunk).or_insert(i);
    }
    let mut parts = Vec::new();
    let (mut literal, mut i) = (0, 0);
    while i + MIN <= prior.len() {
        let Some(&start) = offsets.get(&prior[i..i + MIN]) else {
            i += 1;
            continue;
        };
        if i > literal {
            parts.push(json!(prior[literal..i].iter().collect::<String>()));
        }
        let mut n = MIN;
        while i + n < prior.len() && start + n < base.len() && prior[i + n] == base[start + n] {
            n += 1;
        }
        parts.push(json!([start, n]));
        if parts.len() > 32 {
            return None;
        }
        i += n;
        literal = i;
    }
    if parts.is_empty() {
        return None;
    }
    if literal < prior.len() {
        parts.push(json!(prior[literal..].iter().collect::<String>()));
    }
    Some(json!({"from_next_full_rejected_text":true,"old_parts_literal_or_char_start_count":parts}))
}

fn plan(run: &[Refusal<'_>], mode: RejectedNoteHistory, edits: &mut Vec<(usize, Value)>) {
    if run.len() < 2 {
        return;
    }
    // A typed display marker cannot itself be a valid note body.
    match mode {
        RejectedNoteHistory::Full => {}
        RejectedNoteHistory::Deduplicate => {
            let mut first = HashMap::new();
            for row in run {
                let to = *first.entry(row.text).or_insert(row);
                if row.index != to.index {
                    let marker = json!({"same_rejected_text_as_call":to.call.id});
                    if marker.to_string().len() < row.text.len() {
                        edits.push((row.index, marker));
                    }
                }
            }
        }
        RejectedNoteHistory::Changes => {
            // Embedding the newest call ID in every earlier exchange would
            // invalidate the prefix on every identical retry. Use order,
            // without changing the real call IDs or crossing a full body.
            let (mut base, prior) = run.split_last().expect("multiple attempts");
            for row in prior.iter().rev() {
                let marker = if row.text == base.text {
                    Some(json!({"same_as_next_full_rejected_text":true}))
                } else {
                    delta(row.text, base)
                };
                if let Some(marker) =
                    marker.filter(|value| value.to_string().len() < row.text.len())
                {
                    edits.push((row.index, marker));
                } else {
                    base = row;
                }
            }
        }
    }
}

pub(in crate::actor) fn project(frame: &mut TurnFrame, mode: RejectedNoteHistory) {
    if mode == RejectedNoteHistory::Full || frame.steps.len() < 4 {
        return;
    }
    let mut ids = HashSet::new();
    for step in &frame.steps {
        if let TurnFrameStep::AssistantToolCalls {
            calls,
            response_state,
            ..
        } = step
            && (response_state.is_some() || calls.iter().any(|c| !ids.insert(c.id.as_str())))
        {
            return;
        }
    }
    let mut edits = Vec::new();
    let mut run: Vec<Refusal<'_>> = Vec::new();
    let mut i = frame.steps.len().saturating_sub(MAX_STEPS);
    while i < frame.steps.len() {
        if let Some(next) = refusal(&frame.steps, i) {
            if run
                .last()
                .is_some_and(|prior| !same_target(prior.call, next.call))
            {
                plan(&run, mode, &mut edits);
                run.clear();
            }
            run.push(next);
            i += 2;
        } else {
            plan(&run, mode, &mut edits);
            run.clear();
            i += 1;
        }
    }
    plan(&run, mode, &mut edits);
    for (index, marker) in edits {
        if let TurnFrameStep::AssistantToolCalls { calls, .. } = &mut frame.steps[index] {
            calls[0].arguments["text"] = marker;
        }
    }
}
