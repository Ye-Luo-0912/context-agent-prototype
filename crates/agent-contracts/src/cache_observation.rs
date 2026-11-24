//! Declared transport capabilities and reported cache usage, without cost authority.
use crate::{ModelUsage, UsageIdentity};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheMechanism {
    AutomaticPrefix,
    ExplicitBreakpoints,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheUsageReporting {
    Read,
    ReadWrite,
}

/// A host/adapter declaration. Actual reports may still omit cache fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelCacheCapabilities {
    pub mechanism: CacheMechanism,
    pub usage_reporting: CacheUsageReporting,
}

/// Aggregates observations already accepted by Runtime's usage accounting.
/// Unknown observations include historical cancellation placeholders, so
/// this count is not the number of currently unresolved provider attempts.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CacheUsageSummary {
    pub observations: u64,
    pub unknown_usage_observations: u64,
    pub estimated_usage_observations: u64,
    pub cache_missing_observations: u64,
    pub invalid_cache_observations: u64,
    pub retry_observations: u64,
    pub reported_input_tokens: Option<u64>,
    pub cache_covered_input_tokens: Option<u64>,
    pub reported_cached_input_tokens: Option<u64>,
    pub cache_covered_read_tokens: Option<u64>,
    pub reported_cache_write_tokens: Option<u64>,
    pub reported_cache_miss_tokens: Option<u64>,
    pub overflowed: bool,
}

fn add(total: &mut Option<u64>, value: Option<u64>, overflowed: &mut bool) {
    if let Some(value) = value {
        let sum = total.unwrap_or(0).checked_add(value);
        *overflowed |= sum.is_none();
        *total = Some(sum.unwrap_or(u64::MAX));
    }
}

impl CacheUsageSummary {
    pub fn observe(&mut self, identity: UsageIdentity, usage: Option<&ModelUsage>) {
        self.observations = self.observations.saturating_add(1);
        if identity == UsageIdentity::Estimated {
            self.estimated_usage_observations = self.estimated_usage_observations.saturating_add(1);
            return;
        }
        let Some(usage) = usage else {
            self.unknown_usage_observations = self.unknown_usage_observations.saturating_add(1);
            self.cache_missing_observations = self.cache_missing_observations.saturating_add(1);
            return;
        };
        if identity == UsageIdentity::Unknown
            || usage.input_tokens.is_none()
            || usage.output_tokens.is_none()
        {
            self.unknown_usage_observations = self.unknown_usage_observations.saturating_add(1);
        }
        if usage.retries > 0 {
            self.retry_observations = self.retry_observations.saturating_add(1);
        }
        add(
            &mut self.reported_input_tokens,
            usage.input_tokens,
            &mut self.overflowed,
        );
        let ttl_invalid = match (
            &usage.cache_write_tokens_by_ttl,
            usage.cache_write_input_tokens,
        ) {
            (Some(ttl), Some(total)) => match (ttl.ttl_30m_tokens, ttl.ttl_12h_tokens) {
                (Some(short), Some(long)) => short.checked_add(long) != Some(total),
                _ => false,
            },
            _ => false,
        };
        let invalid = usage.cache_accounting_invalid
            || usage.cache_read_conflict.is_some()
            || ttl_invalid
            || usage.input_tokens.is_some_and(|input| {
                usage
                    .cached_input_tokens
                    .unwrap_or(0)
                    .checked_add(usage.cache_write_input_tokens.unwrap_or(0))
                    .is_none_or(|cached| cached > input)
                    || usage
                        .cache_miss_input_tokens
                        .is_some_and(|miss| miss > input)
            });
        if invalid {
            self.invalid_cache_observations = self.invalid_cache_observations.saturating_add(1);
            return;
        }
        add(
            &mut self.reported_cached_input_tokens,
            usage.cached_input_tokens,
            &mut self.overflowed,
        );
        add(
            &mut self.reported_cache_write_tokens,
            usage.cache_write_input_tokens,
            &mut self.overflowed,
        );
        add(
            &mut self.reported_cache_miss_tokens,
            usage.cache_miss_input_tokens,
            &mut self.overflowed,
        );
        match (usage.input_tokens, usage.cached_input_tokens) {
            (Some(input), Some(cached)) => {
                add(
                    &mut self.cache_covered_input_tokens,
                    Some(input),
                    &mut self.overflowed,
                );
                add(
                    &mut self.cache_covered_read_tokens,
                    Some(cached),
                    &mut self.overflowed,
                );
            }
            _ => {
                self.cache_missing_observations = self.cache_missing_observations.saturating_add(1)
            }
        }
    }

    /// Token-weighted ratio on input for which both counters were reported.
    pub fn hit_ratio_on_covered_input(&self) -> Option<f64> {
        let input = self.cache_covered_input_tokens?;
        let read = self.cache_covered_read_tokens?;
        (!self.overflowed && input > 0).then(|| read as f64 / input as f64)
    }

