//! Opt-in execution policy. This is not task completion or effect authority.
use agent_contracts::{AutonomousStopReason, OperationId, RunId, TaskId, TurnId};
use serde::{Deserialize, Serialize};

pub use crate::autonomous_budget_store::inspect_durable_budget;

pub const MAX_AUTONOMOUS_FINAL_REVIEWS: u8 = 8;
pub const MAX_AUTONOMOUS_DECISIONS: usize = 10_000;
pub const DEFAULT_AUTONOMOUS_TRANSPORT_RECOVERIES: u8 = 3;
pub const MAX_AUTONOMOUS_TRANSPORT_RECOVERIES: u8 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutonomousExecutionPolicy {
    /// Total repairs of unclassified/stale finals in this execution, not a
    /// fresh allowance per input or restore. An explicitly reported Continue
    /// needs no repair; the shared decision/deadline bounds still apply.
    pub max_final_reviews: u8,
    /// Total working time for this execution, including in-flight work.
    /// Fenced commit and cleanup have their own settlement bounds.
    pub max_duration_ms: u64,
}

impl AutonomousExecutionPolicy {
    pub fn validate(self) -> Result<(), String> {
        if !(1..=MAX_AUTONOMOUS_FINAL_REVIEWS).contains(&self.max_final_reviews)
            || !(100..=86_400_000).contains(&self.max_duration_ms)
        {
            return Err("autonomous execution requires 1..=8 final reviews and a 100ms..=24h execution window".into());
        }
        Ok(())
    }
}

/// The reservation high-water exported by the Actor. A checkpoint can only
/// recover it when the durable record independently confirms its receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutonomousRunBudget {
    pub owner_run_id: RunId,
    pub decision_limit: usize,
    pub decisions_used: usize,
    pub review_limit: u8,
    pub reviews_used: u8,
    #[serde(default)]
    pub transport_recoveries_used: u8,
    pub started_at_ms: u64,
    pub deadline_ms: u64,
    pub observed_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) previous_work_window: Option<PreviousWorkWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<AutonomousStopReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub durable_receipt: Option<AutonomousBudgetReceipt>,
}

/// One explicit operator renewal can land just ahead of its checkpoint.
/// Keep the immediate predecessor so recovery can link that exact window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PreviousWorkWindow {
    pub(crate) started_at_ms: u64,
    pub(crate) deadline_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutonomousBudgetReceipt {
    pub(crate) last_dispatch: Option<OperationId>,
    pub(crate) pending_usage: bool,
    /// An earlier request still had unknown usage when another one started.
    /// A receipt from the latest request cannot settle that earlier attempt.
    pub(crate) earlier_usage_unknown: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) origin: Option<DispatchOrigin>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DispatchOrigin {
    pub run_id: RunId,
    pub turn_id: TurnId,
    pub decision: usize,
    pub checkpoint_sequence: u64,
    pub previous_dispatch: Option<OperationId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AutonomousRecoveryPhase {
    Reserved,
    UsagePending,
    EarlierUsageUnknown,
    UsageAccounted,
    EvidenceUnavailable,
    PolicyMismatch,
    CheckpointMismatch,
}

/// Read-only budget facts available even when continuation is fenced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AutonomousRecoveryView {
    pub task_id: TaskId,
    pub owner_run_id: RunId,
    pub dispatch_run_id: Option<RunId>,
    pub dispatch_turn_id: Option<TurnId>,
    pub operation_id: Option<OperationId>,
    pub phase: AutonomousRecoveryPhase,
    pub decisions_used: usize,
    pub decision_limit: usize,
    pub deadline_ms: u64,
}

/// A budget observation bound to the checkpoint being reviewed. Core alone
/// reconciles the operation journal and decides whether work can continue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "coverage", rename_all = "snake_case")]
pub enum DurableBudgetReadback {
    Verified {
        #[serde(flatten)]
        view: AutonomousRecoveryView,
        observed_at_ms: u64,
        dispatch_checkpoint_sequence: Option<u64>,
    },
    Unavailable,
    CheckpointMismatch,
}

impl AutonomousRunBudget {
    /// The checkpoint's accounting observation. Continuation still has to
    /// reconcile the durable budget record.
    pub fn has_unconfirmed_usage(&self) -> bool {
        self.durable_receipt
            .as_ref()
            .is_some_and(|receipt| receipt.pending_usage || receipt.earlier_usage_unknown)
    }

    pub(crate) fn recovery_view(&self, task_id: TaskId) -> AutonomousRecoveryView {
        let receipt = self.durable_receipt.as_ref();
        let origin = receipt.and_then(|row| row.origin.as_ref());
        let phase = match receipt {
            Some(row) if row.earlier_usage_unknown => AutonomousRecoveryPhase::EarlierUsageUnknown,
            Some(row) if row.pending_usage => AutonomousRecoveryPhase::UsagePending,
            Some(row) if row.last_dispatch.is_some() => AutonomousRecoveryPhase::UsageAccounted,
            _ => AutonomousRecoveryPhase::Reserved,
        };
        AutonomousRecoveryView {
            task_id,
            owner_run_id: self.owner_run_id,
            dispatch_run_id: origin.map(|row| row.run_id),
            dispatch_turn_id: origin.map(|row| row.turn_id),
            operation_id: receipt.and_then(|row| row.last_dispatch),
            decisions_used: self.decisions_used,
            decision_limit: self.decision_limit,
            deadline_ms: self.deadline_ms,
            phase,
        }
    }
}

