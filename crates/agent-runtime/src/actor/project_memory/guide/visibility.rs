//! Record only which direct pages actually reached the parent. A later
//! projection may keep an exact excerpt in place of a once-visible whole
//! page. Such a pair can support a pointer, never a rule or a decision.
use super::*;
use crate::actor::evidence_review::{admitted_file_window, unique_file_review_source};
use crate::actor::read_view::{range_excerpt, selected_ranges};
use crate::execution::body_cache::compact_whole_read;
use agent_contracts::{ResourceFreshness, TaskNoteEvidence};

const MAX_STEPS: usize = 96;

struct Packed {
    operation: OperationId,
    revision: u64,
    reads: Vec<(usize, FileBodyWindow)>,
    // Direct narrow reads are solely for explicit target collection.
    targets: Vec<(usize, FileBodyWindow)>,
}

#[derive(Default)]
pub(in crate::actor::project_memory) struct Visibility {
    // Indices refer only to this directive's immutable turn observations.
    // No bodies or previous-task receipts are stored here.
    whole: Vec<usize>,
    pending: Option<Box<Packed>>,
    excerpts: Vec<(usize, FileBodyWindow)>,
    targets: Vec<usize>,
}

fn direct_page(turn: &ActiveTurn, index: usize) -> Option<(&ToolOutput, FileBodyWindow)> {
    let TurnFrameStep::ToolResult {
        output,
        facts: Some(facts),
        disposition: ToolResultDisposition::PersistObservation,
        ..
    } = turn.turn_frame.steps.get(index)?
    else {
        return None;
    };
    let w = admitted_file_window(output, facts)?;
    if output.artifact_ref.is_some()
        || !turn.execution.fact_for(&w.path).is_some_and(|f| {
            f.freshness == ResourceFreshness::Fresh && w.revision.as_ref() == Some(&f.digest)
        })
    {
        return None;
    }
    unique_file_review_source(&turn.turn_frame, &output.call_id)?;
    Some((output, w))
}

fn original(turn: &ActiveTurn, index: usize) -> Option<(&ToolOutput, FileBodyWindow)> {
    direct_page(turn, index).filter(|(_, w)| w.covers_file)
}

fn target_page(turn: &ActiveTurn, input: &ModelInput, index: usize) -> Option<FileBodyWindow> {
    let (out, w) = direct_page(turn, index)?;
    if w.covers_file || w.start_line.is_none() || w.end_line.is_none() {
        return None;
    }
    let (sent, _) = unique_file_review_source(&input.turn_frame, &out.call_id)?;
    (sent.ok && sent.model_content == out.model_content).then_some(w)
}

fn packed(turn: &ActiveTurn, input: &ModelInput) -> Vec<(usize, FileBodyWindow)> {
    let start = turn.project_recall.lesson_start;
    let end = turn.turn_frame.steps.len();
    if end.saturating_sub(start) > MAX_STEPS {
        return Vec::new();
    }
    let selected = selected_ranges(turn).map(|(_, v)| v).unwrap_or_default();
    let mut covered = HashSet::new();
    let mut rows = Vec::new();
    for index in (start..end).rev() {
        let Some((output, w)) = original(turn, index) else {
            continue;
        };
        if !covered.insert(w.path.clone()) {
            continue;
        }
        let Some((sent, _)) = unique_file_review_source(&input.turn_frame, &output.call_id) else {
            continue;
        };
        if sent.model_content == output.model_content {
            rows.push((index, w));
        } else if turn.project_recall.guide_reads.whole.contains(&index)
            && let Some(view) = selected
                .iter()
                .find(|v| v.path == w.path && v.revision == w.revision)
            && !view.covers_file
            && sent.metadata["range_view_projected"] == true
            && range_excerpt(output, &w, view).as_deref() == Some(&sent.model_content)
        {
            rows.push((index, view.clone()));
        }
    }
    rows
}

pub(in crate::actor::project_memory) struct NarrowedPages {
    pub pages: Vec<serde_json::Value>,
    pub nearby: Vec<GuideRange>,
}

