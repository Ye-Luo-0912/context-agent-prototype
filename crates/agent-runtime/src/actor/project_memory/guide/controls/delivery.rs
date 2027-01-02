//! A model may attach a draft only to a displayed, one-use read trial
//! action. The answer and the measured work have separate commit gates.
use super::*;
use agent_contracts::{GuideLearningAction as Action, GuideTrialEdit};

pub(in crate::actor::project_memory) struct Delivery {
    edit: GuideTrialEdit,
    owner: TaskId,
    directive: u64,
    through: usize,
    submitted: bool,
    awaiting: Option<OperationId>,
    acknowledged: bool,
}

impl RuntimeActor {
    pub(in crate::actor) fn offer_trial_draft(&self) -> bool {
        self.services.learning_review()
            && self.guide_reply_available()
            && self.state.turn.as_ref().is_some_and(|t| {
                t.trial_round() == Some(2)
                    && t.project_recall.lesson_start.checked_add(2)
                        == Some(t.turn_frame.steps.len())
                    && management::bare_list(t).is_some()
            })
    }

    pub(super) fn add_trial_review(
        &self,
        rows: &[(String, Sample)],
        specs: &[ToolSpec],
        offered: &mut [TrialOption],
        options: &mut [serde_json::Value],
    ) {
        let (Some(turn), Some((_, profile))) = (&self.state.turn, self.services.effort_profile())
        else {
            return;
        };
        let pair = self.offer_trial_draft()
            && specs.iter().any(|s| {
                includes_trial_actions(s)
                    && s.input_schema["properties"]["reply"]["type"] == "string"
            });
        let notes = &turn.execution.task_notes;
        for (entry, item) in offered.iter_mut().zip(options) {
            let (_, sample) = &rows[entry.index];
            if pair {
                entry.reply_with = match entry.menu.prior {
                    Some(p)
                        if matches!(
                            p.action,
                            Action::TestNamedFirst | Action::TestBatchRelated
                        ) =>
                    {
                        Some(Action::WithdrawTrial)
                    }
                    None if entry.batch => Some(if entry.menu.named() {
                        Action::TestNamedFirst
                    } else {
                        Action::TestBatchRelated
                    }),
                    _ => None,
                };
                if let Some(action) = entry.reply_with {
                    item["reply_with"] = json!(action);
                }
            }
            let key = sample.key;
            let study = Study::new(
                sample.owner,
                key,
                notes.outcomes_for(key),
                self.state
                    .tasks
                    .list_records()
                    .iter()
                    .rev()
                    .filter(|r| r.id != sample.owner)
                    .map(|r| (r.id, r.resume.task_notes.shared_outcomes(key))),
            );
            if let Some(cost) = study.decision_balance(sample.owner, profile) {
                item["decision_balance"] = json!(cost);
            }
        }
    }
}

impl ActiveTurn {
    /// A reopened autonomous task continues its decision counter. Price
    /// this directive from its first actual round, never from task zero.
    fn trial_round(&self) -> Option<u8> {
        let first = self.project_recall.first_round;
        if first == 0 {
            return None;
        }
        u8::try_from(self.model_round.checked_sub(first)?.checked_add(1)?).ok()
    }

