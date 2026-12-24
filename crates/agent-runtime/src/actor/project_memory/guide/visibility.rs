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

impl ActiveTurn {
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
