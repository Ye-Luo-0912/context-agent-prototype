//! A turn-local view of lines from already admitted native reads.
//! Resolve against the original transcript. Edit only the copy used to price
//! and assemble this request, never the observation, cache or retention state.
use super::{
    ActiveTurn, FileBodyWindow, LIMIT, ReadView, ResourceFreshness, RuntimeActor, TurnFrameStep,
    accepted_window,
};
use crate::execution::ExecutionState;
use agent_contracts::{ToolOutput, TurnFrame, path_exactly_in_directive};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashSet;

pub(super) const MAX_LINES: u32 = 64;
pub(super) const MAX_BYTES: usize = 4096;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LineRange {
    pub(super) path: String,
    pub(super) start_line: u32,
    pub(super) end_line: u32,
}

pub(super) fn schema() -> serde_json::Value {
    json!({
        "type":"array", "maxItems":LIMIT,
        "description":"op=view with ranges alone replaces this turn's preferences. One inclusive interval per path within one complete same-version fs.read page. 64 lines and 4096 bytes total. [] clears.",
        "items":{"type":"object","additionalProperties":false,"required":["path","start_line","end_line"],
          "properties":{"path":{"type":"string","minLength":1,"maxLength":agent_contracts::MAX_RESOURCE_PATH_CHARS},
                        "start_line":{"type":"integer","minimum":1},"end_line":{"type":"integer","minimum":1}}}
    })
}

pub(super) fn current(execution: &ExecutionState, w: &FileBodyWindow) -> bool {
    execution.fact_for(&w.path).is_some_and(|f| {
        f.freshness == ResourceFreshness::Fresh && Some(&f.digest) == w.revision.as_ref()
    })
}

/// Only copy numbered lines inside a complete native observation. The footer
/// (continuation arguments, page bounds) belongs to the original page.
pub(in crate::actor) fn excerpt(
    output: &ToolOutput,
    source: &FileBodyWindow,
    wanted: &FileBodyWindow,
) -> Option<String> {
    let (lo, hi) = (wanted.start_line?, wanted.end_line?);
    let (start, end) = (source.start_line?, source.end_line?);
    let revision = source.revision.as_deref()?;
    if !source.complete
        || !wanted.complete
        || source.path != wanted.path
        || source.revision != wanted.revision
        || output.artifact_ref.is_some()
        || output.file_path()? != source.path
        || output.file_revision()? != revision
        || start == 0
        || lo < start
        || hi > end
        || hi.checked_sub(lo)? >= MAX_LINES
    {
        return None;
    }
    let path = serde_json::to_string(&source.path).ok()?;
    let (header, body) = output.model_content.split_once('\n')?;
    let prefix = format!("file={path} revision={revision} ");
    let fields = header.strip_prefix(&prefix)?;
    if !fields.contains(&format!(" lines={start}-{end}/")) {
        return None;
    }
    let mut text = format!("{prefix}excerpt={lo}-{hi}");
    let mut lines = body.split('\n');
    for line in start..=end {
        let row = lines.next()?;
        let (number, _) = row.split_once(" | ")?;
        if number.trim().parse::<u32>().ok()? != line {
            return None;
        }
        if (lo..=hi).contains(&line) {
            if text.len() + 1 + row.len() > MAX_BYTES {
                return None;
            }
            text.push('\n');
            text.push_str(row);
        }
    }
    Some(text)
}

/// The latest read may be a different page. A single earlier native page
/// must cover the entire choice. Stop at the first change of version.
pub(super) fn source_page<'a>(
    previous: &'a [TurnFrameStep],
    execution: &ExecutionState,
    range: &LineRange,
    own_read: Option<(&'a ToolOutput, &FileBodyWindow)>,
) -> Result<(&'a ToolOutput, FileBodyWindow), &'static str> {
    let covers = |w: &FileBodyWindow| {
        w.start_line.is_some_and(|first| first <= range.start_line)
            && w.end_line.is_some_and(|last| range.end_line <= last)
    };
    let own = own_read.filter(|(_, w)| w.path == range.path);
    if let Some((output, w)) = own
        && covers(w)
    {
        return Ok((output, w.clone()));
    }
    for step in previous.iter().rev() {
        let TurnFrameStep::ToolResult { output, .. } = step else {
            continue;
        };
        let Some(w) = accepted_window(step).filter(|w| w.path == range.path) else {
            continue;
        };
        if !current(execution, &w) || own.is_some_and(|(_, now)| now.revision != w.revision) {
            return Err("Read version is no longer confirmed");
        }
        if covers(&w) {
            return Ok((output, w));
        }
    }
    Err("Choose lines within a single complete read page of the current version")
}

pub(super) fn bind(
    previous: &[TurnFrameStep],
    execution: &ExecutionState,
    ranges: Vec<LineRange>,
    own_read: Option<(&ToolOutput, &FileBodyWindow)>,
) -> Result<ReadView, &'static str> {
    // A path-qualified selection may reach only the requesting read and
    // older batches. It cannot claim another simultaneous read.
    bind_resolved(ranges, |r| source_page(previous, execution, r, own_read))
}