pub(in crate::actor::project_memory) fn quoted_names(
    question: &str,
    include_symbols: bool,
) -> Option<std::collections::BTreeSet<&str>> {
    if question.len() > 4096 {
        return None;
    }
    let mut names = std::collections::BTreeSet::new();
    for (open, close) in [('"', '"'), ('`', '`'), ('“', '”')] {
        if open == '`' && !include_symbols {
            continue;
        }
        let mut tail = question;
        while let Some((_, rest)) = tail.split_once(open) {
            let Some((name, more)) = rest.split_once(close) else {
                break;
            };
            tail = more;
            if (1..=64).contains(&name.len())
                && name.starts_with(|c: char| c.is_alphabetic() || c == '_')
                && name.chars().all(|c| c.is_alphanumeric() || c == '_')
            {
                names.insert(name);
                if names.len() > 8 {
                    return None;
                }
            }
        }
    }
    (!names.is_empty()).then_some(names)
}

// One adjacent location for each unambiguous literal name. Matching a
// word (including in a comment) cannot establish its meaning or value.
fn adjacent_match(question: &str, source: &str, first: u32, last: u32) -> Option<(u32, u32)> {
    if first == 0 || first > last {
        return None;
    }
    let mut names = quoted_names(question, true)?;
    let mut nearby = Vec::new();
    for (i, line) in source.lines().enumerate() {
        let n = u32::try_from(i + 1).ok()?;
        if n > last.saturating_add(2) {
            break;
        }
        if (first..=last).contains(&n) {
            names.retain(|name| !has_word(line, name));
        } else if n >= first.saturating_sub(2) {
            nearby.push((n, line));
        }
    }
    let mut positions = std::collections::BTreeSet::new();
    for name in names {
        let mut hits = nearby.iter().filter(|(_, line)| has_word(line, name));
        if let Some((n, _)) = hits.next() {
            if hits.next().is_some() {
                return None;
            }
            positions.insert(*n);
        }
    }
    let (&lo, &hi) = (positions.first()?, positions.last()?);
    (hi - lo <= 1).then_some((lo, hi))
}

impl ActiveTurn {
    /// Recover a short quotation only from a whole page that previously
    /// reached this parent. The new quotation never supplies a read receipt.
    pub(in crate::actor::project_memory) fn earlier_lines(
        &self,
        range: &GuideRange,
        visible: &[FileBodyWindow],
    ) -> Option<(FileBodyWindow, String)> {
        let recall = &self.project_recall;
        if recall.directive_revision != Some(self.execution.directive_revision)
            || self.view_usage.selection_revision != recall.directive_revision
            || !range.valid()
            || range.end_line - range.start_line > 1
            || self
                .turn_frame
                .steps
                .len()
                .saturating_sub(recall.lesson_start)
                > MAX_STEPS
        {
            return None;
        }
        let (_, ranges) = selected_ranges(self)?;
        let target = ranges.iter().find(|p| p.path == range.path)?;
        let (output, w) = recall
            .guide_reads
            .whole
            .iter()
            .rev()
            .filter(|&&i| {
                (recall.lesson_start..self.view_usage.pressure.consumed_steps()).contains(&i)
            })
            .filter_map(|&i| original(self, i))
            .find(|(_, w)| w.path == range.path && w.revision == target.revision)?;
        if output.model_content.len() > 32 * 1024 || !range.within_original(&w) {
            return None;
        }
        let (start, end) = contiguous_display(visible, target, w.end_line?)?;
        let body = compact_whole_read(&w, &output.model_content)?;
        if adjacent_match(&self.turn_frame.user_message, &body, start, end)?
            != (range.start_line, range.end_line)
        {
            return None;
        }
        let text = body
            .lines()
            .take(range.end_line as usize)
            .skip(range.start_line as usize - 1)
            .collect::<Vec<_>>()
            .join("\n");
        if text.len() > 256
            || text.lines().count() != (range.end_line - range.start_line + 1) as usize
        {
            return None;
        }
        Some((
            FileBodyWindow {
                start_line: Some(range.start_line),
                end_line: Some(range.end_line),
                covers_file: false,
                ..w
            },
            text,
        ))
    }

