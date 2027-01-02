//! The edit and its ensuing answer have different commit points. Remember
//! only costs of complete, isolated edits. Recompute effects over the
//! remaining observations, even after the author withdraws the trial.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Charge {
    turn: TurnId,
    operation: OperationId,
    decisions: u8,
}

impl Charge {
    fn valid(self, base: TurnId) -> bool {
        self.turn != base
            && !self.turn.0.is_nil()
            && !self.operation.0.is_nil()
            && matches!(self.decisions, 2 | 3)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Work {
    proposal: Charge,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    withdrawal: Option<Charge>,
}

impl Work {
    pub(super) fn valid(self, row: &Outcome, split: &Split) -> bool {
        if !self.proposal.valid(row.turn) {
            return false;
        }
        match split.dismissed {
            None => {
                self.withdrawal.is_none()
                    && row.proposal.as_deref().is_some_and(|p| {
                        p.edit.id == self.proposal.operation
                            && p.edit.revision == 1
                            && matches!(p.action, Action::TestBatchRelated | Action::TestNamedFirst)
                    })
            }
            Some(id) => {
                id != self.proposal.operation
                    && row
                        .proposal
                        .as_ref()
                        .is_none_or(|p| p.edit.id != self.proposal.operation && p.edit.id != id)
                    && self.withdrawal.is_none_or(|w| {
                        w.valid(row.turn) && w.operation == id && w.turn != self.proposal.turn
                    })
            }
        }
    }
}

impl History {
    /// An isolated list/edit delivery cannot simultaneously be a source
    /// observation or another proposal's management turn.
    pub(super) fn distinct_charges(&self) -> bool {
        let mut operations = HashSet::new();
        let mut turns = HashSet::new();
        for row in &self.0 {
            let Some(work) = row
                .grounding
                .as_deref()
                .and_then(|g| g.split.as_deref())
                .and_then(|s| s.work)
            else {
                continue;
            };
            for charge in std::iter::once(work.proposal).chain(work.withdrawal) {
                if !operations.insert(charge.operation)
                    || !turns.insert(charge.turn)
                    || self.0.iter().any(|other| {
                        other.turn == charge.turn
                            || other.turn != row.turn
                                && (other
                                    .proposal
                                    .as_ref()
                                    .is_some_and(|p| p.edit.id == charge.operation)
                                    || other
                                        .grounding
                                        .as_ref()
                                        .and_then(|g| g.split.as_ref())
                                        .and_then(|v| v.dismissed)
                                        == Some(charge.operation))
                    })
                {
                    return false;
                }
            }
        }
        true
    }

    /// A receipt is linked to the very same edit at the end of a successful
    /// delivery. An interrupted turn, a mixed purpose turn, and an old
    /// checkpoint without a receipt provide no price, including no zero.
    pub(crate) fn record_read_trial_charge(
        &mut self,
        owner: TaskId,
        edit: GuideTrialEdit,
        turn: TurnId,
        decisions: u8,
    ) {
        let Some(row) = self
            .0
            .iter_mut()
            .find(|r| r.owner == owner && r.turn == edit.basis_turn)
        else {
            return;
        };
        let Some(split) = row
            .grounding
            .as_deref_mut()
            .and_then(|g| g.split.as_deref_mut())
        else {
            return;
        };
        let charge = Charge {
            turn,
            operation: edit.id,
            decisions,
        };
        if !charge.valid(row.turn) {
            return;
        }
        match (split.work.as_mut(), split.dismissed) {
            (None, None)
                if edit.revision == 1
                    && row.proposal.as_ref().is_some_and(|p| {
                        p.edit == edit
                            && matches!(p.action, Action::TestBatchRelated | Action::TestNamedFirst)
                    }) =>
            {
                split.work = Some(Work {
                    proposal: charge,
                    withdrawal: None,
                });
            }
            (Some(work), Some(id))
                if edit.id == id
                    && edit.revision == 2
                    && edit.replaces == Some(work.proposal.operation)
                    && work.proposal.turn != turn
                    && work.withdrawal.is_none() =>
            {
                work.withdrawal = Some(charge);
            }
            _ => {}
        }
    }
}

#[derive(Default, Debug, Serialize)]
pub(crate) struct DecisionBalance {
    pub(crate) withdrawn: bool,
    proposal_decisions: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    withdrawal_decisions: Option<u8>,
    management_tools: u8,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    withdrawal_cost_unknown: bool,
    comparable: usize,
    #[serde(skip_serializing_if = "zero")]
    excluded: usize,
    #[serde(skip_serializing_if = "zero")]
    joint: usize,
    saved: usize,
    extra: usize,
    /// Positive means fewer parent decisions on comparable attempts after
    /// paying for observed edits. Neither a grade nor supplier usage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) saved_after_edits: Option<i64>,
}

impl Study<'_> {
    /// Private author view. The proposal ID is used only to find actual
    /// exposures. In particular it cannot re-enable a dismissed trial.
    pub(crate) fn decision_balance(
        &self,
        owner: TaskId,
        profile: ContentDigest,
    ) -> Option<DecisionBalance> {
        let (_, mine) = self.rows.iter().find(|(o, _)| *o == owner)?;
        let base = mine
            .0
            .iter()
            .find(|r| r.key == self.key && r.proposal.is_some())
            .or_else(|| {
                mine.0.iter().rev().find(|r| {
                    r.key == self.key
                        && r.grounding
                            .as_deref()
                            .and_then(|g| g.split.as_deref())
                            .is_some_and(|v| v.work.is_some())
                })
            })?;
        let split = base.grounding.as_ref()?.split.as_deref()?;
        let work = split.work?;
        if split.profile != profile
            || (base.proposal.is_some() && split.dismissed.is_some())
            || !work.valid(base, split)
            || base.needs_correction()
        {
            return None;
        }
        let source = Source {
            base,
            id: work.proposal.operation,
            target: Route::Direct,
            scope: if split.search_subject.is_some() {
                Scope::NamedFirst
            } else {
                Scope::BatchRelated
            },
        };
        let mut out = DecisionBalance {
            withdrawn: split.dismissed.is_some(),
            withdrawal_cost_unknown: split.dismissed.is_some() && work.withdrawal.is_none(),
            proposal_decisions: work.proposal.decisions,
            withdrawal_decisions: work.withdrawal.map(|c| c.decisions),
            management_tools: if work.withdrawal.is_some() { 4 } else { 2 },
            ..Default::default()
        };
        let mut owners = HashSet::new();
        let mut turns = HashSet::new();
        for &(task, history) in &self.rows {
            if !owners.insert(task) {
                return None;
            }
            for r in history.0.iter().filter(|r| r.key == self.key) {
                if r.owner != task || !turns.insert(r.turn) || !r.valid() {
                    return None;
                }
                let Some(kind) = source.classify(r) else {
                    continue;
                };
                // One decision must not pay down several identical proposals.
                if r.trials.len() != 1 {
                    out.joint += 1;
                    continue;
                }
                if !matches!(kind, ResultKind::Saved | ResultKind::NoGain) {
                    out.excluded += 1;
                    continue;
                }
                out.comparable += 1;
                if kind == ResultKind::Saved {
                    out.saved += usize::from(base.decisions.saturating_sub(r.decisions));
                }
                out.extra += usize::from(r.decisions.saturating_sub(base.decisions));
            }
        }
        if !out.withdrawn || work.withdrawal.is_some() {
            out.saved_after_edits = Some(
                i64::try_from(out.saved).ok()?
                    - i64::try_from(out.extra).ok()?
                    - i64::from(out.proposal_decisions)
                    - i64::from(out.withdrawal_decisions.unwrap_or_default()),
            );
        }
        Some(out)
    }
}
