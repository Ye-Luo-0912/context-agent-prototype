//! A reader can try a principle across separately controlled cases of
//! one purpose. Reconstruct the comparison from the live, bounded history.
//! Neither the author nor a visitor can supply the controls or their grades.
use super::super::{
    related::{Generalized, Offer, Stage, Stats, Transfer},
    value::{Pair, Path, route},
};
use super::*;
use agent_contracts::{GuideStrategy, GuideStrategyEdit};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Proposal {
    pub(super) edit: GuideStrategyEdit,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    claim: Option<GuideStrategy>,
}

impl Method {
    pub(crate) fn principle(&self) -> Option<&GuideStrategy> {
        self.strategy.as_deref()?.claim.as_ref()
    }

    pub(super) fn valid_strategy(&self) -> bool {
        self.strategy.as_deref().is_none_or(|proposal| {
            let e = proposal.edit;
            let mut purposes = self
                .claim
                .cases
                .iter()
                .filter(|c| c.try_related)
                .map(|c| c.purpose);
            let first = purposes.next().flatten();
            let rest = purposes.collect::<Vec<_>>();
            e.method_id == self.stamp.edit.id
                && !e.id.0.is_nil()
                && e.id != e.method_id
                && e.revision > 0
                && (e.revision > 1) == e.replaces.is_some()
                && e.replaces
                    .is_none_or(|id| !id.0.is_nil() && id != e.id && id != e.method_id)
                && e.unless == proposal.claim.as_ref().map(|c| c.unless)
                && proposal.claim.as_ref().is_none_or(|c| c.validate().is_ok())
                && e.revision.is_multiple_of(2) == proposal.claim.is_none()
                && first.is_some()
                && !rest.is_empty()
                && rest.iter().all(|p| *p == first)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StrategyState {
    Available,
    Trial,
    Supported,
    CasePaused,
    EvidenceChanged,
    Counterexample,
    BroaderEvidence,
    SearchRetained,
    Conflict,
    Withdrawn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StrategyOffer {
    pub basis: ContentDigest,
    pub method_id: OperationId,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Shared {
    comparison: Option<Comparison>,
    corrected: bool,
    expanded: usize,
    positives: HashSet<ContentDigest>,
    stats: Stats,
    pub(super) savings: Vec<(TurnId, u16)>,
}

#[derive(Debug, Clone)]
struct Comparison {
    basis: ContentDigest,
    evidence: ContentDigest,
    strategy: Strategy,
    owners: HashSet<TaskId>,
    questions: HashSet<ContentDigest>,
    /// Separate the trial from both its controls and a withdrawn attempt.
    active: Option<(Generalized, ContentDigest)>,
}

pub(crate) struct Summary {
    pub state: Option<StrategyState>,
    pub offer: Option<StrategyOffer>,
    pub withdraw: bool,
    pub stats: Stats,
    pub expanded: usize,
    comparison: Option<Comparison>,
}

impl Summary {
    pub(super) fn exposure(
        &self,
        question: ContentDigest,
        reader: TaskId,
    ) -> Option<(Transfer, Strategy)> {
        let stage = match self.state? {
            StrategyState::Trial => Stage::Candidate,
            StrategyState::Supported => Stage::Supported,
            _ => return None,
        };
        let c = self.comparison.as_ref()?;
        if c.owners.contains(&reader) || c.questions.contains(&question) {
            return None;
        }
        let (generalized, basis) = c.active?;
        let offer = Offer {
            question,
            evidence: c.evidence,
            basis,
            stage,
            generalized: Some(generalized),
        };
        Some((Transfer::from_strategy(offer, self.stats), c.strategy))
    }
}

impl Shared {
    pub(super) fn summary(&self, method: &Method, conflict: bool) -> Summary {
        use StrategyState::*;
        let withdraw = method.principle().is_some();
        let available = self
            .comparison
            .as_ref()
            .filter(|_| !conflict && !self.corrected && self.expanded == 0);
        let state = if withdraw {
            Some(
                if method
                    .bindings
                    .iter()
                    .any(|b| b.held() && b.policy_since.is_some())
                {
                    // This was an intentional narrowing. Do not manufacture
                    // a source change or repeatedly prompt a second review.
                    CasePaused
                } else if conflict {
                    Conflict
                } else if self.corrected {
                    Counterexample
                } else if self.expanded > 0 {
                    BroaderEvidence
                } else if available.is_none_or(|c| c.active.is_none()) {
                    EvidenceChanged
                } else if self.stats.searched_worked >= 2 && self.positives.len() < self.stats.pairs
                {
                    SearchRetained
                } else if self.positives.len() == self.stats.pairs {
                    Supported
                } else {
                    Trial
                },
            )
        } else if method.strategy.is_some() {
            Some(Withdrawn)
        } else if available.is_some() {
            Some(Available)
        } else {
            None
        };
        let offer = available.filter(|_| !withdraw).map(|c| StrategyOffer {
            basis: c.basis,
            method_id: method.stamp.edit.id,
        });
        Summary {
            state,
            offer,
            withdraw,
            stats: self.stats,
            expanded: self.expanded,
            comparison: self.comparison.clone(),
        }
    }
}

struct Controls<'a> {
    rows: Vec<(Source, Pair, &'a Outcome, &'a Outcome)>,
    owners: HashSet<TaskId>,
    questions: HashSet<ContentDigest>,
}

impl<'a> Study<'a> {
    fn controls(&self, mine: &[&Source], reviews: &[Review]) -> Option<Controls<'a>> {
        let mut rows = Vec::new();
        let mut owners = HashSet::new();
        let mut questions = HashSet::new();
        let mut purpose = None;
        for (&source, review) in mine.iter().zip(reviews) {
            if source.policy_since.is_none() {
                continue;
            }
            if !source.active
                || source.purpose.is_none()
                || purpose.is_some() && purpose != source.purpose
                || matches!(
                    review.state,
                    State::Counterexample | State::Unused | State::SourceWithdrawn
                )
            {
                return None;
            }
            purpose = source.purpose;
            // Cases with enough evidence of their own keep their existing
            // within-case route. Never cherry-pick one favorable pair.
            let [(pair, a, b)] = review.samples.controls.as_slice() else {
                return None;
            };
            let search = self.rows.iter().copied().find(|r| r.turn == *a)?;
            let direct = self.rows.iter().copied().find(|r| r.turn == *b)?;
            if !owners.insert(search.owner)
                || !owners.insert(direct.owner)
                || !questions.insert(pair.question)
            {
                return None;
            }
            rows.push((*source, *pair, search, direct));
        }
        if rows.len() < 2 {
            return None;
        }
        rows.sort_by_key(|(s, _, _, _)| s.scope);
        let (_, first, reference, other) = rows[0];
        if !rows.iter().all(|(_, pair, a, b)| {
            pair.evidence == first.evidence
                && a.closing == reference.closing
                && a.strategy == reference.strategy
                && a.decisions == reference.decisions
                && b.decisions == other.decisions
        }) {
            return None;
        }
        Some(Controls {
            rows,
            owners,
            questions,
        })
    }

    pub(super) fn shared_strategy(
        &self,
        mine: &[&Source],
        reviews: &[Review],
        method: &Method,
    ) -> Shared {
        let mut out = Shared::default();
        if mine.iter().any(|s| s.case_held && s.policy_since.is_some())
            || mine.iter().filter(|s| s.policy_since.is_some()).count() < 2
        {
            return out;
        }
        out.expanded = self
            .rows
            .iter()
            .filter(|row| {
                mine.iter()
                    .any(|s| s.policy_since.is_some() && s.expanded(row))
            })
            .map(|r| r.owner)
            .collect::<HashSet<_>>()
            .len();
        let mut harmful = HashSet::new();
        let mut matched = Vec::new();
        for &r in &self.rows {
            let Some(source) = mine
                .iter()
                .copied()
                .find(|s| s.policy_since.is_some() && s.response(r).is_some())
            else {
                continue;
            };
            if r.needs_correction() || r.check.is_some_and(|c| !c.passed) {
                harmful.insert(r.owner);
            }
            matched.push((source, r));
        }
        out.corrected = !harmful.is_empty();
        out.stats.corrected = harmful.len();
        let Some(controls) = self.controls(mine, reviews) else {
            return out;
        };
        let (_, first, reference, _) = controls.rows[0];
        let Some(strategy) = reference.strategy else {
            return out;
        };
        let sources = controls
            .rows
            .iter()
            .map(|(s, p, _, _)| (s.scope, s.born, s.policy_since, p))
            .collect::<Vec<_>>();
        let basis = ContentDigest::sha256_bytes(
            serde_json::json!(("strategy.v1", method.stamp.edit.id, sources))
                .to_string()
                .as_bytes(),
        );
        let active = method.strategy.as_ref().and_then(|p| {
            let unless = p.edit.unless?;
            let token = ContentDigest::sha256_bytes(
                serde_json::json!((p.edit.id, basis, unless))
                    .to_string()
                    .as_bytes(),
            );
            (p.edit.basis == basis).then_some((
                Generalized {
                    id: p.edit.id,
                    unless,
                },
                token,
            ))
        });
        out.stats.pairs = controls.rows.len();
        out.comparison = Some(Comparison {
            basis,
            evidence: first.evidence,
            strategy,
            owners: controls.owners.clone(),
            questions: controls.questions.clone(),
            active,
        });
        let Some((generalized, trial)) = active else {
            return out;
        };
        let mut owners = HashMap::new();
        let mut questions = HashMap::new();
        let mut trials = Vec::new();
        for (source, row) in matched {
            let Some(usage) = row.method_use.as_deref() else {
                continue;
            };
            let Some(offer) = usage.related.as_deref() else {
                continue;
            };
            if offer.generalized != Some(generalized)
                || offer.basis != trial
                || offer.evidence != first.evidence
                || usage.policy_since != source.policy_since
                || controls.owners.contains(&row.owner)
                || controls.questions.contains(&row.question)
            {
                continue;
            }
            *owners.entry(row.owner).or_insert(0usize) += 1;
            *questions.entry(row.question).or_insert(0usize) += 1;
            trials.push((source, row));
        }
        for (s, r) in trials {
            if owners[&r.owner] != 1
                || questions[&r.question] != 1
                || r.evidence != first.evidence
                || r.closing != reference.closing
                || r.strategy != reference.strategy
            {
                out.stats.other += 1;
                continue;
            }
            let good = r.feedback.is_some_and(|f| f.result == ReplyResult::Worked);
            match route(r) {
                Some(Path::Originals) => {
                    out.stats.read += 1;
                    if good && r.decisions < reference.decisions && r.tools < reference.tools {
                        if let Some(scope) = s.scope {
                            out.positives.insert(scope);
                        }
                        out.stats.worked += 1;
                        let fewer = reference.decisions - r.decisions;
                        out.stats.fewer_decisions += usize::from(fewer);
                        out.savings.push((r.turn, fewer));
                    }
                }
                Some(Path::Search) => {
                    out.stats.searched += 1;
                    out.stats.searched_worked += usize::from(good);
                }
                _ => out.stats.other += 1,
            }
        }
        out
    }
}

impl History {
    pub(in crate::execution::task_notes) fn change_strategy(
        &mut self,
        owner: TaskId,
        key: Key,
        menu: Menu,
        id: OperationId,
        proposal: Option<(StrategyOffer, &GuideStrategy)>,
    ) -> Option<(GuideStrategyEdit, Option<ContentDigest>)> {
        if menu.parked() || self.menu(owner, key, false)? != menu {
            return None;
        }
        let e = menu.existing?;
        let row = self
            .0
            .iter_mut()
            .find(|r| r.owner == owner && r.key == key && r.turn == e.edit.basis_turn)?;
        let confirmed = row.method_basis() == Some(e.basis);
        let method = row.method.as_mut()?;
        let old = method.strategy.as_deref();
        let (claim, basis, inputs) = if let Some((offer, claim)) = proposal {
            claim.validate().ok()?;
            if !confirmed || offer.method_id != e.edit.id || method.principle().is_some() {
                return None;
            }
            (Some(claim.clone()), offer.basis, Some(row.inputs?))
        } else {
            method.principle()?;
            (None, old?.edit.basis, None)
        };
        let edit = GuideStrategyEdit {
            id,
            method_id: e.edit.id,
            basis,
            replaces: menu.strategy,
            revision: old.map_or(0, |p| p.edit.revision).checked_add(1)?,
            unless: claim.as_ref().map(|c| c.unless),
        };
        method.clear_review();
        method.strategy = Some(Box::new(Proposal { edit, claim }));
        self.validate(Some(owner)).ok()?;
        Some((edit, inputs))
    }
}
