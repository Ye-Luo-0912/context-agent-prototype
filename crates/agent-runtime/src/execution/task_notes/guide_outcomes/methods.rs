//! Bounded working practices tied to a specific failed check or corrected
//! delivery. Only a typed check crosses owners. Interpretations are private.
use super::{
    History, Key, OTHER_TASKS, Outcome,
    results::{Check, Strategy},
};
use agent_contracts::{
    ContentDigest, GuideLearningAction as Action, GuideMethod, GuideMethodBasis as Basis,
    GuideMethodCheck as Kind, GuideMethodEdit as Edit, GuideTrialEdit, OperationId, ReplyResult,
    TaskId, TurnId,
};
use agent_contracts::{
    GuideMethodDecision as Decision, GuideMethodDisposition as Disposition, GuideMethodSkipReason,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const MAX_METHODS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Term {
    pub digest: ContentDigest,
    pub occurrences_in_files: u8,
    pub traced: bool,
}

/// The quoted identifiers actually found on complete, consumed pages.
/// A textual occurrence or a search hit cannot prove program semantics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Grounding {
    pub files: u8,
    pub together: bool,
    pub terms: Vec<Term>,
}

pub(crate) fn token(name: &str) -> ContentDigest {
    ContentDigest::sha256_bytes(name.as_bytes())
}

impl Grounding {
    fn valid(&self, r: &Outcome) -> bool {
        let count = u16::from(self.files);
        (2..=4).contains(&self.files)
            && (1..=8).contains(&self.terms.len())
            && r.inputs.is_some()
            && count
                + r.searches
                + u16::from(r.route == super::Route::Guide)
                + u16::from(r.check.is_some())
                <= r.tools
            && (!self.together || count + r.batches <= r.tools + 1)
            && self.terms.iter().enumerate().all(|(i, t)| {
                (1..=self.files).contains(&t.occurrences_in_files)
                    && (!t.traced
                        || t.occurrences_in_files >= 2
                            && r.searches > 0
                            && r.method_use
                                .as_ref()
                                .is_some_and(|m| m.check == Kind::TraceUses && t.digest == m.focus))
                    && !self.terms[..i].iter().any(|old| old.digest == t.digest)
            })
    }

    pub(crate) fn contains(&self, digest: ContentDigest) -> bool {
        self.terms.iter().any(|t| t.digest == digest)
    }

