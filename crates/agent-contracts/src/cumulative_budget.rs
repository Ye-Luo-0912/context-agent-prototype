//! Read-only transport ledger observations used for execution planning.
use serde::{Deserialize, Serialize};

pub const CUMULATIVE_BUDGET_SCHEMA: &str = "cumulative_run_budget.v1";
pub const CLOSEOUT_REQUEST_HEADROOM: u64 = 5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CumulativeBudgetSnapshot {
    pub schema: String,
    pub scope: String,
    pub sequence: u64,
    pub request_limit: u64,
    pub requests_used: u64,
    /// A settled operator allocation inside the fixed total window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forward_ceiling: Option<u64>,
    #[serde(deserialize_with = "required_limit")]
    pub input_limit: Option<u64>,
    #[serde(deserialize_with = "required_limit")]
    pub output_limit: Option<u64>,
    /// Includes cached input. Cache buckets are subsets of this amount.
    pub input_committed: u64,
    pub output_committed: u64,
    pub input_reserved: u64,
    pub output_reserved: u64,
    /// Retained unknown reservations are subsets of total reservations.
    pub unknown_input_reserved: u64,
    pub unknown_output_reserved: u64,
    pub unknown_requests: u64,
    /// Largest admitted reservation in this window, including maintenance.
    pub observed_input_reservation_peak: u64,
    pub observed_output_reservation_peak: u64,
    /// The ledger reserves the incoming JSON body length in bytes plus this
    /// margin. Absent when a relay can rewrite the request or uses another
    /// pricing rule. This is admission metadata, not billed token usage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_reservation_overhead_bytes: Option<u64>,
    pub admission_closed: bool,
}

fn required_limit<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u64>, D::Error> {
    Option::<u64>::deserialize(deserializer)
}

impl CumulativeBudgetSnapshot {
    pub fn is_valid(&self) -> bool {
        self.schema == CUMULATIVE_BUDGET_SCHEMA
            && self.scope.len() == 32
            && self.scope.bytes().all(|byte| byte.is_ascii_hexdigit())
            && (1..=10_000).contains(&self.request_limit)
            && self.requests_used <= self.request_limit
            && self
                .forward_ceiling
                .is_none_or(|n| self.requests_used <= n && n <= self.request_limit)
            && self.unknown_requests <= self.requests_used
            && self
                .input_reservation_overhead_bytes
                .is_none_or(|bytes| bytes <= 65_536)
            && self.unknown_input_reserved <= self.input_reserved
            && self.unknown_output_reserved <= self.output_reserved
            && self.unknown_input_reserved
                <= self
                    .observed_input_reservation_peak
                    .saturating_mul(self.unknown_requests)
            && self.unknown_output_reserved
                <= self
                    .observed_output_reservation_peak
                    .saturating_mul(self.unknown_requests)
            && self
                .input_committed
                .checked_add(self.input_reserved)
                .is_some()
            && self
                .output_committed
                .checked_add(self.output_reserved)
                .is_some()
    }

    /// A later observation cannot change its window, refill its caps, or
    /// refund known consumption and retained unknown usage.
    pub fn follows(&self, previous: &Self) -> bool {
        self.is_valid()
            && self.scope == previous.scope
            && self.request_limit == previous.request_limit
            && self.input_limit == previous.input_limit
            && self.output_limit == previous.output_limit
            && self.input_reservation_overhead_bytes == previous.input_reservation_overhead_bytes
            && self.sequence >= previous.sequence
            && (self.forward_ceiling == previous.forward_ceiling
                || self.sequence > previous.sequence)
            && self.requests_used >= previous.requests_used
            && self.input_committed >= previous.input_committed
            && self.output_committed >= previous.output_committed
            && self.unknown_requests >= previous.unknown_requests
            && self.unknown_input_reserved >= previous.unknown_input_reserved
            && self.unknown_output_reserved >= previous.unknown_output_reserved
            && self.observed_input_reservation_peak >= previous.observed_input_reservation_peak
            && self.observed_output_reservation_peak >= previous.observed_output_reservation_peak
            && (!previous.admission_closed || self.admission_closed)
    }

    /// Remaining slots in the observed request-count allocation. Input,
    /// output and admission closure are independent. A temporary operator
    /// allocation can change on a later ledger observation.
    pub fn remaining_forwards(&self) -> u64 {
        self.forward_ceiling
            .unwrap_or(self.request_limit)
            .saturating_sub(self.requests_used)
    }

    pub fn input_remaining(&self) -> Option<u64> {
        self.input_limit.map(|limit| {
            limit.saturating_sub(self.input_committed.saturating_add(self.input_reserved))
        })
    }

    pub fn output_remaining(&self) -> Option<u64> {
        self.output_limit.map(|limit| {
            limit.saturating_sub(self.output_committed.saturating_add(self.output_reserved))
        })
    }

