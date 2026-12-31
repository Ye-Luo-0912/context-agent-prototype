//! A shelved method is retained at the author's original outcome. New
//! readers never see it. A later verified demand observation can prompt
//! the author to inspect the method, never to silently enable it.
use super::reflection::Reason;
use super::*;
use agent_contracts::GuideFeedbackReason;
use serde_json::json;

impl Menu {
    pub(crate) fn shelved(self) -> bool {
        self.control.is_some_and(|c| c.state == Status::Shelved)
    }
}

impl Method {
    pub(crate) fn can_shelve(&self) -> bool {
        self.claim
            .cases
            .iter()
            .zip(&self.bindings)
            .any(|(case, b)| case.purpose.is_some() && !b.held())
    }
}

/// Exists only between a matched, current publication and the committed
/// observation. Just the digest of this shelving period survives in it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Observation {
    key: Key,
    inputs: ContentDigest,
    evidence: ContentDigest,
    scope: ContentDigest,
    stamp: ContentDigest,
}

impl Observation {
    fn new(row: &Outcome, source: Source, profile: ContentDigest) -> Option<Self> {
        let method = row.method.as_ref()?;
        let control = method.control.as_ref()?;
        if control.state != Status::Shelved
            || source.case_held
            || !source.basis_active
            || source.stamp != method.stamp
            || row.owner != source.owner
            || profile.as_bytes() == &[0; 32]
        {
            return None;
        }
        let fields = (
            "shelved-method.v1",
            profile,
            row.owner,
            row.key,
            control.id,
            source.independent_binding()?,
        );
        Some(Self {
            key: row.key,
            inputs: source.inputs,
            evidence: source.evidence,
            scope: source.scope?,
            stamp: ContentDigest::sha256_bytes(&serde_json::to_vec(&fields).ok()?),
        })
    }

    fn matches(&self, row: &Outcome) -> bool {
        row.key == self.key
            && row.inputs == Some(self.inputs)
            && row.evidence == self.evidence
            && row.check.is_none()
            && row.method_use.is_none()
            && !row.in_trial()
            && row
                .grounding
                .as_deref()
                .is_some_and(|g| signature(g.terms.iter().map(|t| t.digest)) == self.scope)
    }

    pub(crate) fn attach(&self, row: &mut Outcome) {
        if self.matches(row)
            && let Some(g) = row.grounding.as_mut()
        {
            g.shelf = Some(self.stamp);
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub(crate) struct Demand {
    index: usize,
    tasks: usize,
    questions: usize,
    corrected: usize,
    #[serde(skip_serializing_if = "none")]
    missed_condition: usize,
    #[serde(skip_serializing_if = "none")]
    premature_answer: usize,
}
fn none(n: &usize) -> bool {
    *n == 0
}

impl Study<'_> {
    /// Called only in the absence of a working method. Ambiguous shelves
    /// yield no observation. This never affects the lead or tool surface.
    pub(crate) fn shelf_visit(
        &self,
        inputs: ContentDigest,
        names: &[ContentDigest],
        profile: ContentDigest,
    ) -> Option<Observation> {
        let scope = signature(names.iter().copied());
        let mut matches = self
            .sources
            .iter()
            .copied()
            .filter(|s| {
                s.scope == Some(scope)
                    && s.inputs == inputs
                    && s.purpose.is_some()
                    && s.owner != self.reader
                    && !s.case_held
                    && s.basis_active
            })
            .filter_map(|s| {
                let row = self
                    .rows
                    .iter()
                    .copied()
                    .find(|r| r.owner == s.owner && r.turn == s.stamp.edit.basis_turn)?;
                Observation::new(row, s, profile)
            });
        let only = matches.next()?;
        // A task that already contributed on this publication before
        // the shelf is not a new independent reader. Repeated deliveries
        // from this same period can update its one vote.
        if matches.next().is_some()
            || self.rows.iter().any(|r| {
                r.owner == self.reader
                    && r.grounding.as_ref().and_then(|g| g.shelf) != Some(only.stamp)
            })
        {
            return None;
        }
        Some(only)
    }

    pub(super) fn shelf_demand(
        &self,
        sources: &[&Source],
        method: &Method,
    ) -> (Vec<Demand>, Option<Attention>) {
        let Some(profile) = self.profile else {
            return Default::default();
        };
        let Some(control) = method
            .control
            .as_ref()
            .filter(|c| c.state == Status::Shelved)
        else {
            return Default::default();
        };
        let Some(origin) = self
            .rows
            .iter()
            .copied()
            .find(|r| r.turn == method.stamp.edit.basis_turn)
        else {
            return Default::default();
        };
        let mut rows = Vec::new();
        let mut facts = Vec::new();
        for (index, &&source) in sources.iter().enumerate() {
            let Some(visit) = Observation::new(origin, source, profile) else {
                continue;
            };
            let mut owners = HashSet::new();
            let mut questions = HashSet::new();
            let mut corrections = HashSet::new();
            let mut missed = HashSet::new();
            let mut early = HashSet::new();
            for &r in &self.rows {
                let Some(report) = r.feedback.filter(|f| f.result != ReplyResult::Withdrawn) else {
                    continue;
                };
                if r.owner == source.owner
                    || r.grounding.as_ref().and_then(|g| g.shelf) != Some(visit.stamp)
                    || !visit.matches(r)
                {
                    continue;
                }
                owners.insert(r.owner);
                questions.insert(r.question);
                if r.needs_correction() {
                    corrections.insert(r.owner);
                }
                match report.reason {
                    Some(GuideFeedbackReason::MissedCondition) => {
                        missed.insert(r.owner);
                    }
                    Some(GuideFeedbackReason::PrematureAnswer) => {
                        early.insert(r.owner);
                    }
                    _ => {}
                }
                facts.push(ContentDigest::sha256_bytes(
                    json!((visit.stamp, r.owner, r.turn, r.question, report))
                        .to_string()
                        .as_bytes(),
                ));
            }
            if !owners.is_empty() {
                rows.push(Demand {
                    index,
                    tasks: owners.len(),
                    questions: questions.len(),
                    corrected: corrections.len(),
                    missed_condition: missed.len(),
                    premature_answer: early.len(),
                });
            }
        }
        // Corrected tasks outrank recurrence, which needs both different
        // tasks and different questions in one case. No positive credit
        // accrues to a method the new readers did not see.
        let priority = rows
            .iter()
            .filter(|d| d.corrected > 0 || (d.tasks >= 2 && d.questions >= 2))
            .min_by_key(|d| (d.corrected == 0, d.index));
        let alert = priority.and_then(|d| {
            facts.sort_unstable();
            let basis = ContentDigest::sha256_bytes(
                &serde_json::to_vec(&("shelf-review.v1", control.id, profile, facts)).ok()?,
            );
            if method.reviewed.as_ref().is_some_and(|a| a.basis == basis) {
                return None;
            }
            Some(Attention {
                reason: if d.corrected > 0 {
                    Reason::ShelvedCorrection
                } else {
                    Reason::ShelvedDemand
                },
                case_index: Some(d.index),
                counts: json!(d),
                basis,
                watch: None,
            })
        });
        (rows, alert)
    }
}