    /// Called only after the durable task.notes receipt, before exposing
    /// the result to the model. A later turn cannot inherit this binding.
    pub(in crate::actor) fn begin_trial_accounting(
        &mut self,
        change: &Change,
        identity: &ToolOperationIdentity,
    ) -> bool {
        let Some(edit) = change.trial else {
            return false;
        };
        let Some(offer) = self.project_recall.learning_controls.as_ref() else {
            return false;
        };
        if !offer.consumed
            || self.trial_round() != Some(2)
            || offer.revision != self.execution.directive_revision
            || self.project_recall.directive_revision != Some(offer.revision)
            || self.project_recall.lesson_start.checked_add(2) != Some(offer.through)
            || edit.id != identity.operation_id
            || Some(change.sample.owner) != identity.task_id
            || identity.turn_id != self.turn_id
        {
            return false;
        }
        let Some([TurnFrameStep::AssistantToolCalls { calls, .. }]) =
            self.turn_frame.steps.get(offer.through..)
        else {
            return false;
        };
        let [call] = calls.as_slice() else {
            return false;
        };
        let Ok(TaskNoteRequest::ManageLearning {
            action,
            candidate,
            reply,
            ..
        }) = TaskNoteRequest::from_tool_arguments(&call.arguments)
        else {
            return false;
        };
        if call.id != identity.call_id
            || call.name != "task.notes"
            || ArgumentDigest::from_json(&call.arguments) != identity.argument_digest
            || action != change.action
        {
            return false;
        }
        let Some(row) = offer
            .rows
            .iter()
            .position(|(c, s)| *c == candidate && *s == change.sample)
        else {
            return false;
        };
        let Some(entry) = offer.trials.iter().find(|e| e.accepts(row, action)) else {
            return false;
        };
        if !matches!(action, Action::TestNamedFirst | Action::TestBatchRelated)
            && !(action == Action::WithdrawTrial
                && entry.menu.prior.is_some_and(|p| {
                    matches!(p.action, Action::TestNamedFirst | Action::TestBatchRelated)
                }))
        {
            return false;
        }
        self.project_recall.trial_delivery = Some(Box::new(Delivery {
            edit,
            owner: change.sample.owner,
            directive: offer.revision,
            through: offer.through + 2,
            submitted: false,
            awaiting: None,
            acknowledged: false,
        }));
        reply.is_some() && entry.reply_with == Some(action)
    }

    pub(in crate::actor) fn submit_trial_answer(&mut self, id: OperationId) -> Option<()> {
        if self.trial_round() != Some(2) {
            return None;
        }
        let v = self.project_recall.trial_delivery.as_mut()?;
        if v.edit.id != id
            || v.submitted
            || v.through != self.turn_frame.steps.len()
            || v.directive != self.execution.directive_revision
        {
            return None;
        }
        v.submitted = true;
        Some(())
    }

    pub(super) fn stage_trial_closeout(&mut self, id: OperationId) {
        let round = self.trial_round();
        if let Some(v) = self.project_recall.trial_delivery.as_mut() {
            v.acknowledged = false;
            v.awaiting =
                (round == Some(3) && !v.submitted && v.through == self.turn_frame.steps.len())
                    .then_some(id);
        }
    }

    pub(super) fn acknowledge_trial_closeout(&mut self, id: OperationId) {
        if let Some(v) = self.project_recall.trial_delivery.as_mut() {
            v.acknowledged = v.awaiting.take() == Some(id);
        }
    }

    pub(in crate::actor::project_memory) fn record_trial_delivery(
        &mut self,
        owner: Option<TaskId>,
    ) {
        let Some(v) = self.project_recall.trial_delivery.take() else {
            return;
        };
        let Some(decisions) = self.trial_round() else {
            return;
        };
        if self.turn_state != TurnState::Committed
            || !self.nonempty_reply_emitted
            || Some(v.owner) != owner
            || self.execution.directive_revision != v.directive
            || self.project_recall.directive_revision != Some(v.directive)
            || self.turn_frame.steps.len() != v.through
            || !matches!(
                (decisions, v.submitted, v.acknowledged),
                (2, true, false) | (3, false, true)
            )
        {
            return;
        }
        let [
            TurnFrameStep::AssistantToolCalls { calls, .. },
            TurnFrameStep::ToolResult { output, .. },
        ] = &self.turn_frame.steps[v.through - 2..]
        else {
            return;
        };
        if !matches!(calls.as_slice(),[c] if c.id==output.call_id && c.name=="task.notes" && output.tool_name==c.name && output.ok)
        {
            return;
        }
        self.execution
            .task_notes
            .guide_outcomes
            .record_read_trial_charge(v.owner, v.edit, self.turn_id, decisions);
    }
}
