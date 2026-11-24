//! Bounded check proposals and invocation observations. None of these types
//! grants effects, declares acceptance criteria, or mints requirement PASS.
use serde::{Deserialize, Serialize};

pub const MAX_VALIDATION_CHECKS: usize = 6;
pub const MAX_VALIDATION_SOURCES: usize = 2;
pub const MAX_VALIDATION_CHECK_ID_CHARS: usize = 48;
pub const MAX_VALIDATION_CHECK_PROMPT_CHARS: usize = 1_536;
pub const MAX_ARGUMENT_REPAIRS: usize = 2;
pub const MAX_VALIDATION_OUTPUT_TAIL_CHARS: usize = 512;
pub const MAX_VALIDATION_EVIDENCE_PROMPT_CHARS: usize = 1_536;

/// Identity of the bounded tool text observed after output brokering. Ranges
/// are UTF-8 byte offsets in that text, never offsets in the stdout artifact.
/// A full-text hash does not assert complete stdout or business coverage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidationOutputSnapshot {
    pub sha256: crate::ContentDigest,
    pub bytes: usize,
    pub head_bytes: (usize, usize),
    pub tail_bytes: (usize, usize),
    pub head_sha256: crate::ContentDigest,
    pub tail_sha256: crate::ContentDigest,
}

impl ValidationOutputSnapshot {
    pub fn matches_excerpts(&self, head: &str, tail: &str) -> bool {
        self.bytes <= crate::MAX_TOOL_MODEL_CONTENT_CHARS * 4
            && self.head_bytes == (0, head.len())
            && self.tail_bytes.1 == self.bytes
            && self.tail_bytes.0 <= self.tail_bytes.1
            && self.tail_bytes.1 - self.tail_bytes.0 == tail.len()
            && self.head_bytes.1 <= self.tail_bytes.0
            && self.head_sha256 == crate::ContentDigest::sha256_bytes(head.as_bytes())
            && self.tail_sha256 == crate::ContentDigest::sha256_bytes(tail.as_bytes())
            && (self.head_bytes.1 != self.tail_bytes.0
                || self.sha256
                    == crate::ContentDigest::sha256_bytes(format!("{head}{tail}").as_bytes()))
    }
}
pub const VALIDATION_REPORT_SCHEMA: &str = "agent.validation.v1";

/// Caller-declared test subject. Native provenance proves which declaration
/// accompanied an invocation, never which database/code a service loaded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidationScope {
    pub phase: ValidationPhase,
    pub target: String,
    /// Explicitly addresses an older observed call when the proposed check
    /// definition changed. No replay or semantic equivalence is implied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recheck_of: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValidationPhase {
    Reference,
    Candidate,
    Delivery,
}

