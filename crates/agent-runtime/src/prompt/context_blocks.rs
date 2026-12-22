//! Request-local restoration. The unmodified protocol is the evidence.
//! This view never authorizes access, records a new read or validates a claim.
use super::{FileBodyWindow, ModelMessage, ProtocolBodySource, TurnFrame, TurnFrameStep};
use agent_contracts::{
    NoteReplyDependency, PROJECT_MEMORY_TOOL, ProjectMemoryHit, ProjectMemorySearch,
    ProjectMemoryView, TaskNoteApplicability, ToolCall, ToolOutput,
};
use serde_json::json;
use std::collections::HashMap;

/// The shared estimator counts four ASCII bytes per token. Long hexadecimal
/// runs (e.g. checksums) have far fewer merges. Reserve two extra tokens per
/// four characters on this public text only. Never discount the usual floor
/// or change the transport's measured usage and ledger.
pub(crate) fn density_reserve(messages: &[ModelMessage]) -> usize {
    fn units(s: &str) -> usize {
        s.as_bytes()
            .split(|b| !b.is_ascii_hexdigit())
            .filter(|word| word.len() >= 24 && word.iter().any(u8::is_ascii_digit))
            .map(<[u8]>::len)
            .sum()
    }
    messages
        .iter()
        .fold(0usize, |n, m| {
            let mut sum = n.saturating_add(units(&m.content));
            for call in &m.tool_calls {
                sum = sum.saturating_add(units(&call.arguments.to_string()));
            }
            sum
        })
        .div_ceil(2)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Priority {
    NamedFocus,
    Named,
    SourceFocus,
    Source,
    Focus,
    Related,
    Refill,
    #[default]
    Normal,
    // Natural selection deliberately skips the frequency boost for scans.
    Unweighted,
    Background,
}

pub(crate) const MAX_RECORD_BYTES: usize = 2048;

pub(crate) fn as_message(text: String) -> ModelMessage {
    let mut msg = ModelMessage::user(text);
    msg.name = Some("prior_project_observation".into());
    msg
}

pub(super) struct Observation<'a> {
    pub(super) call_id: &'a str,
    hit: ProjectMemoryHit,
    dependency: &'a NoteReplyDependency,
}

fn matching_call<'a>(steps: &'a [TurnFrameStep], output: &ToolOutput) -> Option<&'a ToolCall> {
    let calls = steps.iter().rev().find_map(|s| match s {
        TurnFrameStep::AssistantToolCalls { calls, .. } => Some(calls),
        _ => None,
    })?;
    let mut matching = calls.iter().filter(|c| c.id == output.call_id);
    let call = matching.next()?;
    (matching.next().is_none() && call.name == output.tool_name).then_some(call)
}

/// Only repeat a complete single observation when the whole exchange rolled
/// out. A subsequent lookup, edit, withdrawal or failure supersedes it.
pub(super) fn observation<'a>(full: &'a TurnFrame, tail: &TurnFrame) -> Option<Observation<'a>> {
    let (i, output, facts) = full
        .steps
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, s)| match s {
            TurnFrameStep::ToolResult { output, facts, .. }
                if output.tool_name == PROJECT_MEMORY_TOOL =>
            {
                Some((i, output, facts.as_deref()))
            }
            _ => None,
        })?;
    if i >= full.steps.len().checked_sub(tail.steps.len())?
        || !output.ok
        || output.call_id.is_empty()
        || full.steps[..i].iter().any(|s| {
            matches!(s,
            TurnFrameStep::ToolResult {output:other,..} if other.call_id == output.call_id)
        })
        || output.native_execution_facts().is_none()
        || matching_call(&full.steps[..i], output)?.arguments["op"] != "search"
    {
        return None;
    }
    let [dep] = facts?.note_dependencies() else {
        return None;
    };
    let mut page: ProjectMemorySearch = serde_json::from_str(&output.model_content).ok()?;
    if !page.advisory_only
        || page.truncated
        || page.matching != 1
        || page.matches.len() != 1
        || page.lookahead.is_some()
        || page.view != ProjectMemoryView::Full
    {
        return None;
    }
    let hit = page.matches.pop()?;
    if hit.note_id != dep.note_id
        || hit.note_revision != dep.revision
        || hit.applicability != TaskNoteApplicability::SourceBound
        || hit.superseded_by_revision.is_some()
        || dep.files.is_empty()
        || dep.files.len() > agent_contracts::MAX_TASK_NOTE_SOURCES
        || !dep.absent_paths.is_empty()
        || dep.files.iter().any(|w| {
            !agent_contracts::resource_path_has_exact_identity(&w.path)
                || w.revision
                    .as_deref()
                    .is_none_or(|r| r.parse::<agent_contracts::ContentDigest>().is_err())
        })
    {
        return None;
    }
    Some(Observation {
        call_id: &output.call_id,
        hit,
        dependency: dep,
    })
}

