//! Explicit child-report observation. Counts remain untrusted assertions;
//! this parser never changes process success, verification or Core authority.
use agent_contracts::{
    ReportedValidation, VALIDATION_REPORT_SCHEMA, ValidationReportProblem as Problem,
    ValidationReportRepair,
};
use serde::Deserialize;

const MAX_LINE: usize = 4_096;
pub(crate) fn scope_schema() -> serde_json::Value {
    serde_json::json!({"type":"object","additionalProperties":false,
        "properties":{"phase":{"type":"string","enum":["reference","candidate","delivery"]},
            "target":{"type":"string","minLength":1,"maxLength":agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS},
            "recheck_of":{"type":["string","null"],"minLength":1,"maxLength":agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS,"description":"Old unresolved call_id on check change; no replay."}},
        "required":["phase","target"],
        "description":"Checks only. reference=baseline,candidate=test,delivery=final consumer. Only delivery covers gaps; no code/PASS/grant proof."})
}
pub(crate) const REPORT_GUIDANCE: &str = concat!(
    "Checks only; omit id/scope for setup/work. Declare first; fail/unknown => exit nonzero. recheck_of=old call_id. Prep/cleanup then a distinct consumer. Example(replace ALL values): ",
    "{\"schema\":\"agent.validation.v1\",\"passed\":3,\"failed\":0,\"unknown\":0,\"positive_passed\":2,\"negative_passed\":1,\"delivery\":{\"after_call_id\":\"ACTUAL_PREPARATION_CALL_ID\",\"isolated\":false,\"after_cleanup\":true,\"coverage\":[\"write_readback\",\"content\",\"latency\"],\"latency\":{\"samples\":20,\"p95_us\":500,\"budget_us\":1000}}}",
    ". reference/candidate omit delivery. Executed counts only; positive_passed+negative_passed<=passed. Latency us. Opaque peers invalidate; use one composite check. No Host/Core/judge acceptance, grants or loaded-code proof.",
);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReportLine {
    schema: String,
    passed: u32,
    failed: u32,
    unknown: u32,
    positive_passed: u32,
    negative_passed: u32,
    #[serde(default)]
    delivery: Option<agent_contracts::ReportedDelivery>,
}

fn repair(pointer: &str, problem: Problem) -> ValidationReportRepair {
    let mut repair = ValidationReportRepair {
        pointer: pointer.into(),
        problem,
    };
    if !repair.is_bounded() {
        repair.pointer.clear();
    }
    repair
}

fn field_pointer(prefix: &str, field: &str) -> String {
    format!("{prefix}/{}", field.replace('~', "~0").replace('/', "~1"))
}

fn report_object<'a>(
    value: &'a serde_json::Value,
    prefix: &str,
    allowed: &[&str],
    required: &[&str],
) -> Result<&'a serde_json::Map<String, serde_json::Value>, ValidationReportRepair> {
    let object = value
        .as_object()
        .ok_or_else(|| repair(prefix, Problem::WrongType))?;
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(repair(&field_pointer(prefix, key), Problem::UnknownField));
        }
    }
    for key in required {
        if !object.contains_key(*key) {
            return Err(repair(&field_pointer(prefix, key), Problem::MissingField));
        }
    }
    Ok(object)
}

