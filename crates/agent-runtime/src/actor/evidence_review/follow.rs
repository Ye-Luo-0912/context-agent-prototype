//! The original reviewer is consumed once. An open question can be
//! reprojected after a matching native read, never replayed as a new review.
use super::*;
use agent_contracts::{ArgumentDigest, ResourceFreshness, ToolOperationIdentity};
use serde_json::Value;

const MAX_REREADS: usize = 2;
const CHOICE: &str = "review_fields";

pub(super) struct Focus {
    task: TaskId,
    child: OperationId,
    question: ContentDigest,
    draft_at: usize,
    fields: Vec<usize>,
    narrowed: bool,
    reads: usize,
    phase: Phase,
}

enum Phase {
    Packed(OperationId),
    Consumed,
    Read,
}

impl Focus {
    fn basis<'a>(&self, turn: &'a ActiveTurn, task: Option<TaskId>) -> Option<&'a ReviewBasis> {
        let (child, basis) = turn.evidence_review.started.as_ref()?;
        (task == Some(self.task)
            && *child == self.child
            && basis.is_derivation()
            && turn.execution.directive_revision == basis.directive_revision
            && ContentDigest::sha256_bytes(turn.turn_frame.user_message.as_bytes())
                == self.question)
            .then_some(basis)
    }
}

fn selection(current: &[usize], choice: Option<&Value>, offered: bool) -> Option<Vec<usize>> {
    let Some(choice) = choice else {
        return Some(current.to_vec());
    };
    let items = choice.as_array()?;
    if !offered || items.is_empty() || items.len() > current.len() {
        return None;
    }
    let mut selected = Vec::new();
    for item in items {
        let index = usize::try_from(item.as_u64()?).ok()?;
        if !current.contains(&index) || selected.contains(&index) {
            return None;
        }
        selected.push(index);
    }
    Some(selected)
}

impl ActiveTurn {
    /// Install only on dispatch, never from a pricing pass. A decision
    /// without the projection ends the chain even when it issues a read.
    pub(in crate::actor) fn pack_review_focus(
        &mut self,
        task: Option<TaskId>,
        op: OperationId,
        opened: Option<Vec<usize>>,
        continued: bool,
    ) {
        let state = &mut self.evidence_review;
        let previous = state.follow.take();
        if continued {
            state.follow = previous.map(|mut focus| {
                focus.phase = Phase::Packed(op);
                focus
            });
        } else if let (Some(task), Some(fields), Some((child, basis)), Some(draft_at)) = (
            task,
            opened,
            state.started.as_ref(),
            self.turn_frame.steps.len().checked_sub(1),
        ) && basis.is_derivation()
            && !fields.is_empty()
        {
            state.follow = Some(Focus {
                task,
                child: *child,
                question: ContentDigest::sha256_bytes(self.turn_frame.user_message.as_bytes()),
                draft_at,
                fields,
                reads: 0,
                phase: Phase::Packed(op),
                narrowed: false,
            });
        }
    }

    pub(in crate::actor) fn consume_review_focus(&mut self, op: OperationId) {
        if let Some(focus) = &mut self.evidence_review.follow
            && matches!(focus.phase,Phase::Packed(id) if id==op)
        {
            focus.phase = Phase::Consumed;
        }
    }
}

impl RuntimeActor {
    /// Take a choice only from the exact admitted call, not the model text,
    /// tool output metadata, an unrelated tool or another call in a batch.
    pub(in crate::actor) fn observe_focus_read(
        &mut self,
        output: &ToolOutput,
        id: Option<&ToolOperationIdentity>,
        persist: bool,
    ) {
        let Some(turn) = self.state.turn.as_mut() else {
            return;
        };
        let Some(mut focus) = turn.evidence_review.follow.take() else {
            return;
        };
        let Some(id) = id else {
            return;
        };
        if !persist
            || !output.ok
            || !matches!(focus.phase, Phase::Consumed)
            || focus.reads >= MAX_REREADS
            || id.task_id != Some(focus.task)
            || self.state.task_id != id.task_id
            || id.turn_id != turn.turn_id
            || id.generation != self.state.generation
            || id.run_id != self.core.run_id()
            || super::super::tools::require_admitted_tool_result("fs.read", output, Some(id))
                .is_err()
        {
            return;
        }
        let Some(basis) = focus.basis(turn, id.task_id) else {
            return;
        };
        let Some(TurnFrameStep::AssistantToolCalls {
            calls,
            response_state: None,
            ..
        }) = turn.turn_frame.steps.last()
        else {
            return;
        };
        let [call] = calls.as_slice() else {
            return;
        };
        if turn.turn_frame.steps.len() != focus.draft_at + 2 + 2 * focus.reads
            || call.name != "fs.read"
            || call.id != id.call_id
            || ArgumentDigest::from_json(&call.arguments) != id.argument_digest
        {
            return;
        }
        let Some(page) = output
            .native_execution_facts()
            .and_then(|facts| admitted_file_window(output, &facts))
        else {
            return;
        };
        if !basis
            .pages()
            .any(|w| crate::execution::body_cache::covers_read_window(w, &page))
        {
            return;
        }
        let offered = turn.tool_surface.as_ref().is_some_and(|s| {
            s.specs.iter().any(|spec| {
                spec.name == "fs.read" && spec.input_schema["properties"].get(CHOICE).is_some()
            })
        });
        let Some(fields) = selection(&focus.fields, call.arguments.get(CHOICE), offered) else {
            return;
        };
        focus.fields = fields;
        focus.narrowed |= call.arguments.get(CHOICE).is_some();
        focus.reads += 1;
        focus.phase = Phase::Read;
        turn.evidence_review.follow = Some(focus);
    }

