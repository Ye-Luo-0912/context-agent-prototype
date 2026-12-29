//! Ephemeral projection of successfully settled child calls. The usage
//! journal remains authoritative. Missing counters never turn into zero.
use agent_contracts::{ModelUsage, OperationId};
use serde::Serialize;

#[derive(Default)]
pub(super) struct Observed {
    rounds: usize,
    total: Option<Tokens>,
}

#[derive(Serialize)]
pub(super) struct Tokens {
    requests: u32,
    input: u64,
    output: u64,
    cached_input: Option<u64>,
}

impl Observed {
    pub(super) fn observe(&mut self, ordinal: usize, operation: OperationId, usage: &ModelUsage) {
        let previous = self.total.take();
        let expected = self.rounds.checked_add(1);
        self.rounds = ordinal;
        if expected != Some(ordinal) || !usage.covers_dispatch() {
            return;
        }
        let Some(attempts) = usage.attempt_accounting.as_ref().filter(|a| {
            a.operation_id == operation && a.complete() && a.admitted == usage.attempts
        }) else {
            return;
        };
        let (Some(input), Some(output)) = (usage.input_tokens, usage.output_tokens) else {
            return;
        };
        // add_reported sums even partial cache counters across attempts.
        // Without per-attempt coverage the aggregate read count is unknown.
        let cached_input = usage.cached_input_tokens.filter(|&n| {
            attempts.admitted == 1
                && usage.retries == 0
                && n <= input
                && !usage.cache_accounting_invalid
                && usage.cache_read_conflict.is_none()
                && usage.cache_miss_input_tokens.is_none_or(|m| m == input - n)
        });
        let current = Tokens {
            requests: attempts.admitted,
            input,
            output,
            cached_input,
        };
        self.total = if ordinal == 1 {
            Some(current)
        } else {
            previous.and_then(|v| v.add(current))
        };
    }

    /// One settled operation only. Never label a retry aggregate as
    /// the prefix reuse of the immediately previous parent packet.
    pub(super) fn single_cache(operation: OperationId, usage: &ModelUsage) -> Option<(u64, u64)> {
        let mut meter = Self::default();
        meter.observe(1, operation, usage);
        let tokens = meter.for_turn(1)?;
        (tokens.input > 0).then_some((tokens.input, tokens.cached_input?))
    }

    pub(super) fn for_turn(&self, decisions: usize) -> Option<&Tokens> {
        (decisions > 0 && self.rounds == decisions).then_some(())?;
        self.total.as_ref()
    }
}
impl Tokens {
    fn add(self, next: Self) -> Option<Self> {
        Some(Self {
            requests: self.requests.checked_add(next.requests)?,
            input: self.input.checked_add(next.input)?,
            output: self.output.checked_add(next.output)?,
            cached_input: self
                .cached_input
                .zip(next.cached_input)
                .and_then(|(a, b)| a.checked_add(b)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::ModelAttemptAccounting;
    fn usage(id: OperationId) -> ModelUsage {
        ModelUsage {
            input_tokens: Some(120),
            output_tokens: Some(11),
            cached_input_tokens: Some(90),
            attempts: 1,
            attempt_accounting: Some(Box::new(ModelAttemptAccounting {
                operation_id: id,
                admitted: 1,
                settled: 1,
                fully_reported: 1,
                audit_incomplete: false,
            })),
            ..Default::default()
        }
    }
    #[test]
    fn guide_previous_parent_cache_requires_one_matched_complete_dispatch() {
        let id = OperationId::new();
        let mut u = usage(id);
        assert_eq!(Observed::single_cache(id, &u), Some((120, 90)));
        assert_eq!(Observed::single_cache(OperationId::new(), &u), None);
        u.cached_input_tokens = Some(0);
        assert_eq!(Observed::single_cache(id, &u), Some((120, 0)));
        u.cache_miss_input_tokens = Some(110);
        assert_eq!(Observed::single_cache(id, &u), None);
        u.cache_miss_input_tokens = None;
        u.cached_input_tokens = None;
        assert_eq!(Observed::single_cache(id, &u), None);
        u.cached_input_tokens = Some(80);
        u.retries = 1;
        assert_eq!(Observed::single_cache(id, &u), None);
        u.retries = 0;
        u.attempt_accounting.as_mut().unwrap().audit_incomplete = true;
        assert_eq!(Observed::single_cache(id, &u), None);
    }

    #[test]
    fn all_rounds_and_same_operation_required_for_a_total() {
        let a = OperationId::new();
        let b = OperationId::new();
        let mut meter = Observed::default();
        assert!(meter.for_turn(0).is_none());
        meter.observe(1, a, &usage(a));
        assert!(meter.for_turn(2).is_none());
        meter.observe(2, b, &usage(b));
        let t = meter.for_turn(2).unwrap();
        assert_eq!(
            (t.input, t.output, t.requests, t.cached_input),
            (240, 22, 2, Some(180))
        );
        meter.observe(3, a, &usage(b));
        meter.observe(4, b, &usage(b));
        assert!(meter.for_turn(4).is_none());
        for bad in [
            ModelUsage {
                input_tokens: None,
                ..usage(a)
            },
            ModelUsage {
                output_tokens: None,
                ..usage(a)
            },
            ModelUsage {
                attempt_accounting: None,
                ..usage(a)
            },
        ] {
            let mut meter = Observed::default();
            meter.observe(1, a, &bad);
            assert!(meter.for_turn(1).is_none());
        }
    }
    #[test]
    fn cache_conflict_missing_counter_or_retry_never_implies_a_hit() {
        let a = OperationId::new();
        let b = OperationId::new();
        let mut replay = usage(b);
        replay.attempts = 2;
        replay.retries = 1;
        let trace = replay.attempt_accounting.as_mut().unwrap();
        trace.admitted = 2;
        trace.settled = 2;
        trace.fully_reported = 2;
        for bad in [
            ModelUsage {
                cached_input_tokens: None,
                ..usage(b)
            },
            ModelUsage {
                cached_input_tokens: Some(150),
                ..usage(b)
            },
            ModelUsage {
                cache_miss_input_tokens: Some(12),
                ..usage(b)
            },
            ModelUsage {
                cache_accounting_invalid: true,
                ..usage(b)
            },
            replay,
        ] {
            let mut meter = Observed::default();
            meter.observe(1, a, &usage(a));
            meter.observe(2, b, &bad);
            let t = meter.for_turn(2).unwrap();
            assert_eq!((t.input, t.cached_input), (240, None));
        }
    }
}