/// Diagnostics only: strict ReportLine deserialization remains the acceptance
/// boundary. Inspect bounded JSON shape to retain field identities without
/// echoing report values or attacker-controlled parser prose.
fn parsing_repair(bytes: &[u8], oversized: bool) -> ValidationReportRepair {
    if oversized {
        return repair("", Problem::LineLimit);
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return repair("", Problem::InvalidJson);
    };
    let diagnose = || -> Result<(), ValidationReportRepair> {
        let counts = [
            "passed",
            "failed",
            "unknown",
            "positive_passed",
            "negative_passed",
        ];
        let root = report_object(
            &value,
            "",
            &[
                "schema",
                "passed",
                "failed",
                "unknown",
                "positive_passed",
                "negative_passed",
                "delivery",
            ],
            &[
                "schema",
                "passed",
                "failed",
                "unknown",
                "positive_passed",
                "negative_passed",
            ],
        )?;
        if root["schema"].as_str() != Some(VALIDATION_REPORT_SCHEMA) {
            return Err(repair("/schema", Problem::InvalidValue));
        }
        for field in counts {
            if !root[field]
                .as_u64()
                .is_some_and(|value| value <= u64::from(u32::MAX))
            {
                return Err(repair(&field_pointer("", field), Problem::WrongType));
            }
        }
        if let Some(delivery) = root.get("delivery").filter(|value| !value.is_null()) {
            let delivery = report_object(
                delivery,
                "/delivery",
                &[
                    "after_call_id",
                    "isolated",
                    "after_cleanup",
                    "coverage",
                    "latency",
                ],
                &["after_call_id", "isolated", "after_cleanup", "coverage"],
            )?;
            if !delivery["after_call_id"].is_string() {
                return Err(repair("/delivery/after_call_id", Problem::WrongType));
            }
            for field in ["isolated", "after_cleanup"] {
                if !delivery[field].is_boolean() {
                    return Err(repair(
                        &field_pointer("/delivery", field),
                        Problem::WrongType,
                    ));
                }
            }
            let coverage = delivery["coverage"]
                .as_array()
                .ok_or_else(|| repair("/delivery/coverage", Problem::WrongType))?;
            for (i, value) in coverage.iter().enumerate() {
                if !value.as_str().is_some_and(|value| {
                    ["write_readback", "content", "freshness", "latency"].contains(&value)
                }) {
                    return Err(repair(
                        &format!("/delivery/coverage/{i}"),
                        Problem::InvalidValue,
                    ));
                }
            }
            if let Some(latency) = delivery.get("latency").filter(|value| !value.is_null()) {
                let latency = report_object(
                    latency,
                    "/delivery/latency",
                    &["samples", "p95_us", "budget_us"],
                    &["samples", "p95_us", "budget_us"],
                )?;
                for field in ["samples", "p95_us", "budget_us"] {
                    if !latency[field].is_u64()
                        || field == "samples"
                            && latency[field].as_u64().unwrap_or(u64::MAX) > u64::from(u32::MAX)
                    {
                        return Err(repair(
                            &field_pointer("/delivery/latency", field),
                            Problem::WrongType,
                        ));
                    }
                }
            }
        }
        Ok(())
    };
    diagnose()
        .err()
        .unwrap_or_else(|| repair("", Problem::InvalidValue))
}

#[derive(Default)]
pub(crate) struct ReportCollector {
    pending: Vec<u8>,
    oversized: bool,
    observed: Option<ReportedValidation>,
}

impl ReportCollector {
    pub(crate) fn record(&mut self, bytes: &[u8], line_end: bool) {
        let remaining = MAX_LINE.saturating_sub(self.pending.len());
        self.pending
            .extend_from_slice(&bytes[..remaining.min(bytes.len())]);
        self.oversized |= bytes.len() > remaining;
        if !line_end {
            return;
        }
        self.finish_line();
    }