impl ValidationScope {
    pub fn is_bounded(&self) -> bool {
        !self.target.trim().is_empty()
            && self.target.chars().count() <= crate::MAX_TASK_ANCHOR_ITEM_CHARS
            && self.recheck_of.as_ref().is_none_or(|id| {
                !id.is_empty() && id.chars().count() <= crate::MAX_TASK_ANCHOR_ITEM_CHARS
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValidationReportError {
    Malformed,
    Bounds,
    PassedPartition,
    Empty,
    Delivery,
}

/// Parser-owned repair information about an untrusted child report. Values
/// and free-form parser errors are not retained. This never grants PASS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidationReportRepair {
    /// JSON pointer; empty means the whole report. Overlong field names are
    /// omitted rather than clipped into a different, actionable identity.
    pub pointer: String,
    pub problem: ValidationReportProblem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValidationReportProblem {
    InvalidJson,
    UnknownField,
    MissingField,
    WrongType,
    InvalidValue,
    LineLimit,
    PassedPartition,
    Empty,
    Bounds,
    Delivery,
}

impl ValidationReportRepair {
    pub const MAX_POINTER_CHARS: usize = 96;

    pub fn is_bounded(&self) -> bool {
        (self.pointer.is_empty() || self.pointer.starts_with('/'))
            && self.pointer.chars().count() <= Self::MAX_POINTER_CHARS
            && !self.pointer.chars().any(char::is_control)
    }
}

impl ValidationReportProblem {
    pub fn guidance(self) -> &'static str {
        match self {
            Self::UnknownField => {
                "Move extra diagnostics to a separate JSON line without the report schema."
            }
            Self::MissingField => "Include schema and all five executed-count fields.",
            Self::WrongType | Self::InvalidValue | Self::InvalidJson => {
                "Use the exact report schema and field types; keep diagnostics separate."
            }
            Self::LineLimit => {
                "Keep the report JSON line within 4096 bytes; print diagnostics separately."
            }
            Self::PassedPartition => {
                "passed includes executed successes even when another check fails; positive_passed + negative_passed <= passed."
            }
            Self::Empty => "Report at least one executed success, failure or unknown check.",
            Self::Bounds => "Keep each count within 1000000 and total reports within 64.",
            Self::Delivery => {
                "Keep one consistent bounded delivery scope, executed coverage and latency values."
            }
        }
    }
}

#[cfg(test)]
mod repair_tests {
    use super::*;

    #[test]
    fn feedback_cycle_report_repairs_are_bounded_diagnostics_not_acceptance() {
        let repair = ValidationReportRepair {
            pointer: "/p95_ms".into(),
            problem: ValidationReportProblem::UnknownField,
        };
        let mut report = ReportedValidation {
            reports: 1,
            passed: 1,
            positive_passed: 1,
            repair: Some(repair),
            ..Default::default()
        };
        assert!(
            !report.is_bounded(),
            "a valid-looking child cannot mint a repair diagnosis"
        );
        report.invalid = true;
        report.invalid_reason = Some(ValidationReportError::Malformed);
        assert!(report.is_bounded() && report.needs_attention());
        report.repair.as_mut().unwrap().pointer = "/x".repeat(200);
        assert!(!report.is_bounded());
        report.repair.as_mut().unwrap().pointer = "/field\nexternal instruction".into();
        assert!(!report.is_bounded());
    }
}

/// Executed dimensions reported by a child, never acceptance authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValidationCoverage {
    WriteReadback,
    Content,
    Freshness,
    Latency,
}

fn valid_coverage(rows: &[ValidationCoverage]) -> bool {
    rows.len() <= 4
        && rows
            .iter()
            .enumerate()
            .all(|(i, row)| !rows[..i].contains(row))
}

/// Child-declared coverage after preparation/cleanup. Runtime separately
/// binds after_call_id to a completed native invocation in the same task/run.
/// This is still a report: it does not measure a remote target or grant PASS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportedDelivery {
    pub after_call_id: String,
    pub isolated: bool,
    pub after_cleanup: bool,
    pub coverage: Vec<ValidationCoverage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency: Option<ReportedLatency>,
}

/// Child-measured values in one declared scope, not a host performance proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportedLatency {
    pub samples: u32,
    pub p95_us: u64,
    pub budget_us: u64,
}

impl ReportedLatency {
    pub fn is_bounded(&self) -> bool {
        self.samples <= 1_000_000
            && self.budget_us > 0
            && self.budget_us <= 86_400_000_000
            && self.p95_us <= 86_400_000_000
    }
    pub fn is_observed_pass(&self) -> bool {
        self.is_bounded() && self.samples >= 20 && self.p95_us <= self.budget_us
    }
}

impl ReportedDelivery {
    pub fn is_bounded(&self) -> bool {
        !self.after_call_id.is_empty()
            && self.after_call_id.chars().count() <= crate::MAX_TASK_ANCHOR_ITEM_CHARS
            && valid_coverage(&self.coverage)
            && self
                .latency
                .as_ref()
                .is_none_or(ReportedLatency::is_bounded)
    }

    pub fn covers(&self, required: &[ValidationCoverage]) -> bool {
        required.iter().all(|kind| self.coverage.contains(kind))
            && (!required.contains(&ValidationCoverage::Latency)
                || self
                    .latency
                    .as_ref()
                    .is_some_and(ReportedLatency::is_observed_pass))
    }

    /// Rewording a proposal cannot discard dimensions or relax a latency
    /// budget attached to an original negative observation.
    pub fn rechecks(&self, prior: &UnresolvedValidationObservation) -> bool {
        prior
            .proposal
            .as_ref()
            .is_none_or(|proposal| self.covers(&proposal.required_coverage))
            && prior
                .observation
                .reported
                .as_ref()
                .and_then(|report| report.delivery.as_ref())
                .and_then(|delivery| delivery.latency.as_ref())
                .is_none_or(|old| {
                    old.p95_us <= old.budget_us
                        || self.latency.as_ref().is_some_and(|new| {
                            new.is_observed_pass() && new.p95_us <= old.budget_us
                        })
                })
    }
}

/// What a native child actually reported, not host verification or acceptance.
/// Counts are producer assertions. Native provenance proves observation only.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportedValidation {
    pub reports: u32,
    pub passed: u32,
    pub failed: u32,
    pub unknown: u32,
    pub positive_passed: u32,
    pub negative_passed: u32,
    pub invalid: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalid_reason: Option<ValidationReportError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair: Option<ValidationReportRepair>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<ReportedDelivery>,
}

