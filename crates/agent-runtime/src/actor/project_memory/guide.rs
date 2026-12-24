//! Short, version-bound routes back to primary sources. A guide is a
//! navigation preference, never a read receipt, an answer or a grant.
use super::source_rule::Pages;
use super::*;
use agent_contracts::{
    FileBodyWindow, GuideRange, NoteReplyDependency, TaskNoteKind, TaskNotePlan, TaskNoteRequest,
    visible_body_windows_cover,
};
use serde_json::json;
pub(in crate::actor) mod management;
pub(in crate::actor) mod renew;
pub(super) mod usage;
mod visibility;
pub(super) use visibility::Visibility;
pub(super) use visibility::selected_pages;

fn query(call: &ToolCall, output: &ToolOutput) -> Option<ProjectMemoryQuery> {
    if output.call_id.is_empty()
        || call.id != output.call_id
        || call.name != PROJECT_MEMORY_TOOL
        || output.tool_name != PROJECT_MEMORY_TOOL
        || !output.ok
    {
        return None;
    }
    match ProjectMemoryRequest::from_tool_arguments(&call.arguments).ok()? {
        ProjectMemoryRequest::Search(q)
            if q.cursor.is_none() && q.view == ProjectMemoryView::Full =>
        {
            Some(q)
        }
        _ => None,
    }
}

// Change the priced copy only. Keep the complete tool result available to
// the ledger and to an explicit view=full request. Never compact two hits.
pub(super) fn summary(call: &ToolCall, output: &ToolOutput) -> Option<String> {
    if call.arguments.get("view").is_some() {
        return None;
    }
    query(call, output)?;
    let facts = output.native_execution_facts()?;
    let [dep] = facts.note_dependencies() else {
        return None;
    };
    let mut response: ProjectMemorySearch = serde_json::from_str(&output.model_content).ok()?;
    let [hit] = response.matches.as_mut_slice() else {
        return None;
    };
    if response.view != ProjectMemoryView::Full
        || !response.advisory_only
        || response.matching != 1
        || response.truncated
        || response.next_cursor.is_some()
        || response.lookahead.is_some()
        || hit.kind != TaskNoteKind::Finding
        || hit.note_id != dep.note_id
        || hit.note_revision != dep.revision
        || !current_and_applicable(hit)
        || hit.applicability != TaskNoteApplicability::SourceBound
        || hit.superseded_by_revision.is_some()
        || dep.files.len() != hit.evidence.len()
    {
        return None;
    }
    let basis = hit.source_basis.as_mut()?;
    let TaskNotePlan::Guide { ranges } = basis.plan.as_deref()? else {
        return None;
    };
    if basis.scope != TaskNoteScope::Sources || !bound(ranges, dep, &hit.evidence) {
        return None;
    }
    basis.plan = None;
    hit.evidence_count = Some(hit.evidence.len());
    hit.evidence.clear();
    response.view = ProjectMemoryView::Summary;
    let body = serde_json::to_string(&response).ok()?;
    (body.len() < output.model_content.len()).then_some(body)
}

fn single(steps: &[TurnFrameStep]) -> Option<&ToolCall> {
    let TurnFrameStep::AssistantToolCalls {
        calls,
        response_state: None,
        ..
    } = steps.last()?
    else {
        return None;
    };
    let [call] = calls.as_slice() else {
        return None;
    };
    Some(call)
}

pub(super) fn matches_summary(steps: &[TurnFrameStep], output: &ToolOutput, sent: &str) -> bool {
    single(steps)
        .and_then(|call| summary(call, output))
        .as_deref()
        == Some(sent)
}

// Dependency windows carry version checks only (complete=false). The
// original public evidence is the sole proof of the underlying read.
fn bound(
    ranges: &[GuideRange],
    dep: &NoteReplyDependency,
    evidence: &[ProjectMemoryEvidence],
) -> bool {
    !ranges.is_empty()
        && ranges.len() == dep.files.len()
        && ranges.len() == evidence.len()
        && ranges
            .iter()
            .zip(&dep.files)
            .zip(evidence)
            .all(|((range, w), e)| {
                e.ok && e.tool == "fs.read"
                    && e.observed_body.as_ref().is_some_and(|orig| {
                        range.within_original(orig)
                            && orig.path == w.path
                            && orig.revision == w.revision
                    })
            })
}

