//! A model may make a falsifiable, scoped prediction about the next
//! investigation. Only committed observations carry the prediction or
//! its exposure. Recompute the comparison from the retained owners so
//! opting out, withdrawing feedback and changing a prediction take effect.
use super::{History, Key, OTHER_TASKS, Outcome, Route, results::Strategy};
use agent_contracts::{
    ContentDigest, GuideLearningAction as Action, GuideTrialEdit, OperationId, TaskId, TurnId,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

mod batch;
mod work;
pub(crate) use batch::Split;
const MAX_JOINT: usize = 8;
pub(crate) const BATCH_ACTIONS: [Action; 2] = [Action::TestBatchRelated, Action::SkipBatch];
pub(crate) const NAMED_ACTIONS: [Action; 2] = [Action::TestNamedFirst, Action::SkipNamedFirst];

pub(crate) fn read_actions(named: bool) -> [Action; 2] {
    if named { NAMED_ACTIONS } else { BATCH_ACTIONS }
}

pub(crate) fn is_action(a: Action) -> bool {
    ACTIONS.contains(&a) || BATCH_ACTIONS.contains(&a) || NAMED_ACTIONS.contains(&a)
}

pub(crate) const ACTIONS: [Action; 5] = [
    Action::TestDirectSame,
    Action::TestDirectRelated,
    Action::TestGuideSame,
    Action::TestGuideRelated,
    Action::WithdrawTrial,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Scope {
    Same,
    Related,
    BatchRelated,
    NamedFirst,
}

impl Scope {
    pub(crate) fn targets_reads(self) -> bool {
        matches!(self, Self::BatchRelated | Self::NamedFirst)
    }
}

fn prediction(action: Action) -> Option<(Route, Scope)> {
    use Action::*;
    Some(match action {
        TestDirectSame => (Route::Direct, Scope::Same),
        TestDirectRelated => (Route::Direct, Scope::Related),
        TestBatchRelated => (Route::Direct, Scope::BatchRelated),
        TestNamedFirst => (Route::Direct, Scope::NamedFirst),
        TestGuideSame => (Route::Guide, Scope::Same),
        TestGuideRelated => (Route::Guide, Scope::Related),
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Proposal {
    pub edit: GuideTrialEdit,
    pub action: Action,
}

impl Proposal {
    fn valid(self, row: &Outcome) -> bool {
        let e = self.edit;
        e.basis_turn == row.turn
            && !e.id.0.is_nil()
            && e.revision > 0
            && (e.revision > 1) == e.replaces.is_some()
            && e.replaces.is_none_or(|id| id != e.id && !id.0.is_nil())
            && prediction(self.action).is_some_and(|(route, scope)| {
                row.can_test(route)
                    && (!scope.targets_reads()
                        || (row.split_profile().is_some()
                            && (scope == Scope::NamedFirst) == row.search_subject().is_some()))
            })
    }
}

impl Outcome {
    pub(crate) fn in_trial(&self) -> bool {
        matches!(
            self.strategy,
            Some(Strategy::TestGuide | Strategy::TestDirect | Strategy::ReviewTrial)
        )
    }

    fn can_test(&self, target: Route) -> bool {
        // A direct read still costs one batch. A lookup must be followed
        // by reading the returned originals. Never offer an impossible win.
        self.inputs.is_some()
            && (self.closing.is_some() || self.decisions == self.batches + 1)
            && self.check.is_none()
            && self.strategy.is_none()
            && !self.dormant()
            && self.suggestion.is_none()
            && !self.extension.is_some_and(|e| e.prompted)
            && self.batches > if target == Route::Guide { 2 } else { 1 }
    }

    pub(super) fn valid_trial_fields(&self) -> bool {
        let testing = matches!(
            self.strategy,
            Some(Strategy::TestGuide | Strategy::TestDirect)
        );
        self.valid_split()
            && self.proposal.as_deref().is_none_or(|p| p.valid(self))
            && (!testing || self.closing.is_some() || self.decisions == self.batches + 1)
            && self.trials.len() <= MAX_JOINT
            && testing != self.trials.is_empty()
            && self
                .trials
                .iter()
                .enumerate()
                .all(|(i, id)| !id.0.is_nil() && !self.trials[..i].contains(id))
    }

    fn benchmark(&self) -> [u16; 3] {
        [self.batches, self.decisions, self.tools]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Basis {
    pub split: Option<ContentDigest>,
    pub named: bool,
    pub declined: bool,
    pub turn: TurnId,
    pub inputs: ContentDigest,
    pub route: Route,
    pub cost: [u16; 3],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Menu {
    pub basis: Option<Basis>,
    pub prior: Option<Proposal>,
}

impl Menu {
    pub(crate) fn actions(self) -> Vec<Action> {
        ACTIONS
            .into_iter()
            .chain(read_actions(self.named()))
            .filter(|a| {
                if !ACTIONS.contains(a) {
                    return self.prior.is_none() && self.basis.and_then(|b| b.split).is_some();
                }
                if *a == Action::WithdrawTrial {
                    return self.prior.is_some();
                }
                let Some(b) = self.basis else { return false };
                if self
                    .prior
                    .is_some_and(|p| p.edit.basis_turn == b.turn && p.action == *a)
                {
                    return false;
                }
                prediction(*a).is_some_and(|(route, _)| route == Route::Direct || b.cost[0] > 2)
            })
            .collect()
    }
}

impl History {
    pub(super) fn valid_trial_bindings(&self) -> bool {
        self.distinct_charges()
            && self.0.iter().enumerate().all(|(i, row)| {
                row.proposal.as_deref().is_none_or(|p| {
                    self.0.iter().take(i).all(|other| {
                        other
                            .proposal
                            .as_ref()
                            .is_none_or(|v| v.edit.id != p.edit.id && other.key != row.key)
                    })
                })
            })
    }

    pub(crate) fn trial_menu(&self, owner: TaskId, key: Key, paused: bool) -> Menu {
        let mut result = Menu::default();
        for r in self
            .0
            .iter()
            .rev()
            .filter(|r| r.owner == owner && r.key == key)
        {
            if let Some(p) = r.proposal.as_deref() {
                result.prior = Some(*p);
            }
            if !paused
                && result.basis.is_none()
                && r.can_test(Route::Direct)
                && !r.needs_correction()
                && let Some(inputs) = r.inputs
            {
                result.basis = Some(Basis {
                    split: r.split_profile(),
                    named: r.search_subject().is_some(),
                    declined: r
                        .grounding
                        .as_ref()
                        .is_some_and(|g| g.split.as_ref().is_some_and(|s| s.dismissed.is_some())),
                    turn: r.turn,
                    inputs,
                    route: r.route,
                    cost: r.benchmark(),
                });
            }
        }
        result
    }

    /// Called on a private copy for the existing task-note write barrier.
    pub(crate) fn edit_trial(
        &mut self,
        owner: TaskId,
        key: Key,
        menu: Menu,
        action: Action,
        id: OperationId,
    ) -> Option<GuideTrialEdit> {
        if !menu.actions().contains(&action) || id.0.is_nil() {
            return None;
        }
        let withdrawing = action == Action::WithdrawTrial;
        let edit = GuideTrialEdit {
            id,
            revision: menu.prior.map_or(0, |p| p.edit.revision).checked_add(1)?,
            basis_turn: if withdrawing {
                menu.prior?.edit.basis_turn
            } else {
                menu.basis?.turn
            },
            replaces: menu.prior.map(|p| p.edit.id),
        };
        if let Some(prior) = menu.prior {
            let anchor = self.0.iter_mut().find(|r| {
                r.owner == owner && r.key == key && r.proposal.as_deref() == Some(&prior)
            })?;
            if matches!(
                prior.action,
                Action::TestBatchRelated | Action::TestNamedFirst
            ) {
                if withdrawing {
                    anchor.dismiss_split(id)?;
                } else {
                    anchor.grounding.as_mut()?.split = None;
                }
            }
            anchor.proposal = None;
        }
        if !withdrawing {
            let anchor = self
                .0
                .iter_mut()
                .find(|r| r.owner == owner && r.key == key && r.turn == edit.basis_turn)?;
            if anchor.needs_correction() {
                return None;
            }
            if matches!(action, Action::SkipBatch | Action::SkipNamedFirst) {
                anchor.dismiss_split(id)?;
            } else {
                anchor.proposal = Some(Box::new(Proposal { edit, action }));
            }
        }
        self.validate(Some(owner)).ok()?;
        Some(edit)
    }

    pub(crate) fn has_trial(&self, key: Key) -> bool {
        self.0.iter().any(|r| r.key == key && r.proposal.is_some())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    Proposed,
    Observed,
    Supported,
    Counterexample,
    Conflict,
    BasisCorrected,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Stats {
    pub saved: usize,
    pub no_gain: usize,
    pub corrected: usize,
    pub other_pages: usize,
    pub other_route: usize,
    #[serde(skip_serializing_if = "zero")]
    pub with_check: usize,
    /// A failed registered check on the same pages halts the shortcut.
    /// It is not an operator correction.
    #[serde(skip_serializing_if = "zero")]
    pub check_failed: usize,
    #[serde(skip_serializing_if = "zero")]
    pub reported_worked: usize,
}
fn zero(n: &usize) -> bool {
    *n == 0
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Review {
    pub state: State,
    pub target: Option<(Route, Scope)>,
    pub cost: [u16; 3],
    pub stats: Stats,
    pub proposals: usize,
    pub ids: Vec<OperationId>,
}

impl Review {
    pub(crate) fn strategy(&self) -> Strategy {
        match (self.state, self.target) {
            (State::Proposed | State::Observed | State::Supported, Some((route, _))) => {
                if route == Route::Guide {
                    Strategy::TestGuide
                } else {
                    Strategy::TestDirect
                }
            }
            _ => Strategy::ReviewTrial,
        }
    }
}

struct Source<'a> {
    base: &'a Outcome,
    id: OperationId,
    target: Route,
    scope: Scope,
}

impl Source<'_> {
    fn accepts(&self, question: ContentDigest) -> bool {
        (self.base.question == question) == (self.scope == Scope::Same)
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
enum ResultKind {
    OtherRoute,
    OtherPages,
    VerifiedSeparately,
    Saved,
    NoGain,
    FailedCheck,
    Corrected,
}

impl Source<'_> {
    fn classify(&self, row: &Outcome) -> Option<ResultKind> {
        let matched = match self.target {
            Route::Guide => Strategy::TestGuide,
            Route::Direct => Strategy::TestDirect,
        };
        if row.owner == self.base.owner
            || row.key != self.base.key
            || row.turn == self.base.turn
            || row.strategy != Some(matched)
            || !row.trials.contains(&self.id)
            || !self.accepts(row.question)
        {
            return None;
        }
        if self.scope.targets_reads() {
            return Some(self.classify_batch(row));
        }
        Some(if row.route != self.target {
            ResultKind::OtherRoute
        } else if row.needs_correction() {
            ResultKind::Corrected
        } else if row.check.is_some() {
            ResultKind::VerifiedSeparately
        } else if row.inputs != self.base.inputs || row.evidence != self.base.evidence {
            ResultKind::OtherPages
        } else if row.batches < self.base.batches
            && row.decisions < self.base.decisions
            && row.tools <= self.base.tools
        {
            ResultKind::Saved
        } else {
            ResultKind::NoGain
        })
    }
}

/// A transient view over the existing task table. It stores no derived
/// reputation. An owner can remove its contribution without changing any
/// other task's checkpoint. The same exposed reply counts only once even
/// if it tested multiple equivalent proposals.
pub(crate) struct Study<'a> {
    rows: Vec<(TaskId, &'a History)>,
    key: Key,
}

impl<'a> Study<'a> {
    pub(crate) fn new(
        owner: TaskId,
        key: Key,
        current: &'a History,
        others: impl Iterator<Item = (TaskId, &'a History)>,
    ) -> Self {
        Self {
            rows: std::iter::once((owner, current))
                .chain(others.take(OTHER_TASKS))
                .collect(),
            key,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_question(
        &self,
        question: ContentDigest,
        inputs: ContentDigest,
    ) -> Option<Review> {
        self.for_reader(question, inputs, None, None)
    }

    pub(crate) fn for_owner(&self, owner: TaskId) -> Option<Review> {
        self.review(|s| s.base.owner == owner)
    }

    /// Other contributors can be reviewed without exposing their questions,
    /// task IDs or replies. Non-overlapping scopes do not conflict.
    pub(crate) fn overlaps(&self, owner: TaskId) -> Option<[usize; 2]> {
        let (_, mine) = self.rows.iter().find(|(o, _)| *o == owner)?;
        let r = mine
            .0
            .iter()
            .find(|r| r.key == self.key && r.proposal.is_some())?;
        let (route, scope) = prediction(r.proposal.as_ref()?.action)?;
        let mut counts = [0, 0];
        for &(_, history) in &self.rows {
            for peer in history
                .0
                .iter()
                .filter(|p| p.owner != owner && p.key == self.key && p.inputs == r.inputs)
            {
                let Some(p) = peer.proposal.as_deref() else {
                    continue;
                };
                let (target, on) = prediction(p.action)?;
                let intersects = match (scope, on) {
                    (Scope::Same, Scope::Same) => r.question == peer.question,
                    (Scope::Same, _) | (_, Scope::Same) => r.question != peer.question,
                    (left, right) if left.targets_reads() && right.targets_reads() => {
                        r.split_profile() == peer.split_profile()
                            && r.scope() == peer.scope()
                            && (left != right || r.search_subject() == peer.search_subject())
                    }
                    _ => true,
                };
                if intersects {
                    let compatible = target == route && on == scope && r.evidence == peer.evidence;
                    counts[usize::from(!compatible)] += 1;
                }
            }
        }
        (counts != [0, 0]).then_some(counts)
    }

    fn review(&self, accept: impl Fn(&Source<'_>) -> bool) -> Option<Review> {
        let mut sources = Vec::new();
        let mut owners = HashSet::new();
        let mut turns = HashSet::new();
        let mut ids = Vec::new();
        for &(owner, history) in &self.rows {
            if !owners.insert(owner) {
                return None;
            }
            for row in history.0.iter().filter(|r| r.key == self.key) {
                if row.owner != owner || !turns.insert(row.turn) || !row.valid() {
                    return None;
                }
                let Some(&proposal) = row.proposal.as_deref() else {
                    continue;
                };
                let (target, scope) = prediction(proposal.action)?;
                let src = Source {
                    base: row,
                    id: proposal.edit.id,
                    target,
                    scope,
                };
                if accept(&src) {
                    if ids.contains(&proposal.edit.id) {
                        return None;
                    }
                    ids.push(proposal.edit.id);
                    sources.push(src);
                }
            }
        }
        let first = sources.first()?;
        let proposals = sources.len();
        if proposals > MAX_JOINT
            || sources.iter().any(|s| {
                s.base.evidence != first.base.evidence
                    || s.target != first.target
                    || s.scope != first.scope
            })
        {
            return Some(Review {
                state: State::Conflict,
                target: None,
                cost: [0; 3],
                stats: Stats::default(),
                proposals,
                ids: Vec::new(),
            });
        }
        let mut cost = first.base.benchmark();
        for source in &sources {
            for (value, observed) in cost.iter_mut().zip(source.base.benchmark()) {
                *value = (*value).min(observed);
            }
        }
        let mut stats = Stats::default();
        let mut questions = HashSet::new();
        for &(_, history) in &self.rows {
            // A correction or an exact non-improvement outweighs a cheaper
            // attempt by the same task. A different page is never a win.
            let mut worked = false;
            let best = history
                .0
                .iter()
                .filter(|r| r.key == self.key && !r.trials.is_empty())
                .filter_map(|r| {
                    let outcome = sources.iter().filter_map(|s| s.classify(r)).max()?;
                    // An older trial cannot validate a stricter or newer
                    // proposal the model never saw. Keep adverse results.
                    if outcome == ResultKind::Saved
                        && !sources
                            .iter()
                            .all(|s| s.classify(r) == Some(ResultKind::Saved))
                    {
                        return None;
                    }
                    worked |= matches!(outcome, ResultKind::Saved | ResultKind::NoGain)
                        && r.feedback
                            .is_some_and(|f| f.result == agent_contracts::ReplyResult::Worked);
                    Some((outcome, r.question))
                })
                .max_by_key(|(outcome, _)| *outcome);
            if worked && !matches!(best, Some((ResultKind::Corrected, _))) {
                stats.reported_worked += 1;
            }
            match best {
                Some((ResultKind::Saved, q))
                    if first.scope == Scope::Same || questions.insert(q) =>
                {
                    stats.saved += 1
                }
                Some((ResultKind::VerifiedSeparately, _)) => stats.with_check += 1,
                Some((ResultKind::NoGain, _)) => stats.no_gain += 1,
                Some((ResultKind::FailedCheck, _)) => stats.check_failed += 1,
                Some((ResultKind::Corrected, _)) => stats.corrected += 1,
                Some((ResultKind::OtherPages, _)) => stats.other_pages += 1,
                Some((ResultKind::OtherRoute, _)) => stats.other_route += 1,
                _ => {}
            }
        }
        let state = if sources.iter().any(|s| s.base.needs_correction()) {
            State::BasisCorrected
        } else if stats.corrected > 0 || stats.no_gain > 0 || stats.check_failed > 0 {
            State::Counterexample
        } else if stats.saved >= 2 {
            State::Supported
        } else if stats.saved == 1 {
            State::Observed
        } else {
            State::Proposed
        };
        Some(Review {
            state,
            target: Some((first.target, first.scope)),
            cost,
            stats,
            proposals,
            ids,
        })
    }
}