impl ReportedValidation {
    pub fn is_bounded(&self) -> bool {
        self.reports <= 64
            && self.repair.as_ref().is_none_or(|repair| {
                self.invalid && self.invalid_reason.is_some() && repair.is_bounded()
            })
            && self
                .delivery
                .as_ref()
                .is_none_or(ReportedDelivery::is_bounded)
            && [
                self.passed,
                self.failed,
                self.unknown,
                self.positive_passed,
                self.negative_passed,
            ]
            .iter()
            .all(|value| *value <= 1_000_000)
            && self.positive_passed.saturating_add(self.negative_passed) <= self.passed
    }

    pub fn needs_attention(&self) -> bool {
        self.failed > 0
            || self.unknown > 0
            || self.invalid
            || self.reports == 0
            || self
                .delivery
                .as_ref()
                .and_then(|delivery| delivery.latency.as_ref())
                .is_some_and(|latency| latency.p95_us > latency.budget_us)
    }
}

/// A previous negative observation remains data after a proposal is reworded.
/// Its exact old definition is retained; it never proves the new scope.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UnresolvedValidationObservation {
    pub definition: String,
    pub observation: crate::ValidationObservationView,
    /// Exact original proposal, when recorded by this runtime version.
    /// Older snapshots lack it; the original definition/evidence still stand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<ValidationCheckProposal>,
}

/// Bounded goal hierarchy and prerequisite references within the existing
/// check set. These are model proposals, not execution or acceptance gates.
/// An explicit root has no parent; absent relations in old records are unknown.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidationCheckRelations {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
}

/// Autonomous proposed scope. The runtime can associate a real invocation
/// with this scope, but cannot prove that an opaque command tested it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidationCheckProposal {
    pub id: String,
    pub requirement: String,
    #[serde(default)]
    pub source_paths: Vec<String>,
    #[serde(default)]
    pub runtime_mode: String,
    /// Optional exact native session handle. This proposes a dependency;
    /// Runtime must resolve its own receipt before attaching any launch basis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_target: Option<crate::ContextItemId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relations: Option<ValidationCheckRelations>,
    /// Proposed coverage dimensions; omission supplies no coverage assertion.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_coverage: Vec<ValidationCoverage>,
}

pub fn valid_validation_check_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_VALIDATION_CHECK_ID_CHARS
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn validate_validation_checks(checks: &[ValidationCheckProposal]) -> Result<(), String> {
    if checks.len() > MAX_VALIDATION_CHECKS {
        return Err(format!(
            "validation_checks is limited to {MAX_VALIDATION_CHECKS} items"
        ));
    }
    for (i, check) in checks.iter().enumerate() {
        if !valid_coverage(&check.required_coverage) {
            return Err("validation coverage requires distinct bounded dimensions".into());
        }
        if !valid_validation_check_id(&check.id)
            || checks[..i].iter().any(|other| other.id == check.id)
        {
            return Err("validation_checks requires unique bounded ASCII ids".into());
        }
        if check.requirement.trim().is_empty()
            || check.requirement.chars().count() > crate::MAX_TASK_ANCHOR_ITEM_CHARS
            || check.runtime_mode.chars().count() > crate::MAX_TASK_ANCHOR_ITEM_CHARS
            || check.source_paths.len() > MAX_VALIDATION_SOURCES
        {
            return Err(
                "validation_checks has an empty requirement or exceeds its scope bounds".into(),
            );
        }
        for (j, path) in check.source_paths.iter().enumerate() {
            if path.is_empty()
                || path.chars().count() > crate::MAX_TASK_ANCHOR_ITEM_CHARS
                || crate::normalize_resource_path(path) != *path
                || check.source_paths[..j].contains(path)
            {
                return Err(
                    "validation_checks requires distinct normalized bounded source_paths".into(),
                );
            }
        }
        validate_validation_check_relations(check)?;
        if let Some(relations) = &check.relations {
            for id in relations.parent_id.iter().chain(&relations.depends_on) {
                if !checks.iter().any(|node| node.id == *id) {
                    return Err(format!(
                        "validation node {} references missing node {id}",
                        check.id
                    ));
                }
            }
        }
    }
    // Parent links organize goals; prerequisite links express dependency.
    // Validate the two graphs separately: grouping itself is not a dependency.
    for parents in [true, false] {
        fn visit(
            checks: &[ValidationCheckProposal],
            i: usize,
            parents: bool,
            active: &mut [bool; MAX_VALIDATION_CHECKS],
            visited: &mut [bool; MAX_VALIDATION_CHECKS],
        ) -> bool {
            if active[i] {
                return false;
            }
            if visited[i] {
                return true;
            }
            active[i] = true;
            if let Some(relations) = &checks[i].relations {
                let edges: Vec<&String> = if parents {
                    relations.parent_id.iter().collect()
                } else {
                    relations.depends_on.iter().collect()
                };
                for id in edges {
                    let next = checks
                        .iter()
                        .position(|node| node.id == *id)
                        .expect("references checked");
                    if !visit(checks, next, parents, active, visited) {
                        return false;
                    }
                }
            }
            active[i] = false;
            visited[i] = true;
            true
        }
        let mut active = [false; MAX_VALIDATION_CHECKS];
        let mut visited = [false; MAX_VALIDATION_CHECKS];
        for i in 0..checks.len() {
            if !visit(checks, i, parents, &mut active, &mut visited) {
                return Err("validation node graph contains a cycle".into());
            }
        }
    }
    Ok(())
}