impl AutonomousRunBudget {
    pub(crate) fn closeout_reasons(
        &self,
        now: u64,
    ) -> Vec<agent_contracts::AutonomousConvergenceReason> {
        use agent_contracts::{AutonomousConvergenceReason as Reason, CLOSEOUT_REQUEST_HEADROOM};
        let mut reasons = Vec::new();
        // A long job can require several artifact writes, corrections and
        // trusted checks. The transport's fixed five-request safety margin
        // is too late for that work. This is advisory only: no reservation,
        // admission limit, deadline or completion predicate changes.
        let delivery_headroom = self
            .decision_limit
            .div_ceil(4)
            .clamp(CLOSEOUT_REQUEST_HEADROOM as usize, 128)
            .min(self.decision_limit);
        if self.decision_limit.saturating_sub(self.decisions_used) < delivery_headroom {
            reasons.push(Reason::DecisionHeadroom);
        }
        let completed = self.decisions_used.saturating_sub(1) as u64;
        let expected_closeout_ms = if completed > 0 {
            now.saturating_sub(self.started_at_ms)
                .saturating_div(completed)
                .saturating_mul(CLOSEOUT_REQUEST_HEADROOM)
        } else {
            self.deadline_ms
                .saturating_sub(self.started_at_ms)
                .saturating_div(10)
                .min(30_000)
        };
        if self.deadline_ms.saturating_sub(now) <= expected_closeout_ms {
            reasons.push(Reason::DeadlineHeadroom);
        }
        reasons
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if !(1..=MAX_AUTONOMOUS_DECISIONS).contains(&self.decision_limit)
            || self.decisions_used > self.decision_limit
            || !(1..=MAX_AUTONOMOUS_FINAL_REVIEWS).contains(&self.review_limit)
            || self.reviews_used > self.review_limit
            || self.transport_recoveries_used > MAX_AUTONOMOUS_TRANSPORT_RECOVERIES
            || usize::from(self.transport_recoveries_used) > self.decisions_used
            || !(100..=86_400_000).contains(&self.deadline_ms.saturating_sub(self.started_at_ms))
            || self.observed_at_ms < self.started_at_ms
            || self.previous_work_window.is_some_and(|prior| {
                prior.deadline_ms > self.started_at_ms
                    || prior.deadline_ms.saturating_sub(prior.started_at_ms)
                        != self.deadline_ms - self.started_at_ms
            })
        {
            return Err("invalid autonomous execution budget observation".into());
        }
        Ok(())
    }
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod closeout_tests {
    use super::*;
    use agent_contracts::AutonomousConvergenceReason as Reason;

    #[test]
    fn long_runs_reserve_delivery_decisions_before_the_last_few_calls() {
        let mut budget = AutonomousRunBudget {
            owner_run_id: RunId::new(),
            decision_limit: 112,
            decisions_used: 84,
            review_limit: 2,
            reviews_used: 0,
            transport_recoveries_used: 0,
            started_at_ms: 100,
            deadline_ms: 60_100,
            observed_at_ms: 100,
            previous_work_window: None,
            stop_reason: None,
            durable_receipt: None,
        };
        assert!(
            !budget
                .closeout_reasons(100)
                .contains(&Reason::DecisionHeadroom)
        );
        budget.decisions_used = 85;
        assert!(
            budget
                .closeout_reasons(100)
                .contains(&Reason::DecisionHeadroom),
            "a long task needs delivery/verification room before only four decisions remain"
        );
        let observed = budget.clone();
        let _ = budget.closeout_reasons(101);
        assert_eq!(
            budget, observed,
            "convergence guidance does not debit or refund authority-owned budgets"
        );
        budget.decision_limit = 192;
        budget.decisions_used = 145;
        assert!(
            budget
                .closeout_reasons(100)
                .contains(&Reason::DecisionHeadroom),
            "a 192-decision run must leave 48 decisions for delivery, not only32"
        );
        budget.decision_limit = 10_000;
        budget.decisions_used = 9_872;
        assert!(
            !budget
                .closeout_reasons(100)
                .contains(&Reason::DecisionHeadroom)
        );
        budget.decisions_used = 9_873;
        assert!(
            budget
                .closeout_reasons(100)
                .contains(&Reason::DecisionHeadroom)
        );
    }

    #[test]
    fn closeout_uses_completed_round_duration_and_existing_decision_limit() {
        let mut budget = AutonomousRunBudget {
            owner_run_id: RunId::new(),
            decision_limit: 20,
            decisions_used: 1,
            review_limit: 2,
            reviews_used: 0,
            transport_recoveries_used: 0,
            started_at_ms: 100,
            deadline_ms: 1100,
            observed_at_ms: 100,
            previous_work_window: None,
            stop_reason: None,
            durable_receipt: None,
        };
        assert!(budget.closeout_reasons(100).is_empty());
        budget.decisions_used = 2;
        assert_eq!(budget.closeout_reasons(300), vec![Reason::DeadlineHeadroom]);
        budget.decisions_used = 16;
        assert_eq!(budget.closeout_reasons(100), vec![Reason::DecisionHeadroom]);
        budget.decisions_used = 1;
        assert_eq!(
            budget.closeout_reasons(1090),
            vec![Reason::DeadlineHeadroom]
        );
        assert_eq!(
            (
                budget.decision_limit,
                budget.review_limit,
                budget.deadline_ms
            ),
            (20, 2, 1100)
        );
    }
}
