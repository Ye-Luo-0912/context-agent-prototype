//! User-level read options only. Never reopen a directory or show files
//! merely because they were scanned. A retry is derived exclusively from
//! the previous visible result, never from rejected tool arguments.
use super::*;
use crate::actor::evidence_review::{admitted_file_window, unique_file_review_source};
use crate::actor::project_memory::refusals::{inspection_miss, single_refusal};
use crate::actor::project_memory::startup::plain_path;
use agent_contracts::{
    SearchObservation, ToolCall, ToolExecutionFacts, ToolOutput, grep::SearchFilter,
};
use std::collections::BTreeSet;

pub(super) const MAX_OPTIONS: usize = 4;

pub(super) struct Choices {
    pub paths: Vec<String>,
    pub search: bool,
    pub recovery: bool,
}

fn result_before_refusal(steps: &[TurnFrameStep]) -> Option<(&[TurnFrameStep], bool)> {
    // The model can first omit the name, then inspect an alias. Look past
    // at most those two failures, and only behind a wholly refused batch.
    let mut tail = steps;
    for _ in 0..2 {
        let Some((rest, pair)) = tail.split_last_chunk::<2>() else {
            break;
        };
        if !inspection_miss(pair) {
            break;
        }
        tail = rest;
    }
    let index = tail
        .iter()
        .rposition(|s| matches!(s, TurnFrameStep::AssistantToolCalls { .. }))?;
    if single_refusal(&tail[index..]) {
        Some((&tail[..index], true))
    } else if matches!(steps.last(),Some(TurnFrameStep::ToolResult{output,..})if output.ok) {
        Some((steps, false))
    } else {
        None
    }
}

fn listed(output: &ToolOutput, facts: &ToolExecutionFacts, folder: &str) -> Option<Vec<String>> {
    let count = output.metadata["returned"].as_u64()?;
    let [touch] = facts.resource_touches() else {
        return None;
    };
    let revision = ContentDigest::sha256_bytes(output.model_content.as_bytes()).to_string();
    if !(1..=MAX_OPTIONS as u64).contains(&count)
        || output.metadata["entry_count"] != count
        || output.metadata["path"] != folder
        || touch.path != folder
        || touch.revision.as_ref() != Some(&revision)
        || output.metadata["revision"] != revision
        || output.native_execution_facts()?.resource_touches() != facts.resource_touches()
    {
        return None;
    }
    let mut paths = Vec::new();
    for line in output.model_content.split('\n') {
        let leaf = line.strip_prefix("file\t")?;
        let path = format!("{folder}/{leaf}");
        if leaf.contains('/') || !plain_path(&path) || paths.contains(&path) {
            return None;
        }
        paths.push(path);
    }
    (paths.len() == count as usize).then_some(paths)
}

pub(super) fn matches<'a>(
    search: &'a SearchObservation,
    body: &str,
    count: u64,
) -> Option<BTreeSet<&'a str>> {
    if !search.complete
        || !search.is_bounded()
        || !(1..=64).contains(&count)
        || body.len() > 16384
        || body.split('\n').count() != count as usize
    {
        return None;
    }
    let mut paths = BTreeSet::new();
    for line in body.split('\n') {
        // The excerpt after the line number is arbitrary workspace data.
        // Resolve only an exact leading file key in the native observation.
        let (candidate, tail) = line.split_once(':')?;
        let (number, _) = tail.split_once(": ")?;
        let (path, _) = search.files.get_key_value(candidate)?;
        if !plain_path(path) || number.parse::<u32>().ok()? == 0 {
            return None;
        }
        paths.insert(path.as_str());
    }
    Some(paths)
}

fn hits(
    search: &SearchObservation,
    body: &str,
    count: u64,
    visible: &[FileBodyWindow],
) -> Option<Vec<String>> {
    if count > 16 {
        return None;
    }
    let mut paths = Vec::new();
    for path in matches(search, body, count)? {
        let revision = search.files.get(path)?.to_string();
        if !visible.iter().any(|w| {
            w.path == path && w.complete && w.covers_file && w.revision.as_ref() == Some(&revision)
        }) {
            paths.push(path.to_owned());
        }
    }
    (1..=MAX_OPTIONS).contains(&paths.len()).then_some(paths)
}

