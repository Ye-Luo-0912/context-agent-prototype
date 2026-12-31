//! The author pays for inspection and a separately admitted change.
//! Show the floor on this lineage beside verified later differences.
//! A cheaper control arm is not a saving by a subsequent task.
use super::super::value::Pair;
use super::*;
use std::collections::HashMap;

pub(super) fn zero(n: &u64) -> bool {
    *n == 0
}

/// Before any new practice is written, distinguish tasks that already
/// succeeded with a single batch. Do not infer a saving from recurrence.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Demand {
    pub counts: [usize; 3],
    pub without_method: PriorWork,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(crate) struct PriorWork {
    pub tasks: usize,
    pub decisions: usize,
    pub one_batch_worked: usize,
    pub problems: usize,
}

impl PriorWork {
    pub(super) fn count(&mut self, row: &Outcome, problem: bool, terms: usize) {
        let Some(g) = row.grounding.as_deref() else {
            return;
        };
        if row.method_use.is_some()
            || row.in_trial()
            || row.after_assessment
            || g.terms.len() != terms
            || (!problem
                && !row
                    .feedback
                    .is_some_and(|f| f.result == ReplyResult::Worked))
        {
            return;
        }
        self.tasks += 1;
        self.decisions += usize::from(row.decisions);
        if problem {
            self.problems += 1;
        } else if row.route == super::super::Route::Direct
            && row.batches == 1
            && row.searches == 0
            && row.tools == u16::from(g.files)
            && g.together
            && row.check.is_none()
        {
            self.one_batch_worked += 1;
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Samples {
    pub controls: Vec<(Pair, TurnId, TurnId)>,
    pub savings: Vec<(TurnId, u16)>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Accounting {
    pub changes: u64,
    pub min_management_rounds: u64,
    pub evaluated_tasks: usize,
    pub later_tasks_faster: usize,
    pub later_decisions_saved: usize,
    pub corrections: usize,
    pub expanded_tasks: usize,
}

impl Method {
    pub(super) fn non_author_actions(&self) -> u64 {
        self.prior_actions
            .saturating_add(self.reviewed.as_ref().map_or(0, |a| a.revision))
            .saturating_add(self.control.as_ref().map_or(0, |c| c.revision))
            .saturating_add(self.strategy.as_ref().map_or(0, |p| p.edit.revision))
            .saturating_add(self.review_rule.as_ref().map_or(0, |p| p.edit.revision))
    }
    pub(super) fn clear_review(&mut self) {
        if let Some(old) = self.reviewed.take() {
            self.prior_actions = self.prior_actions.saturating_add(old.revision);
        }
        self.watched.clear();
    }

    pub(crate) fn expenditure(&self) -> Accounting {
        let changes = self
            .non_author_actions()
            .saturating_add(self.stamp.edit.revision);
        Accounting {
            changes,
            min_management_rounds: changes.saturating_mul(2),
            ..Default::default()
        }
    }
}

impl Study<'_> {
    /// Restrict benefits to an unambiguous later use per owner across all
    /// groups, including shared strategies. Repeated transfer questions
    /// cannot contribute multiple times. A withdrawn report supplies none.
    pub(super) fn accounting(
        &self,
        mine: &[&Source],
        reviews: &[Review],
        method: &Method,
        shared: &strategy::Shared,
    ) -> Accounting {
        let mut result = method.expenditure();
        let mut owners = HashMap::new();
        let mut rated = HashSet::new();
        let mut adverse = HashSet::new();
        let mut transfers = HashMap::new();
        let saved = reviews
            .iter()
            .flat_map(|r| r.samples.savings.iter())
            .chain(&shared.savings)
            .copied()
            .collect::<HashMap<_, _>>();
        let mut wins = Vec::new();
        let mut expanded = HashSet::new();
        for &row in &self.rows {
            if mine.iter().any(|m| m.expanded(row)) {
                expanded.insert(row.owner);
                *owners.entry(row.owner).or_insert(0usize) += 1;
                if row.needs_correction() {
                    adverse.insert(row.owner);
                }
                rated.insert(row.owner);
                continue;
            }
            if !mine.iter().any(|m| m.response(row).is_some()) {
                continue;
            }
            *owners.entry(row.owner).or_insert(0usize) += 1;
            let problem = row.needs_correction() || row.check.is_some_and(|c| !c.passed);
            if problem {
                adverse.insert(row.owner);
            }
            if problem
                || row
                    .feedback
                    .is_some_and(|f| f.result == ReplyResult::Worked)
                || row.check.is_some()
            {
                rated.insert(row.owner);
            }
            if let Some(&delta) = saved.get(&row.turn) {
                let transfer = row.method_use.as_ref().is_some_and(|m| m.related.is_some());
                if transfer {
                    *transfers.entry(row.question).or_insert(0usize) += 1;
                }
                wins.push((row, delta, transfer));
            }
        }
        result.expanded_tasks = expanded.len();
        result.evaluated_tasks = rated.len();
        result.corrections = adverse.len();
        for (row, delta, transfer) in wins {
            if owners[&row.owner] == 1
                && !adverse.contains(&row.owner)
                && (!transfer || transfers[&row.question] == 1)
            {
                result.later_tasks_faster += 1;
                result.later_decisions_saved += usize::from(delta);
            }
        }
        result
    }
}