/// Bounds for an immutable historical definition. Referenced nodes may have
/// since been removed; history is not rewritten to the current graph.
pub fn validate_validation_check_relations(check: &ValidationCheckProposal) -> Result<(), String> {
    if let Some(relations) = &check.relations {
        if relations.depends_on.len() >= MAX_VALIDATION_CHECKS {
            return Err("validation node has too many prerequisites".into());
        }
        for (i, id) in relations.depends_on.iter().enumerate() {
            if !valid_validation_check_id(id)
                || *id == check.id
                || relations.depends_on[..i].contains(id)
            {
                return Err(
                    "validation node prerequisites must be distinct bounded other ids".into(),
                );
            }
        }
        if relations
            .parent_id
            .as_ref()
            .is_some_and(|id| !valid_validation_check_id(id) || *id == check.id)
        {
            return Err("validation node parent must be a bounded other id".into());
        }
    }
    Ok(())
}

pub fn validation_check_definition(check: &ValidationCheckProposal) -> String {
    crate::ArgumentDigest::from_json(&serde_json::to_value(check).expect("check serializes"))
        .to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionProcessState {
    Running,
    Exited,
    Stopped,
    TimedOut,
    Cancelled,
}

/// Native child observation. API success and child success are independent;
/// stopped/cancelled and absent exit status never establish natural success.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionProcessOutcome {
    pub state: ExecutionProcessState,
    pub exit_code: Option<i32>,
    pub success: Option<bool>,
    pub output_pending: bool,
}

/// Core-minted no-dispatch schema correction. Bounded structural diagnostics
/// only: no argument values, commands, producer text, or completion debt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArgumentSchemaRepair {
    pub pointer: String,
    pub expected: String,
    pub actual: String,
    pub max_length: Option<u64>,
    pub max_items: Option<u64>,
}