    fn finish_line(&mut self) {
        let text = std::str::from_utf8(&self.pending).unwrap_or("");
        // Only explicit protocol documents count. Ordinary JSON/false/logs
        // are not interpreted as verification results.
        let protocol =
            text.trim_start().starts_with('{') && text.contains(VALIDATION_REPORT_SCHEMA);
        if protocol {
            let parsed = (!self.oversized)
                .then(|| serde_json::from_slice::<ReportLine>(&self.pending).ok())
                .flatten()
                .filter(|report| report.schema == VALIDATION_REPORT_SCHEMA);
            let parse_repair = parsed
                .is_none()
                .then(|| parsing_repair(&self.pending, self.oversized));
            let aggregate = self
                .observed
                .get_or_insert_with(ReportedValidation::default);
            if let Some(report) = parsed {
                let next = ReportedValidation {
                    reports: aggregate.reports.saturating_add(1),
                    passed: aggregate.passed.saturating_add(report.passed),
                    failed: aggregate.failed.saturating_add(report.failed),
                    unknown: aggregate.unknown.saturating_add(report.unknown),
                    positive_passed: aggregate
                        .positive_passed
                        .saturating_add(report.positive_passed),
                    negative_passed: aggregate
                        .negative_passed
                        .saturating_add(report.negative_passed),
                    invalid: aggregate.invalid,
                    invalid_reason: aggregate.invalid_reason,
                    repair: aggregate.repair.clone(),
                    delivery: report
                        .delivery
                        .clone()
                        .or_else(|| aggregate.delivery.clone()),
                };
                let delivery_valid = report.delivery.as_ref().is_none_or(|delivery| {
                    delivery.is_bounded()
                        && report.positive_passed > 0
                        && aggregate
                            .delivery
                            .as_ref()
                            .is_none_or(|old| old == delivery)
                });
                if delivery_valid
                    && next.is_bounded()
                    && report
                        .positive_passed
                        .saturating_add(report.negative_passed)
                        <= report.passed
                    && report
                        .passed
                        .saturating_add(report.failed)
                        .saturating_add(report.unknown)
                        > 0
                {
                    *aggregate = next;
                } else {
                    aggregate.invalid = true;
                    let reason = if !delivery_valid {
                        agent_contracts::ValidationReportError::Delivery
                    } else if report
                        .positive_passed
                        .saturating_add(report.negative_passed)
                        > report.passed
                    {
                        agent_contracts::ValidationReportError::PassedPartition
                    } else if report
                        .passed
                        .saturating_add(report.failed)
                        .saturating_add(report.unknown)
                        == 0
                    {
                        agent_contracts::ValidationReportError::Empty
                    } else {
                        agent_contracts::ValidationReportError::Bounds
                    };
                    aggregate.invalid_reason.get_or_insert(reason);
                    let (pointer, problem) = match reason {
                        agent_contracts::ValidationReportError::PassedPartition => {
                            ("/passed", Problem::PassedPartition)
                        }
                        agent_contracts::ValidationReportError::Empty => {
                            ("/passed", Problem::Empty)
                        }
                        agent_contracts::ValidationReportError::Delivery => {
                            ("/delivery", Problem::Delivery)
                        }
                        _ => ("", Problem::Bounds),
                    };
                    aggregate
                        .repair
                        .get_or_insert_with(|| repair(pointer, problem));
                }
            } else {
                aggregate.invalid = true;
                aggregate
                    .invalid_reason
                    .get_or_insert(agent_contracts::ValidationReportError::Malformed);
                aggregate
                    .repair
                    .get_or_insert(parse_repair.expect("failed parse has a repair"));
            }
        }
        self.pending.clear();
        self.oversized = false;
    }

