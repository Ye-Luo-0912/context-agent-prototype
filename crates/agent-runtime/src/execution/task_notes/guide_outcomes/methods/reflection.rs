//! Derive at most one review opportunity from the current bounded window.
//! Keep only an acknowledgment of the evidence seen, never a second grade.
use super::*;
use agent_contracts::GuideMethodReview as Kept;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Reason {
    SourceWithdrawn,
    Counterexample,
    ShortcutCorrected,
    CompetingChecks,
    DifferentGoals,
    RepeatedDisuse,
    Duplicate,
    RepeatedSupport,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Attention {
    pub reason: Reason,
    pub counts: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    case_index: Option<usize>,
    #[serde(skip)]
    pub basis: ContentDigest,
}

impl Review {
    fn reason(&self) -> Option<Reason> {
        let j = self.judgments;
        if self.state == State::SourceWithdrawn {
            Some(Reason::SourceWithdrawn)
        } else if self.state == State::Counterexample {
            Some(Reason::Counterexample)
        } else if self.value.related.has_correction()
            || self.value.later_corrected > 0
            || self.value.only_search_worked > 0
        {
            Some(Reason::ShortcutCorrected)
        } else if j.different + j.callers + j.exception + j.verify >= 2 {
            Some(Reason::DifferentGoals)
        } else if self.state == State::Unused {
            Some(Reason::RepeatedDisuse)
        } else if self.state == State::Supported || self.value.both_worked >= 2 {
            Some(Reason::RepeatedSupport)
        } else {
            None
        }
    }
}

impl Study<'_> {
    pub(super) fn attention(
        &self,
        mine: &[&Source],
        reviews: &[Review],
        [same, other]: [usize; 2],
    ) -> Option<Attention> {
        let first = *mine.first()?;
        let origin = self
            .rows
            .iter()
            .find(|r| r.owner == first.owner && r.turn == first.stamp.edit.basis_turn)?;
        let method = origin.method.as_deref()?;
        if method
            .control
            .as_ref()
            .is_some_and(|c| c.state != Status::Active)
        {
            return None;
        }
        let peer = if other > 0 {
            Some(Reason::CompetingChecks)
        } else if same > 0 {
            Some(Reason::Duplicate)
        } else {
            None
        };
        let (reason, case_index) = reviews
            .iter()
            .enumerate()
            .filter_map(|(i, r)| Some((r.reason()?, r.scope.map(|_| i))))
            .chain(peer.map(|r| (r, None)))
            .min()?;

        // Keep the decisive counts beside the action even when details
        // for a crowded owner listing do not fit.
        let r = &reviews[case_index.unwrap_or(0)];
        use serde_json::json;
        let counts = match reason {
            Reason::SourceWithdrawn => json!({"active_basis":0}),
            Reason::Counterexample => {
                json!({"corrected":r.outcomes.corrected,"failed_checks":r.outcomes.failed})
            }
            Reason::ShortcutCorrected => json!({
                "search_only_worked":r.value.only_search_worked,"repeat_corrected":r.value.later_corrected,
                "related_corrected":r.value.related.stats().map_or(0, |s|s.corrected)
            }),
            Reason::CompetingChecks => json!({"different":other}),
            Reason::DifferentGoals => json!({"different":r.judgments.different,
                "callers":r.judgments.callers,"exception":r.judgments.exception,"verify":r.judgments.verify}),
            Reason::RepeatedDisuse => json!({"unused_since_use":r.outcomes.unused_since_use}),
            Reason::Duplicate => json!({"equivalent":same}),
            Reason::RepeatedSupport => {
                json!({"worked":r.outcomes.worked,"paired":r.value.both_worked})
            }
        };
        // Include exact reports, withdrawals, competing versions and the
        // original basis. A change can keep aggregate counts identical.
        let mut facts = Vec::new();
        for &r in &self.rows {
            if !mine.iter().any(|s| s.grounded_response(r).is_some()) {
                continue;
            }
            let usage = r.method_use.as_deref()?;
            if usage.purpose.is_some() && usage.fit.is_none() {
                continue;
            }
            facts.push(ContentDigest::sha256_bytes(
                serde_json::json!((
                    r.turn,
                    r.owner,
                    r.feedback,
                    r.check,
                    usage.fit,
                    usage.after_read,
                    r.evidence
                ))
                .to_string()
                .as_bytes(),
            ));
        }
        facts.sort_unstable();
        let mut peers = self
            .sources
            .iter()
            .filter(|s| s.active && s.owner != first.owner && mine.iter().any(|m| m.overlaps(s)))
            .map(|s| *s.stamp.edit.id.0.as_bytes())
            .collect::<Vec<_>>();
        peers.sort_unstable();
        peers.dedup();
        let basis = ContentDigest::sha256_bytes(
            serde_json::json!((
                "method.review.v1",
                first.stamp.edit.id,
                origin.feedback,
                origin.check,
                reason,
                case_index,
                facts,
                peers
            ))
            .to_string()
            .as_bytes(),
        );
        if method.reviewed.as_ref().is_some_and(|k| k.basis == basis) {
            return None;
        }
        Some(Attention {
            reason,
            counts,
            case_index,
            basis,
        })
    }
}

impl Method {
    pub(super) fn valid_review(&self) -> bool {
        self.reviewed.as_deref().is_none_or(|k| {
            k.method_id == self.stamp.edit.id
                && !k.id.0.is_nil()
                && k.id != k.method_id
                && k.revision > 0
                && (k.revision > 1) == k.replaces.is_some()
                && k.replaces
                    .is_none_or(|p| !p.0.is_nil() && p != k.id && p != k.method_id)
                && self
                    .control
                    .as_deref()
                    .is_none_or(|c| c.state == Status::Active && c.id != k.id)
        })
    }
}

impl History {
    pub(in crate::execution::task_notes) fn keep_method(
        &mut self,
        owner: TaskId,
        key: Key,
        menu: Menu,
        id: OperationId,
        basis: ContentDigest,
    ) -> Option<(Kept, ContentDigest, Option<Check>)> {
        if self.menu(owner, key, false)? != menu || menu.parked() {
            return None;
        }
        let stamp = menu.existing?;
        let row = self
            .0
            .iter_mut()
            .find(|r| r.owner == owner && r.key == key && r.turn == stamp.edit.basis_turn)?;
        if row.method_basis() != Some(stamp.basis) {
            return None;
        }
        let inputs = row.inputs?;
        let receipt = row.check;
        let method = row.method.as_mut()?;
        let previous = method.reviewed.as_deref();
        if previous.is_some_and(|k| k.basis == basis) {
            return None;
        }
        let ack = Kept {
            id,
            method_id: stamp.edit.id,
            basis,
            revision: previous.map_or(0, |k| k.revision).checked_add(1)?,
            replaces: menu.reviewed,
        };
        method.reviewed = Some(Box::new(ack));
        self.validate(Some(owner)).ok()?;
        Some((ack, inputs, receipt))
    }
}