pub(super) fn searched<'a>(
    output: &ToolOutput,
    facts: &'a ToolExecutionFacts,
    args: &serde_json::Value,
) -> Option<&'a SearchObservation> {
    let search = facts.search_observation()?;
    let meta = &output.metadata;
    if output.native_execution_facts()?.search_observation() != Some(search)
        || meta["hits"] != meta["returned"]
        || meta["hits_total"] != meta["returned"]
        || meta["scan_complete"] != true
        || meta["clipped_hit_lines"] != 0
        || meta["walk_budget_reached"] != false
        || meta["scan_batch"] != 1
        || !args["cursor"].is_null()
        || !args["scan_continuation"].is_null()
        || args.to_string().len() > 1024
    {
        return None;
    }
    let filter: SearchFilter = serde_json::from_value(args.clone()).ok()?;
    if filter.query_digest(&search.scope, args["pattern"].as_str()?) != search.query {
        return None;
    }
    Some(search)
}

pub(super) fn visible_result<'a>(
    all: &'a [TurnFrameStep],
    steps: &'a [TurnFrameStep],
    input: &ModelInput,
) -> Option<(&'a ToolCall, &'a ToolOutput, &'a ToolExecutionFacts)> {
    let [.., TurnFrameStep::AssistantToolCalls { calls, .. }, result] = steps else {
        return None;
    };
    let [call] = calls.as_slice() else {
        return None;
    };
    let (output, facts) = visible_search_result(all, call, result, input)?;
    Some((call, output, facts))
}

pub(super) fn visible_search_result<'a>(
    all: &[TurnFrameStep],
    call: &ToolCall,
    result: &'a TurnFrameStep,
    input: &ModelInput,
) -> Option<(&'a ToolOutput, &'a ToolExecutionFacts)> {
    let TurnFrameStep::ToolResult {
        output,
        facts: Some(facts),
        disposition: ToolResultDisposition::PersistObservation,
        ..
    } = result
    else {
        return None;
    };
    if call.id.is_empty()
        || call.id != output.call_id
        || output.tool_name != call.name
        || !output.ok
        || output.artifact_ref.is_some()
        || facts.may_mutate_workspace() != Some(false)
        || facts.failure_diagnosis().is_some()
        || facts.approval_refusal().is_some()
        || output.metadata["scan_incomplete"] != false
        || output.metadata["has_more"] != false
        || output.metadata["truncated"] == true
        || output.metadata["window_truncated"] == true
    {
        return None;
    }
    let emitted =
        |s: &TurnFrameStep| matches!(s,TurnFrameStep::ToolResult{output:o,..}if o.call_id==call.id);
    if all.iter().filter(|s| emitted(s)).count() != 1 {
        return None;
    }
    let mut sent = input.turn_frame.steps.iter().filter(|s| emitted(s));
    let TurnFrameStep::ToolResult { output: shown, .. } = sent.next()? else {
        return None;
    };
    if sent.next().is_some()
        || !shown.ok
        || shown.tool_name != call.name
        || shown.model_content != output.model_content
    {
        return None;
    }
    Some((output, facts))
}

pub(super) fn choices(
    turn: &ActiveTurn,
    input: &ModelInput,
    visible: &[FileBodyWindow],
    folder: Option<&str>,
) -> Option<Choices> {
    let all = turn
        .turn_frame
        .steps
        .get(turn.project_recall.lesson_start..)?;
    let (steps, recovery) = result_before_refusal(all)?;
    let (call, output, facts) = visible_result(all, steps, input)?;
    let paths = match call.name.as_str() {
        "fs.list" if call.arguments["path"] == folder? => listed(output, facts, folder?)?,
        "search.grep" => hits(
            searched(output, facts, &call.arguments)?,
            &output.model_content,
            output.metadata["returned"].as_u64()?,
            visible,
        )?,
        _ => return None,
    };
    Some(Choices {
        paths,
        search: call.name == "search.grep",
        recovery,
    })
}

