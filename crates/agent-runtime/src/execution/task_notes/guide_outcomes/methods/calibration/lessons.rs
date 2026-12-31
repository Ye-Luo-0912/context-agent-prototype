//! Two independent, like-for-like review comparisons can support a limited
//! warning about a procedure. Keep the identity of each experiment. A
//! method never inherits another publication's evidence, votes or grade.
use super::*;
use crate::execution::task_notes::TaskNotes;
use agent_contracts::{GuideStrategy, GuideStrategyEdit, GuideStrategyGuard};
mod observations;
use observations::Example;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Pattern {
    OriginalsCorrected,
    ReviewCorrected,
    BothWorked,
    Mixed,
}

impl Pattern {
    fn from_pair(pair: Pair) -> Self {
        use ReplyResult::{NeedsCorrection, Worked};
        match (pair.originals, pair.reviewed) {
            (NeedsCorrection, Worked) => Self::OriginalsCorrected,
            (Worked, NeedsCorrection) => Self::ReviewCorrected,
            (Worked, Worked) => Self::BothWorked,
            _ => Self::Mixed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct Across {
    pub pairs: u8,
    pub predicted: GuideExpectation,
    pub pattern: Pattern,
    pub originals_rounds: u16,
    pub reviewed_rounds: u16,
    pub child_rounds: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unless: Option<GuideStrategyGuard>,
    #[serde(skip)]
    pub receipt: Option<ContentDigest>,
}

// The operator can locate a receipt by hashing the UUID bytes of its
// turn_id. No foreign owner, executable address, answer or path is copied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Trace {
    origin: ContentDigest,
    originals: ContentDigest,
    reviewed: ContentDigest,
    // Binds the exact source and policy, verdict revisions and costs.
    identity: ContentDigest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    profile: ContentDigest,
    purpose: Purpose,
    check: Kind,
    expected: GuideExpectation,
    pattern: Pattern,
    case_index: u8,
    traces: [Trace; 2],
}

fn fingerprint(value: impl Serialize) -> Option<ContentDigest> {
    Some(ContentDigest::sha256_bytes(
        &serde_json::to_vec(&value).ok()?,
    ))
}

fn receipt(turn: TurnId) -> ContentDigest {
    ContentDigest::sha256_bytes(turn.0.as_bytes())
}

impl Proof {
    // Changing the prose, moving to the peer or withdrawing and reissuing
    // the same comparison cannot discard a later counterexample.
    fn cohort(&self) -> Option<ContentDigest> {
        let mut traces = self.traces.map(|t| t.identity);
        traces.sort_unstable();
        fingerprint((
            "review-exposure.v1",
            self.profile,
            self.purpose,
            self.check,
            self.expected,
            traces,
        ))
    }
    fn basis(&self, method: OperationId) -> Option<ContentDigest> {
        fingerprint(("review-rule.v1", method, self))
    }
}

/// The text stays with the author and disappears on withdrawal. Retain
/// the revision marker and non-addressable links to the original receipts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Rule {
    pub(crate) edit: GuideStrategyEdit,
    proof: Proof,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    claim: Option<GuideStrategy>,
}

impl Method {
    pub(in crate::execution::task_notes::guide_outcomes::methods) fn valid_rule(
        &self,
        row: &Outcome,
    ) -> bool {
        let Some(rule) = self.review_rule.as_deref() else {
            return true;
        };
        let e = rule.edit;
        let p = rule.proof;
        let mut turns = HashSet::new();
        let Some(case) = self.claim.cases.get(usize::from(p.case_index)) else {
            return false;
        };
        e.method_id == self.stamp.edit.id
            && !e.id.0.is_nil()
            && e.id != e.method_id
            && e.revision > 0
            && (e.revision > 1) == e.replaces.is_some()
            && e.replaces
                .is_none_or(|id| !id.0.is_nil() && id != e.id && id != e.method_id)
            && e.unless == rule.claim.as_ref().map(|c| c.unless)
            && rule.claim.as_ref().is_none_or(|c| c.validate().is_ok())
            && e.revision.is_multiple_of(2) == rule.claim.is_none()
            && p.basis(e.method_id) == Some(e.basis)
            && p.profile.as_bytes() != &[0; 32]
            && p.pattern != Pattern::Mixed
            && applicable(p.purpose)
            && case.purpose == Some(p.purpose)
            && case.check == p.check
            && p.traces[0].origin == receipt(row.turn)
            && p.traces[0].identity != p.traces[1].identity
            && p.traces.iter().all(|t| {
                t.identity.as_bytes() != &[0; 32]
                    && [t.origin, t.originals, t.reviewed]
                        .into_iter()
                        .all(|d| d.as_bytes() != &[0; 32] && turns.insert(d))
            })
    }