    /// Permanent observed exhaustion excludes reservations that may still
    /// settle to a known, smaller charge.
    pub fn exhausted(&self) -> bool {
        self.admission_closed
            || self.requests_used >= self.request_limit
            || self.input_limit.is_some_and(|limit| {
                self.input_committed
                    .saturating_add(self.unknown_input_reserved)
                    >= limit
            })
            || self.output_limit.is_some_and(|limit| {
                self.output_committed
                    .saturating_add(self.unknown_output_reserved)
                    >= limit
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CumulativeBudgetState {
    Awaiting,
    Current,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CumulativeBudgetFeedback {
    pub state: CumulativeBudgetState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<Box<CumulativeBudgetSnapshot>>,
}

impl CumulativeBudgetFeedback {
    /// Validate the optional transport channel again at its Runtime boundary.
    pub fn sanitized(mut self) -> Self {
        if self
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| !snapshot.is_valid())
        {
            self.snapshot = None;
            self.state = CumulativeBudgetState::Unavailable;
        }
        if self.state == CumulativeBudgetState::Current && self.snapshot.is_none() {
            self.state = CumulativeBudgetState::Unavailable;
        }
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutonomousConvergenceReason {
    DecisionHeadroom,
    DeadlineHeadroom,
    InputHeadroom,
    OutputHeadroom,
    ForwardHeadroom,
    BudgetUnavailable,
    BudgetClosed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutonomousConvergenceView {
    pub reasons: Vec<AutonomousConvergenceReason>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> CumulativeBudgetSnapshot {
        serde_json::from_value(serde_json::json!({
            "schema":CUMULATIVE_BUDGET_SCHEMA,"scope":"a".repeat(32),"sequence":6,
            "request_limit":10,"requests_used":3,"input_limit":1000,"output_limit":500,
            "input_committed":400,"output_committed":50,"input_reserved":300,"output_reserved":100,
            "unknown_input_reserved":300,"unknown_output_reserved":100,"unknown_requests":1,
            "observed_input_reservation_peak":300,"observed_output_reservation_peak":100,"admission_closed":false
        }))
        .unwrap()
    }

    #[test]
    fn forward_room_comes_from_the_observed_operator_allocation() {
        let mut current = snapshot();
        assert_eq!(current.remaining_forwards(), 7);
        current.forward_ceiling = Some(current.requests_used + 1);
        assert_eq!(current.remaining_forwards(), 1);
        current.forward_ceiling = Some(current.requests_used);
        assert_eq!(current.remaining_forwards(), 0);
        assert!(
            !current.exhausted(),
            "the operator may extend this allocation within the same ledger"
        );
    }

    #[test]
    fn remaining_debits_unknown_and_allows_known_reservation_settlement() {
        let old = snapshot();
        assert!(old.is_valid());
        assert_eq!(old.input_remaining(), Some(300));
        assert_eq!(old.output_remaining(), Some(350));
        let mut pending = old.clone();
        pending.input_reserved = 700;
        assert_eq!(pending.input_remaining(), Some(0));
        assert!(!pending.exhausted());
        let mut next = old.clone();
        next.sequence += 1;
        next.input_reserved += 100;
        assert!(next.follows(&old));
        let active = next.clone();
        next.sequence += 1;
        next.input_committed += 50;
        next.input_reserved -= 100;
        assert!(next.follows(&active));
        next.unknown_input_reserved -= 1;
        assert!(!next.follows(&old));
        next = old.clone();
        next.scope = "b".repeat(32);
        assert!(!next.follows(&old));
        next = old.clone();
        next.input_limit = Some(2000);
        assert!(!next.follows(&old));
    }

    #[test]
    fn malformed_or_missing_feedback_is_unknown_and_overrun_is_zero_remaining() {
        let mut value = snapshot();
        value.input_committed = 900;
        assert!(value.is_valid());
        assert_eq!(value.input_remaining(), Some(0));
        value.unknown_output_reserved = 101;
        let feedback = CumulativeBudgetFeedback {
            state: CumulativeBudgetState::Current,
            snapshot: Some(Box::new(value)),
        }
        .sanitized();
        assert_eq!(feedback.state, CumulativeBudgetState::Unavailable);
        assert!(feedback.snapshot.is_none());
        assert_eq!(
            CumulativeBudgetFeedback {
                state: CumulativeBudgetState::Current,
                snapshot: None
            }
            .sanitized()
            .state,
            CumulativeBudgetState::Unavailable
        );
        let mut json = serde_json::to_value(snapshot()).unwrap();
        json.as_object_mut().unwrap().remove("input_limit");
        assert!(serde_json::from_value::<CumulativeBudgetSnapshot>(json).is_err());
    }

    #[test]
    fn exact_wire_reservation_rule_is_optional_bounded_and_stable() {
        let mut initial = snapshot();
        assert_eq!(initial.input_reservation_overhead_bytes, None);
        initial.input_reservation_overhead_bytes = Some(4096);
        assert!(initial.is_valid());
        let mut next = initial.clone();
        next.sequence += 1;
        assert!(next.follows(&initial));
        next.input_reservation_overhead_bytes = Some(4095);
        assert!(!next.follows(&initial));
        next.input_reservation_overhead_bytes = Some(65_537);
        assert!(!next.is_valid());
    }
}