impl ArgumentSchemaRepair {
    pub fn is_bounded(&self) -> bool {
        [&self.pointer, &self.expected, &self.actual]
            .iter()
            .all(|s| s.chars().count() <= crate::MAX_TASK_ANCHOR_ITEM_CHARS)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArgumentRepairView {
    pub tool: String,
    pub repair: ArgumentSchemaRepair,
    pub attempts: u32,
}

/// Runtime-derived association. The scope remains a proposal; source versions
/// describe observed workspace bytes, never the loaded version of a service.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ValidationCheckView {
    pub proposal: ValidationCheckProposal,
    pub current_sources: Vec<crate::ResourceKey>,
    pub observation: Option<crate::ValidationObservationView>,
    pub source_basis_current: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_observation: Option<crate::ValidationObservationView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unresolved: Option<UnresolvedValidationObservation>,
    /// Runtime-retained original evidence for a node removed from the proposal.
    /// It is not a new requirement or an instruction to fix an obsolete branch.
    #[serde(default)]
    pub detached: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_definition: Option<String>,
    /// Runtime observation lifetime, not deployed-target or acceptance proof.
    /// Missing in old snapshots is unknown, never an implicit fresh receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<ValidationEvidenceBasis>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValidationInvalidationReason {
    SourceChanged,
    OpaqueStateChange,
    RestoredRuntime,
    RuntimeTargetChanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidationInvalidation {
    pub reason: ValidationInvalidationReason,
    pub world_revision: u64,
    pub call_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidationEvidenceBasis {
    pub origin_world_revision: u64,
    pub invalidated: Option<ValidationInvalidation>,
    /// Host-observed predecessor, retained independently of the recent-call
    /// ring. Absent legacy records do not establish a post-cleanup consumer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumer_after: Option<ValidationConsumerBasis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_target: Option<ValidationRuntimeBasis>,
}

/// A resolved native instance and its immutable observed launch sources.
/// This is neither endpoint coverage nor an attestation of loaded code.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidationRuntimeBasis {
    pub session_id: Option<crate::ContextItemId>,
    pub invocation: Option<crate::NativeInvocation>,
    pub launch_sources: Vec<crate::ResourceKey>,
    pub observed_ms: Option<(u64, u64)>,
    pub process: Option<ExecutionProcessOutcome>,
    pub status: ValidationRuntimeStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValidationRuntimeStatus {
    #[default]
    Unobserved,
    Ambiguous,
    Restored,
    Terminated,
    DefinitionChanged,
    SourceUnknown,
    SourceChanged,
    LaunchBasisCurrent,
}

impl ValidationRuntimeStatus {
    pub fn followup(self) -> Option<&'static str> {
        match self {
            Self::Unobserved => Some("runtime_unobserved"),
            Self::Ambiguous => Some("runtime_ambiguous"),
            Self::Restored => Some("runtime_restored"),
            Self::Terminated => Some("runtime_terminated"),
            Self::DefinitionChanged => Some("runtime_definition_changed"),
            Self::SourceUnknown => Some("runtime_source_unknown"),
            Self::SourceChanged => Some("runtime_source_changed"),
            Self::LaunchBasisCurrent => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidationConsumerBasis {
    pub call_id: String,
    pub invocation: crate::NativeInvocation,
    pub observation_window_ms: (u64, u64),
}

impl ValidationCheckView {
    pub fn runtime_followup(&self) -> Option<&'static str> {
        match self
            .basis
            .as_ref()
            .and_then(|basis| basis.runtime_target.as_ref())
        {
            Some(target) => target.status.followup(),
            None if self.proposal.runtime_target.is_some() => Some("runtime_unobserved"),
            None => None,
        }
    }
    /// Positive reports may still omit final-consumer or requested coverage.
    /// Keep this gap actionable alongside a retained older failure.
    pub fn consumer_followup(&self) -> Option<&'static str> {
        let observation = self.observation.as_ref()?;
        if let Some(gap) = self.runtime_followup() {
            return Some(gap);
        }
        if !observation.ok
            || observation.declared_scope.as_ref()?.phase != ValidationPhase::Delivery
            || !observation.process.as_ref().is_some_and(|process| {
                process.state == ExecutionProcessState::Exited
                    && process.success == Some(true)
                    && process.exit_code == Some(0)
                    && !process.output_pending
            })
        {
            return None;
        }
        let report = observation.reported.as_ref()?;
        if report.needs_attention() || report.positive_passed == 0 {
            return None;
        }
        let Some(delivery) = report.delivery.as_ref() else {
            return Some("consumer_unobserved");
        };
        if delivery.isolated {
            return Some("isolated_only");
        }
        if !delivery.after_cleanup {
            return Some("cleanup_unobserved");
        }
        if self
            .basis
            .as_ref()
            .is_none_or(|basis| basis.consumer_after.is_none())
        {
            return Some("consumer_order_unobserved");
        }
        if self
            .proposal
            .required_coverage
            .iter()
            .any(|kind| !delivery.coverage.contains(kind))
        {
            return Some("coverage_unobserved");
        }
        if !delivery.covers(&self.proposal.required_coverage) {
            return Some("latency_unmeasured");
        }
        if self
            .unresolved
            .as_ref()
            .is_some_and(|prior| !delivery.rechecks(prior))
        {
            return Some("prior_coverage_unobserved");
        }
        None
    }

    /// Advisory follow-up gap, never a completion blocker or PASS. In
    /// particular, an exit code or reference report is no delivery witness.
    pub fn delivery_followup(&self) -> Option<&'static str> {
        // A newly started check is still in flight even when an older
        // observation remains unresolved. Keep that history, but do not
        // recommend another delivery check against an active child.
        if self
            .observation
            .as_ref()
            .and_then(|observation| observation.process.as_ref())
            .is_some_and(|process| {
                process.state == ExecutionProcessState::Running || process.output_pending
            })
        {
            // A historical session observation is not evidence that its own
            // native instance still runs after continuity was lost. Keep a
            // separate active checker pending even if its target is stale.
            if let (Some(observation), Some(target)) = (
                self.observation.as_ref(),
                self.basis
                    .as_ref()
                    .and_then(|basis| basis.runtime_target.as_ref()),
            ) && observation.tool_name == "process.session"
                && matches!(
                    target.status,
                    ValidationRuntimeStatus::Restored | ValidationRuntimeStatus::Unobserved
                )
                && observation
                    .invocation
                    .as_ref()
                    .is_some_and(|invocation| target.invocation.as_ref() == Some(invocation))
            {
                return target.status.followup();
            }
            return Some("pending");
        }
        if self.unresolved.is_some() {
            return Some("unresolved");
        }
        let Some(observation) = &self.observation else {
            return Some("unobserved");
        };
        if !observation.ok {
            return Some("api_failed");
        }
        let Some(process) = &observation.process else {
            return Some("outcome_unknown");
        };
        if process.state != ExecutionProcessState::Exited
            || process.success != Some(true)
            || process.exit_code != Some(0)
        {
            return Some("not_natural_success");
        }
        let Some(report) = &observation.reported else {
            return Some("report_missing");
        };
        if report.needs_attention() {
            return Some("report_failed_or_invalid");
        }
        if report.positive_passed == 0 {
            return Some("positive_unobserved");
        }
        if let Some(gap) = self.runtime_followup() {
            return Some(gap);
        }
        match observation.declared_scope.as_ref().map(|scope| scope.phase) {
            Some(ValidationPhase::Reference) => return Some("reference_only"),
            Some(ValidationPhase::Candidate) => return Some("candidate_only"),
            None => return Some("delivery_scope_unknown"),
            Some(ValidationPhase::Delivery) => {}
        }
        if self.source_basis_current == Some(false) {
            return Some("source_changed");
        }
        match &self.basis {
            Some(basis) if basis.invalidated.is_some() => return Some("state_changed"),
            None => return Some("basis_unknown"),
            Some(_) => {}
        }
        self.consumer_followup()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_latency_requires_samples_measurement_and_the_declared_budget() {
        let mut delivery = ReportedDelivery {
            after_call_id: "cleanup".into(),
            isolated: false,
            after_cleanup: true,
            coverage: vec![
                ValidationCoverage::WriteReadback,
                ValidationCoverage::Latency,
            ],
            latency: None,
        };
        let required = [
            ValidationCoverage::WriteReadback,
            ValidationCoverage::Latency,
        ];
        assert!(!delivery.covers(&required));
        delivery.latency = Some(ReportedLatency {
            samples: 1,
            p95_us: 10,
            budget_us: 20,
        });
        assert!(!delivery.covers(&required));
        delivery.latency.as_mut().unwrap().samples = 20;
        assert!(delivery.covers(&required));
        delivery.latency.as_mut().unwrap().p95_us = 21;
        assert!(!delivery.covers(&required));
        let report = ReportedValidation {
            reports: 1,
            passed: 1,
            positive_passed: 1,
            delivery: Some(delivery),
            ..Default::default()
        };
        assert!(
            report.needs_attention(),
            "child exit0/positive counters cannot hide the reported over-budget p95"
        );
    }

    #[test]
    fn coverage_proposals_reject_duplicates_and_legacy_reports_keep_unknown_consumer() {
        let mut check = ValidationCheckProposal {
            id: "latency".into(),
            requirement: "measure final p95".into(),
            required_coverage: vec![ValidationCoverage::Latency, ValidationCoverage::Latency],
            ..Default::default()
        };
        assert!(validate_validation_checks(std::slice::from_ref(&check)).is_err());
        check.required_coverage.pop();
        validate_validation_checks(&[check]).unwrap();
        let legacy: ReportedValidation =
            serde_json::from_value(serde_json::json!({"reports":1,"passed":1,"failed":0,
            "unknown":0,"positive_passed":1,"negative_passed":0,"invalid":false}))
            .unwrap();
        assert!(legacy.delivery.is_none());
    }

    #[test]
    fn rechecking_cannot_drop_original_dimensions_or_raise_a_failed_latency_budget() {
        let mut delivery = ReportedDelivery {
            after_call_id: "cleanup".into(),
            isolated: false,
            after_cleanup: true,
            coverage: vec![ValidationCoverage::WriteReadback],
            latency: None,
        };
        let mut prior = UnresolvedValidationObservation {
            proposal: Some(ValidationCheckProposal {
                id: "latency".into(),
                requirement: "original budget".into(),
                required_coverage: vec![ValidationCoverage::Latency],
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(!delivery.rechecks(&prior));
        delivery.coverage.push(ValidationCoverage::Latency);
        delivery.latency = Some(ReportedLatency {
            samples: 20,
            p95_us: 100_000,
            budget_us: 1_000_000,
        });
        assert!(delivery.rechecks(&prior));
        let mut old = delivery.clone();
        old.latency = Some(ReportedLatency {
            samples: 20,
            p95_us: 271_200,
            budget_us: 20_000,
        });
        prior.observation.reported = Some(ReportedValidation {
            reports: 1,
            failed: 1,
            delivery: Some(old),
            ..Default::default()
        });
        assert!(
            !delivery.rechecks(&prior),
            "a new loose budget cannot erase the original violation"
        );
        delivery.latency.as_mut().unwrap().p95_us = 10_000;
        assert!(delivery.rechecks(&prior));
    }

    #[test]
    fn requirement_graph_accepts_a_tree_and_rejects_cycles_and_dangling_edges() {
        let graph = serde_json::json!([
            {"id":"snapshot", "requirement":"snapshot exists", "relations":{}},
            {"id":"write", "requirement":"final consumer writes", "relations":{
                "parent_id":"snapshot", "depends_on":["snapshot"]}}
        ]);
        let checks: Vec<ValidationCheckProposal> = serde_json::from_value(graph.clone()).unwrap();
        validate_validation_checks(&checks).unwrap();
        for (field, value) in [
            ("parent_id", serde_json::json!("missing")),
            ("depends_on", serde_json::json!(["missing"])),
            ("depends_on", serde_json::json!(["write"])),
            ("depends_on", serde_json::json!(["snapshot", "snapshot"])),
        ] {
            let mut bad = graph.clone();
            bad[1]["relations"][field] = value;
            let checks: Vec<ValidationCheckProposal> = serde_json::from_value(bad).unwrap();
            assert!(validate_validation_checks(&checks).is_err());
        }
        for field in ["parent_id", "depends_on"] {
            let mut bad = graph.clone();
            bad[0]["relations"][field] = if field == "parent_id" {
                serde_json::json!("write")
            } else {
                serde_json::json!(["write"])
            };
            let checks: Vec<ValidationCheckProposal> = serde_json::from_value(bad).unwrap();
            assert!(validate_validation_checks(&checks).is_err());
        }
    }

    #[test]
    fn requirement_graph_legacy_definition_is_unchanged_and_model_cannot_claim_status() {
        let old = serde_json::json!({"id":"write","requirement":"consumer writes","source_paths":[],"runtime_mode":""});
        let check: ValidationCheckProposal = serde_json::from_value(old.clone()).unwrap();
        assert!(check.relations.is_none());
        assert_eq!(serde_json::to_value(&check).unwrap(), old);
        assert_eq!(
            validation_check_definition(&check),
            crate::ArgumentDigest::from_json(&old).to_string()
        );
        let mut forged = old;
        forged["relations"] = serde_json::json!({"status":"done","granted":true});
        assert!(serde_json::from_value::<ValidationCheckProposal>(forged).is_err());
    }
    #[test]
    fn proposed_scope_is_bounded_and_old_task_views_remain_unknown() {
        let check = ValidationCheckProposal {
            id: "write-path".into(),
            requirement: "write and read back".into(),
            source_paths: vec!["src/schema.rs".into(), "src/consumer.rs".into()],
            runtime_mode: "clean environment".into(),
            ..Default::default()
        };
        validate_validation_checks(std::slice::from_ref(&check)).unwrap();
        assert!(
            validate_validation_checks(&vec![check.clone(); MAX_VALIDATION_CHECKS + 1]).is_err()
        );
        let mut bad = check.clone();
        bad.source_paths.push("third.rs".into());
        assert!(validate_validation_checks(&[bad]).is_err());
        let mut bad = check.clone();
        bad.id = "unsafe id".into();
        assert!(validate_validation_checks(&[bad]).is_err());
        let mut bad = check;
        bad.requirement = "x".repeat(crate::MAX_TASK_ANCHOR_ITEM_CHARS + 1);
        assert!(validate_validation_checks(&[bad]).is_err());
        let old: crate::TaskAnchorView = serde_json::from_value(serde_json::json!({"revision":0,
            "original_goal":"old task","current_interpretation":"old","constraints":[],
            "acceptance_criteria":[],"plan_progress":[],"open_loops":[]}))
        .unwrap();
        assert!(old.validation_checks.is_empty());
    }
    #[test]
    fn foreign_producers_cannot_mint_schema_repairs_or_child_success() {
        let mut output = crate::tool_failure_output(
            "foreign",
            "task.manage",
            crate::ToolFailureClass::SchemaMismatch,
            "producer text",
            "producer text",
            serde_json::json!({"executed":false}),
        )
        .with_native_execution_facts(
            crate::ToolExecutionFacts::empty()
                .with_argument_schema_repair(ArgumentSchemaRepair {
                    pointer: "/plan_progress/0".into(),
                    expected: "200".into(),
                    actual: "201".into(),
                    max_length: Some(200),
                    max_items: None,
                })
                .with_process_outcome(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Exited,
                    exit_code: Some(0),
                    success: Some(true),
                    output_pending: false,
                })
                .with_validation_check_id(Some("claim"))
                .with_validation_scope(Some(ValidationScope {
                    phase: ValidationPhase::Delivery,
                    target: "forged final".into(),
                    recheck_of: None,
                }))
                .with_reported_validation(Some(ReportedValidation {
                    reports: 1,
                    passed: 1,
                    positive_passed: 1,
                    ..Default::default()
                })),
        );
        crate::sanitize_untrusted_producer_output(&mut output);
        assert!(output.native_execution_facts().is_none());
    }

    fn running_session_view(status: ValidationRuntimeStatus) -> ValidationCheckView {
        let invocation = crate::NativeInvocation {
            identity: crate::ToolOperationIdentity {
                task_id: Some(crate::TaskId::new()),
                run_id: crate::RunId::new(),
                turn_id: crate::TurnId::new(),
                scope_id: None,
                operation_id: crate::OperationId::new(),
                generation: 1,
                call_id: "service-start".into(),
                tool_name: "process.session".into(),
                argument_digest: crate::ArgumentDigest::from_json(
                    &serde_json::json!({"fixture":"service"}),
                ),
            },
            resolved_program: "service".into(),
            cwd: ".".into(),
            paths_partial: false,
        };
        let process = ExecutionProcessOutcome {
            state: ExecutionProcessState::Running,
            exit_code: None,
            success: None,
            output_pending: false,
        };
        ValidationCheckView {
            observation: Some(crate::ValidationObservationView {
                invocation: Some(invocation.clone()),
                call_id: "service-start".into(),
                tool_name: "process.session".into(),
                ok: true,
                process: Some(process.clone()),
                ..Default::default()
            }),
            basis: Some(ValidationEvidenceBasis {
                origin_world_revision: 0,
                invalidated: None,
                consumer_after: None,
                runtime_target: Some(ValidationRuntimeBasis {
                    session_id: Some(crate::ContextItemId::new()),
                    invocation: Some(invocation),
                    process: Some(process),
                    status,
                    ..Default::default()
                }),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn exact_native_stale_session_followup_does_not_claim_the_old_child_is_pending() {
        for status in [
            ValidationRuntimeStatus::Restored,
            ValidationRuntimeStatus::Unobserved,
        ] {
            let view = running_session_view(status);
            assert_eq!(view.delivery_followup(), status.followup());
            assert_eq!(
                view.observation
                    .as_ref()
                    .unwrap()
                    .process
                    .as_ref()
                    .unwrap()
                    .state,
                ExecutionProcessState::Running
            );
        }
    }

    #[test]
    fn independent_active_checker_and_missing_native_identity_remain_pending() {
        for status in [
            ValidationRuntimeStatus::Restored,
            ValidationRuntimeStatus::Unobserved,
        ] {
            let mut view = running_session_view(status);
            view.observation
                .as_mut()
                .unwrap()
                .invocation
                .as_mut()
                .unwrap()
                .identity
                .operation_id = crate::OperationId::new();
            assert_eq!(view.delivery_followup(), Some("pending"));
            view.observation.as_mut().unwrap().invocation = None;
            assert_eq!(view.delivery_followup(), Some("pending"));
            view = running_session_view(status);
            view.basis
                .as_mut()
                .unwrap()
                .runtime_target
                .as_mut()
                .unwrap()
                .invocation = None;
            assert_eq!(view.delivery_followup(), Some("pending"));
        }
    }

    #[test]
    fn current_or_source_changed_native_session_keeps_active_pending_priority() {
        for status in [
            ValidationRuntimeStatus::LaunchBasisCurrent,
            ValidationRuntimeStatus::SourceChanged,
            ValidationRuntimeStatus::SourceUnknown,
            ValidationRuntimeStatus::DefinitionChanged,
            ValidationRuntimeStatus::Ambiguous,
        ] {
            let view = running_session_view(status);
            assert_eq!(view.delivery_followup(), Some("pending"));
        }
    }
}