/// A short-lived set of complete native pages in the last batch. It says
/// nothing about files not read, answer quality, or authority to close.
pub(super) fn recent_batch<'a>(
    turn: &'a ActiveTurn,
    input: &ModelInput,
    visible: &[FileBodyWindow],
) -> Option<&'a [agent_contracts::ToolCall]> {
    let all = turn
        .turn_frame
        .steps
        .get(turn.project_recall.lesson_start..)?;
    let (steps, _) = result_before_refusal(all)?;
    original_batch(turn, steps, |w, out| {
        let (shown, _) = unique_file_review_source(&input.turn_frame, &out.call_id)?;
        (visible.contains(w) && shown.ok && shown.model_content == out.model_content).then_some(())
    })
}

/// Tool planning can use native receipts. A model-facing hint must also
/// check visibility against the materialized request, as recent_batch does.
pub(super) fn original_batch<'a>(
    turn: &'a ActiveTurn,
    steps: &'a [TurnFrameStep],
    mut accept: impl FnMut(&FileBodyWindow, &ToolOutput) -> Option<()>,
) -> Option<&'a [agent_contracts::ToolCall]> {
    let index = steps
        .iter()
        .rposition(|v| matches!(v, TurnFrameStep::AssistantToolCalls { .. }))?;
    let TurnFrameStep::AssistantToolCalls { calls, .. } = &steps[index] else {
        return None;
    };
    let results = &steps[index + 1..];
    if !(2..=MAX_OPTIONS).contains(&calls.len()) || calls.len() != results.len() {
        return None;
    }
    let mut seen = BTreeSet::new();
    for call in calls {
        if call.name != "fs.read" || call.id.is_empty() {
            return None;
        }
        let (out, facts) = unique_file_review_source(&turn.turn_frame, &call.id)?;
        if !results.iter().any(|s|matches!(s,TurnFrameStep::ToolResult{
            output,disposition:ToolResultDisposition::PersistObservation,..}if output.call_id==call.id)) {
            return None;
        }
        let w = admitted_file_window(out, facts?)?;
        let fact = turn.execution.fact_for(&w.path)?;
        if !w.covers_file
            || out.artifact_ref.is_some()
            || fact.freshness != agent_contracts::ResourceFreshness::Fresh
            || w.revision.as_ref() != Some(&fact.digest)
            || !seen.insert(w.path.clone())
        {
            return None;
        }
        accept(&w, out)?;
    }
    Some(calls)
}

