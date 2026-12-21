//! A turn-local view of lines from already admitted native reads.
//! Resolve against the original transcript. Edit only the copy used to price
//! and assemble this request, never the observation, cache or retention state.
use super::{
    ActiveTurn, FileBodyWindow, LIMIT, ReadView, ResourceFreshness, RuntimeActor, TurnFrameStep,
    accepted_window, last_selection,
};
use crate::execution::ExecutionState;
use agent_contracts::{ToolOutput, TurnFrame, path_exactly_in_directive};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashSet;

const MAX_LINES: u32 = 64;
const MAX_BYTES: usize = 4096;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LineRange {
    path: String,
    start_line: u32,
    end_line: u32,
}

pub(super) fn schema() -> serde_json::Value {
    json!({
        "type":"array", "maxItems":LIMIT,
        "description":"op=view with ranges alone replaces this turn's preferences. One inclusive interval per path from the latest earlier complete fs.read. 64 lines and 4096 bytes total. [] clears.",
        "items":{"type":"object","additionalProperties":false,"required":["path","start_line","end_line"],
          "properties":{"path":{"type":"string","minLength":1,"maxLength":agent_contracts::MAX_RESOURCE_PATH_CHARS},
                        "start_line":{"type":"integer","minimum":1},"end_line":{"type":"integer","minimum":1}}}
    })
}

fn current(execution: &ExecutionState, w: &FileBodyWindow) -> bool {
    execution.fact_for(&w.path).is_some_and(|f| {
        f.freshness == ResourceFreshness::Fresh && Some(&f.digest) == w.revision.as_ref()
    })
}

/// Only copy numbered lines inside a complete native observation. The footer
/// (continuation arguments, page bounds) belongs to the original page.
fn excerpt(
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

pub(super) fn bind(
    previous: &[TurnFrameStep],
    execution: &ExecutionState,
    ranges: Vec<LineRange>,
) -> Result<ReadView, &'static str> {
    if ranges.len() > LIMIT {
        return Err("At most eight file ranges");
    }
    let mut view = ReadView::default();
    let mut lines = 0;
    let mut bytes = 0;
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
        let (output, source) = previous
            .iter()
            .rev()
            .find_map(|step| {
                let TurnFrameStep::ToolResult { output, .. } = step else {
                    return None;
                };
                let w = accepted_window(step)?;
                (w.path == r.path).then_some((output, w))
            })
            .ok_or("Range requires an earlier complete fs.read")?;
        if !current(execution, &source) {
            return Err("Read version is no longer confirmed");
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
            .ok_or("Select a smaller interval within the latest complete native read")?
            .len();
        if bytes > MAX_BYTES {
            return Err("Selected read excerpts exceed 4096 bytes");
        }
        view.focus.push(selected);
    }
    Ok(view)
}

fn active(turn: &ActiveTurn) -> Option<Vec<FileBodyWindow>> {
    let output = last_selection(turn)?;
    if output.metadata["read_range_view"] != true {
        return None;
    }
    let view: ReadView = serde_json::from_value(output.metadata.get("read_view")?.clone()).ok()?;
    (!view.focus.is_empty()).then_some(view.focus)
}

/// An accepted preference may lose a packing contest. Only the final
/// request's actual windows can silence this hint, never the body cache.
pub(in crate::actor) fn range_gaps(
    turn: &ActiveTurn,
    visible: &[FileBodyWindow],
) -> Option<agent_contracts::ModelMessage> {
    let mut missing = Vec::new();
    for w in active(turn)? {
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
    let Some(windows) = active(turn) else { return };
    for window in windows {
        if let Some(fact) = turn.execution.checked_files.iter_mut().find(|f| {
            f.path == window.path
                && Some(&f.digest) == window.revision.as_ref()
                && f.freshness == ResourceFreshness::Fresh
        }) {
            fact.freshness = ResourceFreshness::NeedsRevalidation;
            if !priority.contains(&window.path) {
                priority.push(window.path);
            }
        }
    }
}

impl RuntimeActor {
    pub(in crate::actor) fn project_ranges(&self, frame: &mut TurnFrame) {
        let Some(turn) = self.state.turn.as_ref() else {
            return;
        };
        let Some(windows) = active(turn) else { return };
        let Some(task) = self.state.task_id.and_then(|id| self.state.tasks.get(id)) else {
            return;
        };
        let (directive, _) = turn.verification_directives(task);
        let protected = turn
            .execution
            .validation_source_paths(&task.anchor.validation_checks, turn.model_round);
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
        for step in &mut frame.steps[..batch] {
            let Some(source) = accepted_window(step) else {
                continue;
            };
            let Some(wanted) = windows
                .iter()
                .find(|w| w.path == source.path && w.revision == source.revision)
            else {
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
            if opaque
                || source == *wanted
                || protected.contains(&source.path)
                || path_exactly_in_directive(directive, &source.path)
                || path_exactly_in_directive(&task.anchor.next_action, &source.path)
                || turn.execution.task_notes.entries.iter().any(|n| {
                    crate::execution::task_notes::source_paths(n).any(|p| p == source.path)
                })
            {
                continue;
            }
            let Some(text) = excerpt(output, &source, wanted) else {
                continue;
            };
            output.model_content = text;
            output.metadata["range_view_projected"] = json!(true);
            output.metadata["start_line"] = json!(wanted.start_line);
            output.metadata["end_line"] = json!(wanted.end_line);
            output.metadata["covers_file"] = json!(false);
        }
    }
}