impl Observation<'_> {
    pub(super) fn message(&self, visible: &[FileBodyWindow]) -> Option<String> {
        let sources = self
            .dependency
            .files
            .iter()
            .map(|w| {
                let same = visible.iter().any(|v| {
                    v.path == w.path && v.revision == w.revision && v.covers_file && v.complete
                });
                let different = visible.iter().any(|v| {
                    v.path == w.path
                        && v.revision.is_some()
                        && v.revision != w.revision
                        && v.complete
                });
                json!({"path":w.path, "revision":w.revision,
                "lines":[w.start_line,w.end_line], "full_matching_body":same,
                "other_version_visible":different})
            })
            .collect::<Vec<_>>();
        let text = json!({
            "advisory_at_lookup": {
                "memory_id":self.hit.memory_id, "note_id":self.hit.note_id,
                "revision":self.hit.note_revision, "kind":self.hit.kind,
                "claim":self.hit.claim,"status":self.hit.status
            },
            "sources":sources
        })
        .to_string();
        (text.len() <= MAX_RECORD_BYTES).then_some(text)
    }
}

fn requested(call: &ToolCall) -> Priority {
    match call.arguments["context"].as_str() {
        Some("focus") => Priority::Focus,
        Some("background") => Priority::Background,
        _ => Priority::Normal,
    }
}

/// Carry only the earlier typed miss for an explicitly named file. Neither
/// the observation nor the absence of a later tool call proves current state.
/// Unknown effects and a later observation of that path both end the hint.
pub(crate) fn rolled_absence(
    full: &TurnFrame,
    input: &agent_contracts::ModelInput,
) -> Option<ModelMessage> {
    input.turn_checkpoint.as_ref()?;
    earlier_missing(full, &input.turn_frame)
}

fn earlier_missing(full: &TurnFrame, tail: &TurnFrame) -> Option<ModelMessage> {
    let boundary = full.steps.len().checked_sub(tail.steps.len())?;
    let mut touched = std::collections::HashSet::new();
    for (i, step) in full.steps.iter().enumerate().rev() {
        let TurnFrameStep::ToolResult { output, facts, .. } = step else {
            continue;
        };
        let facts = facts.as_deref()?;
        if facts.may_mutate_workspace() != Some(false) {
            return None;
        }
        if let Some(path) = facts.observed_absence() {
            if i < boundary
                && output.tool_name == "fs.read"
                && !output.ok
                && output.native_execution_facts().is_some()
                && !touched.contains(path)
                && path.len() <= 256
                && agent_contracts::path_exactly_in_directive(&full.user_message, path)
            {
                let mut msg = ModelMessage::user(
                    json!({
                        "absent_at_read":path,"later_workspace_mutation_observed_this_turn":false
                    })
                    .to_string(),
                );
                msg.name = Some("earlier_file_observation".into());
                return Some(msg);
            }
            touched.insert(path);
        }
        touched.extend(facts.resource_touches().iter().map(|r| r.path.as_str()));
    }
    None
}