// Only follow the exact query through at most four of the parent's own
// same-version reads. A release is reported only to the usage observer.
pub(super) fn released(tail: &[TurnFrameStep]) -> bool {
    tail.iter().any(|s| {
        matches!(s,TurnFrameStep::ToolResult{output,..}
        if output.tool_name=="fs.read" && output.metadata["keep_lines_status"]["applied"]==true
           && output.metadata["keep_lines_status"]["selected_files"]==0)
    })
}

pub(super) fn eligible(
    steps: &[TurnFrameStep],
    index: usize,
    mut tail: &[TurnFrameStep],
    ranges: &[GuideRange],
    dep: &NoteReplyDependency,
    hit: &ProjectMemoryHit,
) -> bool {
    let Some(call) = single(&steps[..index]) else {
        return false;
    };
    // Project lookups are transient control feedback. The durable claim
    // must be rechecked against the shared head, not reingested as a read.
    let TurnFrameStep::ToolResult {
        output,
        disposition: ToolResultDisposition::TransientNoPersist,
        ..
    } = &steps[index]
    else {
        return false;
    };
    if !bound(ranges, dep, &hit.evidence) || query(call, output).is_none() {
        return false;
    }
    let mut seen = HashSet::from([&call.id]);
    while !tail.is_empty() {
        let [
            TurnFrameStep::AssistantToolCalls {
                calls,
                response_state: None,
                ..
            },
            rest @ ..,
        ] = tail
        else {
            return false;
        };
        if calls.is_empty() || calls.len() + seen.len() > 5 || rest.len() < calls.len() {
            return false;
        }
        let (results, remaining) = rest.split_at(calls.len());
        for (call, step) in calls.iter().zip(results) {
            let TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                disposition: ToolResultDisposition::PersistObservation,
                ..
            } = step
            else {
                return false;
            };
            let Some(w) = super::super::evidence_review::admitted_file_window(output, facts) else {
                return false;
            };
            if call.name != "fs.read"
                || output.call_id != call.id
                || !seen.insert(&call.id)
                || !dep
                    .files
                    .iter()
                    .any(|file| file.path == w.path && file.revision == w.revision)
            {
                return false;
            }
        }
        tail = remaining;
    }
    true
}

pub(super) struct ActiveGuide {
    pub key: crate::execution::task_notes::observations::Key,
    pub lookup_step: usize,
    pub released: bool,
    pub ranges: Vec<GuideRange>,
    pub dependency: NoteReplyDependency,
    pub revision: u64,
    pub closing: bool,
}

impl ActiveGuide {
    pub fn message(
        &self,
        turn: &ActiveTurn,
        input: &ModelInput,
        visible: &[FileBodyWindow],
    ) -> Option<ModelMessage> {
        let spec = input.tool_schemas.iter().find(|s| s.name == "fs.read");
        if !self.closing && spec.is_none() {
            return None;
        }
        let mut missing = Vec::new();
        let mut present = Vec::new();
        let mut selected = Vec::new();
        let focus = super::super::read_view::selected_ranges(turn)
            .map(|(_, w)| w)
            .unwrap_or_default();
        for (r, w) in self.ranges.iter().zip(&self.dependency.files) {
            let covers = |windows: &[FileBodyWindow]| {
                visible_body_windows_cover(
                    windows,
                    &r.path,
                    w.revision.as_deref(),
                    Some(r.start_line),
                    Some(r.end_line),
                )
            };
            let label = format!("{}:{}-{}", r.path, r.start_line, r.end_line);
            if covers(&focus) {
                selected.push(label.clone());
            }
            if covers(visible) {
                present.push(label);
            } else {
                missing.push(r);
            }
        }
        // A final review should never be interrupted just to fill a guide.
        if self.closing && missing.is_empty() {
            return None;
        }
        let mut msg = json!({
            "id":self.dependency.note_id,"revision":self.revision,
            "in_request":present,"not_in_request":missing,
            "guidance":"Optional locations only. Inspect the lines you need with fs.read. A location cannot establish the answer. Search with view=full for the publication evidence."
        });
        if self.closing {
            msg["guidance"] = json!(
                "Check whether the evidence already supports the answer. Report concrete gaps. No need to visit every location."
            );
        } else if spec?.input_schema["properties"].get("keep_lines").is_some() {
            msg["selected"] = json!(selected);
            msg["choice"] = json!(
                "On one read, keep_lines can select lines from that page and earlier reads. [] clears the selection and dismisses this guide."
            );
        }
        super::learning::message("source_guide", msg)
    }
}

