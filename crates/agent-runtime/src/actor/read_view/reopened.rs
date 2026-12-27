//! A larger reread after an excerpt reached the model can signal that the
//! earlier selection cut off useful context. Preserve that specific page in
//! the ordinary packing contest. Never replace the model's explicit view.
use super::{ActiveTurn, FileBodyWindow, TurnFrameStep, accepted_window, ranges};
use agent_contracts::{ToolResultDisposition, visible_body_windows_cover};

/// Only a reference to an immutable turn observation, cleared on reselection.
/// Two consumed parent decisions leave room for an answer and its review.
pub(in crate::actor) struct Reopened {
    at: usize,
    selection: usize,
    remaining: u8,
}

impl Reopened {
    pub(super) fn keeps(&self, i: usize, source: &FileBodyWindow, turn: &ActiveTurn) -> bool {
        self.at == i
            && self.remaining > 0
            && turn.view_usage.selection_revision == Some(turn.execution.directive_revision)
            && turn
                .turn_frame
                .steps
                .get(i)
                .and_then(accepted_window)
                .as_ref()
                == Some(source)
            && ranges::current(&turn.execution, source)
    }

    fn candidate(turn: &ActiveTurn, visible: &[FileBodyWindow]) -> Option<Self> {
        let steps = &turn.turn_frame.steps;
        let prior = &turn.view_usage.pressure;
        let start = prior.consumed_steps();
        let [
            TurnFrameStep::AssistantToolCalls {
                calls,
                response_state: None,
                ..
            },
            result @ TurnFrameStep::ToolResult {
                output,
                disposition: ToolResultDisposition::PersistObservation,
                ..
            },
        ] = steps.get(start..)?
        else {
            return None;
        };
        let [call] = calls.as_slice() else {
            return None;
        };
        if call.name != "fs.read"
            || call.id.is_empty()
            || call.id != output.call_id
            || call.arguments.get("keep_lines").is_some()
            || call.arguments.get("context").is_some()
            || output.artifact_ref.is_some()
        {
            return None;
        }
        let page = accepted_window(result)?;
        let (selected_at, selected) = ranges::active(turn)?;
        if selected_at >= start
            || !visible.contains(&page)
            || !ranges::current(&turn.execution, &page)
            || call.arguments["path"] != page.path
            || !page.complete
        {
            return None;
        }
        let chosen = selected.iter().find(|w| w.path == page.path)?;
        if !wider_than_shown(chosen, &page, prior.previous()) {
            return None;
        }
        // Check the union with the rest of the selection against the same
        // page, line and rendered byte limits used by an explicit choice.
        let wanted = selected
            .iter()
            .map(|w| {
                let w = if w.path == page.path { &page } else { w };
                Some(ranges::LineRange {
                    path: w.path.clone(),
                    start_line: w.start_line?,
                    end_line: w.end_line?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        // Preserve the full result, including its original page header.
        let excerpt = ranges::excerpt(output, &page, &page)?;
        let overhead = output.model_content.len().saturating_sub(excerpt.len());
        ranges::bind_with_overhead(wanted, overhead, |r| {
            ranges::source_page(steps, &turn.execution, r, None)
        })
        .ok()?;
        Some(Self {
            at: steps.len() - 1,
            selection: selected_at,
            remaining: 2,
        })
    }
}

fn wider_than_shown(
    chosen: &FileBodyWindow,
    page: &FileBodyWindow,
    before: &[FileBodyWindow],
) -> bool {
    let (Some(a), Some(b), Some(lo), Some(hi)) = (
        chosen.start_line,
        chosen.end_line,
        page.start_line,
        page.end_line,
    ) else {
        return false;
    };
    chosen.complete
        && page.complete
        && chosen.path == page.path
        && chosen.revision.is_some()
        && chosen.revision == page.revision
        && lo <= a
        && hi >= b
        && (lo < a || hi > b)
        && before.contains(chosen)
        && !visible_body_windows_cover(
            before,
            &page.path,
            page.revision.as_deref(),
            Some(lo),
            Some(hi),
        )
}

impl ActiveTurn {
    /// Called only after Core accepted the parent consumption receipt. An
    /// engine preview, a child, or a failed transport cannot spend or renew it.
    pub(in crate::actor) fn observe_reopened_page(&mut self, visible: &[FileBodyWindow]) {
        if self.view_usage.selection_revision != Some(self.execution.directive_revision) {
            self.view_usage.reopened = None;
            return;
        }
        let next = Reopened::candidate(self, visible);
        self.view_usage.reopened = next.or_else(|| {
            let mut old = self.view_usage.reopened.take()?;
            if old.remaining <= 1 || ranges::active(self)?.0 != old.selection {
                return None;
            }
            let page = accepted_window(self.turn_frame.steps.get(old.at)?)?;
            if !old.keeps(old.at, &page, self) || !visible.contains(&page) {
                return None;
            }
            old.remaining -= 1;
            Some(old)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(a: u32, b: u32) -> FileBodyWindow {
        FileBodyWindow {
            path: "entry.rs".into(),
            revision: Some("a".repeat(64)),
            start_line: Some(a),
            end_line: Some(b),
            complete: true,
            covers_file: false,
        }
    }

    #[test]
    fn widening_needs_a_consumed_selection_and_new_lines_of_the_same_source() {
        let selected = page(3, 4);
        let before = std::slice::from_ref(&selected);
        assert!(wider_than_shown(&selected, &page(2, 4), before));
        assert!(wider_than_shown(&selected, &page(3, 5), before));
        for other in [
            page(3, 4),
            page(2, 3),
            page(5, 6),
            FileBodyWindow {
                complete: false,
                ..page(3, 5)
            },
            FileBodyWindow {
                revision: Some("b".repeat(64)),
                ..page(3, 5)
            },
            FileBodyWindow {
                path: "else.rs".into(),
                ..page(3, 5)
            },
        ] {
            assert!(!wider_than_shown(&selected, &other, before));
        }
        assert!(!wider_than_shown(&selected, &page(3, 5), &[]));
        assert!(!wider_than_shown(
            &selected,
            &page(3, 5),
            &[selected.clone(), page(3, 6)]
        ));
    }
}