    /// The follow-up may only remove the same standalone, provisional draft
    /// from the temporary parent view. All original read exchanges must fit.
    pub(in crate::actor) async fn review_followup(
        &self,
        input: &ModelInput,
        visible: &[FileBodyWindow],
    ) -> Option<(usize, Vec<ModelMessage>, Vec<FileBodyWindow>)> {
        let turn = self.state.turn.as_ref()?;
        let state = &turn.evidence_review;
        let focus = state.follow.as_ref()?;
        let basis = focus.basis(turn, self.state.task_id)?;
        let frame = &input.turn_frame;
        if !matches!(focus.phase, Phase::Read)
            || frame.user_message != turn.turn_frame.user_message
            || frame.steps.len() != turn.turn_frame.steps.len()
            || frame.steps.len() != focus.draft_at + 1 + 2 * focus.reads
            || frame.steps.iter().any(|s| {
                matches!(
                    s,
                    TurnFrameStep::AssistantToolCalls {
                        response_state: Some(_),
                        ..
                    }
                )
            })
        {
            return None;
        }
        let TurnFrameStep::AssistantToolCalls { calls, content, .. } =
            frame.steps.get(focus.draft_at)?
        else {
            return None;
        };
        if !calls.is_empty() || ContentDigest::sha256_bytes(content.as_bytes()) != basis.digest {
            return None;
        }
        for w in basis.pages() {
            if !visible.contains(w)
                || !turn.execution.fact_for(&w.path).is_some_and(|f| {
                    f.freshness == ResourceFreshness::Fresh
                        && Some(&f.digest) == w.revision.as_ref()
                })
            {
                return None;
            }
        }
        for (original, packed) in turn.turn_frame.steps.iter().zip(&frame.steps) {
            if let TurnFrameStep::ToolResult { output, .. } = original {
                let TurnFrameStep::ToolResult { output: sent, .. } = packed else {
                    return None;
                };
                if output.call_id != sent.call_id || output.model_content != sent.model_content {
                    return None;
                }
            }
        }
        let note = state.links.as_ref()?.focused(
            content,
            &state.derivation.as_ref()?.targets,
            &focus.fields,
            !focus.narrowed,
        )?;
        if !self.unconfirmed_pages(basis).await.is_empty() {
            return None;
        }
        Some((focus.draft_at, note, basis.pages().cloned().collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn only_the_consumed_parent_can_continue_the_same_question() {
        let mut turn = crate::actor::edit_attempt_tests::turn_with_fact(
            "x.py",
            "v1",
            ResourceFreshness::Fresh,
        );
        let owner = Some(TaskId::new());
        let parent = OperationId::new();
        let child = OperationId::new();
        turn.evidence_review
            .set_started_for_test(child, "read", "review.numeric.derive", "");
        let basis = &mut turn.evidence_review.started.as_mut().unwrap().1;
        basis.directive_revision = turn.execution.directive_revision;
        basis.file = Some(FileBodyWindow {
            path: "x.py".into(),
            revision: Some("v1".into()),
            complete: true,
            covers_file: true,
            start_line: Some(1),
            end_line: Some(2),
        });
        turn.turn_frame
            .steps
            .push(TurnFrameStep::AssistantToolCalls {
                calls: vec![],
                content: "{}".into(),
                response_state: None,
            });
        turn.pack_review_focus(owner, parent, Some(vec![3]), false);
        turn.consume_review_focus(OperationId::new());
        assert!(matches!(
            turn.evidence_review.follow.as_ref().unwrap().phase,
            Phase::Packed(_)
        ));
        turn.consume_review_focus(parent);
        let focus = turn.evidence_review.follow.as_ref().unwrap();
        assert!(matches!(focus.phase, Phase::Consumed));
        assert!(focus.basis(&turn, owner).is_some());
        assert!(focus.basis(&turn, Some(TaskId::new())).is_none());
        turn.execution.directive_revision += 1;
        assert!(focus.basis(&turn, owner).is_none());
        turn.execution.directive_revision -= 1;
        turn.turn_frame.user_message.push_str(" changed");
        assert!(focus.basis(&turn, owner).is_none());
        turn.pack_review_focus(owner, OperationId::new(), None, false);
        assert!(turn.evidence_review.follow.is_none());
    }

    #[test]
    fn narrowing_requires_a_unique_offered_subset_and_cannot_revive_fields() {
        let open = [3, 5, 7];
        assert_eq!(selection(&open, None, false), Some(open.to_vec()));
        assert_eq!(
            selection(&open, Some(&json!([7, 3])), true),
            Some(vec![7, 3])
        );
        for v in [
            json!([]),
            json!([7, 7]),
            json!([1]),
            json!([0]),
            json!([3.2]),
            json!("5"),
        ] {
            assert_eq!(selection(&open, Some(&v), true), None);
        }
        assert!(selection(&open, Some(&json!([3])), false).is_none());
        assert!(selection(&[7, 3], Some(&json!([5])), true).is_none());
    }
}