    pub(crate) fn review_principle(&self) -> Option<&GuideStrategy> {
        self.review_rule.as_deref()?.claim.as_ref()
    }
}

fn applicable(purpose: Purpose) -> bool {
    matches!(
        purpose,
        Purpose::Behavior | Purpose::Exception | Purpose::Definition
    )
}

/// The keys are transient. Reopen both heads and recheck disjoint, exact
/// file sets before showing, committing or using this comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sources(pub [(Key, ContentDigest); 2]);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub sources: Sources,
    pub case_index: u8,
    pub view: Across,
    pub purpose: Purpose,
    pub check: Kind,
    pub controls: [Pair; 2],
    method_id: OperationId,
    proof: Proof,
}

impl Candidate {
    pub(crate) fn matches(self, edit: GuideStrategyEdit) -> bool {
        edit.method_id == self.method_id && self.proof.basis(self.method_id) == Some(edit.basis)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    Available,
    Active,
    Withdrawn,
    EvidenceChanged,
    Contradiction,
    AlreadyCovered,
    LaterCorrection,
}

/// Outcomes after seeing the rule. No attribution of success to the rule.
#[derive(Default, Debug, Clone, Copy, Serialize)]
pub(crate) struct Later {
    pub rated_tasks: usize,
    pub corrected: usize,
    pub reviewed: usize,
    pub child_rounds: usize,
}

#[derive(Debug, Default)]
pub(crate) struct Status {
    pub state: Option<State>,
    pub proposal: Option<Candidate>,
    pub sources: Option<Sources>,
    pub later: Later,
}

impl History {
    pub(in crate::execution::task_notes) fn change_rule(
        &mut self,
        owner: TaskId,
        key: Key,
        menu: Menu,
        id: OperationId,
        proposal: Option<(Candidate, &GuideStrategy)>,
    ) -> Option<GuideStrategyEdit> {
        if self.menu(owner, key, false)? != menu {
            return None;
        }
        let stamp = menu.existing?;
        let row = self
            .0
            .iter_mut()
            .find(|r| r.owner == owner && r.key == key && r.turn == stamp.edit.basis_turn)?;
        let same = row.method_basis() == Some(stamp.basis);
        let method = row.method.as_mut()?;
        let old = method.review_rule.as_deref();
        let (claim, proof) = if let Some((candidate, claim)) = proposal {
            claim.validate().ok()?;
            if !same
                || menu.parked()
                || method.review_principle().is_some()
                || candidate.method_id != stamp.edit.id
                || candidate.sources.0[0] != (key, row.inputs?)
                || *menu.held.get(usize::from(candidate.case_index))?
                || candidate.view.pattern == Pattern::Mixed
            {
                return None;
            }
            (Some(claim.clone()), candidate.proof)
        } else {
            method.review_principle()?;
            (None, old?.proof)
        };
        let edit = GuideStrategyEdit {
            id,
            method_id: stamp.edit.id,
            revision: old.map_or(0, |o| o.edit.revision).checked_add(1)?,
            replaces: menu.review_rule,
            basis: proof.basis(stamp.edit.id)?,
            unless: claim.as_ref().map(|c| c.unless),
        };
        method.clear_review();
        method.review_rule = Some(Box::new(Rule { edit, proof, claim }));
        self.validate(Some(owner)).ok()?;
        Some(edit)
    }
}

pub(crate) struct Catalog {
    profile: ContentDigest,
    examples: Vec<Example>,
    concerns: Vec<(ContentDigest, GuideExpectation, Seen)>,
    later: Vec<(ContentDigest, Sample)>,
}

struct ComparisonSet<'a> {
    first: &'a Example,
    second: &'a Example,
    view: Across,
}