/// A bounded map of earlier windows that were not retained in the protocol
/// or restored. History may contain other copies. This index contains no
/// body, permission, or claim of present-day freshness.
pub(crate) fn index(
    full: &TurnFrame,
    input: &agent_contracts::ModelInput,
    visible: &[FileBodyWindow],
) -> Option<ModelMessage> {
    input.turn_checkpoint.as_ref()?;
    if !input.tool_schemas.iter().any(|t| t.name == "fs.read") {
        return None;
    }
    let end = full.steps.len().checked_sub(input.turn_frame.steps.len())?;
    let mut rows = Vec::new();
    let mut more = false;
    for step in full.steps[..end].iter().rev() {
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            ..
        } = step
        else {
            continue;
        };
        if output.tool_name != "fs.read"
            || !output.ok
            || output.native_execution_facts().is_none()
            || facts.may_mutate_workspace() != Some(false)
        {
            continue;
        }
        let [touch] = facts.resource_touches() else {
            continue;
        };
        let Some(w) = agent_contracts::file_read_window_from_output(output, touch)
            .filter(|w| w.complete && agent_contracts::resource_path_has_exact_identity(&w.path))
        else {
            continue;
        };
        let Some(revision) = w
            .revision
            .as_deref()
            .filter(|r| r.parse::<agent_contracts::ContentDigest>().is_ok())
        else {
            continue;
        };
        if agent_contracts::visible_body_windows_cover(
            visible,
            &w.path,
            Some(revision),
            w.start_line,
            w.end_line,
        ) {
            continue;
        }
        // Only a navigation hint. The full identity stays in the original
        // observation. Avoid turning a shortened digest into an edit basis.
        let row = json!({"path":w.path,"lines":[w.start_line,w.end_line]});
        if rows.contains(&row) {
            continue;
        }
        if rows.len() >= 8 || row.to_string().len() > 192 {
            more = true;
            continue;
        }
        rows.push(row);
    }
    if rows.is_empty() {
        return None;
    }
    let content = json!({"earlier_reads_outside_protocol":rows,"more":more}).to_string();
    if content.len() > 960 {
        return None;
    }
    let mut m = ModelMessage::user(content);
    m.name = Some("read_window_index".into());
    Some(m)
}

/// The receipt carries only already-admitted version/range identities. It
/// is transient, replaces the previous view and cannot materialize data.
pub(crate) use crate::execution::read_views::ReadView;

/// Allocate the first optional slots across distinct recent file identities.
/// A focused or otherwise protected window keeps its original priority.
pub(super) fn balance(sources: &mut [ProtocolBodySource<'_>]) {
    let mut seen = std::collections::HashSet::new();
    for row in sources.iter_mut().take_while(|r| r.age < 128) {
        if !row.needed.complete || !seen.insert(&row.identity) {
            continue;
        }
        if matches!(row.priority, Priority::Normal | Priority::Unweighted) && seen.len() <= 8 {
            row.priority = Priority::Refill;
        }
    }
}

pub(crate) fn single_batch_review(full: &TurnFrame) -> bool {
    let [
        TurnFrameStep::AssistantToolCalls { calls, .. },
        reads @ ..,
        TurnFrameStep::AssistantToolCalls {
            calls: final_calls,
            content,
            ..
        },
    ] = full.steps.as_slice()
    else {
        return false;
    };
    if calls.len() < 2
        || reads.len() != calls.len()
        || !final_calls.is_empty()
        || content.trim().is_empty()
        || calls.iter().any(|c| c.name != "fs.read")
    {
        return false;
    }
    let mut paths = std::collections::HashSet::new();
    for step in reads {
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            ..
        } = step
        else {
            return false;
        };
        let [touch] = facts.resource_touches() else {
            return false;
        };
        if output.tool_name != "fs.read"
            || !output.ok
            || output.native_execution_facts().is_none()
            || facts.may_mutate_workspace() != Some(false)
            || !agent_contracts::file_read_window_from_output(output, touch)
                .is_some_and(|w| w.complete)
            || !paths.insert(&touch.path)
        {
            return false;
        }
    }
    true
}

pub(crate) fn last_view(full: &TurnFrame) -> Option<ReadView> {
    let (_, output) = last_view_receipt(full)?;
    serde_json::from_value(output.metadata.get("read_view")?.clone()).ok()
}

