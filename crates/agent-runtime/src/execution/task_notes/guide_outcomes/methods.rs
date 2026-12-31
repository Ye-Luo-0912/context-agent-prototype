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

mod organization;
mod reflection;
mod shelf;
pub(crate) use shelf::Observation as ShelfObservation;
mod returns;
mod strategy;
use agent_contracts::GuideMethodPurpose as Purpose;
pub(crate) use reflection::Attention;
pub(super) use returns::Samples;
pub(crate) use returns::{Accounting, Demand};
pub(crate) use strategy::{StrategyOffer, StrategyState};
pub(crate) mod calibration;
mod judgment;
use agent_contracts::{GuideMethodControl as Control, GuideMethodState as Status};
pub(crate) use judgment::{Expansion, Fit, Judgments};
pub(crate) use organization::{OwnerReview, signature};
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
    /// Only a commitment to the particular shelving period. Not a use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shelf: Option<ContentDigest>,
    /// Only for unassisted, fully grounded split reads. No file names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<Box<super::trials::Split>>,
}

pub(crate) fn token(name: &str) -> ContentDigest {
    ContentDigest::sha256_bytes(name.as_bytes())
}

impl Grounding {
    fn valid(&self, r: &Outcome) -> bool {
        let count = u16::from(self.files);
        (2..=4).contains(&self.files)
            && (1..=8).contains(&self.terms.len())
            && self.shelf.is_none_or(|id| {
                id.as_bytes() != &[0; 32]
                    && r.method_use.is_none()
                    && r.check.is_none()
                    && !r.in_trial()
            })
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    bindings: Vec<organization::Binding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) control: Option<Box<Control>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reviewed: Option<Box<agent_contracts::GuideMethodReview>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    watched: Vec<ContentDigest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    strategy: Option<Box<strategy::Proposal>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    review_rule: Option<Box<calibration::lessons::Rule>>,
    /// Earlier non-authoring edits whose latest marker has been replaced.
    #[serde(default, skip_serializing_if = "returns::zero")]
    prior_actions: u64,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<ContentDigest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_since: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related: Option<Box<super::related::Offer>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<Purpose>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit: Option<Fit>,
    /// One exception to an initial acceptance after seeing the originals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_read: Option<Fit>,
    /// A verified challenge reached beyond the original input set.
    /// Excluded from all comparable savings and adoption counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expanded: Option<Box<Expansion>>,
    /// Optional first-packet decision, scoped to the configured profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forecast: Option<Box<calibration::Forecast>>,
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
                m.valid_fit(self)
                    && (m.forecast.is_none() || self.effort().is_some())
                    && m.when_quoted != Some(m.focus)
                    && (m.scope.is_none()
                        || (m.when_quoted.is_none() && m.check != Kind::RecheckSuite))
                    && m.policy_since.is_none_or(|v| {
                        v > 0 && m.check == Kind::TraceUses && m.scope.is_some() && m.ids.len() == 1
                    })
                    && m.related.as_deref().is_none_or(|a| a.valid_for(self, m))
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
                    && m.valid_structure(self)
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
    pub control: Option<Control>,
    // Bind a listing to every case, including a pause followed by reactivation.
    case_edits: [Option<OperationId>; 3],
    pub held: [bool; 3],
    pub case_count: usize,
    reviewed: Option<OperationId>,
    strategy: Option<OperationId>,
    review_rule: Option<OperationId>,
    pub delayed: bool,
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
            if let Some(id) = row
                .grounding
                .as_ref()
                .and_then(|g| g.split.as_ref()?.dismissed)
                && !ids.insert(id)
            {
                return false;
            }
            if let Some(p) = &row.proposal
                && !ids.insert(p.edit.id)
            {
                return false;
            }
            if let Some(m) = &row.method {
                if keys.contains(&row.key) || !ids.insert(m.stamp.edit.id) {
                    return false;
                }
                if let Some(c) = &m.control
                    && !ids.insert(c.id)
                {
                    return false;
                }
                for c in m.bindings.iter().filter_map(|b| b.control.as_deref()) {
                    if !ids.insert(c.id) {
                        return false;
                    }
                }
                if let Some(plan) = &m.strategy
                    && !ids.insert(plan.edit.id)
                {
                    return false;
                }
                if let Some(rule) = &m.review_rule
                    && !ids.insert(rule.edit.id)
                {
                    return false;
                }
                if let Some(a) = &m.reviewed
                    && !ids.insert(a.id)
                {
                    return false;
                }
                for prior in m
                    .bindings
                    .iter()
                    .map(|b| b.born)
                    .filter(|v| *v != m.stamp.edit.id)
                    .collect::<HashSet<_>>()
                {
                    if !ids.insert(prior) {
                        return false;
                    }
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
            control: None,
            case_edits: [None; 3],
            held: [false; 3],
            case_count: 0,
            reviewed: None,
            strategy: None,
            review_rule: None,
            delayed: false,
        };
        for r in self
            .0
            .iter()
            .rev()
            .filter(|r| r.owner == owner && r.key == key)
        {
            if let Some(method) = &r.method {
                m.existing = Some(method.stamp);
                m.case_count = method.bindings.len();
                for (i, binding) in method.bindings.iter().enumerate() {
                    *m.case_edits.get_mut(i)? = binding.control.as_ref().map(|v| v.id);
                    m.held[i] = binding.held();
                }
                m.control = method.control.as_deref().copied();
                m.reviewed = method.reviewed.as_ref().map(|r| r.id);
                m.delayed = !method.watched.is_empty();
                m.strategy = method.strategy.as_ref().map(|s| s.edit.id);
                m.review_rule = method.review_rule.as_ref().map(|s| s.edit.id);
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
        if m.parked() {
            m.source = None;
            m.decision = None;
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
        self.activate(turn)?;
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
                let case_plan = organization::plan(rule);
                if !r.permits(focus, rule.check)
                    || when_quoted
                        .is_some_and(|d| !r.grounding.as_ref().is_some_and(|g| g.contains(d)))
                    || r.method_basis() != Some(basis)
                    || menu.existing.is_some_and(|old| {
                        old.edit.basis_turn == turn
                            && old.focus == focus
                            && old.when_quoted == when_quoted
                            && old.case_plan == case_plan
                            && (case_plan.is_some() || old.check == rule.check)
                            && old.basis == basis
                    })
                {
                    return None;
                }
                let stamp = Edit {
                    edit: edit_id(turn)?,
                    basis,
                    when_quoted,
                    case_plan,
                    focus,
                    check: rule.check,
                };
                let previous = menu
                    .existing
                    .and_then(|e| self.row(owner, key, e.edit.basis_turn))
                    .and_then(|r| r.method.as_deref());
                update = Some(Method::create(stamp, rule, previous));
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
            row.method = Some(new.into());
            self.activate(source_turn)?;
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
    CompareOnly,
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
    pub judgments: Judgments,
    question: Option<ContentDigest>,
    pub purpose: Option<Purpose>,
    focus: ContentDigest,
    pub value: super::value::Value,
    pub required_strategy: Option<Strategy>,
    pub expanded: usize,
    samples: returns::Samples,
    scope: Option<ContentDigest>,
    pub(crate) kind: Kind,
    policy_since: Option<u64>,
    ids: Vec<OperationId>,
    after: Option<ContentDigest>,
}

impl Review {
    pub(crate) fn exposure(&self) -> Option<Use> {
        matches!(
            self.state,
            State::Proposed | State::Observed | State::Supported | State::CompareOnly
        )
        .then(|| Use {
            ids: self.ids.clone(),
            after: self.after,
            when_quoted: self.stamp.when_quoted,
            read_first: self.value.read_first.map(Box::new),
            scope: self.scope,
            policy_since: self.policy_since,
            related: self.value.related.offer.map(Box::new),
            focus: self.focus,
            purpose: self.purpose,
            fit: None,
            after_read: None,
            expanded: None,
            forecast: None,
            check: self.kind,
        })
    }
}

#[derive(Clone, Copy)]
struct Source {
    stamp: Edit,
    focus: ContentDigest,
    purpose: Option<Purpose>,
    owner: TaskId,
    inputs: ContentDigest,
    evidence: ContentDigest,
    check: Option<Check>,
    active: bool,
    basis_active: bool,
    has_strategy: bool,
    case_held: bool,
    any_held: bool,
    scope: Option<ContentDigest>,
    kind: Kind,
    born: OperationId,
    policy_since: Option<u64>,
}

impl Source {
    fn from(r: &Outcome) -> Option<Self> {
        let stamp = r.method.as_ref()?.stamp;
        let basis_active = r.method_basis() == Some(stamp.basis);
        Some(Self {
            stamp,
            focus: stamp.focus,
            purpose: None,
            owner: r.owner,
            inputs: r.inputs?,
            evidence: r.evidence,
            check: r.check,
            basis_active,
            has_strategy: r.method.as_ref()?.principle().is_some(),
            case_held: false,
            any_held: r
                .method
                .as_ref()?
                .bindings
                .iter()
                .any(organization::Binding::held),
            active: basis_active
                && r.method
                    .as_ref()?
                    .control
                    .as_deref()
                    .is_none_or(|c| c.state == Status::Active),
            scope: None,
            kind: stamp.check,
            born: stamp.edit.id,
            policy_since: None,
        })
    }

    fn compatible(self, other: Self) -> bool {
        self.focus == other.focus
            && self.purpose == other.purpose
            && self.stamp.when_quoted == other.stamp.when_quoted
            && self.kind == other.kind
            && self.scope == other.scope
            && self.policy_since.is_some() == other.policy_since.is_some()
            && self.check == other.check
            && self.inputs == other.inputs
    }

    fn response(self, row: &Outcome) -> Option<Response> {
        if self.purpose.is_some() && row.method_use.as_ref()?.effective_fit() != Some(Fit::Apply) {
            return None;
        }
        self.grounded_response(row)
    }

    fn grounded_response(self, row: &Outcome) -> Option<Response> {
        let seen = row.method_use.as_ref()?;
        if row.owner == self.owner
            || row.inputs != Some(self.inputs)
            || self.kind != seen.check
            || self.scope != seen.scope
            || self.focus != seen.focus
            || self.purpose != seen.purpose
            || self.stamp.when_quoted != seen.when_quoted
            || !seen.ids.contains(&self.born)
        {
            return None;
        }
        let pages = row.grounding.as_ref()?;
        let term = pages.terms.iter().find(|s| s.digest == seen.focus)?;
        if seen.when_quoted.is_some_and(|d| !pages.contains(d))
            || self
                .scope
                .is_some_and(|d| signature(pages.terms.iter().map(|t| t.digest)) != d)
        {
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
    reader: TaskId,
    rows: Vec<&'a Outcome>,
    sources: Vec<Source>,
    // Isolated adverse reports on independent deliveries for owner review.
    review_corrections: Vec<calibration::Reviewed>,
    profile: Option<ContentDigest>,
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
            let mut found = false;
            for r in h.0.iter().filter(|r| r.key == key) {
                if task != r.owner || !turns.insert(r.turn) || !r.valid() {
                    return None;
                }
                if let Some(s) = Source::from(r) {
                    if found || !ids.insert(s.stamp.edit.id) {
                        return None;
                    }
                    found = true;
                    let method = r.method.as_deref()?;
                    if method.bindings.is_empty() {
                        sources.push(s);
                    } else {
                        let mut previous = HashSet::new();
                        for (case, b) in method.claim.cases.iter().zip(&method.bindings) {
                            if b.born != s.stamp.edit.id
                                && previous.insert(b.born)
                                && !ids.insert(b.born)
                            {
                                return None;
                            }
                            sources.push(Source {
                                scope: Some(b.scope),
                                active: s.active && !b.held(),
                                case_held: b.held(),
                                focus: organization::subject(s.stamp.focus, case),
                                purpose: case.purpose,
                                kind: case.check,
                                born: b.born,
                                policy_since: b.policy_since,
                                ..s
                            });
                        }
                    }
                }
                rows.push(r);
            }
        }
        Some(Self {
            reader: owner,
            rows,
            sources,
            review_corrections: Vec::new(),
            profile: None,
        })
    }

    /// Only count other tasks that read the same complete evidence for
    /// every requested name. A single owner cannot manufacture recurrence.
    pub(crate) fn recurrence(&self, source: &Outcome, names: &[ContentDigest]) -> Demand {
        if names.is_empty()
            || !source
                .grounding
                .as_ref()
                .is_some_and(|g| names.iter().all(|n| g.contains(*n)))
        {
            return Demand::default();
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
            let (state, only) = tasks.entry(r.owner).or_insert((0, Some(r)));
            if only.is_some_and(|prev| prev.turn != r.turn) {
                *only = None;
            }
            *state = severity.max(*state);
        }
        let mut demand = Demand::default();
        demand.counts[0] = tasks.len();
        for (severity, one) in tasks.into_values() {
            if severity != 0 {
                demand.counts[severity] += 1;
            }
            if let Some(r) = one
                && source
                    .grounding
                    .as_deref()
                    .is_some_and(|g| g.terms.len() == names.len())
            {
                demand.without_method.count(r, severity == 2, names.len());
            }
        }
        demand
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
    ) -> Option<Demand> {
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
        let requested = signature(names.iter().copied());
        let sources = self
            .sources
            .iter()
            .copied()
            .filter(|s| {
                s.active
                    && s.inputs == inputs
                    && names.contains(&s.focus)
                    && s.scope.is_none_or(|d| d == requested)
                    && s.stamp.when_quoted.is_none_or(|d| names.contains(&d))
                    && s.check
                        .is_none_or(|c| verifier == Some((c.recipe, c.source)))
            })
            .collect::<Vec<_>>();
        let mut review = self.review(&sources, Some(question))?;
        // A repeated control can arrive in either order. If both direct
        // arms ran first, a dormant case still has one chance to compare
        // this particular question. Do not revive it for unrelated tasks.
        if review.state == State::Unused
            && !review.value.related.has_correction()
            && let [source] = sources.as_slice()
            && source.owner != self.reader
            && source.policy_since.is_some()
        {
            let mut prior = self
                .rows
                .iter()
                .copied()
                .filter(|r| r.question == question && r.inputs == Some(inputs));
            if let Some(row) = prior.next()
                && prior.next().is_none()
                && row.owner != self.reader
                && source.response(row) == Some(Response::Unused)
                && row
                    .feedback
                    .is_some_and(|f| f.result == ReplyResult::Worked)
                && row.method_use.as_ref().is_some_and(|m| {
                    m.policy_since == source.policy_since
                        && m.read_first.is_none()
                        && m.related.is_none()
                })
                && super::value::route(row) == Some(super::value::Path::Originals)
            {
                review.state = State::CompareOnly;
            }
        }
        // Only a live, separately authored strategy can compare cases.
        // An exact suggestion or a within-case comparison takes priority.
        if let [s] = sources.as_slice()
            && s.has_strategy
            && s.owner != self.reader
            && s.policy_since.is_some()
            && review.value.read_first.is_none()
            && review.value.related.offer.is_none()
            && let Some(summary) = self.owner(s.owner, names).map(|o| o.strategy)
        {
            if let Some((transfer, expected)) = summary.exposure(question, self.reader) {
                review.value.related = transfer;
                review.required_strategy = Some(expected);
            } else if summary.state == Some(StrategyState::BroaderEvidence) {
                review.expanded = summary.expanded;
            }
        }
        // An already reported question (including the original failure)
        // cannot count as a new question for a cross-question trial.
        if review.value.related.offer.is_some()
            && self.rows.iter().any(|r| {
                r.question == question
                    && r.inputs == Some(inputs)
                    && r.method_use.as_ref().is_none_or(|m| m.related.is_none())
                    && (r.check.is_some()
                        || r.feedback
                            .is_some_and(|f| f.result != ReplyResult::Withdrawn))
            })
        {
            review.value.related.offer = None;
        }
        Some(review)
    }

    fn review(&self, sources: &[Source], question: Option<ContentDigest>) -> Option<Review> {
        let base = *sources.first()?;
        let mut review = Review {
            state: State::Proposed,
            stamp: base.stamp,
            purpose: base.purpose,
            focus: base.focus,
            judgments: Judgments::default(),
            question,
            contributors: sources.len(),
            outcomes: Outcomes::default(),
            value: Default::default(),
            required_strategy: None,
            expanded: 0,
            samples: Default::default(),
            kind: base.kind,
            policy_since: base.policy_since.filter(|_| sources.len() == 1),
            scope: base.scope,
            ids: vec![],
            after: None,
        };
        if !base.basis_active {
            review.state = State::SourceWithdrawn;
            return Some(review);
        }
        if sources.len() > MAX_METHODS || !sources.iter().all(|s| base.compatible(*s)) {
            review.state = State::DifferentPriorities;
            return Some(review);
        }
        review.ids = sources.iter().map(|s| s.born).collect();
        if base.purpose.is_some() {
            review.judgments = self.judgments(sources);
        }
        let mut compared = HashSet::new();
        if sources.len() == 1 && base.check.is_none() && base.kind == Kind::TraceUses {
            review.value = super::value::Value::compare(
                self.rows
                    .iter()
                    .copied()
                    .filter(|r| base.response(r).is_some()),
                question,
                base.policy_since,
                &mut compared,
                &mut review.samples,
            );
        }
        if let [source] = sources
            && source.purpose.is_some()
        {
            review.expanded = self
                .rows
                .iter()
                .filter(|r| source.expanded(r))
                .map(|r| r.owner)
                .collect::<HashSet<_>>()
                .len();
            if review.expanded > 0 {
                review.value.read_first = None;
                review.value.related.offer = None;
            }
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
                    .is_some_and(|m| m.read_first.is_some() || m.related.is_some())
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
                if compared.contains(&r.turn) {
                    continue;
                }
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
