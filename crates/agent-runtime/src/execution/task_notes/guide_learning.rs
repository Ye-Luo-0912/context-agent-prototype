//! Active participation in route comparisons, owned by the contributing
//! task. Controls are separate from guide preferences and survive the
//! rolling observation window. They never change the public head.
use super::*;
use agent_contracts::GuideLearningAction;
use guide_outcomes::methods::calibration::lessons;
use observations::Key;

const MAX_HOLDS: usize = 8;
static NO_VISITS: guide_history::History = guide_history::History(VecDeque::new());
static NO_OUTCOMES: guide_outcomes::History = guide_outcomes::History(VecDeque::new());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    Local,
    Paused,
    Forgotten,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Hold {
    owner: TaskId,
    key: Key,
    state: State,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Holds(Vec<Hold>);

impl Holds {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn paused(&self, key: Key) -> bool {
        self.0
            .iter()
            .any(|h| h.key == key && h.state != State::Local)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sample {
    pub owner: TaskId,
    pub key: Key,
    pub visits: u8,
    pub guide: u8,
    pub direct: u8,
    pub independent: u8,
    pub results: [u8; 4],
    pub state: Option<State>,
}

impl Sample {
    pub(crate) fn replies(self) -> u8 {
        self.guide + self.direct + self.independent
    }
}

pub(crate) struct Change {
    pub sample: Sample,
    pub action: GuideLearningAction,
    pub trial: Option<agent_contracts::GuideTrialEdit>,
    pub method: Option<agent_contracts::GuideMethodEdit>,
    pub method_decision: Option<agent_contracts::GuideMethodDecision>,
    pub method_control: Option<agent_contracts::GuideMethodControl>,
    pub method_review: Option<agent_contracts::GuideMethodReview>,
    pub strategy: Option<agent_contracts::GuideStrategyEdit>,
    pub verify_check: Option<guide_outcomes::results::Check>,
    pub verify_inputs: Option<ContentDigest>,
    pub verify_rule: Option<Box<lessons::Sources>>,
    holds: Holds,
    history: guide_history::History,
    outcomes: guide_outcomes::History,
}

impl Change {
    pub(crate) fn install(&self, notes: &mut TaskNotes) {
        notes.guide_learning = self.holds.clone();
        notes.guide_history = self.history.clone();
        notes.guide_outcomes = self.outcomes.clone();
        if self.action == GuideLearningAction::Forget {
            notes.guide_reviews.0.retain(|r| r.key != self.sample.key);
        }
    }
}

impl TaskNotes {
    pub(super) fn validate_learning(&self, owner: Option<TaskId>) -> Result<(), String> {
        let mut seen = Vec::new();
        if self.guide_learning.0.len() > MAX_HOLDS {
            return Err("too many guide learning controls".into());
        }
        for hold in &self.guide_learning.0 {
            if hold.owner.0.is_nil()
                || owner.is_some_and(|id| id != hold.owner)
                || hold.key.revision == 0
                || seen.contains(&hold.key)
                || hold.state == State::Forgotten
                    && (self.guide_history.0.iter().any(|v| v.key == hold.key)
                        || self.guide_reviews.0.iter().any(|v| v.key == hold.key)
                        || self.guide_outcomes.0.iter().any(|v| v.key == hold.key))
            {
                return Err("invalid guide learning control".into());
            }
            seen.push(hold.key);
        }
        Ok(())
    }

    // Preserve task order and the original scan bound even when a task
    // opted out. Skipping a task would pull older records into the vote.
    pub(crate) fn shared_visits(&self, key: Key) -> &guide_history::History {
        if self.guide_learning.0.iter().any(|h| h.key == key) {
            &NO_VISITS
        } else {
            &self.guide_history
        }
    }

    pub(crate) fn shared_outcomes(&self, key: Key) -> &guide_outcomes::History {
        if self.guide_learning.0.iter().any(|h| h.key == key) {
            &NO_OUTCOMES
        } else {
            &self.guide_outcomes
        }
    }

    pub(crate) fn shared_reviews(
        &self,
        key: Key,
    ) -> Option<&guide_outcomes::methods::calibration::Reviews> {
        (!self.guide_learning.0.iter().any(|h| h.key == key)).then_some(&self.guide_reviews)
    }
    pub(crate) fn visits_for(&self, key: Key) -> &guide_history::History {
        if self.guide_learning.paused(key) {
            &NO_VISITS
        } else {
            &self.guide_history
        }
    }

    pub(crate) fn outcomes_for(&self, key: Key) -> &guide_outcomes::History {
        if self.guide_learning.paused(key) {
            &NO_OUTCOMES
        } else {
            &self.guide_outcomes
        }
    }

    /// At most eight holds, eight ordinary replies, two reviewed replies
    /// and eight visits. Even a
    /// withdrawn publication can have local records to forget or resume.
    pub(crate) fn samples(&self, owner: TaskId) -> Vec<Sample> {
        let mut rows: Vec<Sample> = Vec::new();
        let keys = self
            .guide_learning
            .0
            .iter()
            .filter(|h| h.owner == owner)
            .map(|h| h.key)
            .chain(
                self.guide_outcomes
                    .0
                    .iter()
                    .rev()
                    .filter(|v| v.owner == owner)
                    .map(|v| v.key),
            )
            .chain(
                self.guide_reviews
                    .0
                    .iter()
                    .rev()
                    .filter(|v| v.owner == owner)
                    .map(|v| v.key),
            )
            .chain(
                self.guide_history
                    .0
                    .iter()
                    .rev()
                    .filter(|v| v.owner == owner)
                    .map(|v| v.key),
            );
        for key in keys {
            if rows.iter().any(|r| r.key == key) {
                continue;
            }
            let hold = self
                .guide_learning
                .0
                .iter()
                .find(|h| h.owner == owner && h.key == key);
            let count = |route| {
                self.guide_outcomes
                    .0
                    .iter()
                    .filter(|v| v.owner == owner && v.key == key && v.route == route)
                    .count() as u8
            };
            rows.push(Sample {
                owner,
                key,
                state: hold.map(|h| h.state),
                visits: self
                    .guide_history
                    .0
                    .iter()
                    .filter(|v| v.owner == owner && v.key == key)
                    .count() as u8,
                guide: count(guide_outcomes::Route::Guide),
                direct: count(guide_outcomes::Route::Direct),
                independent: self
                    .guide_reviews
                    .0
                    .iter()
                    .filter(|v| v.owner == owner && v.key == key)
                    .count() as u8,
                results: if self.guide_learning.paused(key) {
                    [0; 4]
                } else {
                    self.guide_outcomes.local_results(owner, key)
                },
            });
        }
        rows
    }

    pub(crate) fn prepare_skip(
        &self,
        sample: Sample,
        menu: guide_outcomes::methods::Menu,
        id: agent_contracts::OperationId,
        reason: agent_contracts::GuideMethodSkipReason,
    ) -> Option<Change> {
        if !self.samples(sample.owner).contains(&sample)
            || self.guide_learning.paused(sample.key)
            || self.guide_outcomes.menu(sample.owner, sample.key, false)? != menu
        {
            return None;
        }
        let mut outcomes = self.guide_outcomes.clone();
        let (decision, inputs, check) =
            outcomes.skip_method(sample.owner, sample.key, menu, id, reason)?;
        Some(Change {
            sample,
            action: GuideLearningAction::SkipMethod,
            method_decision: Some(decision),
            method_control: None,
            method_review: None,
            verify_rule: None,
            strategy: None,
            method: None,
            trial: None,
            verify_inputs: Some(inputs),
            verify_check: check,
            holds: self.guide_learning.clone(),
            history: self.guide_history.clone(),
            outcomes,
        })
    }

    pub(crate) fn prepare_keep_method(
        &self,
        sample: Sample,
        menu: guide_outcomes::methods::Menu,
        id: agent_contracts::OperationId,
        basis: ContentDigest,
        delay: Option<(u8, Vec<ContentDigest>)>,
    ) -> Option<Change> {
        if !self.samples(sample.owner).contains(&sample) || self.guide_learning.paused(sample.key) {
            return None;
        }
        let mut outcomes = self.guide_outcomes.clone();
        let (review, inputs, check) =
            outcomes.keep_method(sample.owner, sample.key, menu, id, basis, delay)?;
        Some(Change {
            sample,
            action: GuideLearningAction::KeepMethod,
            trial: None,
            method: None,
            method_decision: None,
            method_control: None,
            method_review: Some(review),
            verify_rule: None,
            strategy: None,
            verify_inputs: Some(inputs),
            verify_check: check,
            holds: self.guide_learning.clone(),
            history: self.guide_history.clone(),
            outcomes,
        })
    }

    pub(crate) fn prepare_review_rule(
        &self,
        sample: Sample,
        menu: guide_outcomes::methods::Menu,
        id: agent_contracts::OperationId,
        proposal: Option<(lessons::Candidate, &agent_contracts::GuideStrategy)>,
    ) -> Option<Change> {
        if !self.samples(sample.owner).contains(&sample)
            || self.guide_learning.paused(sample.key)
            || (proposal.is_some() && sample.state.is_some())
        {
            return None;
        }
        let mut outcomes = self.guide_outcomes.clone();
        let edit = outcomes.change_rule(sample.owner, sample.key, menu, id, proposal)?;
        Some(Change {
            sample,
            action: if proposal.is_some() {
                GuideLearningAction::DistillReviewRule
            } else {
                GuideLearningAction::WithdrawReviewRule
            },
            strategy: Some(edit),
            verify_rule: proposal.map(|(p, _)| Box::new(p.sources)),
            verify_inputs: None,
            verify_check: None,
            trial: None,
            method: None,
            method_decision: None,
            method_control: None,
            method_review: None,
            holds: self.guide_learning.clone(),
            history: self.guide_history.clone(),
            outcomes,
        })
    }

    pub(crate) fn prepare_strategy(
        &self,
        sample: Sample,
        menu: guide_outcomes::methods::Menu,
        id: agent_contracts::OperationId,
        proposal: Option<(
            guide_outcomes::methods::StrategyOffer,
            &agent_contracts::GuideStrategy,
        )>,
    ) -> Option<Change> {
        if !self.samples(sample.owner).contains(&sample) || self.guide_learning.paused(sample.key) {
            return None;
        }
        let mut outcomes = self.guide_outcomes.clone();
        let (strategy, verify_inputs) =
            outcomes.change_strategy(sample.owner, sample.key, menu, id, proposal)?;
        Some(Change {
            sample,
            action: if proposal.is_some() {
                GuideLearningAction::GeneralizeMethod
            } else {
                GuideLearningAction::WithdrawStrategy
            },
            verify_rule: None,
            strategy: Some(strategy),
            verify_inputs,
            verify_check: None,
            trial: None,
            method: None,
            method_decision: None,
            method_control: None,
            method_review: None,
            holds: self.guide_learning.clone(),
            history: self.guide_history.clone(),
            outcomes,
        })
    }

    pub(crate) fn prepare_method_control(
        &self,
        sample: Sample,
        menu: guide_outcomes::methods::Menu,
        id: agent_contracts::OperationId,
        state: agent_contracts::GuideMethodState,
    ) -> Option<Change> {
        self.prepare_scoped_control(sample, menu, id, state, None)
    }
    pub(crate) fn prepare_scoped_control(
        &self,
        sample: Sample,
        menu: guide_outcomes::methods::Menu,
        id: agent_contracts::OperationId,
        state: agent_contracts::GuideMethodState,
        index: Option<usize>,
    ) -> Option<Change> {
        use agent_contracts::GuideMethodState as Status;
        if !self.samples(sample.owner).contains(&sample)
            || self.guide_learning.paused(sample.key)
            || matches!(state, Status::Merged { .. } | Status::Shelved) && sample.state.is_some()
        {
            return None;
        }
        let mut outcomes = self.guide_outcomes.clone();
        let (action, (control, verify_inputs, verify_check)) = match index {
            None => {
                let action = match state {
                    Status::Paused => GuideLearningAction::PauseMethod,
                    Status::Shelved => GuideLearningAction::ShelveMethod,
                    Status::Merged { .. } => GuideLearningAction::MergeMethod,
                    Status::Active => GuideLearningAction::RecheckMethod,
                };
                (
                    action,
                    outcomes.control_method(sample.owner, sample.key, menu, id, state)?,
                )
            }
            Some(i) => {
                let action = match state {
                    Status::Paused if menu.case_count >= 2 => GuideLearningAction::PauseCase,
                    Status::Active => GuideLearningAction::RecheckCase,
                    _ => return None,
                };
                (
                    action,
                    outcomes.control_case(sample.owner, sample.key, menu, id, i, state)?,
                )
            }
        };
        Some(Change {
            sample,
            action,
            trial: None,
            method: None,
            method_decision: None,
            method_control: Some(control),
            method_review: None,
            verify_rule: None,
            strategy: None,
            verify_inputs,
            verify_check,
            holds: self.guide_learning.clone(),
            history: self.guide_history.clone(),
            outcomes,
        })
    }

    pub(crate) fn prepare_method(
        &self,
        sample: Sample,
        action: GuideLearningAction,
        menu: guide_outcomes::methods::Menu,
        id: agent_contracts::OperationId,
        claim: Option<&agent_contracts::GuideMethod>,
    ) -> Option<Change> {
        if !self.samples(sample.owner).contains(&sample)
            || self.guide_outcomes.menu(
                sample.owner,
                sample.key,
                self.guide_learning.paused(sample.key),
            )? != menu
        {
            return None;
        }
        let mut outcomes = self.guide_outcomes.clone();
        let edit = outcomes.edit_method(sample.owner, sample.key, menu, id, action, claim)?;
        Some(Change {
            sample,
            action,
            method: Some(edit.stamp),
            method_control: None,
            method_review: None,
            verify_rule: None,
            strategy: None,
            method_decision: None,
            verify_inputs: edit.inputs,
            verify_check: edit.check,
            trial: None,
            holds: self.guide_learning.clone(),
            history: self.guide_history.clone(),
            outcomes,
        })
    }

    pub(crate) fn prepare_trial(
        &self,
        sample: Sample,
        action: GuideLearningAction,
        menu: guide_outcomes::trials::Menu,
        id: agent_contracts::OperationId,
    ) -> Option<Change> {
        if !self.samples(sample.owner).contains(&sample)
            || self.guide_outcomes.trial_menu(
                sample.owner,
                sample.key,
                self.guide_learning.paused(sample.key),
            ) != menu
        {
            return None;
        }
        let mut outcomes = self.guide_outcomes.clone();
        let trial = outcomes.edit_trial(sample.owner, sample.key, menu, action, id)?;
        let verify_inputs = if action == GuideLearningAction::WithdrawTrial {
            None
        } else {
            Some(menu.basis?.inputs)
        };
        Some(Change {
            sample,
            action,
            trial: Some(trial),
            method_control: None,
            method_review: None,
            verify_rule: None,
            strategy: None,
            method_decision: None,
            method: None,
            verify_check: None,
            verify_inputs,
            holds: self.guide_learning.clone(),
            history: self.guide_history.clone(),
            outcomes,
        })
    }

    pub(crate) fn prepare_learning(
        &self,
        sample: Sample,
        action: GuideLearningAction,
    ) -> Option<Change> {
        if !self.samples(sample.owner).contains(&sample)
            || guide_outcomes::trials::ACTIONS.contains(&action)
        {
            return None;
        }
        match action {
            GuideLearningAction::Local if sample.state.is_some() => return None,
            GuideLearningAction::Pause
                if matches!(sample.state, Some(State::Paused | State::Forgotten)) =>
            {
                return None;
            }
            GuideLearningAction::Resume if sample.state.is_none() => return None,
            GuideLearningAction::Forget if sample.visits == 0 && sample.replies() == 0 => {
                return None;
            }
            _ => {}
        }
        let mut holds = self.guide_learning.clone();
        holds.0.retain(|h| h.key != sample.key);
        if action != GuideLearningAction::Resume {
            if holds.0.len() >= MAX_HOLDS {
                return None;
            }
            holds.0.push(Hold {
                owner: sample.owner,
                key: sample.key,
                state: match action {
                    GuideLearningAction::Local => State::Local,
                    GuideLearningAction::Pause => State::Paused,
                    GuideLearningAction::Forget => State::Forgotten,
                    _ => return None,
                },
            });
        }
        let mut history = self.guide_history.clone();
        let mut outcomes = self.guide_outcomes.clone();
        if action == GuideLearningAction::Forget {
            history.0.retain(|v| v.key != sample.key);
            outcomes.0.retain(|v| v.key != sample.key);
        }
        Some(Change {
            sample,
            action,
            trial: None,
            method: None,
            method_decision: None,
            verify_check: None,
            verify_inputs: None,
            holds,
            history,
            outcomes,
            method_control: None,
            method_review: None,
            verify_rule: None,
            strategy: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use guide_history::Visit;
    use guide_outcomes::{Outcome, Route};

    fn key(revision: u64) -> Key {
        Key {
            memory_id: ContentDigest::sha256_bytes(b"record"),
            revision,
            binding: ContentDigest::sha256_bytes(b"originals"),
        }
    }

    fn collect(notes: &mut TaskNotes, owner: TaskId, key: Key) {
        let v = Visit {
            owner,
            key,
            missing: 1,
            reached: 1,
            reads: 1,
            broader: 0,
            lines: 1,
            outside: 0,
            dismissed: false,
            hint_bytes: 64,
        };
        assert!(notes.guide_history.observe(None, &v));
        notes.guide_outcomes.record(Outcome {
            owner,
            key,
            turn: TurnId::new(),
            route: Route::Guide,
            question: ContentDigest::sha256_bytes(b"query"),
            evidence: ContentDigest::sha256_bytes(b"pages"),
            decisions: 3,
            batches: 2,
            tools: 2,
            searches: 0,
            after_assessment: false,
            extension: None,
            suggestion: None,
            closing: None,
            feedback: None,
            strategy: None,
            proposal: None,
            trials: Vec::new(),
            grounding: None,
            method: None,
            method_use: None,
            method_decision: None,
            inputs: None,
            check: None,
            followup: None,
        });
    }

    #[test]
    fn forgetting_uses_full_binding_and_preserves_independent_versions() {
        let owner = TaskId::new();
        let mut notes = TaskNotes::default();
        let other = Key {
            binding: ContentDigest::sha256_bytes(b"new originals"),
            ..key(1)
        };
        for k in [key(1), key(2), other] {
            collect(&mut notes, owner, k);
        }
        let sample = notes
            .samples(owner)
            .into_iter()
            .find(|x| x.key == key(1))
            .unwrap();
        assert!(notes.samples(TaskId::new()).is_empty());
        let pause = notes
            .prepare_learning(sample, GuideLearningAction::Pause)
            .unwrap();
        pause.install(&mut notes);
        assert!(
            notes
                .prepare_learning(sample, GuideLearningAction::Forget)
                .is_none()
        );
        assert!(notes.outcomes_for(key(1)).is_empty() && notes.visits_for(key(1)).is_empty());
        let mut paused: TaskNotes =
            serde_json::from_value(serde_json::to_value(&notes).unwrap()).unwrap();
        paused.validate(Some(owner)).unwrap();
        let sample = paused.samples(owner)[0];
        assert!(sample.state == Some(State::Paused) && sample.visits == 1 && sample.replies() == 1);
        paused
            .prepare_learning(sample, GuideLearningAction::Forget)
            .unwrap()
            .install(&mut paused);
        assert_eq!(paused.guide_history.0.len(), 2);
        assert_eq!(paused.guide_outcomes.0.len(), 2);
        for k in [key(2), other] {
            assert!(paused.guide_history.0.iter().any(|r| r.key == k));
            assert!(paused.guide_outcomes.0.iter().any(|r| r.key == k));
        }
        let off = paused.samples(owner)[0];
        assert!(off.state == Some(State::Forgotten) && off.visits == 0 && off.replies() == 0);
        assert!(
            paused
                .prepare_learning(off, GuideLearningAction::Forget)
                .is_none()
        );
        paused
            .prepare_learning(off, GuideLearningAction::Resume)
            .unwrap()
            .install(&mut paused);
        assert!(!paused.guide_learning.paused(key(1)));
        assert!(paused.samples(owner).iter().all(|s| s.key != key(1)));
        paused.validate(Some(owner)).unwrap();
    }

    #[test]
    fn invalid_restore_and_full_hold_set_fail_without_evicting_a_hold() {
        let id = TaskId::new();
        let mut notes: TaskNotes = serde_json::from_str(r#"{"entries":[]}"#).unwrap();
        assert!(notes.is_empty());
        for revision in 1..=9 {
            let k = key(revision);
            collect(&mut notes, id, k);
            let row = notes.samples(id).into_iter().find(|s| s.key == k).unwrap();
            let change = notes.prepare_learning(row, GuideLearningAction::Forget);
            if revision == 9 {
                assert!(change.is_none());
                break;
            }
            change.unwrap().install(&mut notes);
            assert!(!notes.is_empty());
        }
        assert!(notes.guide_learning.paused(key(1)));
        notes.validate(Some(id)).unwrap();
        assert!(notes.validate(Some(TaskId::new())).is_err());
        let mut bad = notes.clone();
        bad.guide_learning.0[1] = bad.guide_learning.0[0];
        assert!(bad.validate(Some(id)).is_err());
        let mut bad = notes.clone();
        bad.guide_learning.0[1].key.revision = 0;
        assert!(bad.validate(Some(id)).is_err());
        collect(&mut notes, id, key(1));
        assert!(notes.validate(Some(id)).is_err());
    }
}
