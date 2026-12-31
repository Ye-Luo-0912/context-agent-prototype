//! A second, disjoint interval from one of the *received* quoted originals.
//! Store only its bounds. Reconstruct a separately priced user message from
//! the exact native read on each request and account only for that interval.
use super::*;
use crate::execution::read_views::MAX_EXCERPT_LINES;
use agent_contracts::{ModelMessage, ToolCall};
use serde_json::Value;

pub(super) struct Bound {
    pub(super) view: ReadView,
    pub(super) extra: Option<FileBodyWindow>,
}

impl From<ReadView> for Bound {
    fn from(view: ReadView) -> Self {
        Self { view, extra: None }
    }
}

fn disjoint(primary: (u32, u32), extra: (u32, u32)) -> bool {
    let (lo, hi) = extra;
    lo > 0
        && hi >= lo
        && hi - lo < MAX_EXCERPT_LINES
        && (primary.1.saturating_add(1) < lo || hi.saturating_add(1) < primary.0)
}

fn resolve(
    turn: &ActiveTurn,
    steps: &[TurnFrameStep],
    selected: &[FileBodyWindow],
    range: &ranges::LineRange,
) -> Option<(FileBodyWindow, FileBodyWindow, String)> {
    let primary = selected.iter().find(|w| w.path == range.path)?;
    if !disjoint(
        (primary.start_line?, primary.end_line?),
        (range.start_line, range.end_line),
    ) {
        return None;
    }
    let (out, source) = ranges::source_page(steps, &turn.execution, range, None).ok()?;
    if !source.covers_file
        || !source.complete
        || source.revision != primary.revision
        || out.model_content.len() > 32 * 1024
        || !out.ok
        || out.artifact_ref.is_some()
    {
        return None;
    }
    // Reconstruct the whole-page bytes before slicing. The receipt's
    // line numbers alone cannot authenticate a later protocol copy.
    crate::execution::body_cache::compact_whole_read(&source, &out.model_content)?;
    let window = FileBodyWindow {
        start_line: Some(range.start_line),
        end_line: Some(range.end_line),
        covers_file: false,
        ..source.clone()
    };
    let text = ranges::excerpt(out, &source, &window)?;
    Some((source, window, text))
}

// The same cap applies to the original intervals and to this extra one.
// Price the exact numbered excerpts again at admission, even for a custom
// interval rather than the suggested lines.
fn cost(
    turn: &ActiveTurn,
    steps: &[TurnFrameStep],
    selected: &[FileBodyWindow],
    extra: &FileBodyWindow,
    text: &str,
) -> Result<usize, &'static str> {
    let invalid = "Recheck the selected lines against the complete originals";
    let mut bytes = text.len();
    let mut lines = 0u32;
    for w in selected.iter().chain(std::iter::once(extra)) {
        let n = w
            .end_line
            .ok_or(invalid)?
            .checked_sub(w.start_line.ok_or(invalid)?)
            .and_then(|d| d.checked_add(1))
            .ok_or(invalid)?;
        lines = lines.checked_add(n).ok_or(invalid)?;
        if lines > ranges::MAX_LINES {
            return Err("Joint selection exceeds 64 lines");
        }
    }
    for w in selected {
        let r = ranges::LineRange {
            path: w.path.clone(),
            start_line: w.start_line.ok_or(invalid)?,
            end_line: w.end_line.ok_or(invalid)?,
        };
        let (out, page) = ranges::source_page(steps, &turn.execution, &r, None)?;
        bytes = bytes
            .checked_add(ranges::excerpt(out, &page, w).ok_or(invalid)?.len())
            .ok_or(invalid)?;
        if bytes > ranges::MAX_BYTES {
            return Err("Joint selection exceeds 4096 bytes");
        }
    }
    Ok(bytes)
}

pub(in crate::actor) fn price_extra(
    turn: &ActiveTurn,
    selected: &[FileBodyWindow],
    descriptor: &Value,
) -> Option<usize> {
    let range = together::line_range(descriptor).ok()?;
    let steps = &turn.turn_frame.steps;
    let (_, window, text) = resolve(turn, steps, selected, &range)?;
    cost(turn, steps, selected, &window, &text).ok()
}

