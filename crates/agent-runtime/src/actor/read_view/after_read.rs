//! An explicit background preference becomes actionable only after the
//! parent has consumed this complete native read. The current exchange
//! stays intact. Store window identities only, never a second file body.
use super::{ActiveTurn, FileBodyWindow, LIMIT, TurnFrameStep, accepted_window, ranges, selection};
use crate::actor::evidence_review::unique_file_review_source;
use agent_contracts::{ModelInput, OperationId, ToolResultDisposition};

struct Page {
    at: usize,
    window: FileBodyWindow,
}

struct Pending {
    op: OperationId,
    revision: u64,
    through: usize,
    candidates: Vec<Page>,
    replaced: Vec<usize>,
}

#[derive(Default)]
pub(in crate::actor) struct BackgroundReads {
    acknowledged: Vec<Page>,
    staged: Option<Pending>,
}

impl BackgroundReads {
    pub(super) fn matches(&self, index: usize, w: &FileBodyWindow) -> bool {
        self.acknowledged
            .iter()
            .any(|p| p.at == index && &p.window == w)
    }

    pub(super) fn windows(&self) -> impl Iterator<Item = &FileBodyWindow> {
        self.acknowledged.iter().map(|p| &p.window)
    }

    fn consume(
        &mut self,
        op: OperationId,
        revision: u64,
        through: usize,
        visible: &[FileBodyWindow],
    ) {
        let Some(staged) = self.staged.take() else {
            return;
        };
        if staged.op != op || staged.revision != revision || staged.through != through {
            return;
        }
        self.acknowledged
            .retain(|p| !staged.replaced.contains(&p.at));
        for p in staged.candidates {
            if visible.contains(&p.window)
                && self.acknowledged.len() < LIMIT
                && !self
                    .acknowledged
                    .iter()
                    .any(|prev| prev.window.path == p.window.path)
            {
                self.acknowledged.push(p);
            }
        }
    }
}

impl ActiveTurn {
    pub(in crate::actor) fn stage_background(&mut self, op: OperationId, input: &ModelInput) {
        self.view_usage.background.staged = None;
        let revision = self.execution.directive_revision;
        if self.view_usage.selection_revision != Some(revision)
            || self.turn_frame.user_message != input.turn_frame.user_message
        {
            return;
        }
        let Some((selected, focus)) = ranges::active(self) else {
            return;
        };
        let steps = &self.turn_frame.steps;
        let from = self.view_usage.pressure.consumed_steps();
        let Some(
            [
                TurnFrameStep::AssistantToolCalls { calls, .. },
                results @ ..,
            ],
        ) = steps.get(from..)
        else {
            return;
        };
        if calls.is_empty()
            || calls.len() > LIMIT
            || calls.len() != results.len()
            || selected >= steps.len()
            || !calls.iter().all(|c| c.name == "fs.read")
            || !self.tool_surface.as_ref().is_some_and(|s| {
                s.specs.iter().any(|spec| {
                    spec.name == "fs.read"
                        && spec.input_schema["properties"]["context"]["enum"]
                            .as_array()
                            .is_some_and(|a| a.iter().any(|v| v == "background"))
                })
            })
        {
            return;
        }
        // A subsequent read of a path takes precedence over a prior
        // optional preference, including when the newer read is full.
        let replaced = self
            .view_usage
            .background
            .acknowledged
            .iter()
            .filter(|prev| {
                calls
                    .iter()
                    .any(|c| c.arguments["path"] == prev.window.path)
            })
            .map(|p| p.at)
            .collect::<Vec<_>>();
        let explicit = selection::background(self);
        let capacity = LIMIT.saturating_sub(
            focus.len() + explicit.len() + self.view_usage.background.acknowledged.len()
                - replaced.len(),
        );
        let mut candidates = vec![];
        for (i, step) in results.iter().enumerate() {
            if candidates.len() == capacity {
                break;
            }
            let TurnFrameStep::ToolResult {
                output,
                disposition: ToolResultDisposition::PersistObservation,
                ..
            } = step
            else {
                continue;
            };
            let Some(w) = accepted_window(step) else {
                continue;
            };
            if !w.complete
                || !w.covers_file
                || !ranges::current(&self.execution, &w)
                || output.artifact_ref.is_some()
                || focus.iter().chain(&explicit).any(|p| p.path == w.path)
                || !calls.iter().any(|c| {
                    c.id == output.call_id
                        && c.arguments["path"] == w.path
                        && c.arguments["context"] == "background"
                })
                || calls
                    .iter()
                    .filter(|c| c.arguments["path"] == w.path)
                    .count()
                    != 1
                || unique_file_review_source(&self.turn_frame, &output.call_id).is_none()
                || !unique_file_review_source(&input.turn_frame, &output.call_id)
                    .is_some_and(|(sent, _)| sent.ok && sent.model_content == output.model_content)
            {
                continue;
            }
            candidates.push(Page {
                at: from + 1 + i,
                window: w,
            });
        }
        if !candidates.is_empty() || !replaced.is_empty() {
            self.view_usage.background.staged = Some(Pending {
                op,
                revision,
                through: steps.len(),
                replaced,
                candidates,
            });
        }
    }

    pub(in crate::actor) fn acknowledge_background(&mut self, op: OperationId) {
        self.view_usage.background.consume(
            op,
            self.execution.directive_revision,
            self.turn_frame.steps.len(),
            self.view_usage.pressure.previous(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn held(id: OperationId, w: &FileBodyWindow) -> BackgroundReads {
        BackgroundReads {
            acknowledged: vec![],
            staged: Some(Pending {
                op: id,
                revision: 1,
                through: 7,
                replaced: vec![],
                candidates: vec![Page {
                    at: 6,
                    window: w.clone(),
                }],
            }),
        }
    }
    #[test]
    fn guide_background_requires_the_exact_ack_and_is_one_shot() {
        let op = OperationId::new();
        let w = FileBodyWindow {
            path: "aux.log".into(),
            revision: Some("a".repeat(64)),
            start_line: Some(1),
            end_line: Some(8),
            complete: true,
            covers_file: true,
        };
        for (sent, rev, through) in [(OperationId::new(), 1, 7), (op, 2, 7), (op, 1, 9)] {
            let mut v = held(op, &w);
            v.consume(sent, rev, through, std::slice::from_ref(&w));
            v.consume(op, 1, 7, std::slice::from_ref(&w));
            assert_eq!(v.windows().count(), 0);
        }
        for altered in [
            FileBodyWindow {
                revision: Some("b".repeat(64)),
                ..w.clone()
            },
            FileBodyWindow {
                end_line: Some(7),
                covers_file: false,
                ..w.clone()
            },
        ] {
            let mut v = held(op, &w);
            v.consume(op, 1, 7, &[altered]);
            assert_eq!(v.windows().count(), 0);
        }
        let mut v = held(op, &w);
        v.consume(op, 1, 7, std::slice::from_ref(&w));
        assert!(v.matches(6, &w));
        assert!(!v.matches(7, &w));
    }
}