impl ComparisonSet<'_> {
    fn proposal(&self, profile: ContentDigest) -> Option<Candidate> {
        let a = self.first;
        let b = self.second;
        let purpose = a.source.purpose?;
        let check = a.source.kind;
        Some(Candidate {
            sources: Sources([(a.key, a.source.inputs), (b.key, b.source.inputs)]),
            case_index: a.index,
            method_id: a.source.stamp.edit.id,
            view: self.view,
            purpose,
            check,
            controls: [a.pair, b.pair],
            proof: Proof {
                profile,
                purpose,
                check,
                case_index: a.index,
                expected: self.view.predicted,
                pattern: self.view.pattern,
                traces: [a.trace, b.trace],
            },
        })
    }

    fn reverse(&self) -> Self {
        Self {
            first: self.second,
            second: self.first,
            view: self.view,
        }
    }

    fn contains(&self, owner: TaskId) -> bool {
        self.first.owners.contains(&owner) || self.second.owners.contains(&owner)
    }
}

impl Catalog {
    fn set(&self, purpose: Purpose, kind: Kind) -> Option<ComparisonSet<'_>> {
        let mut rows = self
            .examples
            .iter()
            .filter(|e| e.source.purpose == Some(purpose) && e.source.kind == kind);
        let a = rows.next()?;
        let b = rows.next()?;
        // Never choose the two most flattering observations. Another
        // eligible comparison requires a new decision about scope.
        if rows.next().is_some()
            || a.expected != b.expected
            || a.question == b.question
            || a.key.memory_id == b.key.memory_id
            || a.source.inputs == b.source.inputs
            || a.source.evidence == b.source.evidence
            || a.source.born == b.source.born
            || a.owners.iter().any(|id| b.owners.contains(id))
        {
            return None;
        }
        let mut pattern = Pattern::from_pair(a.pair);
        let cases = [
            a.source.independent_binding()?,
            b.source.independent_binding()?,
        ];
        if pattern != Pattern::from_pair(b.pair)
            || self.concerns.iter().any(|&(case, expected, path)| {
                cases.contains(&case)
                    && expected == a.expected
                    && match path {
                        Seen::Originals => pattern != Pattern::OriginalsCorrected,
                        Seen::Independent => pattern != Pattern::ReviewCorrected,
                        _ => true,
                    }
            })
        {
            pattern = Pattern::Mixed
        }
        Some(ComparisonSet {
            first: a,
            second: b,
            view: Across {
                pairs: 2,
                predicted: a.expected,
                pattern,
                originals_rounds: a
                    .pair
                    .originals_rounds
                    .checked_add(b.pair.originals_rounds)?,
                reviewed_rounds: a.pair.reviewed_rounds.checked_add(b.pair.reviewed_rounds)?,
                child_rounds: a.child.checked_add(b.child)?,
                unless: None,
                receipt: None,
            },
        })
    }

    fn later(&self, proof: Proof) -> Later {
        let mut counts = Later::default();
        let Some(id) = proof.cohort() else {
            return counts;
        };
        let mut tasks = HashSet::new();
        let mut adverse = HashSet::new();
        let mut reviewed = HashSet::new();
        for (key, s) in &self.later {
            if *key != id || s.effort.expected != proof.expected {
                continue;
            }
            let Some(f) = s.feedback.filter(|v| v.result != ReplyResult::Withdrawn) else {
                continue;
            };
            tasks.insert(s.owner);
            if f.result == ReplyResult::NeedsCorrection {
                adverse.insert(s.owner);
            }
            if s.effort.observed == Seen::Independent {
                reviewed.insert(s.owner);
                counts.child_rounds += usize::from(s.effort.child_decisions);
            }
        }
        counts.rated_tasks = tasks.len();
        counts.corrected = adverse.len();
        counts.reviewed = reviewed.len();
        counts
    }

    pub(crate) fn owner(&self, method: &Method) -> Status {
        let mut result = Status::default();
        let id = method.stamp.edit.id;
        let rule = method.review_rule.as_deref();
        if let Some(r) = rule {
            result.state = Some(if r.claim.is_some() {
                State::EvidenceChanged
            } else {
                State::Withdrawn
            });
            if r.claim.is_some() && r.proof.profile != self.profile {
                return result;
            }
        }
        let mut candidates = self
            .examples
            .iter()
            .filter(|e| e.source.stamp.edit.id == id);
        let Some(a) = candidates.next() else {
            return result;
        };
        if candidates.next().is_some() {
            return result;
        }
        let Some(group) = a.source.purpose.and_then(|p| self.set(p, a.source.kind)) else {
            return result;
        };
        let group = if group.first.source.stamp.edit.id == id {
            group
        } else {
            group.reverse()
        };
        let Some(proposal) = group.proposal(self.profile) else {
            return result;
        };
        result.sources = Some(proposal.sources);
        result.later = self.later(proposal.proof);
        if result.later.corrected > 0 {
            result.state = Some(State::LaterCorrection);
        } else if group.view.pattern == Pattern::Mixed {
            result.state = Some(State::Contradiction);
        } else if let Some(active) = a.rule {
            if proposal.matches(active) && group.second.rule.is_none() {
                result.state = Some(State::Active);
            }
        } else if method.review_principle().is_none() {
            if group.second.rule.is_some() {
                result.state = Some(State::AlreadyCovered);
            } else {
                if rule.is_none() {
                    result.state = Some(State::Available)
                }
                result.proposal = Some(proposal);
            }
        }
        result
    }

    pub(crate) fn for_reader(
        &self,
        study: &Study<'_>,
        key: Key,
        review: &Review,
    ) -> Option<(Sources, Across)> {
        let [born] = review.ids.as_slice() else {
            return None;
        };
        let set = self.set(review.purpose?, review.kind)?;
        // No recycling the authors, controls or questions that suggested
        // this rule. Only a new case in a third publication can see it.
        let origin = study.sources.iter().find(|s| {
            s.active
                && s.born == *born
                && s.scope == review.scope
                && s.purpose == review.purpose
                && s.kind == review.kind
        })?;
        let question = review.question?;
        if set.contains(study.reader)
            || set.contains(origin.owner)
            || study.reader == origin.owner
            || [set.first, set.second].into_iter().any(|e| {
                e.key.memory_id == key.memory_id || e.source.born == *born || e.question == question
            })
        {
            return None;
        }
        let proposal = set.proposal(self.profile)?;
        let mut view = set.view;
        // A suspended rule must not keep suggesting its previous
        // direction indirectly via a favorable historical summary.
        if self.later(proposal.proof).corrected > 0 {
            return None;
        }
        if view.pattern != Pattern::Mixed {
            view.unless = match (set.first.rule, set.second.rule) {
                (Some(rule), None) if proposal.matches(rule) => rule.unless,
                (None, Some(rule)) if set.reverse().proposal(self.profile)?.matches(rule) => {
                    rule.unless
                }
                _ => None,
            };
        }
        if view.unless.is_some() {
            view.receipt = Some(proposal.proof.cohort()?);
        }
        Some((proposal.sources, view))
    }
}