    pub(in crate::actor::project_memory) fn consumed_original(
        &self,
        evidence: &TaskNoteEvidence,
    ) -> bool {
        evidence.turn_id == self.turn_id
            && evidence.tool == "fs.read"
            && evidence.ok
            && evidence.artifact_ref.is_none()
            && self.project_recall.guide_reads.whole.iter().any(|i| {
                *i >= self.project_recall.lesson_start
                    && original(self, *i).is_some_and(|(o, w)| {
                        o.call_id == evidence.call_id && evidence.observed_body.as_ref() == Some(&w)
                    })
            })
    }

    /// Describe a transition in the actual parent inputs. The complete
    /// page must have its own consumed receipt on this directive. Never
    /// infer exposure from a cached body or an offered selection.
    pub(in crate::actor::project_memory) fn narrowed_pages(
        &self,
        visible: &[FileBodyWindow],
    ) -> Option<NarrowedPages> {
        let recall = &self.project_recall;
        let previous = &self.view_usage.pressure;
        if recall.directive_revision != Some(self.execution.directive_revision)
            || self.view_usage.selection_revision != recall.directive_revision
            || previous.consumed_steps() <= recall.lesson_start
            || previous.consumed_steps() >= self.turn_frame.steps.len()
            || self
                .turn_frame
                .steps
                .len()
                .saturating_sub(recall.lesson_start)
                > MAX_STEPS
        {
            return None;
        }
        let (_, ranges) = selected_ranges(self)?;
        let mut pages = Vec::new();
        let mut nearby = Vec::new();
        for target in ranges {
            let Some(whole) = previous.previous().iter().find(|w| {
                w.covers_file
                    && w.complete
                    && w.path == target.path
                    && w.revision.is_some()
                    && w.revision == target.revision
            }) else {
                continue;
            };
            let Some((output, _)) = recall
                .guide_reads
                .whole
                .iter()
                .rev()
                .filter(|&&i| (recall.lesson_start..previous.consumed_steps()).contains(&i))
                .filter_map(|&i| original(self, i))
                .find(|(_, w)| w == whole)
            else {
                continue;
            };
            let (Some(1), Some(total)) = (whole.start_line, whole.end_line) else {
                continue;
            };
            let Some((start, end)) = contiguous_display(visible, &target, total) else {
                continue;
            };
            if output.model_content.len() <= 32 * 1024
                && let Some(text) = compact_whole_read(whole, &output.model_content)
                && let Some((start_line, end_line)) =
                    adjacent_match(&self.turn_frame.user_message, &text, start, end)
            {
                nearby.push(GuideRange {
                    path: target.path.clone(),
                    start_line,
                    end_line,
                });
            }
            pages.push(
                json!({"path":target.path,"visible":[start,end],"earlier_whole_lines":total}),
            );
            if pages.len() == 2 {
                break;
            }
        }
        (!pages.is_empty()).then_some(NarrowedPages { pages, nearby })
    }

    /// A gaps-only delegation can omit a page only when its original call
    /// reached the parent and the same body remains in the new preview.
    pub(in crate::actor) fn parent_delegation_pages(
        &self,
        input: &ModelInput,
        collect_targets: bool,
    ) -> Vec<FileBodyWindow> {
        if self.project_recall.directive_revision != Some(self.execution.directive_revision)
            || self.turn_frame.user_message != input.turn_frame.user_message
            || self
                .turn_frame
                .steps
                .len()
                .saturating_sub(self.project_recall.lesson_start)
                > MAX_STEPS
        {
            return Vec::new();
        }
        let mut pages: Vec<_> = packed(self, input)
            .into_iter()
            .filter_map(|(index, w)| {
                (w.covers_file
                    && self.project_recall.guide_reads.whole.contains(&index)
                    && self.view_usage.pressure.previous().contains(&w))
                .then_some(w)
            })
            .collect();
        if collect_targets {
            pages.extend(
                self.project_recall
                    .guide_reads
                    .targets
                    .iter()
                    .filter(|i| **i >= self.project_recall.lesson_start)
                    .filter_map(|i| target_page(self, input, *i))
                    .filter(|w| self.view_usage.pressure.previous().contains(w)),
            );
        }
        pages
    }