    pub(crate) fn observation(&self) -> Option<ReportedValidation> {
        self.observed.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advertised_final_consumer_example_is_valid_and_keeps_placeholder_non_authoritative() {
        let start = REPORT_GUIDANCE
            .find("{\"schema\":\"agent.validation.v1\",\"passed\":3")
            .unwrap();
        let value = serde_json::Deserializer::from_str(&REPORT_GUIDANCE[start..])
            .into_iter::<serde_json::Value>()
            .next()
            .unwrap()
            .unwrap();
        let mut collector = ReportCollector::default();
        collector.record(value.to_string().as_bytes(), true);
        let report = collector.observation().unwrap();
        assert!(!report.invalid && !report.needs_attention());
        let delivery = report.delivery.unwrap();
        assert_eq!(delivery.after_call_id, "ACTUAL_PREPARATION_CALL_ID");
        assert!(delivery.covers(&[
            agent_contracts::ValidationCoverage::Content,
            agent_contracts::ValidationCoverage::Latency,
            agent_contracts::ValidationCoverage::WriteReadback
        ]));
        assert!(REPORT_GUIDANCE.contains("replace ALL"));
        assert!(REPORT_GUIDANCE.contains("distinct consumer"));
        assert!(!REPORT_GUIDANCE.contains("No extra fields"));
    }

    #[test]
    fn feedback_cycle_unknown_report_field_has_a_bounded_actionable_repair() {
        let mut collector = ReportCollector::default();
        collector.record(br#"{"schema":"agent.validation.v1","passed":1,"failed":0,"unknown":0,"positive_passed":1,"negative_passed":0,"p95_ms":63.1}"#, true);
        let report = collector.observation().unwrap();
        assert!(report.invalid && report.needs_attention());
        assert_eq!(report.reports, 0, "invalid reports cannot become passes");
        let serialized = serde_json::to_value(report).unwrap();
        assert_eq!(serialized["repair"]["pointer"], "/p95_ms");
        assert_eq!(serialized["repair"]["problem"], "unknown_field");
    }

    #[test]
    fn feedback_cycle_repairs_nested_shape_and_counts_without_accepting_invalid_reports() {
        let base = serde_json::json!({"schema":"agent.validation.v1","passed":1,"failed":0,
            "unknown":0,"positive_passed":1,"negative_passed":0});
        let mut nested = base.clone();
        nested["delivery"] = serde_json::json!({"after_call_id":"prior", "isolated":false,
            "after_cleanup":true,"coverage":["latency"],
            "latency":{"samples":20,"p95_us":1,"budget_us":2,"p95_ms":1}});
        let mut partition = base.clone();
        partition["passed"] = serde_json::json!(0);
        let mut missing = base.clone();
        missing.as_object_mut().unwrap().remove("negative_passed");
        for (value, pointer, problem) in [
            (nested, "/delivery/latency/p95_ms", Problem::UnknownField),
            (partition, "/passed", Problem::PassedPartition),
            (missing, "/negative_passed", Problem::MissingField),
        ] {
            let mut collector = ReportCollector::default();
            collector.record(value.to_string().as_bytes(), true);
            let report = collector.observation().unwrap();
            assert!(report.invalid && report.is_bounded() && report.reports == 0);
            let diagnostic = report.repair.as_ref().unwrap();
            assert_eq!(
                (&*diagnostic.pointer, diagnostic.problem),
                (pointer, problem)
            );
            collector.record(base.to_string().as_bytes(), true);
            assert!(
                collector.observation().unwrap().invalid,
                "same-invocation failure stays sticky"
            );
        }
        let mut corrected = ReportCollector::default();
        corrected.record(base.to_string().as_bytes(), true);
        assert!(!corrected.observation().unwrap().needs_attention());
        assert!(corrected.observation().unwrap().repair.is_none());
    }

    #[test]
    fn feedback_cycle_repairs_never_echo_values_or_unbounded_field_names() {
        let mut value = serde_json::json!({"schema":"agent.validation.v1","passed":1,"failed":0,
            "unknown":0,"positive_passed":1,"negative_passed":0});
        value["x".repeat(300)] = serde_json::json!("SENSITIVE_CHILD_VALUE");
        let mut collector = ReportCollector::default();
        collector.record(value.to_string().as_bytes(), true);
        let report = collector.observation().unwrap();
        assert!(report.is_bounded());
        assert_eq!(report.repair.as_ref().unwrap().pointer, "");
        assert!(
            !serde_json::to_string(&report)
                .unwrap()
                .contains("SENSITIVE_CHILD_VALUE")
        );
    }

    #[test]
    fn delivery_coverage_is_typed_bounded_and_conflicts_do_not_merge_into_pass() {
        let mut collector = ReportCollector::default();
        let report = serde_json::json!({"schema":"agent.validation.v1","passed":2,"failed":0,"unknown":0,
            "positive_passed":1,"negative_passed":1,
            "delivery":{"after_call_id":"cleanup","isolated":false,"after_cleanup":true,
                "coverage":["write_readback","content","freshness","latency"]}});
        collector.record(report.to_string().as_bytes(), true);
        let seen = collector.observation().unwrap();
        assert!(!seen.needs_attention());
        assert_eq!(seen.delivery.as_ref().unwrap().coverage.len(), 4);
        let mut conflict = report.clone();
        conflict["delivery"]["after_call_id"] = serde_json::json!("different-cleanup");
        collector.record(conflict.to_string().as_bytes(), true);
        assert_eq!(
            collector.observation().unwrap().invalid_reason,
            Some(agent_contracts::ValidationReportError::Delivery)
        );
        for delivery in [
            serde_json::json!({"after_call_id":"cleanup","isolated":false,"after_cleanup":true,"coverage":["latency","latency"]}),
            serde_json::json!({"after_call_id":"cleanup","isolated":false,"after_cleanup":true,"coverage":["made_up"]}),
        ] {
            let mut collector = ReportCollector::default();
            let mut bad = report.clone();
            bad["delivery"] = delivery;
            collector.record(bad.to_string().as_bytes(), true);
            assert!(collector.observation().unwrap().needs_attention());
        }
    }

    #[test]
    fn explicit_report_survives_fragmentation_and_does_not_parse_ordinary_false_json() {
        let mut collector = ReportCollector::default();
        collector.record(br#"{"passed":false}"#, true);
        assert!(collector.observation().is_none());
        let report = br#"{"schema":"agent.validation.v1","passed":1,"failed":1,"unknown":0,"positive_passed":0,"negative_passed":1}"#;
        collector.record(&report[..31], false);
        assert!(collector.observation().is_none());
        collector.record(&report[31..], true);
        let observed = collector.observation().unwrap();
        assert!(observed.needs_attention());
        assert_eq!(observed.failed, 1);
        assert_eq!(observed.positive_passed, 0);
    }

    #[test]
    fn conflicting_later_pass_cannot_erase_same_invocation_failure() {
        let mut collector = ReportCollector::default();
        collector.record(br#"{"schema":"agent.validation.v1","passed":0,"failed":1,"unknown":0,"positive_passed":0,"negative_passed":0}"#, true);
        collector.record(br#"{"schema":"agent.validation.v1","passed":2,"failed":0,"unknown":0,"positive_passed":1,"negative_passed":1}"#, true);
        assert_eq!(collector.observation().unwrap().failed, 1);
    }

    #[test]
    fn invalid_pass_partition_explains_the_observed_protocol_error() {
        let mut collector = ReportCollector::default();
        collector.record(br#"{"schema":"agent.validation.v1","passed":5,"failed":7,"unknown":0,"positive_passed":8,"negative_passed":4}"#, true);
        let invalid = collector.observation().unwrap();
        assert_eq!(
            invalid.invalid_reason,
            Some(agent_contracts::ValidationReportError::PassedPartition)
        );
        assert!(invalid.invalid && invalid.needs_attention());
        assert_eq!(
            invalid.passed, 0,
            "invalid claims cannot become success counters"
        );
        collector.record(br#"{"schema":"agent.validation.v1","passed":5,"failed":7,"unknown":0,"positive_passed":3,"negative_passed":2}"#, true);
        let later = collector.observation().unwrap();
        assert_eq!(later.failed, 7);
        assert_eq!(later.invalid_reason, invalid.invalid_reason);
        let mut another = ReportCollector::default();
        another.record(br#"{"schema":"agent.validation.v1","passed":10,"failed":0,"unknown":0,"positive_passed":1,"negative_passed":0}"#, true);
        another.record(br#"{"schema":"agent.validation.v1","passed":0,"failed":1,"unknown":0,"positive_passed":1,"negative_passed":0}"#, true);
        assert!(
            another.observation().unwrap().invalid,
            "earlier passes cannot make a later invalid partition valid"
        );
    }

    #[test]
    fn malformed_types_overflow_and_long_lines_stay_bounded_and_unknown() {
        let mut collector = ReportCollector::default();
        collector.record(br#"{"schema":"agent.validation.v1","passed":true}"#, true);
        assert!(collector.observation().unwrap().invalid);
        let long = format!(
            "{{\"schema\":\"agent.validation.v1\",\"extra\":\"{}\"}}",
            "x".repeat(8_192)
        );
        collector.record(long.as_bytes(), false);
        assert!(collector.pending.len() <= MAX_LINE);
        collector.record(b"", true);
        assert!(collector.observation().unwrap().needs_attention());
        let mut collector = ReportCollector::default();
        for _ in 0..80 {
            collector.record(br#"{"schema":"agent.validation.v1","passed":1,"failed":0,"unknown":0,"positive_passed":1,"negative_passed":0}"#, true);
        }
        let observed = collector.observation().unwrap();
        assert!(observed.is_bounded() && observed.invalid);
        assert_eq!(observed.reports, 64);
    }
}
