//! Derive at most one review opportunity from the current bounded window.
//! Keep only an acknowledgment of the evidence seen, never a second grade.
use super::*;
use agent_contracts::GuideMethodReview as Kept;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Reason {
    SourceWithdrawn,
    Counterexample,
    IndependentCorrection,
    ShelvedCorrection,
    ShelvedDemand,
    ShortcutCorrected,
    BroaderEvidence,
    StrategySuspended,
    SupportChanged,
    CompetingChecks,
    DifferentGoals,
    RepeatedDisuse,
    Duplicate,
    CombineCases,
    StrategySupported,
    RepeatedSupport,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Attention {
    pub reason: Reason,
    pub counts: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) case_index: Option<usize>,
    #[serde(skip)]
    pub basis: ContentDigest,
    #[serde(skip)]
    pub watch: Option<Vec<ContentDigest>>,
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
        } else if self.expanded > 0 {
            Some(Reason::BroaderEvidence)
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
        strategy: &strategy::Summary,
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
        let change = match strategy.state {
            Some(StrategyState::Available) => Some(Reason::CombineCases),
            Some(StrategyState::Supported) => Some(Reason::StrategySupported),
            Some(
                StrategyState::EvidenceChanged
                | StrategyState::Counterexample
                | StrategyState::SearchRetained,
            ) => Some(Reason::StrategySuspended),
            _ => None,
        };
        let mut independent = vec![HashSet::new(); mine.len()];
        let mut review_facts = Vec::new();
        for (i, source) in mine.iter().enumerate() {
            if !source.active {
                continue;
            }
            let Some(case) = source.independent_binding() else {
                continue;
            };
            for r in self
                .review_corrections
                .iter()
                .filter(|r| r.owner != source.owner && r.case == case)
            {
                independent[i].insert(r.owner);
                review_facts.push(ContentDigest::sha256_bytes(
                    &serde_json::to_vec(&(
                        "review.correction.v1",
                        r.turn,
                        r.owner,
                        r.case,
                        r.feedback,
                    ))
                    .ok()?,
                ));
            }
        }
        let (reason, case_index) = reviews
            .iter()
            .enumerate()
            .filter(|(i, _)| !mine[*i].case_held)
            .filter_map(|(i, r)| Some((r.reason()?, r.scope.map(|_| i))))
            .chain(
                independent
                    .iter()
                    .enumerate()
                    .filter(|(_, owners)| !owners.is_empty())
                    .map(|(i, _)| (Reason::IndependentCorrection, Some(i))),
            )
            .chain(peer.into_iter().chain(change).map(|r| (r, None)))
            .min()
            // Losing the last qualifying report can also remove the very
            // reason that opened the review. Do not let that silence it.
            .or_else(|| (!method.watched.is_empty()).then_some((Reason::SupportChanged, None)))?;

        // Keep the decisive counts beside the action even when details
        // for a crowded owner listing do not fit.
        let r = &reviews[case_index.unwrap_or(0)];
        use serde_json::json;
        let counts = match reason {
            Reason::ShelvedCorrection | Reason::ShelvedDemand => return None,
            Reason::SourceWithdrawn => json!({"active_basis":0}),
            Reason::IndependentCorrection => {
                json!({"independent_corrected":independent[case_index?].len()})
            }
            Reason::BroaderEvidence => json!({"expanded_tasks":r.expanded}),
            Reason::SupportChanged => json!({"previous_tasks":method.watched.len()}),
            Reason::CombineCases | Reason::StrategySupported | Reason::StrategySuspended => {
                json!({"pairs":strategy.stats.pairs,"worked":strategy.stats.worked,
                    "searched":strategy.stats.searched_worked,"corrections":strategy.stats.corrected})
            }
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
        let mut facts = review_facts;
        // Remember one position per participating task, not a copy of
        // every answer. Walk newest to oldest within each retained history.
        let mut watched = std::collections::BTreeSet::new();
        let mut seen_owners = HashSet::new();
        let mut old_owners = HashSet::new();
        let mut earlier = Vec::new();
        let mut new_owners = HashSet::new();
        let mut alert = false;
        for &r in self.rows.iter().rev() {
            let expanded = mine.iter().any(|s| !s.case_held && s.expanded(r));
            if !expanded
                && !mine
                    .iter()
                    .any(|s| !s.case_held && s.grounded_response(r).is_some())
            {
                continue;
            }
            let usage = r.method_use.as_deref()?;
            if !expanded && usage.purpose.is_some() && usage.fit.is_none() {
                continue;
            }
            let fact = ContentDigest::sha256_bytes(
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
            );
            facts.push(fact);
            let boundary = ContentDigest::sha256_bytes(r.turn.0.as_bytes());
            if seen_owners.insert(r.owner) {
                watched.insert(boundary);
            }
            if method.watched.binary_search(&boundary).is_ok() {
                old_owners.insert(r.owner);
            }
            if old_owners.contains(&r.owner) {
                earlier.push(fact);
            } else if expanded
                || r.needs_correction()
                || r.check.is_some_and(|c| !c.passed)
                || usage.effective_fit().is_some_and(|f| f != Fit::Apply)
                || r.feedback
                    .is_some_and(|f| f.result == ReplyResult::Withdrawn)
            {
                alert = true;
            } else if r.check.is_some_and(|c| c.passed)
                || r.feedback.is_some_and(|f| f.result == ReplyResult::Worked)
            {
                new_owners.insert(r.owner);
            }
        }
        facts.sort_unstable();
        earlier.sort_unstable();
        new_owners.retain(|id| !old_owners.contains(id));
        let mut peers = self
            .sources
            .iter()
            .filter(|s| s.active && s.owner != first.owner && mine.iter().any(|m| m.overlaps(s)))
            .map(|s| *s.stamp.edit.id.0.as_bytes())
            .collect::<Vec<_>>();
        peers.sort_unstable();
        peers.dedup();
        let epoch = |facts: &[ContentDigest]| {
            ContentDigest::sha256_bytes(
                serde_json::json!((
                    "method.review.v1",
                    first.stamp.edit.id,
                    origin.feedback,
                    origin.check,
                    reason,
                    case_index,
                    facts,
                    &peers
                ))
                .to_string()
                .as_bytes(),
            )
        };
        let basis = epoch(&facts);
        let deferrable = matches!(reason, Reason::RepeatedSupport | Reason::StrategySupported)
            && !watched.is_empty();
        if let Some(ack) = method.reviewed.as_ref() {
            // Rebuild the earlier subset from the live reports. If one
            // disappeared or changed its revision, wake immediately.
            if ack.basis == basis
                || (deferrable
                    && !alert
                    && ack
                        .review_after
                        .is_some_and(|n| new_owners.len() < usize::from(n))
                    && ack.basis == epoch(&earlier))
            {
                return None;
            }
        }
        Some(Attention {
            reason,
            counts,
            case_index,
            basis,
            watch: deferrable.then(|| watched.into_iter().collect()),
        })
    }
}

