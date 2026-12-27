//! One search can locate several complete originals at once. The search
//! never supplies the body of a note or proves that any lines were read.
use super::*;
use crate::actor::evidence_review::admitted_file_window;
use agent_contracts::SearchObservation;

type Pair<'a> = (&'a ToolCall, &'a TurnFrameStep);

/// Bind by identity, independent of completion order. Do not pair results
/// from different decisions or infer a successful sibling from a call.
fn batch(steps: &[TurnFrameStep]) -> Option<Vec<Pair<'_>>> {
    let start = steps
        .iter()
        .rposition(|s| matches!(s, TurnFrameStep::AssistantToolCalls { .. }))?;
    let (
        TurnFrameStep::AssistantToolCalls {
            calls,
            response_state: None,
            ..
        },
        results,
    ) = steps[start..].split_first()?
    else {
        return None;
    };
    if calls.is_empty() || calls.len() != results.len() || calls.len() > MAX_TASK_NOTE_SOURCES + 2 {
        return None;
    }
    let mut ids = HashSet::new();
    let mut pairs = Vec::with_capacity(calls.len());
    for call in calls {
        if call.id.is_empty() || !ids.insert(call.id.as_str()) {
            return None;
        }
        let result = results.iter().find(|s| {
            matches!(s, TurnFrameStep::ToolResult { output, .. }
                if output.call_id == call.id && output.tool_name == call.name
                    && output.ok && output.artifact_ref.is_none())
        })?;
        pairs.push((call, result));
    }
    Some(pairs)
}

fn search<'a>(call: &ToolCall, step: &'a TurnFrameStep) -> Option<&'a SearchObservation> {
    let TurnFrameStep::ToolResult {
        output,
        facts: Some(f),
        ..
    } = step
    else {
        return None;
    };
    if call.name != "search.grep"
        || !output.ok
        || output.call_id != call.id
        || output.tool_name != call.name
        || f.may_mutate_workspace() != Some(false)
        || f.approval_refusal().is_some()
        || f.failure_diagnosis().is_some()
        || output.artifact_ref.is_some()
    {
        return None;
    }
    let obs = f.search_observation()?;
    let native = output.native_execution_facts()?;
    (obs.complete
        && obs.is_bounded()
        && native.search_observation() == Some(obs)
        && native.may_mutate_workspace() == Some(false)
        && native.approval_refusal().is_none()
        && native.failure_diagnosis().is_none())
    .then_some(obs)
}

/// One stale lookup, optionally one grep and a batch of complete native
/// originals. The lookup and every original must survive actual packing.
pub(super) fn lookup<'a>(
    steps: &'a [TurnFrameStep],
    sent: &[TurnFrameStep],
) -> Option<(Pair<'a>, Vec<FileBodyWindow>)> {
    let actual = batch(steps)?;
    let packed = batch(sent)?;
    if actual.len() != packed.len() {
        return None;
    }
    let mut lookup = None;
    let mut reads = Vec::new();
    let mut grep = false;
    for ((call, original), (shown, projected)) in actual.into_iter().zip(packed) {
        if call != shown {
            return None;
        }
        if call.name == PROJECT_MEMORY_TOOL && lookup.is_none() {
            let (
                TurnFrameStep::ToolResult { output, .. },
                TurnFrameStep::ToolResult { output: wire, .. },
            ) = (original, projected)
            else {
                return None;
            };
            if output.model_content != wire.model_content {
                return None;
            }
            lookup = Some((call, original));
        } else if call.name == "fs.read"
            && call.arguments.get("keep_lines").is_none()
            && call.arguments.get("context").is_none()
        {
            let TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                disposition: ToolResultDisposition::PersistObservation,
                ..
            } = original
            else {
                return None;
            };
            let w = admitted_file_window(output, facts)?;
            if !w.covers_file
                || !w.complete
                || call.arguments["path"] != w.path
                || reads.iter().any(|old: &FileBodyWindow| old.path == w.path)
                || !matches!(projected,TurnFrameStep::ToolResult{output:sent,..} if sent.model_content==output.model_content)
            {
                return None;
            }
            reads.push(w);
        } else if !grep {
            search(call, original)?;
            grep = true;
        } else {
            return None;
        }
    }
    Some((lookup?, reads))
}