pub(crate) fn last_view_receipt(full: &TurnFrame) -> Option<(usize, &ToolOutput)> {
    full.steps.iter().enumerate().rev().find_map(|(i, s)| {
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            ..
        } = s
        else {
            return None;
        };
        if !output.ok
            || output.metadata.get("read_view").is_none()
            || output.native_execution_facts().is_none()
            || facts.may_mutate_workspace() != Some(false)
        {
            return None;
        }
        let call = matching_call(&full.steps[..i], output)?;
        match output.tool_name.as_str() {
            agent_contracts::CONTEXT_MANAGE if call.arguments["op"] == "view" => Some((i, output)),
            "fs.read"
                if call.arguments.get("keep_lines").is_some()
                    && output.metadata["read_range_view"] == true =>
            {
                Some((i, output))
            }
            _ => None,
        }
    })
}

/// A strictly smaller interval requested after a wider one is evidence of
/// local interest. Repeating a whole read, changing versions and requesting
/// two windows together give no such evidence.
fn narrowed(full: &TurnFrame, index: usize, call: &ToolCall, w: &FileBodyWindow) -> bool {
    if !w.complete
        || w.covers_file
        || w.revision.is_none()
        || w.start_line.is_none()
        || w.end_line.is_none()
        || !(call.arguments["start_line"].is_u64() || call.arguments["end_line"].is_u64())
    {
        return false;
    }
    let Some(batch) = full.steps[..index]
        .iter()
        .rposition(|s| matches!(s, TurnFrameStep::AssistantToolCalls { .. }))
    else {
        return false;
    };
    full.steps[..batch].iter().rev().take(128).any(|s| {
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            ..
        } = s
        else {
            return false;
        };
        if output.tool_name != "fs.read"
            || !output.ok
            || output.native_execution_facts().is_none()
            || facts.may_mutate_workspace() != Some(false)
        {
            return false;
        }
        let [touch] = facts.resource_touches() else {
            return false;
        };
        agent_contracts::file_read_window_from_output(output, touch).is_some_and(|older| {
            older.complete
                && older.path == w.path
                && older.revision == w.revision
                && older
                    .start_line
                    .zip(older.end_line)
                    .is_some_and(|(a, b)| Some(a) < w.start_line || Some(b) > w.end_line)
                && crate::execution::body_cache::covers_read_window(&older, w)
        })
    })
}

#[derive(Default, Clone, Copy)]
pub(super) struct Signals {
    pub(super) on_read: bool,
    pub(super) after_read: bool,
    pub(super) natural: bool,
}

/// Match only the native result of a call in its own batch. The latest
/// successful choice for the same window wins. A later auto read can undo it.
pub(super) fn prioritize(
    full: &TurnFrame,
    sources: &mut [ProtocolBodySource<'_>],
    observed: Option<&Observation<'_>>,
    signals: Signals,
    execution: Option<&crate::execution::ExecutionState>,
) {
    let mut preferences = HashMap::new();
    let view = signals
        .after_read
        .then(|| last_view(full))
        .flatten()
        .unwrap_or_default();
    let cited: Vec<_> = execution
        .into_iter()
        .filter(|_| signals.natural)
        .flat_map(|state| {
            state
                .task_notes
                .entries
                .iter()
                .filter(move |n| n.directive_revision == state.directive_revision)
        })
        .flat_map(|n| &n.evidence)
        .filter(|ev| ev.ok && ev.tool == "fs.read")
        .filter_map(|ev| ev.observed_body.as_ref())
        .filter(|w| w.complete)
        .collect();
    for source in sources {
        let w = &source.needed;
        // A view can break ties inside a protected group. It must neither
        // promote an unrelated read over it nor lower a protected window.
        let focused = view.focus.contains(w);
        if agent_contracts::path_exactly_in_directive(&full.user_message, &w.path) {
            source.priority = if focused {
                Priority::NamedFocus
            } else {
                Priority::Named
            };
        } else if observed.is_some_and(|o| o.dependency.files.iter().any(|r| r.path == w.path)) {
            // A newer read of a cited file may be the counterexample.
            source.priority = if focused {
                Priority::SourceFocus
            } else {
                Priority::Source
            };
        } else if focused {
            source.priority = Priority::Focus;
        } else if view.background.contains(w) {
            source.priority = Priority::Background;
        } else if signals.on_read || signals.natural {
            let i = full.steps.len() - 1 - source.age;
            if let TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                ..
            } = &full.steps[i]
                && output.tool_name == "fs.read"
                && output.ok
                && output.native_execution_facts().is_some()
                && facts.may_mutate_workspace() == Some(false)
                && let Some(call) = matching_call(&full.steps[..i], output)
            {
                let key = (
                    w.path.as_str(),
                    w.revision.as_deref(),
                    w.start_line,
                    w.end_line,
                    w.covers_file,
                );
                source.priority = *preferences.entry(key).or_insert_with(|| {
                    let hint = if signals.on_read {
                        requested(call)
                    } else {
                        Priority::Normal
                    };
                    if hint != Priority::Normal {
                        return hint;
                    }
                    if signals.natural
                        && (cited.contains(&w) || (source.age < 128 && narrowed(full, i, call, w)))
                    {
                        Priority::Related
                    } else if signals.natural && w.covers_file {
                        Priority::Unweighted
                    } else {
                        Priority::Normal
                    }
                });
            }
        }
    }
}