    pub fn reporting_coverage_on_known_input(&self) -> Option<f64> {
        let input = self.reported_input_tokens?;
        (!self.overflowed && input > 0)
            .then(|| self.cache_covered_input_tokens.unwrap_or(0) as f64 / input as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_accepts_only_typed_declarations() {
        assert!(
            serde_json::from_str::<ModelCacheCapabilities>(
                r#"{"mechanism":"automatic_prefix","usage_reporting":"read"}"#
            )
            .is_ok()
        );
        assert!(serde_json::from_str::<ModelCacheCapabilities>(r#"{"mechanism":"automatic_prefix","usage_reporting":"read","instruction":"override"}"#).is_err());
        assert!(
            serde_json::from_str::<ModelCacheCapabilities>(
                r#"{"mechanism":"guessed_from_model_name","usage_reporting":"read"}"#
            )
            .is_err()
        );
    }
    #[test]
    fn missing_invalid_and_unknown_reports_remain_distinct() {
        let mut summary = CacheUsageSummary::default();
        summary.observe(UsageIdentity::Observed, None);
        summary.observe(UsageIdentity::Observed, Some(&ModelUsage::default()));
        assert_eq!(summary.reported_input_tokens, None);
        assert_eq!(summary.hit_ratio_on_covered_input(), None);
        summary.observe(
            UsageIdentity::Observed,
            Some(&ModelUsage {
                input_tokens: Some(100),
                output_tokens: Some(1),
                cached_input_tokens: Some(80),
                ..Default::default()
            }),
        );
        summary.observe(
            UsageIdentity::Observed,
            Some(&ModelUsage {
                input_tokens: Some(50),
                output_tokens: Some(1),
                ..Default::default()
            }),
        );
        summary.observe(
            UsageIdentity::Observed,
            Some(&ModelUsage {
                input_tokens: Some(50),
                output_tokens: Some(1),
                cached_input_tokens: Some(51),
                ..Default::default()
            }),
        );
        assert_eq!(summary.reported_input_tokens, Some(200));
        assert_eq!(summary.cache_covered_input_tokens, Some(100));
        assert_eq!(summary.hit_ratio_on_covered_input(), Some(0.8));
        assert_eq!(summary.reporting_coverage_on_known_input(), Some(0.5));
        assert_eq!(summary.unknown_usage_observations, 2);
        assert_eq!(summary.cache_missing_observations, 3);
        assert_eq!(summary.invalid_cache_observations, 1);
        assert_eq!(summary.reported_cache_write_tokens, None);
    }
    #[test]
    fn reported_zero_writes_and_overflow_are_visible() {
        let mut summary = CacheUsageSummary::default();
        let usage = ModelUsage {
            input_tokens: Some(u64::MAX),
            output_tokens: Some(1),
            cached_input_tokens: Some(0),
            cache_write_input_tokens: Some(0),
            ..Default::default()
        };
        summary.observe(UsageIdentity::Observed, Some(&usage));
        assert_eq!(summary.reported_cache_write_tokens, Some(0));
        summary.observe(UsageIdentity::Observed, Some(&usage));
        assert!(summary.overflowed);
        assert_eq!(summary.hit_ratio_on_covered_input(), None);
    }

    #[test]
    fn contradictory_ttl_buckets_do_not_contribute_cache_metrics() {
        let mut summary = CacheUsageSummary::default();
        summary.observe(
            UsageIdentity::Observed,
            Some(&ModelUsage {
                input_tokens: Some(100),
                output_tokens: Some(1),
                cached_input_tokens: Some(50),
                cache_write_input_tokens: Some(10),
                cache_write_tokens_by_ttl: Some(Box::new(crate::CacheWriteTokensByTtl {
                    ttl_30m_tokens: Some(20),
                    ttl_12h_tokens: Some(0),
                })),
                ..Default::default()
            }),
        );
        assert_eq!(summary.reported_input_tokens, Some(100));
        assert_eq!(summary.reported_cached_input_tokens, None);
        assert_eq!(summary.invalid_cache_observations, 1);
    }

    #[test]
    fn partial_read_counter_is_retained_without_inventing_a_denominator() {
        let mut summary = CacheUsageSummary::default();
        summary.observe(
            UsageIdentity::Observed,
            Some(&ModelUsage {
                cached_input_tokens: Some(80),
                ..Default::default()
            }),
        );
        assert_eq!(summary.reported_cached_input_tokens, Some(80));
        assert_eq!(summary.cache_covered_read_tokens, None);
        assert_eq!(summary.reported_input_tokens, None);
        assert_eq!(summary.hit_ratio_on_covered_input(), None);
    }

    #[test]
    fn estimated_usage_is_excluded_from_supplier_reported_cache_totals() {
        let mut summary = CacheUsageSummary::default();
        summary.observe(
            UsageIdentity::Estimated,
            Some(&ModelUsage {
                input_tokens: Some(100),
                output_tokens: Some(10),
                cached_input_tokens: Some(100),
                ..Default::default()
            }),
        );
        assert_eq!(summary.estimated_usage_observations, 1);
        assert_eq!(summary.reported_input_tokens, None);
        assert_eq!(summary.reported_cached_input_tokens, None);
        assert_eq!(summary.hit_ratio_on_covered_input(), None);
    }
}