    pub(in crate::actor) fn stage_guide_reads(
        &mut self,
        operation: OperationId,
        input: &ModelInput,
    ) {
        self.project_recall.guide_reads.excerpts.clear();
        self.project_recall.guide_reads.targets.clear();
        let reads = packed(self, input);
        let start = self.project_recall.lesson_start;
        let end = self.turn_frame.steps.len();
        let targets = if end.saturating_sub(start) <= MAX_STEPS
            && self.turn_frame.user_message == input.turn_frame.user_message
            && input.tool_schemas.iter().any(|s| {
                s.name == agent_contracts::RESEARCH_REQUEST_TOOL
                    && s.input_schema["properties"].get("review").is_some()
            }) {
            (start..end)
                .filter_map(|i| target_page(self, input, i).map(|w| (i, w)))
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        self.project_recall.guide_reads.pending =
            (!reads.is_empty() || !targets.is_empty()).then(|| {
                Box::new(Packed {
                    operation,
                    revision: self.execution.directive_revision,
                    reads,
                    targets,
                })
            });
    }

    pub(in crate::actor::project_memory) fn consume_guide_reads(&mut self, op: OperationId) {
        let ledger = &mut self.project_recall.guide_reads;
        let Some(entry) = ledger.pending.take() else {
            return;
        };
        if entry.operation != op || entry.revision != self.execution.directive_revision {
            return;
        }
        for (index, window) in entry.targets {
            if self.view_usage.pressure.previous().contains(&window) {
                ledger.targets.push(index);
            }
        }
        for (index, w) in entry.reads {
            if !self.view_usage.pressure.previous().contains(&w) {
                continue;
            }
            if w.covers_file {
                if !ledger.whole.contains(&index) {
                    ledger.whole.push(index);
                }
            } else {
                ledger.excerpts.push((index, w));
            }
        }
    }

    pub(in crate::actor) fn visible_guide_excerpt(
        &self,
        source: &TaskNoteEvidence,
        range: &GuideRange,
    ) -> bool {
        if self.project_recall.directive_revision != Some(self.execution.directive_revision) {
            return false;
        }
        self.project_recall
            .guide_reads
            .excerpts
            .iter()
            .any(|(index, current)| {
                let Some((output, w)) = original(self, *index) else {
                    return false;
                };
                output.call_id == source.call_id
                    && source.observed_body.as_ref() == Some(&w)
                    && self.project_recall.guide_reads.whole.contains(index)
                    && self.view_usage.pressure.previous().contains(current)
                    && range.path == current.path
                    && current.revision == w.revision
                    && current.complete
                    && current.start_line.is_some_and(|x| x <= range.start_line)
                    && current.end_line.is_some_and(|x| x >= range.end_line)
            })
    }
}

/// Do not span a hole between excerpts, or collapse multiple revisions
/// into a claim of contiguous coverage.
fn contiguous_display(
    visible: &[FileBodyWindow],
    target: &FileBodyWindow,
    total: u32,
) -> Option<(u32, u32)> {
    if target.revision.is_none() || !target.complete || target.covers_file {
        return None;
    }
    let mut first = u32::MAX;
    let mut last = 0;
    for w in visible.iter().filter(|w| w.path == target.path) {
        if w.covers_file || w.revision != target.revision {
            return None;
        }
        // A shortened reference to an earlier copy can coexist with
        // the actual read. As in the consumed windows, it contributes
        // no lines and cannot bridge gaps between complete excerpts.
        if !w.complete {
            continue;
        }
        let (a, b) = (w.start_line?, w.end_line?);
        if a == 0 || a > b || b > total {
            return None;
        }
        first = first.min(a);
        last = last.max(b);
    }
    if first > target.start_line? || last < target.end_line? || (first == 1 && last == total) {
        return None;
    }
    visible_body_windows_cover(
        visible,
        &target.path,
        target.revision.as_deref(),
        Some(first),
        Some(last),
    )
    .then_some((first, last))
}

/// Reconstruct only for an explicit selected-line proposal. The code
/// creating the proposal examines just the selected ranges.
pub(in crate::actor::project_memory) fn selected_pages(
    turn: &ActiveTurn,
    input: &ModelInput,
    visible: &[FileBodyWindow],
    windows: &[FileBodyWindow],
) -> Option<Pages> {
    let mut pages = Pages::new();
    let packed = packed(turn, input);
    for wanted in windows {
        let (index, _) = packed.iter().find(|(_, shown)| {
            shown.path == wanted.path
                && shown.revision == wanted.revision
                && (shown.covers_file || shown == wanted)
                && visible.contains(shown)
        })?;
        let (output, w) = original(turn, *index)?;
        let body = compact_whole_read(&w, &output.model_content)?;
        if body.len() > 8192 {
            return None;
        }
        pages.insert(w.path, body);
    }
    Some(pages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unambiguous_nearby_quoted_name_outside_the_display_is_a_lead() {
        let source = "lane\nroute_id\nrun\nalert\ntimeout\nzone\nnext\n";
        assert_eq!(
            adjacent_match("show \"timeout\"", source, 3, 4),
            Some((5, 5))
        );
        assert_eq!(
            adjacent_match("check `route_id`", source, 3, 4),
            Some((2, 2))
        );
        assert_eq!(adjacent_match("check “zone”", source, 3, 4), Some((6, 6)));
        assert_eq!(
            adjacent_match("check “zone” and `timeout`", source, 3, 4),
            Some((5, 6))
        );
        assert_eq!(
            adjacent_match("`route_id` and `lane`", source, 3, 4),
            Some((1, 2))
        );
        for q in [
            "timeout",
            "\"route\"",
            "\"timeout",
            "\"next\"",
            "`run`",
            "`lane` `zone`",
        ] {
            assert_eq!(adjacent_match(q, source, 3, 4), None);
        }
        assert_eq!(adjacent_match("`lane`", "lane\na\nlane", 1, 2), None);
        assert_eq!(adjacent_match("`lane`", "a\nlane\nlane", 1, 1), None);
    }

    #[test]
    fn an_excerpt_cannot_hide_a_hole_or_a_stale_version() {
        let page = |a, b| FileBodyWindow {
            path: "a".into(),
            revision: Some("a".repeat(64)),
            start_line: Some(a),
            end_line: Some(b),
            complete: true,
            covers_file: false,
        };
        let target = page(3, 4);
        let reference = FileBodyWindow {
            complete: false,
            ..page(1, 20)
        };
        assert_eq!(
            contiguous_display(&[reference.clone(), page(3, 5)], &target, 20),
            Some((3, 5))
        );
        assert_eq!(
            contiguous_display(&[page(4, 5), page(2, 3)], &target, 20),
            Some((2, 5))
        );
        for pages in [
            vec![reference.clone(), page(3, 4), page(6, 7)],
            vec![
                FileBodyWindow {
                    revision: Some("b".repeat(64)),
                    ..reference
                },
                page(3, 5),
            ],
            vec![page(3, 4), page(6, 7)],
            vec![page(2, 3)],
            vec![page(1, 20)],
            vec![page(1, 21)],
            vec![FileBodyWindow {
                complete: false,
                ..page(3, 4)
            }],
            vec![FileBodyWindow {
                revision: Some("b".repeat(64)),
                ..page(3, 4)
            }],
            vec![FileBodyWindow {
                covers_file: true,
                ..page(3, 4)
            }],
        ] {
            assert!(contiguous_display(&pages, &target, 20).is_none());
        }
    }
}
