//! Compare two actual, independently reported deliveries. This is a
//! reversible preference for one question, never an acceptance receipt.
use super::{Outcome, Route, methods::Use, results::Strategy};
use agent_contracts::{ContentDigest, GuideMethodCheck, ReplyResult, TaskId};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// The decision associates the reply with this exact pair of reports.
/// Changes to a control's grade, even a later return to the same value,
/// cannot give a new comparison credit for an earlier decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pair {
    pub question: ContentDigest,
    pub evidence: ContentDigest,
    reports: ContentDigest,
}

impl Pair {
    pub(super) fn valid_for(&self, row: &Outcome, usage: &Use) -> bool {
        row.question == self.question
            && usage.check == GuideMethodCheck::TraceUses
            && usage.ids.len() == 1
            && matches!(
                row.strategy,
                Some(Strategy::RecheckDirect | Strategy::RecheckGuide)
            )
    }
    fn new(with: &Outcome, without: &Outcome) -> Option<Self> {
        let reports = serde_json::to_vec(&(
            with.turn,
            with.feedback?.revision,
            without.turn,
            without.feedback?.revision,
            with.method_use.as_deref()?.ids.as_slice(),
        ))
        .ok()?;
        Some(Self {
            question: with.question,
            evidence: with.evidence,
            reports: ContentDigest::sha256_bytes(&reports),
        })
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
pub(crate) struct Value {
    pub both_worked: usize,
    pub only_search_worked: usize,
    pub only_reads_worked: usize,
    pub fewer_decisions_without_search: usize,
    pub later_worked: usize,
    pub later_corrected: usize,
    pub later_unrated: usize,
    pub later_decisions_avoided: usize,
    #[serde(skip)]
    pub read_first: Option<Pair>,
    #[serde(skip)]
    pub current_read_corrected: bool,
    #[serde(skip)]
    pub related: super::related::Transfer,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Path {
    Search,
    Originals,
}

/// Isolate a single literal search. No trial, guide lookup, additional
/// tools, partial pages or failed verification can explain the difference.
pub(super) fn route(row: &Outcome) -> Option<Path> {
    let use_ = row.method_use.as_deref()?;
    if use_.check != GuideMethodCheck::TraceUses
        || use_.ids.len() != 1
        || row.check.is_some()
        || row.route != Route::Direct
        || row.after_assessment
        || row.in_trial()
    {
        return None;
    }
    let g = row.grounding.as_deref()?;
    let term = g.terms.iter().find(|t| t.digest == use_.focus)?;
    if !g.together
        || term.occurrences_in_files < 2
        || row.tools != u16::from(g.files) + row.searches
    {
        return None;
    }
    match (row.batches, row.searches, term.traced) {
        (2, 1, true) => Some(Path::Search),
        (1, 0, false) => Some(Path::Originals),
        _ => None,
    }
}

#[derive(Default)]
struct Cases<'a> {
    searches: Vec<&'a Outcome>,
    originals: Vec<&'a Outcome>,
    follow: Vec<&'a Outcome>,
    unresolved: bool,
}

impl Value {
    /// Callers already matched the guide, owner contribution, method ID,
    /// current source versions and quoted names. Never pick a favorable
    /// pair out of several runs by the same task.
    pub(super) fn compare<'a>(
        rows: impl Iterator<Item = &'a Outcome>,
        current: Option<ContentDigest>,
        policy_since: Option<u64>,
        compared: &mut HashSet<agent_contracts::TurnId>,
        samples: &mut super::methods::Samples,
    ) -> Self {
        let mut related = super::related::Study::default();
        let mut cases: HashMap<ContentDigest, Cases<'a>> = HashMap::new();
        let mut owners: HashMap<TaskId, usize> = HashMap::new();
        for row in rows {
            let Some(method) = row.method_use.as_ref() else {
                continue;
            };
            if policy_since.is_some() {
                related.observe(row);
            }
            if method.related.is_some() {
                continue;
            }
            let cases = cases.entry(row.question).or_default();
            let path = route(row);
            if method.read_first.is_some() {
                if path == Some(Path::Originals) {
                    cases.follow.push(row);
                } else if row.needs_correction() {
                    cases.unresolved = true;
                }
                continue;
            }
            // A correction on a different path still blocks a shortcut.
            if path.is_none() && row.needs_correction() {
                cases.unresolved = true;
            }
            if !row
                .feedback
                .is_some_and(|f| f.result != ReplyResult::Withdrawn)
            {
                continue;
            }
            let Some(path) = path else { continue };
            *owners.entry(row.owner).or_default() += 1;
            match path {
                Path::Search => cases.searches.push(row),
                Path::Originals => cases.originals.push(row),
            }
        }
        let mut value = Self::default();
        let mut follow_owners = HashSet::new();
        // Deduplicate across questions before accumulating savings. A
        // later task can only contribute once, even after switching focus.
        let mut repeated = HashSet::new();
        let mut corrected = HashSet::new();
        for group in cases.values() {
            for row in &group.follow {
                if !follow_owners.insert(row.owner) {
                    repeated.insert(row.owner);
                }
            }
        }
        for (question, group) in cases {
            let ([with], [without]) = (group.searches.as_slice(), group.originals.as_slice())
            else {
                continue;
            };
            if with.owner == without.owner
                || owners[&with.owner] != 1
                || owners[&without.owner] != 1
                || with.evidence != without.evidence
                || with.closing != without.closing
                || with.strategy != without.strategy
                || with.decisions <= without.decisions
                || with.tools <= without.tools
                || with.batches <= without.batches
            {
                continue;
            }
            // A paired, rated direct path is evidence about the search.
            // Leave single, mismatched and unreported omissions alone.
            compared.insert(without.turn);
            match (with.needs_correction(), without.needs_correction()) {
                (false, false) => value.both_worked += 1,
                (true, false) => {
                    value.only_reads_worked += 1;
                    continue;
                }
                (false, true) => {
                    value.only_search_worked += 1;
                    value.current_read_corrected |= current == Some(question);
                    continue;
                }
                (true, true) => continue,
            }
            value.fewer_decisions_without_search += usize::from(with.decisions - without.decisions);
            let Some(pair) = Pair::new(with, without) else {
                continue;
            };
            let mut blocked = group.unresolved;
            for row in group.follow {
                // A contrary outcome must never be masked by de-duplication.
                if row.needs_correction() {
                    blocked = true;
                }
                if row
                    .method_use
                    .as_deref()
                    .and_then(|m| m.read_first.as_deref())
                    != Some(&pair)
                    || row.evidence != pair.evidence
                    || row.closing != with.closing
                {
                    continue;
                }
                if row.needs_correction() {
                    value.current_read_corrected |= current == Some(question);
                    if corrected.insert(row.owner) {
                        value.later_corrected += 1;
                    }
                } else if !repeated.contains(&row.owner) && !owners.contains_key(&row.owner) {
                    if row
                        .feedback
                        .is_some_and(|f| f.result == ReplyResult::Worked)
                    {
                        if row.strategy == with.strategy && row.decisions < with.decisions {
                            samples
                                .savings
                                .push((row.turn, with.decisions - row.decisions));
                        }
                        value.later_worked += 1;
                        value.later_decisions_avoided +=
                            usize::from(with.decisions.saturating_sub(row.decisions));
                    } else {
                        value.later_unrated += 1;
                    }
                }
            }
            if !blocked
                && policy_since.is_some()
                && [with, without]
                    .iter()
                    .all(|r| r.method_use.as_ref().and_then(|m| m.policy_since) == policy_since)
            {
                if matches!(
                    with.strategy,
                    Some(Strategy::RecheckDirect | Strategy::RecheckGuide)
                ) {
                    samples.controls.push((pair, with.turn, without.turn));
                }
                related.control(pair, with, without);
            }
            if !blocked && Some(question) == current {
                value.read_first = Some(pair);
            }
        }
        if let Some(version) = policy_since {
            value.related = related.resolve(current, version, &mut samples.savings);
        }
        value
    }
}