impl Method {
    pub(super) fn valid_review(&self) -> bool {
        let delayed = self.reviewed.as_ref().and_then(|k| k.review_after);
        if delayed.is_some() == self.watched.is_empty()
            || delayed.is_some_and(|n| !matches!(n, 2 | 4))
            || self.watched.len() > OTHER_TASKS
            || self.watched.windows(2).any(|w| w[0] >= w[1])
        {
            return false;
        }
        self.reviewed.as_deref().is_none_or(|k| {
            k.method_id == self.stamp.edit.id
                && !k.id.0.is_nil()
                && k.id != k.method_id
                && k.revision > 0
                && (k.revision > 1) == k.replaces.is_some()
                && k.replaces
                    .is_none_or(|p| !p.0.is_nil() && p != k.id && p != k.method_id)
                && self.control.as_deref().is_none_or(|c| {
                    (c.state == Status::Active
                        || (c.state == Status::Shelved && k.review_after.is_none()))
                        && c.id != k.id
                })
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
        delay: Option<(u8, Vec<ContentDigest>)>,
    ) -> Option<(Kept, ContentDigest, Option<Check>)> {
        if self.menu(owner, key, false)? != menu
            || (menu.parked() && (!menu.shelved() || delay.is_some()))
        {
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
            review_after: delay.as_ref().map(|v| v.0),
            id,
            method_id: stamp.edit.id,
            basis,
            revision: previous.map_or(0, |k| k.revision).checked_add(1)?,
            replaces: menu.reviewed,
        };
        method.watched = delay.map_or_else(Vec::new, |v| v.1);
        method.reviewed = Some(Box::new(ack));
        self.validate(Some(owner)).ok()?;
        Some((ack, inputs, receipt))
    }
}