pub(super) fn bind_resolved<'a>(
    ranges: Vec<LineRange>,
    resolve: impl FnMut(&LineRange) -> Result<(&'a ToolOutput, FileBodyWindow), &'static str>,
) -> Result<ReadView, &'static str> {
    bind_with_overhead(ranges, 0, resolve)
}

pub(super) fn bind_with_overhead<'a>(
    ranges: Vec<LineRange>,
    overhead: usize,
    mut resolve: impl FnMut(&LineRange) -> Result<(&'a ToolOutput, FileBodyWindow), &'static str>,
) -> Result<ReadView, &'static str> {
    if ranges.len() > LIMIT {
        return Err("At most eight file ranges");
    }
    let mut view = ReadView::default();
    let mut lines = 0;
    let mut bytes = overhead;
    let mut seen = HashSet::new();
    for r in ranges {
        if r.start_line == 0
            || r.end_line < r.start_line
            || r.end_line - r.start_line >= MAX_LINES
            || !seen.insert(r.path.clone())
        {
            return Err("Use one positive inclusive interval per file, at most 64 lines total");
        }
        lines += r.end_line - r.start_line + 1;
        if lines > MAX_LINES {
            return Err("Select at most 64 lines total");
        }
        let (output, source) = resolve(&r)?;
        if source.path != r.path {
            return Err("Read range belongs to another source");
        }
        let selected = FileBodyWindow {
            start_line: Some(r.start_line),
            end_line: Some(r.end_line),
            covers_file: source.covers_file
                && source.start_line == Some(r.start_line)
                && source.end_line == Some(r.end_line),
            ..source.clone()
        };
        bytes += excerpt(output, &source, &selected)
            .ok_or("Choose a smaller interval within one complete native read page")?
            .len();
        if bytes > MAX_BYTES {
            return Err("Selected read excerpts exceed 4096 bytes");
        }
        view.focus.push(selected);
    }
    Ok(view)
}

pub(in crate::actor) fn active(turn: &ActiveTurn) -> Option<(usize, Vec<FileBodyWindow>)> {
    let (at, output) = crate::prompt::context_blocks::last_view_receipt(&turn.turn_frame)?;
    if output.metadata["read_range_view"] != true {
        return None;
    }
    let view: ReadView = serde_json::from_value(output.metadata.get("read_view")?.clone()).ok()?;
    (!view.focus.is_empty()).then_some((at, view.focus))
}

/// An accepted preference may lose a packing contest. Only the final
/// request's actual windows can silence this hint, never the body cache.
pub(in crate::actor) fn range_gaps(
    turn: &ActiveTurn,
    visible: &[FileBodyWindow],
) -> Option<agent_contracts::ModelMessage> {
    let mut missing = Vec::new();
    let (_, windows) = active(turn)?;
    for w in windows.into_iter().chain(super::extra::selected(turn)) {
        let status = if !current(&turn.execution, &w) {
            "version_unconfirmed"
        } else if !agent_contracts::visible_body_windows_cover(
            visible,
            &w.path,
            w.revision.as_deref(),
            w.start_line,
            w.end_line,
        ) {
            "outside_window"
        } else {
            continue;
        };
        missing.push(json!({"path":w.path,"lines":[w.start_line,w.end_line],"reason":status}));
    }
    if missing.is_empty() {
        return None;
    }
    let content = json!({"selected_read_gaps":missing}).to_string();
    if content.len() > 960 {
        return None;
    }
    let mut msg = agent_contracts::ModelMessage::user(content);
    msg.name = Some("read_range_status".into());
    Some(msg)
}

pub(in crate::actor) fn recheck_ranges(turn: &mut ActiveTurn, priority: &mut Vec<String>) {
    let Some((_, windows)) = active(turn) else {
        return;
    };
    recheck(turn, priority, &windows);
    let mut background = super::selection::background(turn);
    if turn.view_usage.selection_revision == Some(turn.execution.directive_revision) {
        background.extend(turn.view_usage.background.windows().cloned());
    }
    recheck(turn, priority, &background);
}