    fn permits(&self, digest: ContentDigest, check: Kind) -> bool {
        self.terms.iter().any(|t| {
            t.digest == digest && (check != Kind::TraceUses || t.occurrences_in_files >= 2)
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Method {
    pub stamp: Edit,
    pub claim: GuideMethod,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Use {
    /// Digest of the visible adoptions at the time this option was
    /// delivered. Task insertion, wall clock and restore order are not
    /// observations. An older omission cannot age a later adoption.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<ContentDigest>,
    pub ids: Vec<OperationId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_quoted: Option<ContentDigest>,
    /// A suggestion to start from the known files on one repeat question.
    /// A subsequent successful reply is still a separate observation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_first: Option<Box<super::value::Pair>>,
    pub focus: ContentDigest,
    pub check: Kind,
}

impl Strategy {
    pub(crate) fn offers_methods(self) -> bool {
        matches!(
            self,
            Self::RecheckDirect
                | Self::RecheckGuide
                | Self::RecheckBoth
                | Self::RecheckTest
                | Self::InspectFailure
                | Self::CompareChecks
        )
    }
}

impl Outcome {
    pub(crate) fn method_basis(&self) -> Option<Basis> {
        self.grounding.as_ref()?;
        if let Some(receipt) = self.check {
            return (!receipt.passed).then_some(Basis::FailedCheck);
        }
        let feedback = self.feedback?;
        (feedback.result == ReplyResult::NeedsCorrection).then_some(Basis::Correction {
            feedback_revision: feedback.revision,
        })
    }

    fn permits(&self, focus: ContentDigest, check: Kind) -> bool {
        self.grounding
            .as_deref()
            .is_some_and(|g| g.permits(focus, check))
            && (check != Kind::RecheckSuite || self.check.is_some_and(|receipt| !receipt.passed))
    }

    fn valid_past_basis(&self, basis: Basis) -> bool {
        self.grounding.is_some()
            && match basis {
                Basis::Correction { feedback_revision } => {
                    self.check.is_none()
                        && feedback_revision > 0
                        && self.feedback.is_some_and(|f| {
                            f.revision > feedback_revision
                                || f.revision == feedback_revision
                                    && f.result == ReplyResult::NeedsCorrection
                        })
                }
                Basis::FailedCheck => self.check.is_some_and(|r| !r.passed),
            }
    }

    pub(super) fn valid_method_fields(&self) -> bool {
        self.grounding.as_deref().is_none_or(|g| g.valid(self))
            && self.method_decision.as_deref().is_none_or(|d| {
                self.method.is_none()
                    && d.basis_turn == self.turn
                    && !d.id.0.is_nil()
                    && self.valid_past_basis(d.basis)
            })
            && self.method_use.as_deref().is_none_or(|m| {
                m.when_quoted != Some(m.focus)
                    && m.read_first
                        .as_deref()
                        .is_none_or(|pair| pair.valid_for(self, m))
                    && self.inputs.is_some()
                    && self.strategy.is_some_and(Strategy::offers_methods)
                    && !self.in_trial()
                    && (1..=MAX_METHODS).contains(&m.ids.len())
                    && m.ids
                        .iter()
                        .enumerate()
                        .all(|(i, id)| !id.0.is_nil() && !m.ids[..i].contains(id))
            })
            && self.method.as_deref().is_none_or(|m| {
                let e = m.stamp.edit;
                !e.id.0.is_nil()
                    && e.basis_turn == self.turn
                    && e.revision > 0
                    && (e.revision > 1) == e.replaces.is_some()
                    && e.replaces.is_none_or(|id| !id.0.is_nil() && id != e.id)
                    && m.claim.validate().is_ok()
                    && m.stamp.focus == token(&m.claim.focus)
                    && m.stamp.check == m.claim.check
                    && m.stamp.when_quoted == m.claim.when_quoted.as_deref().map(token)
                    && m.stamp
                        .when_quoted
                        .is_none_or(|d| self.grounding.as_ref().is_some_and(|g| g.contains(d)))
                    && self.permits(m.stamp.focus, m.stamp.check)
                    && self.valid_past_basis(m.stamp.basis)
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Menu {
    pub source: Option<(TurnId, Basis)>,
    pub existing: Option<Edit>,
    pub decision: Option<Decision>,
}

impl Menu {
    pub(crate) fn can_skip(self) -> bool {
        self.source.is_some() && self.existing.is_none() && self.decision.is_none()
    }
}

pub(crate) struct Mutation {
    pub stamp: Edit,
    pub inputs: Option<ContentDigest>,
    pub check: Option<Check>,
}

impl History {
    pub(super) fn valid_method_bindings(&self) -> bool {
        let mut ids = HashSet::new();
        let mut keys = Vec::new();
        for row in &self.0 {
            if let Some(p) = &row.proposal
                && !ids.insert(p.edit.id)
            {
                return false;
            }
            if let Some(m) = &row.method {
                if keys.contains(&row.key) || !ids.insert(m.stamp.edit.id) {
                    return false;
                }
                keys.push(row.key);
            }
            if let Some(d) = &row.method_decision
                && !ids.insert(d.id)
            {
                return false;
            }
        }
        true
    }

    pub(crate) fn menu(&self, owner: TaskId, key: Key, paused: bool) -> Option<Menu> {
        let mut m = Menu {
            source: None,
            existing: None,
            decision: None,
        };
        for r in self
            .0
            .iter()
            .rev()
            .filter(|r| r.owner == owner && r.key == key)
        {
            if let Some(method) = &r.method {
                m.existing = Some(method.stamp);
            }
            if !paused
                && m.source.is_none()
                && let Some(basis) = r.method_basis()
            {
                m.source = Some((r.turn, basis));
                m.decision = r
                    .method_decision
                    .as_deref()
                    .copied()
                    .filter(|d| d.basis == basis);
            }
        }
        (m.source.is_some() || m.existing.is_some()).then_some(m)
    }

    pub(crate) fn row(&self, owner: TaskId, key: Key, turn: TurnId) -> Option<&Outcome> {
        self.0
            .iter()
            .find(|r| r.owner == owner && r.key == key && r.turn == turn)
    }

    /// Suppress a repeated invitation only for this owner's exact basis.
    /// The explicit list still allows deliberate reconsideration.
    pub(in crate::execution::task_notes) fn skip_method(
        &mut self,
        owner: TaskId,
        key: Key,
        menu: Menu,
        id: OperationId,
        reason: GuideMethodSkipReason,
    ) -> Option<(Decision, ContentDigest, Option<Check>)> {
        if !menu.can_skip() || self.menu(owner, key, false)? != menu {
            return None;
        }
        let (turn, basis) = menu.source?;
        let row = self
            .0
            .iter_mut()
            .find(|r| r.owner == owner && r.key == key && r.turn == turn)?;
        let (inputs, check) = (row.inputs?, row.check);
        let decision = Decision {
            id,
            basis_turn: turn,
            basis,
            disposition: Disposition::Skipped(reason),
        };
        row.method_decision = Some(Box::new(decision));
        self.validate(Some(owner)).ok()?;
        Some((decision, inputs, check))
    }

    /// Only invoked on the write barrier's private copy. An edit must
    /// change the executable check, its scope or its source. Rephrasing
    /// a claim alone cannot discard counterexamples.
    pub(crate) fn edit_method(
        &mut self,
        owner: TaskId,
        key: Key,
        menu: Menu,
        id: OperationId,
        action: Action,
        claim: Option<&GuideMethod>,
    ) -> Option<Mutation> {
        let edit_id = |basis_turn| -> Option<_> {
            Some(GuideTrialEdit {
                id,
                basis_turn,
                revision: menu
                    .existing
                    .map_or(0, |e| e.edit.revision)
                    .checked_add(1)?,
                replaces: menu.existing.map(|e| e.edit.id),
            })
        };
        let mut update = None;
        let result = match (action, claim) {
            (Action::RememberMethod, Some(rule)) => {
                rule.validate().ok()?;
                let (turn, basis) = menu.source?;
                let r = self.row(owner, key, turn)?;
                let focus = token(&rule.focus);
                let when_quoted = rule.when_quoted.as_deref().map(token);
                if !r.permits(focus, rule.check)
                    || when_quoted
                        .is_some_and(|d| !r.grounding.as_ref().is_some_and(|g| g.contains(d)))
                    || r.method_basis() != Some(basis)
                    || menu.existing.is_some_and(|old| {
                        old.edit.basis_turn == turn
                            && old.focus == focus
                            && old.when_quoted == when_quoted
                            && old.check == rule.check
                            && old.basis == basis
                    })
                {
                    return None;
                }
                let stamp = Edit {
                    edit: edit_id(turn)?,
                    basis,
                    when_quoted,
                    focus,
                    check: rule.check,
                };
                update = Some(Method {
                    claim: rule.clone(),
                    stamp,
                });
                Mutation {
                    stamp,
                    inputs: Some(r.inputs?),
                    check: r.check,
                }
            }
            (Action::RetireMethod, None) => {
                let old = menu.existing?;
                Mutation {
                    stamp: Edit {
                        edit: edit_id(old.edit.basis_turn)?,
                        ..old
                    },
                    inputs: None,
                    check: None,
                }
            }
            _ => return None,
        };
        if let Some(old) = menu.existing {
            let r = self.0.iter_mut().find(|r| {
                r.owner == owner
                    && r.key == key
                    && r.method.as_ref().is_some_and(|m| m.stamp == old)
            })?;
            r.method = None;
            if action == Action::RetireMethod {
                r.method_decision = Some(Box::new(Decision {
                    id,
                    basis_turn: old.edit.basis_turn,
                    basis: old.basis,
                    disposition: Disposition::Retired,
                }));
            }
        }
        if let Some(new) = update {
            let source_turn = new.stamp.edit.basis_turn;
            let row = self
                .0
                .iter_mut()
                .find(|r| r.owner == owner && r.key == key && r.turn == source_turn)?;
            row.method_decision = None;
            row.method = Some(Box::new(new));
        }
        self.validate(Some(owner)).ok()?;
        Some(result)
    }
}

/// Results are deliberately not materialized into another task. Holds,
/// a superseding edit or withdrawn feedback change the next projection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    Proposed,
    Observed,
    Supported,
    Unused,
    Counterexample,
    DifferentPriorities,
    SourceWithdrawn,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Outcomes {
    pub observed: usize,
    pub unused: usize,
    pub unused_since_use: usize,
    pub worked: usize,
    pub corrected: usize,
    pub passed: usize,
    pub failed: usize,
    pub decisions: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct Review {
    pub state: State,
    pub stamp: Edit,
    pub contributors: usize,
    pub outcomes: Outcomes,
    pub value: super::value::Value,
    ids: Vec<OperationId>,
    after: Option<ContentDigest>,
}

impl Review {
    pub(crate) fn exposure(&self) -> Option<Use> {
        matches!(
            self.state,
            State::Proposed | State::Observed | State::Supported
        )
        .then(|| Use {
            ids: self.ids.clone(),
            after: self.after,
            when_quoted: self.stamp.when_quoted,
            read_first: self.value.read_first.map(Box::new),
            focus: self.stamp.focus,
            check: self.stamp.check,
        })
    }
}

#[derive(Clone, Copy)]
struct Source {
    stamp: Edit,
    owner: TaskId,
    inputs: ContentDigest,
    check: Option<Check>,
    active: bool,
}

impl Source {
    fn from(r: &Outcome) -> Option<Self> {
        let stamp = r.method.as_ref()?.stamp;
        Some(Self {
            stamp,
            owner: r.owner,
            inputs: r.inputs?,
            check: r.check,
            active: r.method_basis() == Some(stamp.basis),
        })
    }

    fn compatible(self, other: Self) -> bool {
        self.stamp.focus == other.stamp.focus
            && self.stamp.when_quoted == other.stamp.when_quoted
            && self.stamp.check == other.stamp.check
            && self.check == other.check
            && self.inputs == other.inputs
    }

    fn response(self, row: &Outcome) -> Option<Response> {
        let seen = row.method_use.as_ref()?;
        if row.owner == self.owner
            || row.inputs != Some(self.inputs)
            || self.stamp.check != seen.check
            || self.stamp.focus != seen.focus
            || self.stamp.when_quoted != seen.when_quoted
            || !seen.ids.contains(&self.stamp.edit.id)
        {
            return None;
        }
        let pages = row.grounding.as_ref()?;
        let term = pages.terms.iter().find(|s| s.digest == seen.focus)?;
        if seen.when_quoted.is_some_and(|d| !pages.contains(d)) {
            return None;
        }
        let result = match (self.check, row.check) {
            (Some(before), Some(now))
                if before.recipe == now.recipe && before.source == now.source =>
            {
                Some(now.passed)
            }
            (Some(_), Some(_)) => return None,
            _ => None,
        };
        let observed = match seen.check {
            Kind::TraceUses => term.traced,
            Kind::ReadTogether => pages.together,
            Kind::RecheckSuite => result.is_some(),
        };
        Some(if !observed {
            Response::Unused
        } else if row.needs_correction() {
            Response::Corrected
        } else if result == Some(false) {
            Response::Failed
        } else if row
            .feedback
            .is_some_and(|f| f.result == ReplyResult::Worked)
        {
            Response::Worked
        } else {
            Response::Observed
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Response {
    Unused,
    Observed,
    Worked,
    Failed,
    Corrected,
}

pub(crate) struct Study<'a> {
    rows: Vec<&'a Outcome>,
    sources: Vec<Source>,
}

impl<'a> Study<'a> {
    pub(crate) fn new(
        owner: TaskId,
        key: Key,
        current: &'a History,
        others: impl Iterator<Item = (TaskId, &'a History)>,
    ) -> Option<Self> {
        let mut tasks = HashSet::new();
        let mut turns = HashSet::new();
        let mut ids = HashSet::new();
        let mut rows = vec![];
        let mut sources = vec![];
        for (task, h) in std::iter::once((owner, current)).chain(others.take(OTHER_TASKS)) {
            if !tasks.insert(task) {
                return None;
            }
            for r in h.0.iter().filter(|r| r.key == key) {
                if task != r.owner || !turns.insert(r.turn) || !r.valid() {
                    return None;
                }
                if let Some(s) = Source::from(r) {
                    if !ids.insert(s.stamp.edit.id) {
                        return None;
                    }
                    sources.push(s);
                }
                rows.push(r);
            }
        }
        Some(Self { rows, sources })
    }

    /// Only count other tasks that read the same complete evidence for
    /// every requested name. A single owner cannot manufacture recurrence.
    pub(crate) fn recurrence(&self, source: &Outcome, names: &[ContentDigest]) -> [usize; 3] {
        if names.is_empty()
            || !source
                .grounding
                .as_ref()
                .is_some_and(|g| names.iter().all(|n| g.contains(*n)))
        {
            return [0; 3];
        }
        let mut tasks = std::collections::HashMap::new();
        for &r in &self.rows {
            if r.owner == source.owner
                || r.key != source.key
                || r.evidence != source.evidence
                || r.inputs != source.inputs
                || r.check.map(|c| (c.recipe, c.source))
                    != source.check.map(|c| (c.recipe, c.source))
                || !r
                    .grounding
                    .as_ref()
                    .is_some_and(|g| names.iter().all(|n| g.contains(*n)))
            {
                continue;
            }
            let severity = if r.needs_correction() || r.check.is_some_and(|c| !c.passed) {
                2
            } else if r.feedback.is_some_and(|f| f.result == ReplyResult::Worked) {
                1
            } else {
                0
            };
            let state = tasks.entry(r.owner).or_insert(0);
            *state = severity.max(*state);
        }
        [
            tasks.len(),
            tasks.values().filter(|&&x| x == 1).count(),
            tasks.values().filter(|&&x| x == 2).count(),
        ]
    }

    /// Give the owner a reason to spend (or avoid spending) two calls
    /// before listing. Only this directive's quoted names may select
    /// counts. A separate explicit list and revalidation gate all writes.
    pub(crate) fn invitation(
        &self,
        owner: TaskId,
        history: &History,
        key: Key,
        inputs: ContentDigest,
        names: &[ContentDigest],
        verifier: Option<(ContentDigest, ContentDigest)>,
    ) -> Option<[usize; 3]> {
        let menu = history.menu(owner, key, false)?;
        if !menu.can_skip() {
            return None;
        }
        let row = history.row(owner, key, menu.source?.0)?;
        if row.inputs != Some(inputs)
            || row
                .check
                .is_some_and(|c| verifier != Some((c.recipe, c.source)))
        {
            return None;
        }
        let pages = row.grounding.as_ref()?;
        let common = names
            .iter()
            .copied()
            .filter(|d| pages.contains(*d))
            .collect::<Vec<_>>();
        (!common.is_empty()).then(|| self.recurrence(row, &common))
    }

    pub(crate) fn current(
        &self,
        inputs: ContentDigest,
        names: &[ContentDigest],
        verifier: Option<(ContentDigest, ContentDigest)>,
        question: ContentDigest,
    ) -> Option<Review> {
        let sources = self
            .sources
            .iter()
            .copied()
            .filter(|s| {
                s.active
                    && s.inputs == inputs
                    && names.contains(&s.stamp.focus)
                    && s.stamp.when_quoted.is_none_or(|d| names.contains(&d))
                    && s.check
                        .is_none_or(|c| verifier == Some((c.recipe, c.source)))
            })
            .collect::<Vec<_>>();
        self.review(&sources, Some(question))
    }

    pub(crate) fn owner(&self, owner: TaskId) -> Option<(Review, [usize; 2])> {
        let mine = self.sources.iter().find(|s| s.owner == owner)?;
        let mut overlaps = [0, 0];
        for s in self.sources.iter().filter(|s| {
            s.active
                && s.owner != owner
                && s.inputs == mine.inputs
                && s.stamp.focus == mine.stamp.focus
                && s.stamp.when_quoted == mine.stamp.when_quoted
        }) {
            overlaps[usize::from(!mine.compatible(*s))] += 1;
        }
        Some((self.review(std::slice::from_ref(mine), None)?, overlaps))
    }

    fn review(&self, sources: &[Source], question: Option<ContentDigest>) -> Option<Review> {
        let base = *sources.first()?;
        let mut review = Review {
            state: State::Proposed,
            stamp: base.stamp,
            contributors: sources.len(),
            outcomes: Outcomes::default(),
            value: Default::default(),
            ids: vec![],
            after: None,
        };
        if !base.active {
            review.state = State::SourceWithdrawn;
            return Some(review);
        }
        if sources.len() > MAX_METHODS || !sources.iter().all(|s| base.compatible(*s)) {
            review.state = State::DifferentPriorities;
            return Some(review);
        }
        review.ids = sources.iter().map(|s| s.stamp.edit.id).collect();
        if sources.len() == 1 && base.check.is_none() && base.stamp.check == Kind::TraceUses {
            review.value = super::value::Value::compare(
                self.rows
                    .iter()
                    .copied()
                    .filter(|r| base.response(r).is_some()),
                question,
            );
        }
        let mut selected = std::collections::HashMap::new();
        let mut adoptions = Vec::new();
        for &r in &self.rows {
            let mut votes = sources.iter().filter_map(|s| s.response(r));
            let Some(vote) = votes.next() else { continue };
            // Coalescing never gives a newer proposal credit for an older
            // exposure. A reported problem remains grounds for caution.
            if vote < Response::Failed && votes.count() + 1 != sources.len() {
                continue;
            }
            // Following the explicitly suggested cheaper route must not
            // retire a practice for disuse. Count that result separately.
            if vote == Response::Unused
                && r.method_use
                    .as_ref()
                    .is_some_and(|m| m.read_first.is_some())
            {
                continue;
            }
            if vote != Response::Unused {
                adoptions.push(*r.turn.0.as_bytes());
            }
            let item = selected.entry(r.owner).or_insert((vote, r));
            if vote >= item.0 {
                *item = (vote, r)
            }
        }
        // Fixed-size unique IDs give the same digest regardless of which
        // task is active. No task names, paths or new clock are needed.
        if !adoptions.is_empty() {
            adoptions.sort_unstable();
            review.after = Some(ContentDigest::sha256_bytes(adoptions.as_flattened()));
        }
        let o = &mut review.outcomes;
        let mut positive = HashSet::new();
        for (_, (v, r)) in selected {
            if v == Response::Unused {
                o.unused += 1;
                if r.method_use
                    .as_ref()
                    .is_some_and(|m| m.after == review.after)
                {
                    o.unused_since_use += 1;
                }
                continue;
            }
            o.observed += 1;
            o.decisions += usize::from(r.decisions);
            if v == Response::Corrected {
                o.corrected += 1;
            }
            if v == Response::Worked {
                o.worked += 1;
                positive.insert(r.question);
            }
            if base.check.is_some()
                && let Some(now) = r.check
            {
                if now.passed {
                    o.passed += 1;
                } else {
                    o.failed += 1;
                }
            }
        }
        review.state = if o.corrected > 0 || o.failed > 0 {
            State::Counterexample
        } else if o.unused_since_use >= 2 {
            State::Unused
        } else if positive.len() >= 2 {
            State::Supported
        } else if o.observed > 0 {
            State::Observed
        } else {
            State::Proposed
        };
        Some(review)
    }
}