/// A short inspection can justify a pointer after one batch if a named
/// search and each whole read independently agree about every version.
/// All sources must be present. Never revive a selection or a stale lookup.
pub(in crate::actor::project_memory) fn searched_pages(
    turn: &ActiveTurn,
    pages: &Pages,
) -> Option<TaskNoteRequest> {
    let symbol = subject(&turn.turn_frame.user_message)?;
    let steps = turn
        .turn_frame
        .steps
        .get(turn.project_recall.lesson_start..)?;
    let last = batch(steps)?;
    let before = steps.get(..steps.len().checked_sub(last.len() + 1)?)?;
    let mut read = HashSet::new();
    for (call, step) in last {
        if call.name == "capability.manage" {
            continue;
        }
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(f),
            disposition: ToolResultDisposition::PersistObservation,
            ..
        } = step
        else {
            return None;
        };
        let w = admitted_file_window(output, f)?;
        if call.name != "fs.read"
            || call.arguments.get("keep_lines").is_some()
            || call.arguments.get("context").is_some()
            || call.arguments["path"] != w.path
            || !w.covers_file
            || !pages.contains_key(&w.path)
            || !read.insert(w.path)
        {
            return None;
        }
    }
    if read.len() != pages.len() || !(2..=MAX_TASK_NOTE_SOURCES).contains(&read.len()) {
        return None;
    }
    let mut matched = false;
    let mut previous = before;
    while !previous.is_empty() {
        let earlier = batch(previous)?;
        for (call, step) in &earlier {
            match call.name.as_str() {
                "search.grep" if call.arguments["pattern"] == symbol => {
                    if let Some(obs) = search(call, step)
                        && pages.iter().all(|(path, body)| {
                            obs.files.get(path)
                                == Some(&ContentDigest::sha256_bytes(body.as_bytes()))
                        })
                    {
                        matched = true;
                    }
                }
                "search.grep" | "capability.manage" | "fs.list" => {}
                _ => return None,
            }
        }
        previous = previous.get(..previous.len().checked_sub(earlier.len() + 1)?)?;
    }
    if !matched {
        return None;
    }
    let note = super::renew::nearby_uses(&turn.turn_frame.user_message, pages)?;
    let TaskNoteRequest::Plan { evidence_paths, .. } = &note else {
        return None;
    };
    (evidence_paths.len() == pages.len()).then_some(note)
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{ToolExecutionFacts, TurnFrame};

    fn lookup_frame() -> TurnFrame {
        let mut f = TurnFrame::new("question");
        f.push_tool_calls(vec![ToolCall {
            name: PROJECT_MEMORY_TOOL.into(),
            id: "a".into(),
            arguments: json!({"op":"search","query":"Guide"}),
        }]);
        f.push_tool_result_with(
            ToolOutput {
                tool_name: PROJECT_MEMORY_TOOL.into(),
                call_id: "a".into(),
                ok: true,
                model_content: "stale locations".into(),
                summary: String::new(),
                metadata: json!({}),
                artifact_ref: None,
            },
            None,
            ToolResultDisposition::TransientNoPersist,
            ToolExecutionFacts::empty().with_mutation_bound(false),
        );
        f
    }

    #[test]
    fn only_unique_calls_with_the_actual_visible_reply_can_start_a_renewal() {
        let f = lookup_frame();
        assert!(lookup(&f.steps, &f.steps).is_some());
        for change in 0..5 {
            let mut sent = f.clone();
            let [
                TurnFrameStep::AssistantToolCalls { calls, .. },
                TurnFrameStep::ToolResult { output, .. },
            ] = sent.steps.as_mut_slice()
            else {
                unreachable!()
            };
            match change {
                0 => output.model_content.clear(),
                1 => output.call_id = "other".into(),
                2 => calls[0].arguments["query"] = json!("else"),
                3 => output.ok = false,
                _ => output.tool_name = "other".into(),
            }
            assert!(lookup(&f.steps, &sent.steps).is_none());
        }
        let mut dup = f.clone();
        let TurnFrameStep::AssistantToolCalls { calls, .. } = &mut dup.steps[0] else {
            unreachable!()
        };
        calls.push(calls[0].clone());
        dup.steps.push(dup.steps[1].clone());
        assert!(batch(&dup.steps).is_none());
    }
}
