//! Optional transfer across different directives within an explicitly
//! authored field set. Exact comparisons and transfer attempts never
//! supply evidence for each other. Rebuild from the current visible rows.
use super::{
    Outcome,
    methods::Use,
    results::Strategy,
    value::{Pair, Path, route},
};
use agent_contracts::{ContentDigest, GuideMethodCheck, ReplyResult, TaskId};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    Candidate,
    Supported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Offer {
    pub question: ContentDigest,
    pub evidence: ContentDigest,
    pub basis: ContentDigest,
    pub stage: Stage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generalized: Option<Generalized>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Generalized {
    pub id: agent_contracts::OperationId,
    pub unless: agent_contracts::GuideStrategyGuard,
}

impl Offer {
    pub(super) fn valid_for(&self, row: &Outcome, seen: &Use) -> bool {
        self.question == row.question
            && self.generalized.is_none_or(|g| {
                !g.id.0.is_nil() && seen.purpose.is_some() && !seen.ids.contains(&g.id)
            })
            && seen.read_first.is_none()
            && seen.ids.len() == 1
            && seen.scope.is_some()
            && seen.policy_since.is_some()
            && seen.check == GuideMethodCheck::TraceUses
            && matches!(
                row.strategy,
                Some(Strategy::RecheckDirect | Strategy::RecheckGuide)
            )
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Stats {
    pub pairs: usize,
    pub read: usize,
    pub searched: usize,
    pub other: usize,
    pub worked: usize,
    pub corrected: usize,
    pub searched_worked: usize,
    pub fewer_decisions: usize,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Transfer {
    pub offer: Option<Offer>,
    stats: Option<Stats>,
    blocked: bool,
    pub prefer_search: bool,
}

impl Transfer {
    pub(super) fn from_strategy(offer: Offer, stats: Stats) -> Self {
        Self {
            offer: Some(offer),
            stats: Some(stats),
            ..Default::default()
        }
    }
    pub(crate) fn stats(&self) -> Option<Stats> {
        self.stats
    }
    pub(crate) fn has_correction(&self) -> bool {
        self.stats.is_some_and(|s| s.corrected > 0)
    }
}

#[derive(Default)]
pub(super) struct Study<'a> {
    controls: Vec<(Pair, &'a Outcome)>,
    owners: HashSet<TaskId>,
    later: Vec<&'a Outcome>,
    adverse: HashSet<TaskId>,
    contested: bool,
}

impl<'a> Study<'a> {
    pub(super) fn control(&mut self, pair: Pair, with: &'a Outcome, without: &'a Outcome) {
        if matches!(
            with.strategy,
            Some(Strategy::RecheckGuide | Strategy::RecheckDirect)
        ) {
            self.owners.extend([with.owner, without.owner]);
            self.controls.push((pair, with));
        }
    }

    pub(super) fn observe(&mut self, row: &'a Outcome) {
        let Some(m) = &row.method_use else { return };
        if m.related.is_some() {
            self.later.push(row);
        }
        // A retained counterexample is a reason for caution even if the
        // positive control set changes. It never supplies positive credit.
        if row.needs_correction() {
            if m.related.is_some() && route(row) == Some(Path::Originals) {
                self.adverse.insert(row.owner);
            } else {
                self.contested = true;
            }
        }
    }

    pub(super) fn resolve(
        mut self,
        current: Option<ContentDigest>,
        policy_since: u64,
        savings: &mut Vec<(agent_contracts::TurnId, u16)>,
    ) -> Transfer {
        let mut stats = Stats {
            pairs: self.controls.len(),
            corrected: self.adverse.len(),
            ..Default::default()
        };
        let mut transfer = Transfer {
            stats: Some(stats),
            blocked: self.contested || !self.adverse.is_empty(),
            ..Default::default()
        };
        if self.controls.len() < 2 {
            return transfer;
        }
        self.controls.sort_unstable_by_key(|(p, _)| p.question);
        let (first, reference) = self.controls[0];
        if !self.controls.iter().all(|(pair, r)| {
            pair.evidence == first.evidence
                && r.strategy == reference.strategy
                && r.closing == reference.closing
                && r.decisions == reference.decisions
        }) {
            return transfer;
        }
        let controls = self.controls.iter().map(|(p, _)| *p).collect::<Vec<_>>();
        let basis = ContentDigest::sha256_bytes(
            serde_json::json!((policy_since, &controls))
                .to_string()
                .as_bytes(),
        );
        let known = |q| controls.iter().any(|p| p.question == q);
        let mut by_owner: HashMap<TaskId, Vec<&Outcome>> = HashMap::new();
        for r in self.later {
            let Some(offer) = r.method_use.as_ref().and_then(|m| m.related.as_deref()) else {
                continue;
            };
            if offer.generalized.is_none()
                && r.evidence == first.evidence
                && r.method_use.as_ref().and_then(|m| m.policy_since) == Some(policy_since)
                && offer.evidence == first.evidence
                && offer.basis == basis
                && !known(r.question)
                && r.strategy == reference.strategy
                && !self.owners.contains(&r.owner)
            {
                by_owner.entry(r.owner).or_default().push(r);
            }
        }
        let mut read = HashSet::new();
        let mut searched = HashSet::new();
        for rows in by_owner.values() {
            let [r] = rows.as_slice() else {
                stats.other += 1;
                continue;
            };
            let good = r.feedback.is_some_and(|f| f.result == ReplyResult::Worked);
            match route(r) {
                Some(Path::Originals) => {
                    stats.read += 1;
                    if good && r.closing == reference.closing && r.decisions < reference.decisions {
                        savings.push((r.turn, reference.decisions - r.decisions));
                        if read.insert(r.question) {
                            stats.fewer_decisions += usize::from(reference.decisions - r.decisions);
                        }
                    }
                }
                Some(Path::Search) => {
                    stats.searched += 1;
                    if good {
                        searched.insert(r.question);
                    }
                }
                _ => stats.other += 1,
            }
        }
        stats.worked = read.len();
        stats.searched_worked = searched.len();
        transfer.stats = Some(stats);
        transfer.prefer_search = stats.searched_worked >= 2 && stats.worked < 2;
        if !transfer.blocked
            && !transfer.prefer_search
            && let Some(question) = current.filter(|q| !known(*q))
        {
            transfer.offer = Some(Offer {
                question,
                generalized: None,
                evidence: first.evidence,
                basis,
                stage: if stats.worked >= 2 {
                    Stage::Supported
                } else {
                    Stage::Candidate
                },
            });
        }
        transfer
    }
}