fn plan(text: String, ranges: Vec<GuideRange>) -> Option<TaskNoteRequest> {
    let request = TaskNoteRequest::Plan {
        id: "example".into(),
        expected_revision: 0,
        attention: None,
        text,
        evidence_paths: ranges.iter().map(|r| r.path.clone()).collect(),
        plan: Box::new(TaskNotePlan::Guide { ranges }),
    };
    request.validate().ok()?;
    Some(request)
}

fn has_word(line: &str, name: &str) -> bool {
    line.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|word| word == name)
}

pub(super) fn subject(question: &str) -> Option<&str> {
    let mut parts = question.split('`');
    parts.next()?;
    let name = parts.next()?;
    parts.next()?;
    (parts.next().is_none()
        && (4..=48).contains(&name.len())
        && name.as_bytes()[0].is_ascii_alphabetic()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    .then_some(name)
}

pub(super) fn from_pages(question: &str, pages: &Pages) -> Option<TaskNoteRequest> {
    let name = subject(question)?;
    let mut ranges = Vec::new();
    for (path, body) in pages {
        let Some(first) = body.lines().position(|line| has_word(line, name)) else {
            continue;
        };
        let start = first.saturating_sub(1) + 1;
        let end = (first + 3).min(body.lines().count());
        ranges.push(GuideRange {
            path: path.clone(),
            start_line: start as u32,
            end_line: end as u32,
        });
    }
    if ranges.len() < 2 {
        return None;
    }
    plan(
        format!(
            "Where `{name}` first appears in the inspected files. Check for comments and unrelated matches."
        ),
        ranges,
    )
}

// A choice on a read is an opportunity, not permission to persist anything.
// Require the actual accepted selection on the preceding read or view.
pub(in crate::actor) fn selected(turn: &ActiveTurn) -> Option<Vec<FileBodyWindow>> {
    let (at, windows) = super::super::read_view::selected_ranges(turn)?;
    if at + 1 != turn.turn_frame.steps.len()
        || at < turn.project_recall.lesson_start
        || !(2..=MAX_TASK_NOTE_SOURCES).contains(&windows.len())
        || turn.project_recall.observation_offer.is_some()
        || turn.project_recall.directive_offer.is_some()
        || !matches!(turn.turn_frame.steps.last(),Some(TurnFrameStep::ToolResult{output,..})
             if output.ok && (output.tool_name==agent_contracts::CONTEXT_MANAGE ||
                 output.tool_name=="fs.read" && output.metadata["keep_lines_status"]["applied"]==true))
    {
        return None;
    }
    Some(windows)
}

pub(super) fn from_selection(
    question: &str,
    windows: &[FileBodyWindow],
    pages: &Pages,
) -> Option<TaskNoteRequest> {
    let mut ranges = Vec::new();
    let mut named = 0;
    let name = subject(question);
    for window in windows {
        let body = pages.get(&window.path)?;
        if !window.complete
            || window.revision.as_deref()
                != Some(&ContentDigest::sha256_bytes(body.as_bytes()).to_string())
        {
            return None;
        }
        let r = GuideRange {
            path: window.path.clone(),
            start_line: window.start_line?,
            end_line: window.end_line?,
        };
        if !r.valid() || r.end_line as usize > body.lines().count() {
            return None;
        }
        if let Some(name) = name
            && body
                .lines()
                .take(r.end_line as usize)
                .skip(r.start_line as usize - 1)
                .any(|line| has_word(line, name))
        {
            named += 1;
        }
        ranges.push(r);
    }
    let label = if named >= 2 {
        format!(
            "Selected references to `{}`. Check their meaning at these locations.",
            name?
        )
    } else {
        "Lines selected together during an investigation. Recheck their applicability.".into()
    };
    plan(label, ranges)
}