pub(super) fn recheck(
    turn: &mut ActiveTurn,
    priority: &mut Vec<String>,
    windows: &[FileBodyWindow],
) {
    for window in windows {
        if let Some(fact) = turn.execution.checked_files.iter_mut().find(|f| {
            f.path == window.path
                && Some(&f.digest) == window.revision.as_ref()
                && f.freshness == ResourceFreshness::Fresh
        }) {
            fact.freshness = ResourceFreshness::NeedsRevalidation;
            if !priority.contains(&window.path) {
                priority.push(window.path.clone());
            }
        }
    }
}

impl RuntimeActor {
    pub(in crate::actor) fn project_ranges(&self, frame: &mut TurnFrame) {
        let Some(turn) = self.state.turn.as_ref() else {
            return;
        };
        let Some((at, windows)) = active(turn) else {
            return;
        };
        let Some(selection_batch) = frame.steps.get(..at).and_then(|steps| {
            steps
                .iter()
                .rposition(|s| matches!(s, TurnFrameStep::AssistantToolCalls { .. }))
        }) else {
            return;
        };
        let Some(task) = self.state.task_id.and_then(|id| self.state.tasks.get(id)) else {
            return;
        };
        let (directive, _) = turn.verification_directives(task);
        let eligible = self.mixed_read_view()
            && windows.iter().all(|w| current(&turn.execution, w))
            && turn.view_usage.selection_revision == Some(turn.execution.directive_revision);
        let background = if eligible {
            super::selection::background(turn)
        } else {
            Vec::new()
        };
        let recent = &turn.view_usage.background;
        let has_recent = eligible && recent.windows().next().is_some();
        let mut protected = turn
            .execution
            .validation_source_paths(&task.anchor.validation_checks, turn.model_round);
        // An earlier version may still be a reply dependency. Replacing
        // the fresh whole read by a smaller excerpt could strand the old
        // coverage, even after an explicit refresh. Preserve the original
        // replacement scope and leave supersession to reply evidence.
        let mut protect_prior = |prior: &FileBodyWindow| {
            if windows
                .iter()
                .chain(&background)
                .chain(recent.windows().filter(|_| has_recent))
                .any(|w| w.path == prior.path && w.revision != prior.revision)
                && !protected.contains(&prior.path)
            {
                protected.push(prior.path.clone());
            }
        };
        for prior in frame.steps.iter().filter_map(accepted_window) {
            protect_prior(&prior);
        }
        // A stale project lookup binds its publisher's original version
        // even if that transient result rolled out of the priced transcript.
        // Keep the replacement read intact whether the model saves or skips.
        for step in &turn.turn_frame.steps {
            if let TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                ..
            } = step
                && output.ok
                && output.tool_name == agent_contracts::PROJECT_MEMORY_TOOL
            {
                for source in facts.note_dependencies().iter().flat_map(|n| &n.files) {
                    protect_prior(source);
                }
            }
        }
        let opaque = frame.steps.iter().any(|step| matches!(step,
            TurnFrameStep::AssistantToolCalls { response_state: Some(state), .. } if !state.items.is_empty()));
        // The latest batch must always deliver its own requested read. Only
        // older protocol copies may use the view on subsequent decisions.
        let Some(batch) = frame
            .steps
            .iter()
            .rposition(|s| matches!(s, TurnFrameStep::AssistantToolCalls { .. }))
        else {
            return;
        };
        // A model may reread a page just to mark the lines it wants to
        // keep. Price one copy of an identical optional excerpt. Leave the
        // latest batch intact and never treat a reference as a body.
        let mut newer = std::collections::BTreeMap::new();
        let dedup = self.services.transfer() && !opaque && frame.steps.len() <= 128;
        if dedup {
            for step in &frame.steps[batch..] {
                if let Some(source) = accepted_window(step)
                    && let Some(wanted) = windows
                        .iter()
                        .find(|w| w.path == source.path && w.revision == source.revision)
                    && let TurnFrameStep::ToolResult { output, .. } = step
                    && super::super::evidence_review::unique_file_review_source(
                        &turn.turn_frame,
                        &output.call_id,
                    )
                    .is_some()
                    && let Some(text) = excerpt(output, &source, wanted)
                {
                    newer.insert(wanted.path.as_str(), text);
                }
            }
        }
        // A view can background optional bodies, never the sources of a
        // prior lookup, an explicit task input, or a validation requirement.
        let linked: HashSet<_> = if background.is_empty() && !has_recent {
            HashSet::new()
        } else {
            turn.turn_frame
                .steps
                .iter()
                .filter_map(|step| match step {
                    TurnFrameStep::ToolResult {
                        facts: Some(facts), ..
                    } => Some(facts),
                    _ => None,
                })
                .flat_map(|f| f.note_dependencies())
                .flat_map(|n| &n.files)
                .map(|w| w.path.as_str())
                .collect()
        };
        let optional = |source: &FileBodyWindow| {
            !opaque
                && !protected.contains(&source.path)
                && !path_exactly_in_directive(directive, &source.path)
                && !path_exactly_in_directive(&task.anchor.next_action, &source.path)
                && !turn.execution.task_notes.entries.iter().any(|n| {
                    crate::execution::task_notes::source_paths(n).any(|p| p == source.path)
                })
        };
        let mut considered = HashSet::new();
        for (i, step) in frame.steps[..batch].iter_mut().enumerate().rev() {
            let Some(source) = accepted_window(step) else {
                continue;
            };
            let Some(wanted) = windows
                .iter()
                .find(|w| w.path == source.path && w.revision == source.revision)
            else {
                if ((i < selection_batch && background.contains(&source))
                    || (has_recent && recent.matches(i, &source)))
                    && considered.insert(source.path.clone())
                    && !linked.contains(source.path.as_str())
                    && optional(&source)
                {
                    super::selection::project_reference(turn, step, &source);
                }
                continue;
            };
            let TurnFrameStep::ToolResult { output, .. } = step else {
                continue;
            };
            if !current(&turn.execution, wanted) {
                output.model_content = format!(
                    "Earlier read of {}. Selected revision unconfirmed. Read again before use.",
                    json!(wanted.path)
                );
                output.metadata["window_truncated"] = json!(true);
                output.metadata["background_reference_projected"] = json!(true);
                output.metadata["range_view_projected"] = json!(true);
                continue;
            }
            if !optional(&source) {
                continue;
            }
            let retained = turn
                .view_usage
                .reopened
                .as_ref()
                .is_some_and(|p| p.keeps(i, &source, turn));
            if retained || source == *wanted {
                // A later retained page also supplies the exact selected
                // excerpt. Keep the page intact. An earlier, optional copy
                // may use the same shorter reference as a batch reread.
                if dedup
                    && self.services.deliberate_guides()
                    && super::super::evidence_review::unique_file_review_source(
                        &turn.turn_frame,
                        &output.call_id,
                    )
                    .is_some()
                    && let Some(text) = excerpt(output, &source, wanted)
                {
                    newer.insert(wanted.path.as_str(), text);
                }
                continue;
            }
            let Some(text) = excerpt(output, &source, wanted) else {
                // A more recent, disjoint page from before the choice can
                // crowd out the selected older page. Shorten only its optional
                // protocol copy. Never credit a descriptor as a body.
                if i < selection_batch
                    && !source.covers_file
                    && output.artifact_ref.is_none()
                    && let (Some(lo), Some(hi), Some(first), Some(last)) = (
                        source.start_line,
                        source.end_line,
                        wanted.start_line,
                        wanted.end_line,
                    )
                    && (hi < first || last < lo)
                {
                    let descriptor = json!({"path":source.path, "revision":source.revision,
                        "earlier_lines":[lo,hi],"body_in_this_entry":false})
                    .to_string();
                    if descriptor.len() < output.model_content.len() {
                        output.model_content = descriptor;
                        output.metadata["window_truncated"] = json!(true);
                        output.metadata["background_reference_projected"] = json!(true);
                        output.metadata["range_view_projected"] = json!(true);
                    }
                }
                continue;
            };
            if dedup
                && super::super::evidence_review::unique_file_review_source(
                    &turn.turn_frame,
                    &output.call_id,
                )
                .is_some()
            {
                if newer.get(wanted.path.as_str()) == Some(&text) {
                    let reference = json!({"path":source.path,"revision":source.revision,
                        "selected_lines_read_again":[wanted.start_line,wanted.end_line],
                        "body_in_this_entry":false})
                    .to_string();
                    if reference.len() < text.len() {
                        output.model_content = reference;
                        output.metadata["window_truncated"] = json!(true);
                        output.metadata["background_reference_projected"] = json!(true);
                        output.metadata["range_view_projected"] = json!(true);
                        continue;
                    }
                }
                newer.insert(wanted.path.as_str(), text.clone());
            }
            output.model_content = text;
            output.metadata["range_view_projected"] = json!(true);
            output.metadata["start_line"] = json!(wanted.start_line);
            output.metadata["end_line"] = json!(wanted.end_line);
            output.metadata["covers_file"] = json!(false);
        }
    }
}