/// The history compressor must not discard the original target before
/// the restoration selector gets to compare its version and interval.
pub(crate) fn protected_windows(
    full: &TurnFrame,
    state: &crate::execution::ExecutionState,
    natural: bool,
    after_read: bool,
) -> Vec<FileBodyWindow> {
    if !natural && !after_read {
        return Vec::new();
    }
    let mut sources = super::protocol_body_sources(full);
    prioritize(
        full,
        &mut sources,
        None,
        Signals {
            natural,
            after_read,
            on_read: false,
        },
        Some(state),
    );
    sources
        .into_iter()
        .filter(|s| {
            matches!(
                s.priority,
                Priority::Related | Priority::Focus | Priority::NamedFocus | Priority::SourceFocus
            )
        })
        .map(|s| s.needed)
        .collect()
}

/// When a narrower selected observation has survived packing, an older,
/// optional superset must not silently expand it back into a full file.
/// Subsequent requests for the full file, named inputs and validation lanes
/// still use the normal coverage and dominance rules.
pub(super) fn supersedes_older_scan(
    older: &ProtocolBodySource<'_>,
    preferred: &[ProtocolBodySource<'_>],
    restored: &[super::ProtocolBodyRow],
    retained: &[FileBodyWindow],
) -> bool {
    if !matches!(
        older.priority,
        Priority::Unweighted | Priority::Normal | Priority::Background
    ) || !older.needed.covers_file
    {
        return false;
    }
    preferred.iter().any(|s| {
        let w = &s.needed;
        matches!(
            s.priority,
            Priority::Related | Priority::Focus | Priority::Refill
        ) && s.age < older.age
            && !w.covers_file
            && w.complete
            && crate::execution::body_cache::covers_read_window(&older.needed, w)
            && (super::window_already_satisfied(retained, w)
                || restored.iter().any(|r| super::row_satisfies_demand(r, w)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{ContentDigest, ModelRole, TaskId, ToolExecutionFacts, ToolOutput};

    fn digest(label: &str) -> String {
        ContentDigest::sha256_bytes(label.as_bytes()).to_string()
    }

    fn output(name: &str, id: &str) -> ToolOutput {
        ToolOutput {
            call_id: id.into(),
            tool_name: name.into(),
            ok: true,
            summary: "read".into(),
            artifact_ref: None,
            metadata: json!({}),
            model_content: "body".into(),
        }
    }

    fn add_read(frame: &mut TurnFrame, id: &str, path: &str, context: &str, end: u32) {
        frame.push_tool_calls(vec![ToolCall {
            id: id.into(),
            name: "fs.read".into(),
            arguments: json!({"path":path,"context":context,"start_line":1,"end_line":end}),
        }]);
        let rev = digest(path);
        let facts = ToolExecutionFacts::from_resource_touches([(path, Some(rev.clone()))])
            .with_mutation_bound(false);
        let mut out = output("fs.read", id);
        out.metadata =
            json!({"path":path,"revision":rev,"start_line":1,"end_line":end,"covers_file":false});
        frame.push_tool_result(out.with_native_execution_facts(facts.clone()), None, facts);
    }

    fn lookup(frame: &mut TurnFrame) {
        frame.push_tool_calls(vec![ToolCall {
            id: "lookup".into(),
            name: PROJECT_MEMORY_TOOL.into(),
            arguments: json!({"op":"search","query":"record"}),
        }]);
        let mut out = output(PROJECT_MEMORY_TOOL, "lookup");
        let record = NoteReplyDependency {
            note_id: "rule".into(),
            revision: 3,
            files: vec![FileBodyWindow {
                path: "policy.txt".into(),
                revision: Some(digest("policy.txt")),
                complete: false,
                covers_file: true,
                ..Default::default()
            }],
            absent_paths: vec![],
        };
        let facts = ToolExecutionFacts::empty()
            .with_mutation_bound(false)
            .with_note_dependencies(vec![record]);
        out.model_content=json!({"matches":[{"memory_id":digest("record"),"source_session":"source",
            "task_id":TaskId::new(),"note_id":"rule","note_revision":3,"applicability":"source_bound",
            "kind":"finding","claim":"test claim","status":"sources_unchanged","changed_resources":[],
            "missing_resources":[],"evidence":[]}],"matching":1,"truncated":false,"advisory_only":true}).to_string();
        frame.push_tool_result(out.with_native_execution_facts(facts.clone()), None, facts);
    }

    #[test]
    fn observation_needs_a_real_spill_and_exposes_no_body_or_authority() {
        let mut frame = TurnFrame::new("read a policy");
        lookup(&mut frame);
        assert!(observation(&frame, &frame).is_none());
        let empty = TurnFrame::new("read a policy");
        let block = observation(&frame, &empty).unwrap();
        let mut w = FileBodyWindow {
            path: "policy.txt".into(),
            revision: Some(digest("policy.txt")),
            covers_file: true,
            complete: false,
            ..Default::default()
        };
        let flags = |w: &FileBodyWindow| {
            let msg = as_message(block.message(std::slice::from_ref(w)).unwrap());
            assert_eq!(msg.role, ModelRole::User);
            let parsed: serde_json::Value = serde_json::from_str(&msg.content).unwrap();
            assert_eq!(parsed["advisory_at_lookup"]["claim"], "test claim");
            let source = &parsed["sources"][0];
            (
                source["full_matching_body"] == true,
                source["other_version_visible"] == true,
            )
        };
        assert_eq!(flags(&w), (false, false));
        w.complete = true;
        assert_eq!(flags(&w), (true, false));
        w.revision = Some(digest("changed"));
        assert_eq!(flags(&w), (false, true));
        w.revision = Some(digest("policy.txt"));
        w.covers_file = false;
        assert_eq!(flags(&w), (false, false));
    }

    #[test]
    fn ambiguous_stale_or_untrusted_results_do_not_reinstate_a_claim() {
        let empty = TurnFrame::new("review");
        for field in [
            "summary",
            "previous",
            "truncated",
            "wrong_version",
            "no_facts",
            "refused",
            "withdraw",
        ] {
            let mut frame = empty.clone();
            lookup(&mut frame);
            if field == "withdraw" {
                let mut later = output(PROJECT_MEMORY_TOOL, "later");
                later.ok = false;
                frame.push_tool_result(later, None, ToolExecutionFacts::empty());
            } else if let TurnFrameStep::ToolResult { output, facts, .. } = &mut frame.steps[1] {
                let mut value: serde_json::Value =
                    serde_json::from_str(&output.model_content).unwrap();
                match field {
                    "summary" | "previous" => value["view"] = json!(field),
                    "wrong_version" => value["matches"][0]["note_revision"] = json!(4),
                    "truncated" => value["truncated"] = json!(true),
                    "no_facts" => *facts = None,
                    _ => output.ok = false,
                }
                output.model_content = value.to_string();
            }
            assert!(observation(&frame, &empty).is_none(), "{field}");
        }
    }

    #[test]
    fn preferences_are_request_local_and_cannot_demote_named_or_linked_evidence() {
        let mut frame = TurnFrame::new("Check named.txt");
        lookup(&mut frame);
        add_read(&mut frame, "a", "one.txt", "focus", 2);
        add_read(&mut frame, "b", "two.txt", "background", 2);
        add_read(&mut frame, "c", "one.txt", "auto", 3);
        add_read(&mut frame, "d", "named.txt", "background", 2);
        add_read(&mut frame, "e", "policy.txt", "background", 2);
        let ranks = |f: &TurnFrame, choices| {
            let mut rows = super::super::protocol_body_sources(f);
            let block = observation(f, &TurnFrame::new("Check named.txt"));
            prioritize(
                f,
                &mut rows,
                block.as_ref(),
                Signals {
                    on_read: choices,
                    ..Default::default()
                },
                None,
            );
            rows.into_iter().map(|s| s.priority).collect::<Vec<_>>()
        };
        use Priority::*;
        let before = serde_json::to_value(&frame).unwrap();
        assert_eq!(
            ranks(&frame, true),
            [Source, Named, Normal, Background, Focus]
        );
        assert_eq!(
            ranks(&frame, false),
            [Source, Named, Normal, Normal, Normal]
        );
        assert_eq!(before, serde_json::to_value(&frame).unwrap());
        add_read(&mut frame, "f", "one.txt", "auto", 2);
        assert_eq!(ranks(&frame, true).last(), Some(&Normal));
    }

    #[test]
    fn rolled_miss_is_historical_and_expires_on_later_reads_or_possible_writes() {
        let mut frame = TurnFrame::new("Use draft.md");
        let empty = frame.clone();
        let facts = ToolExecutionFacts::empty()
            .with_observed_absence("draft.md")
            .with_mutation_bound(false);
        let mut missing = output("fs.read", "miss");
        missing.ok = false;
        frame.push_tool_result(
            missing.with_native_execution_facts(facts.clone()),
            None,
            facts,
        );
        assert!(earlier_missing(&frame, &frame).is_none());
        let msg = earlier_missing(&frame, &empty).unwrap();
        assert_eq!(msg.role, ModelRole::User);
        assert!(msg.content.contains("absent_at_read"));
        let mut changed = frame.clone();
        changed.push_tool_result(
            output("fs.write", "write"),
            None,
            ToolExecutionFacts::empty().with_mutation_bound(true),
        );
        assert!(earlier_missing(&changed, &empty).is_none());
        add_read(&mut frame, "later", "draft.md", "auto", 1);
        assert!(earlier_missing(&frame, &empty).is_none());
    }

    #[test]
    fn naturally_narrowed_reads_require_same_version_and_an_earlier_batch() {
        let mut f = TurnFrame::new("compare inputs");
        add_read(&mut f, "wide", "part.txt", "auto", 12);
        add_read(&mut f, "small", "part.txt", "auto", 3);
        let ranks = |frame: &TurnFrame| {
            let mut src = super::super::protocol_body_sources(frame);
            prioritize(
                frame,
                &mut src,
                None,
                Signals {
                    natural: true,
                    ..Default::default()
                },
                None,
            );
            src.into_iter().map(|r| r.priority).collect::<Vec<_>>()
        };
        assert_eq!(ranks(&f), [Priority::Related, Priority::Normal]);
        let mut batch = f.clone();
        let TurnFrameStep::AssistantToolCalls { calls: second, .. } = batch.steps.remove(2) else {
            unreachable!()
        };
        if let TurnFrameStep::AssistantToolCalls { calls, .. } = &mut batch.steps[0] {
            calls.extend(second);
        }
        assert_eq!(ranks(&batch), [Priority::Normal, Priority::Normal]);
        let mut other = TurnFrame::new("compare inputs");
        add_read(&mut other, "first", "other.txt", "auto", 12);
        add_read(&mut other, "second", "part.txt", "auto", 3);
        assert_eq!(ranks(&other), [Priority::Normal, Priority::Normal]);
        if let TurnFrameStep::ToolResult { facts, .. } = &mut f.steps[1] {
            *facts = None;
        }
        assert_eq!(ranks(&f), [Priority::Normal, Priority::Normal]);
    }

    #[test]
    fn later_view_is_window_bound_and_clear_restores_default() {
        let mut frame = TurnFrame::new("review inputs");
        add_read(&mut frame, "a", "source.txt", "auto", 8);
        add_read(&mut frame, "b", "source.txt", "auto", 4);
        let original = super::super::protocol_body_sources(&frame)[0]
            .needed
            .clone();
        let append = |f: &mut TurnFrame, id: &str, view: ReadView, ok| {
            f.push_tool_calls(vec![ToolCall {
                id: id.into(),
                name: agent_contracts::CONTEXT_MANAGE.into(),
                arguments: json!({"op":"view"}),
            }]);
            let mut out = output(agent_contracts::CONTEXT_MANAGE, id);
            out.metadata["read_view"] = json!(view);
            out.ok = ok;
            let facts = ToolExecutionFacts::empty().with_mutation_bound(false);
            f.push_tool_result(out.with_native_execution_facts(facts.clone()), None, facts);
        };
        let ranks = |f: &TurnFrame| {
            let mut src = super::super::protocol_body_sources(f);
            prioritize(
                f,
                &mut src,
                None,
                Signals {
                    after_read: true,
                    ..Default::default()
                },
                None,
            );
            src.into_iter().map(|r| r.priority).collect::<Vec<_>>()
        };
        append(
            &mut frame,
            "v1",
            ReadView {
                focus: vec![original.clone()],
                background: vec![],
            },
            true,
        );
        append(&mut frame, "bad", ReadView::default(), false);
        assert_eq!(ranks(&frame), [Priority::Focus, Priority::Normal]);
        let mut named = frame.clone();
        named.user_message = "Check source.txt and second.txt".into();
        add_read(&mut named, "peer", "second.txt", "auto", 1);
        assert_eq!(
            ranks(&named),
            [Priority::Named, Priority::NamedFocus, Priority::Named]
        );
        assert!(Priority::NamedFocus < Priority::Named);
        assert!(Priority::Named < Priority::SourceFocus);
        assert!(Priority::Source < Priority::Focus);
        let mut changed = original;
        changed.revision = Some(digest("changed"));
        append(
            &mut frame,
            "v2",
            ReadView {
                focus: vec![changed],
                background: vec![],
            },
            true,
        );
        assert_eq!(ranks(&frame), [Priority::Normal, Priority::Normal]);
        append(&mut frame, "v3", ReadView::default(), true);
        assert_eq!(ranks(&frame), [Priority::Normal, Priority::Normal]);
    }

    #[test]
    fn action_budget_counts_tool_rounds_without_promising_access() {
        let describe = |n, max, flag| {
            super::super::render_decision_budget(
                agent_contracts::ModelDecisionBudget {
                    current_round: n,
                    max_rounds: max,
                },
                flag,
            )
        };
        assert!(describe(12, 14, true).contains("At most one further tool round"));
        assert!(describe(13, 14, true).contains("No tool rounds remain after this response"));
        assert_eq!(describe(14, 14, true), describe(14, 14, false));
        assert_eq!(describe(1, 1, true), describe(1, 1, false));
        assert!(!describe(13, 14, false).contains("No tool rounds"));
    }

    #[test]
    fn dense_ascii_charge_is_marginal_and_never_discounts_the_request() {
        let hash = "0ab1ff7a".repeat(8);
        assert_eq!(
            density_reserve(&[ModelMessage::user(format!("file {hash}\n{hash}"))]),
            64
        );
        assert_eq!(
            density_reserve(&[ModelMessage::user("普通正文 12345 abcdef")]),
            0
        );
        assert_eq!(density_reserve(&[ModelMessage::user("a".repeat(100))]), 0);
    }
}
