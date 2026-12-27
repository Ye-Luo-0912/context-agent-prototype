//! A larger reread after an excerpt reached the model can signal that the
//! earlier selection cut off useful context. Preserve that specific page in
//! the ordinary packing contest. Never replace the model's explicit view.
use super::{ActiveTurn, FileBodyWindow, TurnFrameStep, accepted_window, ranges};
use agent_contracts::{ToolResultDisposition, visible_body_windows_cover};

/// Only indices of immutable observations, newest first. At most two
/// consecutive repairs can participate. The second cannot carry an older
/// partner forward indefinitely.
pub(in crate::actor) struct Reopened {
    pages: Vec<usize>,
    selection: usize,
    remaining: u8,
}

impl Reopened {
    pub(super) fn keeps(&self, i: usize, source: &FileBodyWindow, turn: &ActiveTurn) -> bool {
        self.pages.contains(&i)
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

    fn after_receipt(
        turn: &ActiveTurn,
        visible: &[FileBodyWindow],
        prior: Option<Box<Self>>,
    ) -> Option<Box<Self>> {
        let (selection, selected) = ranges::active(turn)?;
        let steps = &turn.turn_frame.steps;
        let start = turn.view_usage.pressure.consumed_steps();
        let before = turn.view_usage.pressure.previous();
        let mut old = prior.filter(|g| g.selection == selection);
        if let Some(g) = &mut old {
            g.pages.retain(|i| {
                steps
                    .get(*i)
                    .and_then(accepted_window)
                    .is_some_and(|p| ranges::current(&turn.execution, &p) && visible.contains(&p))
            });
        }
        if selection < start
            && let Some(page) = direct_page(turn, start, visible)
            && let Some(chosen) = selected.iter().find(|w| w.path == page.path)
        {
            let mut refined = false;
            if let Some(g) = &mut old {
                // Asking for a strict subset of an already visible page
                // supersedes the broad copy. The explicit view still wins.
                g.pages.retain(|i| {
                    let Some(prior) = accepted_window(&steps[*i]) else {
                        return false;
                    };
                    if contains_more(&prior, &page) && before.contains(&prior) {
                        refined = true;
                        return false;
                    }
                    true
                });
            }
            if (wider_than_shown(chosen, &page, before) || refined && contains_more(&page, chosen))
                && fits(turn, &selected, &[(steps.len() - 1, &page)])
            {
                let mut pages = vec![steps.len() - 1];
                // A second distinct file can complete a comparison in two
                // decisions. Reprice both bodies, including both headers.
                if let Some(&i) = old.as_ref().and_then(|g| g.pages.first())
                    && i + 1 == start
                    && let Some(previous) = accepted_window(&steps[i])
                    && previous.path != page.path
                    && before.contains(&previous)
                    && fits(turn, &selected, &[(steps.len() - 1, &page), (i, &previous)])
                {
                    pages.push(i);
                }
                return Some(Box::new(Self {
                    pages,
                    selection,
                    remaining: 2,
                }));
            }
        }
        let mut g = old?;
        g.remaining = g.remaining.checked_sub(1)?;
        (g.remaining > 0 && !g.pages.is_empty()).then_some(g)
    }
}

fn direct_page(
    turn: &ActiveTurn,
    start: usize,
    visible: &[FileBodyWindow],
) -> Option<FileBodyWindow> {
    let steps = &turn.turn_frame.steps;
    let [
        TurnFrameStep::AssistantToolCalls {
            calls,
            response_state: None,
            ..
        },
        step @ TurnFrameStep::ToolResult {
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
    let page = accepted_window(step)?;
    (call.name == "fs.read"
        && !call.id.is_empty()
        && call.id == output.call_id
        && call.arguments.get("keep_lines").is_none()
        && call.arguments.get("context").is_none()
        && output.artifact_ref.is_none()
        && call.arguments["path"] == page.path
        && page.complete
        && ranges::current(&turn.execution, &page)
        && visible.contains(&page))
    .then_some(page)
}

fn fits(
    turn: &ActiveTurn,
    selected: &[FileBodyWindow],
    repaired: &[(usize, &FileBodyWindow)],
) -> bool {
    let steps = &turn.turn_frame.steps;
    let wanted = selected
        .iter()
        .map(|w| {
            let w = repaired
                .iter()
                .map(|(_, p)| *p)
                .find(|p| p.path == w.path)
                .unwrap_or(w);
            Some(ranges::LineRange {
                path: w.path.clone(),
                start_line: w.start_line?,
                end_line: w.end_line?,
            })
        })
        .collect::<Option<Vec<_>>>();
    let Some(wanted) = wanted else { return false };
    let mut overhead = 0;
    for &(index, p) in repaired {
        let Some(TurnFrameStep::ToolResult { output, .. }) = steps.get(index) else {
            return false;
        };
        let Some(body) = ranges::excerpt(output, p, p) else {
            return false;
        };
        overhead += output.model_content.len().saturating_sub(body.len());
    }
    ranges::bind_with_overhead(wanted, overhead, |r| {
        ranges::source_page(steps, &turn.execution, r, None)
    })
    .is_ok()
}

fn contains_more(broad: &FileBodyWindow, narrow: &FileBodyWindow) -> bool {
    let (Some(a), Some(b), Some(lo), Some(hi)) = (
        narrow.start_line,
        narrow.end_line,
        broad.start_line,
        broad.end_line,
    ) else {
        return false;
    };
    broad.complete
        && narrow.complete
        && narrow.path == broad.path
        && narrow.revision.is_some()
        && narrow.revision == broad.revision
        && lo <= a
        && hi >= b
        && (lo < a || hi > b)
}

fn wider_than_shown(
    chosen: &FileBodyWindow,
    page: &FileBodyWindow,
    before: &[FileBodyWindow],
) -> bool {
    contains_more(page, chosen)
        && before.contains(chosen)
        && !visible_body_windows_cover(
            before,
            &page.path,
            page.revision.as_deref(),
            page.start_line,
            page.end_line,
        )
}

impl ActiveTurn {
    /// Only after Core accepts the parent ACK. A preview, a child or a
    /// failed transport cannot spend or renew the temporary allowance.
    pub(in crate::actor) fn observe_reopened_page(&mut self, visible: &[FileBodyWindow]) {
        let prior = self.view_usage.reopened.take();
        if self.view_usage.selection_revision == Some(self.execution.directive_revision) {
            self.view_usage.reopened = Reopened::after_receipt(self, visible, prior);
        }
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
