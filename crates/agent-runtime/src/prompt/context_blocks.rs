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
    Named,
    Source,
    Focus,
    #[default]
    Normal,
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

/// Match only the native result of a call in its own batch. The latest
/// successful choice for the same window wins. A later auto read can undo it.
pub(super) fn prioritize(
    full: &TurnFrame,
    sources: &mut [ProtocolBodySource<'_>],
    observed: Option<&Observation<'_>>,
    choices: bool,
) {
    let mut preferences = HashMap::new();
    for source in sources {
        let w = &source.needed;
        if agent_contracts::path_exactly_in_directive(&full.user_message, &w.path) {
            source.priority = Priority::Named;
        } else if observed.is_some_and(|o| o.dependency.files.iter().any(|r| r.path == w.path)) {
            // A newer read of a cited file may be the counterexample.
            source.priority = Priority::Source;
        } else if choices {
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
                source.priority = *preferences.entry(key).or_insert_with(|| requested(call));
            }
        }
    }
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
            prioritize(f, &mut rows, block.as_ref(), choices);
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