/// Notice a single, identical reread only when both receipts are still
/// present and the previous parent actually consumed the first original.
/// Never suppress a tool, renew a lease or interpret the user's intent.
pub(super) fn repeated_original(
    turn: &ActiveTurn,
    input: &ModelInput,
    visible: &[FileBodyWindow],
) -> bool {
    let start = turn.project_recall.lesson_start;
    let all = &turn.turn_frame.steps;
    let Some(
        [
            before @ ..,
            TurnFrameStep::AssistantToolCalls { calls, .. },
            TurnFrameStep::ToolResult {
                output: last,
                facts: Some(facts),
                disposition: ToolResultDisposition::PersistObservation,
                ..
            },
        ],
    ) = all.get(start..)
    else {
        return false;
    };
    let [call] = calls.as_slice() else {
        return false;
    };
    if call.name != "fs.read"
        || last.call_id != call.id
        || call.id.is_empty()
        || last.artifact_ref.is_some()
        || call.arguments.get("keep_lines").is_some()
        || before.len() > 96
        || turn.view_usage.pressure.consumed_steps() != start + before.len()
    {
        return false;
    }
    let Some(w) = admitted_file_window(last, facts) else {
        return false;
    };
    let unchanged = |out: &ToolOutput| {
        unique_file_review_source(&turn.turn_frame, &out.call_id).is_some()
            && unique_file_review_source(&input.turn_frame, &out.call_id)
                .is_some_and(|(sent, _)| sent.ok && sent.model_content == out.model_content)
    };
    if !w.covers_file
        || !visible.contains(&w)
        || !turn.view_usage.pressure.previous().contains(&w)
        || !unchanged(last)
        || !turn.execution.fact_for(&w.path).is_some_and(|f| {
            f.freshness == agent_contracts::ResourceFreshness::Fresh
                && w.revision.as_ref() == Some(&f.digest)
        })
    {
        return false;
    }
    let mut matches = before.iter().filter_map(|step| {
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(f),
            disposition: ToolResultDisposition::PersistObservation,
            ..
        } = step
        else {
            return None;
        };
        (output.artifact_ref.is_none()
            && output.model_content == last.model_content
            && admitted_file_window(output, f).as_ref() == Some(&w)
            && unchanged(output))
        .then_some(())
    });
    matches.next().is_some() && matches.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{ToolCall, ToolFailureClass, TurnFrame, tool_failure_output};

    #[test]
    fn match_only_visible_prefixes_and_exclude_whole_current_pages() {
        let revision = ContentDigest::sha256_bytes(b"revision");
        let mut search = SearchObservation {
            scope: ".".into(),
            query: revision,
            files: ["hit.py", "near.py", "other.py", ".hidden.py"]
                .into_iter()
                .map(|p| (p.to_string(), revision))
                .collect(),
            directories: [(".".into(), revision)].into_iter().collect(),
            complete: true,
        };
        let text = "hit.py:1: other.py:2: fake\nhit.py:4: something\nnear.py:2: match";
        assert_eq!(hits(&search, text, 3, &[]).unwrap(), ["hit.py", "near.py"]);
        let mut view = FileBodyWindow {
            path: "hit.py".into(),
            revision: Some(revision.to_string()),
            start_line: Some(1),
            end_line: Some(5),
            complete: true,
            covers_file: true,
        };
        assert_eq!(
            hits(&search, text, 3, std::slice::from_ref(&view)).unwrap(),
            ["near.py"]
        );
        view.complete = false;
        assert_eq!(hits(&search, text, 3, &[view]).unwrap().len(), 2);
        assert!(hits(&search, text, 2, &[]).is_none());
        for invalid in [
            "other.rs:1: missing",
            ".hidden.py:4: private",
            "hit.py:0: invalid",
            "hit.py:1: ok\nnear.py:3: extra",
        ] {
            assert!(hits(&search, invalid, 1, &[]).is_none());
        }
        search.complete = false;
        assert!(hits(&search, text, 3, &[]).is_none());
    }

    #[test]
    fn only_paired_never_executed_surface_refusals_allow_an_immediate_retry() {
        let mut frame = TurnFrame::new("Find the source.");
        frame.push_tool_calls(vec![ToolCall {
            id: "a".into(),
            name: "unavailable".into(),
            arguments: json!({"path":"not-a-candidate.rs"}),
        }]);
        for (class, executed, id, allowed) in [
            (ToolFailureClass::SurfaceUnavailable, false, "a", true),
            (ToolFailureClass::SurfaceUnavailable, true, "a", false),
            (ToolFailureClass::SurfaceUnavailable, false, "b", false),
            (ToolFailureClass::ApprovalDenied, false, "a", false),
        ] {
            let mut tail = frame.clone();
            tail.push_tool_result_with(
                tool_failure_output(
                    id.to_owned(),
                    "unavailable".to_owned(),
                    class,
                    String::new(),
                    String::new(),
                    json!({"executed":executed}),
                ),
                None,
                ToolResultDisposition::TransientNoPersist,
                ToolExecutionFacts::empty(),
            );
            assert_eq!(
                result_before_refusal(&tail.steps)
                    .is_some_and(|(steps, retry)| retry && steps.is_empty()),
                allowed
            );
        }
    }
}