pub(super) fn bind(
    turn: &ActiveTurn,
    batch: usize,
    calls: &[ToolCall],
    item: &Value,
    now: &FileBodyWindow,
    services: &crate::RuntimeServices,
) -> Result<Bound, &'static str> {
    let unavailable =
        "Use also on one new read immediately after a visible initial quoted selection";
    let pressure = &turn.view_usage.pressure;
    if !services.context_choices
        || services.effort_profile().is_none()
        || calls.len() != 1
        || turn.view_usage.selection_revision != Some(turn.execution.directive_revision)
        || pressure.consumed_steps() != batch
        || !now.complete
    {
        return Err(unavailable);
    }
    let (at, prior) =
        crate::prompt::context_blocks::last_view_receipt(&turn.turn_frame).ok_or(unavailable)?;
    if at.checked_add(1) != Some(batch)
        || prior.metadata["keep_lines_status"]["selection"] != "quoted_mentions"
    {
        return Err(unavailable);
    }
    let view: ReadView =
        serde_json::from_value(prior.metadata["read_view"].clone()).map_err(|_| unavailable)?;
    if !(2..=4).contains(&view.focus.len())
        || !view.background.is_empty()
        || view.focus.iter().any(|w| {
            w.path == now.path
                || !ranges::current(&turn.execution, w)
                || !pressure.previous().iter().any(|seen| {
                    seen.complete
                        && seen.covers_file
                        && seen.path == w.path
                        && seen.revision == w.revision
                })
        })
    {
        return Err(unavailable);
    }
    let range = together::line_range(item)?;
    let steps = &turn.turn_frame.steps[..batch];
    let (page, extra, text) = resolve(turn, steps, &view.focus, &range)
        .ok_or("Choose 1-9 separate lines on an original quoted page, leaving a gap")?;
    if !pressure.previous().contains(&page) {
        return Err(unavailable);
    }
    cost(turn, steps, &view.focus, &extra, &text)?;
    Ok(Bound {
        view,
        extra: Some(extra),
    })
}

pub(super) fn selected(turn: &ActiveTurn) -> Option<FileBodyWindow> {
    if turn.view_usage.selection_revision != Some(turn.execution.directive_revision) {
        return None;
    }
    let (_, out) = crate::prompt::context_blocks::last_view_receipt(&turn.turn_frame)?;
    let data = &out.metadata["keep_lines_status"];
    if out.tool_name != "fs.read" || data["applied"] != true {
        return None;
    }
    serde_json::from_value(data.get("separate_window")?.clone()).ok()
}

/// Do not spend remaining space on an optional older excerpt when a
/// current native read was already displaced during assembly.
pub(super) fn recent_gap(turn: &ActiveTurn, visible: &[FileBodyWindow]) -> bool {
    let Some((at, _)) = together::latest_batch(turn) else {
        return true;
    };
    turn.turn_frame.steps[at + 1..]
        .iter()
        .filter_map(accepted_window)
        .any(|w| !together::visible(visible, &w))
}

pub(in crate::actor) fn selected_excerpt(
    turn: &ActiveTurn,
    visible: &[FileBodyWindow],
) -> Option<(ModelMessage, FileBodyWindow)> {
    let extra = selected(turn)?;
    if recent_gap(turn, visible) {
        return None;
    }
    let (at, primary) = ranges::active(turn)?;
    if !ranges::current(&turn.execution, &extra)
        || together::visible(visible, &extra)
        || primary
            .iter()
            .any(|w| !ranges::current(&turn.execution, w) || !together::visible(visible, w))
    {
        return None;
    }
    let range = ranges::LineRange {
        path: extra.path.clone(),
        start_line: extra.start_line?,
        end_line: extra.end_line?,
    };
    // The selecting read and any future siblings can never supply these bytes.
    let steps = turn.turn_frame.steps.get(..at)?;
    let (_, bound, text) = resolve(turn, steps, &primary, &range)?;
    if bound != extra {
        return None;
    }
    cost(turn, steps, &primary, &extra, &text).ok()?;
    let mut message = ModelMessage::user(text);
    message.name = Some("read_excerpt".into());
    Some((message, extra))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guide_extra_excerpt_requires_a_real_gap_and_at_most_nine_lines() {
        for invalid in [
            (0, 1),
            (4, 3),
            (1, 10),
            (12, 31),
            (13, 14),
            (21, 24),
            (9, 31),
            (18, 19),
        ] {
            assert!(!disjoint((15, 20), invalid));
        }
        for valid in [(1, 9), (10, 13), (22, 30), (500, 508)] {
            assert!(disjoint((15, 20), valid));
        }
    }
}
