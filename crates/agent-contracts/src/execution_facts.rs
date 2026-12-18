//! Typed host/runtime-trusted execution facts substrate.
//!
//! Producer-stamped `metadata` keys became de-facto authority: the runtime
//! reads `path` / `revision` / `files[]` as resource facts, `verification`
//! / `intent` as verification, `mutates_workspace` as the mutation bound,
//! and the Core-owned `_runtime` block as the failure class. Operator-
//! trusted builtin hosts may stamp those keys; dynamic capabilities are
//! stripped of them fail-closed. This module is the follow-up mainline
//! substrate ([`TOOL_RESULT_ENVELOPE.md`] §1.1): the same four fact groups
//! as typed values a trusted host or the runtime constructs directly, so
//! consumers can move off producer metadata without re-deriving meaning
//! from JSON keys.
//!
//! Scope honesty: this is the vocabulary plus faithful mirrors of today's
//! derivation rules. Trusted handlers stamp native facts at construction
//! time under [`crate::EXECUTION_FACTS_METADATA_KEY`]; the dispatching host
//! prefers them over legacy-key derivation, and untrusted producer output
//! loses that key fail-closed. The event-level durable DTO remains
//! unspecified. Effect receipts and workspace handles will construct these
//! facts runtime-side; dynamic capabilities default to
//! [`ToolExecutionFacts::empty`].

use crate::context::{MutationFootprint, ResourceTouch};
use crate::tool::RuntimeDiagnosis;
use serde::{Deserialize, Serialize};

/// Historical Core pre-dispatch observation, never a grant or a reusable deny.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalRefusalKind {
    PolicyDenied,
    CheckFailed,
}

/// Only a bounded selection of intended targets is retained. This is a
/// historical call shape, never a set of individually denied/granted paths.
pub const MAX_APPROVAL_REFUSAL_BATCH_TARGETS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalRefusalWriteBatch {
    /// Number of write entries in the host-derived intent, not a count of
    /// denied targets. Entries not represented in `targets` remain unknown.
    pub write_count: u32,
    pub targets: Vec<String>,
}

impl ApprovalRefusalWriteBatch {
    pub fn is_bounded(&self) -> bool {
        self.write_count >= 2
            && self.targets.len() <= MAX_APPROVAL_REFUSAL_BATCH_TARGETS
            && self.targets.len() <= self.write_count as usize
            && self.targets.iter().enumerate().all(|(index, path)| {
                refusal_path_is_bounded(path) && !self.targets[..index].contains(path)
            })
    }

    pub fn omitted_entries(&self) -> u32 {
        self.write_count.saturating_sub(self.targets.len() as u32)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalRefusalObservation {
    pub kind: ApprovalRefusalKind,
    /// A single intended write target from the trusted host policy. No file
    /// was read or written; this is not a resource/version observation.
    /// None means the single-target identity is not available; inspect the
    /// optional batch shape separately. Absence never proves an empty scope.
    pub write_target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_batch: Option<ApprovalRefusalWriteBatch>,
}

impl ApprovalRefusalObservation {
    pub fn is_bounded(&self) -> bool {
        self.write_target
            .as_deref()
            .is_none_or(refusal_path_is_bounded)
            && self
                .write_batch
                .as_ref()
                .is_none_or(|batch| self.write_target.is_none() && batch.is_bounded())
    }
}

fn refusal_path_is_bounded(path: &str) -> bool {
    path.chars().count() <= crate::MAX_TASK_ANCHOR_ITEM_CHARS
        && crate::resource_path_has_exact_identity(path)
        && crate::normalize_resource_path(path) == path
        && !path.contains(':')
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != ".." && part.trim() == part)
}

/// Stable identity of the check that observed a fault. It covers the host
/// recipe definition and declared coverage, not the changing source inputs:
/// a fix must be allowed to change those inputs. It is not a PASS receipt or
/// authority to complete a task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationProbe {
    pub recipe_id: String,
    pub recipe_revision: String,
    pub definition_digest: String,
}

impl VerificationProbe {
    pub fn is_valid(&self) -> bool {
        !self.recipe_id.trim().is_empty()
            && !self.recipe_revision.trim().is_empty()
            && self.recipe_id.len() <= crate::MAX_TASK_ANCHOR_ITEM_CHARS
            && self.recipe_revision.len() <= crate::MAX_TASK_ANCHOR_ITEM_CHARS
            && self
                .definition_digest
                .strip_prefix("sha256-")
                .is_some_and(|digest| digest.parse::<crate::ContentDigest>().is_ok())
    }
}

/// Bound on the native recipe catalog used to bind names in a directive.
pub const MAX_VERIFICATION_RECIPES: usize = 16;

/// Display bound for a host-registered verification recipe's purpose.
pub const MAX_VERIFICATION_RECIPE_PURPOSE_BYTES: usize = 240;

fn bounded_recipe_purpose(purpose: &str) -> bool {
    !purpose.trim().is_empty() && purpose.len() <= MAX_VERIFICATION_RECIPE_PURPOSE_BYTES
}

fn deserialize_recipe_purpose<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<Option<Box<str>>, D::Error> {
    Ok(Option::<Box<str>>::deserialize(de)?.filter(|s| bounded_recipe_purpose(s)))
}

/// Invocation host observations, never credentials or permission authority.
/// This identifies the launching tool host, not a descendant or remote
/// service user, nor the user of a freshly materialized deployment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionLaunchPlatform {
    Linux,
    Windows,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionLaunchContext {
    pub platform: ExecutionLaunchPlatform,
    pub effective_uid: Option<u32>,
    /// Starting environment configuration only. Old observations are unknown;
    /// a child/remote service may later change its environment independently.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_inherited: Option<bool>,
}

/// Host-resolved launch, identified by Core's immutable operation identity.
/// This measures an invocation on the tool host, not the DB/service it calls,
/// nor the code image ultimately loaded by a shell or descendant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeInvocation {
    pub identity: crate::ToolOperationIdentity,
    pub resolved_program: String,
    pub cwd: String,
    pub paths_partial: bool,
}

impl NativeInvocation {
    pub fn is_bounded(&self) -> bool {
        self.identity.validate().is_ok()
            && !self.resolved_program.is_empty()
            && !self.cwd.is_empty()
            && self.resolved_program.chars().count() <= crate::MAX_TASK_ANCHOR_ITEM_CHARS
            && self.cwd.chars().count() <= crate::MAX_TASK_ANCHOR_ITEM_CHARS
    }
}

/// Old checkpoints stored only a recipe id. Preserve their loadability but
/// do not upgrade that incomplete association into proof of a fixed fault.
pub(crate) fn deserialize_verification_probe<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<VerificationProbe>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Wire {
        Current(VerificationProbe),
        Legacy(String),
    }
    Ok(
        Option::<Wire>::deserialize(deserializer)?.and_then(|wire| match wire {
            Wire::Current(probe) => Some(probe),
            Wire::Legacy(id) => {
                let _ = id;
                None
            }
        }),
    )
}

/// Versioned inputs of a native text search. A complete observation includes
/// every scanned file and the membership of every traversed directory. For a
/// partial search, file stamps cover only the visible hits that were bound.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchObservation {
    pub scope: String,
    pub query: crate::ContentDigest,
    pub files: std::collections::BTreeMap<String, crate::ContentDigest>,
    pub directories: std::collections::BTreeMap<String, crate::ContentDigest>,
    pub complete: bool,
}

impl SearchObservation {
    pub const MAX_FILES: usize = 16;
    pub const MAX_DIRECTORIES: usize = 16;
    pub const MAX_DIRECTORY_MEMBERS: usize = 128;

    pub fn is_bounded(&self) -> bool {
        let valid = |path: &str| {
            crate::resource_path_has_exact_identity(path)
                && crate::normalize_resource_path(path) == path
                && !path.split('/').any(|part| matches!(part, "" | ".."))
        };
        let in_scope = |path: &str| {
            path == self.scope
                || self.scope == "."
                || path
                    .strip_prefix(&self.scope)
                    .is_some_and(|suffix| suffix.starts_with('/'))
        };
        valid(&self.scope)
            && self.files.len() <= Self::MAX_FILES
            && self.directories.len() <= Self::MAX_DIRECTORIES
            && self
                .files
                .keys()
                .all(|path| path != "." && valid(path) && in_scope(path))
            && self
                .directories
                .keys()
                .all(|path| valid(path) && in_scope(path))
            && if self.complete {
                self.directories.contains_key(&self.scope)
                    || self.directories.is_empty()
                        && self.files.len() == 1
                        && self.files.contains_key(&self.scope)
            } else {
                self.directories.is_empty()
            }
    }

    /// Compare directory names and entry kinds independently of iteration
    /// order or timestamp granularity. No contents are read here.
    pub fn membership_digest(mut members: Vec<(String, u8)>) -> Option<crate::ContentDigest> {
        if members.len() > Self::MAX_DIRECTORY_MEMBERS
            || members.iter().any(|(name, _)| name.len() > 1024)
        {
            return None;
        }
        members.sort_unstable();
        let bytes = serde_json::to_vec(&members).ok()?;
        Some(crate::ContentDigest::sha256_bytes(&bytes))
    }
}

/// Only a catalog page needs the second set of bindings. Keep one pointer
/// in the common ToolFinished event and retain the list form on the wire.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
struct NoteStatusDependencies(Vec<crate::NoteReplyDependency>);

/// Trusted execution facts for one tool result. Every field is what a
/// trusted producer asserts about its own execution — never parsed back
/// from model-facing payload.
///
/// Field order mirrors today's producer-authority key groups:
/// resources (`path` / `revision` / `files[]`), the mutation bound
/// (`mutates_workspace`, `None` keeps the builtin-name fallback), the
/// verification stamp (`verification` / `intent=verify`, never inferred),
/// and the runtime-owned failure diagnosis (`_runtime.failure_class`).
///
/// Serialized inside the checkpointed turn frame and as the durable
/// `ToolFinished` event's output native facts, while in transit from a
/// trusted handler to its dispatching host under the reserved `metadata`
/// key [`crate::EXECUTION_FACTS_METADATA_KEY`] (stripped from untrusted
/// producer output). A separate top-level wire field remains deferred.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ToolExecutionFacts {
    /// Version dependencies of the returned note records. These never grant
    /// body coverage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note_dependencies: Option<Box<[crate::NoteReplyDependency]>>,
    /// File versions (or confirmed absence) behind an availability report.
    /// These cannot establish current file contents or repair an old read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note_status_dependencies: Option<Box<NoteStatusDependencies>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rendered_file_bodies: Option<Box<crate::file_body::RenderedFileBodies>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    invocation: Option<NativeInvocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    process_outcome: Option<crate::ExecutionProcessOutcome>,
    /// Native host handle used to navigate observations of one managed
    /// session. It is not a restored live handle or permission to control it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    process_session_id: Option<Box<crate::ContextItemId>>,
    /// Host-observed effective launch identity. Reconciles execution
    /// incidents only; never authorizes a retry, verification or closure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    process_launch_key: Option<Box<crate::ContentDigest>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    // Reports are uncommon compared with ordinary tool results. Keep their
    // bounded diagnostic payload off the inline RuntimeEvent footprint;
    // serde's wire representation and the public getter stay unchanged.
    reported_validation: Option<Box<crate::ReportedValidation>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    validation_check_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    validation_scope: Option<crate::ValidationScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    argument_schema_repair: Option<crate::ArgumentSchemaRepair>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approval_refusal: Option<Box<ApprovalRefusalObservation>>,
    resources: Vec<ResourceTouch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    search_observation: Option<Box<SearchObservation>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observed_absence: Option<Box<str>>,
    may_mutate_workspace: Option<bool>,
    verification: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verification_probe: Option<VerificationProbe>,
    /// Project inventory observed equal before and after a native test.
    /// Used for offline source comparison, never for approval or PASS reuse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verification_source_digest: Option<Box<crate::ContentDigest>>,
    #[serde(default, skip_serializing_if = "VerificationSourceScope::is_project")]
    verification_source_scope: VerificationSourceScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    comparison: Option<Box<crate::comparison::MeasuredComparison>>,
    /// Optional catalog description for interpreting a multi-recipe result.
    /// Separate from fault identity, coverage, permissions and acceptance.
    #[serde(
        default,
        deserialize_with = "deserialize_recipe_purpose",
        skip_serializing_if = "Option::is_none"
    )]
    verification_purpose: Option<Box<str>>,
    failure: Option<RuntimeDiagnosis>,
    /// Host-observed invocation interval, not proof of continuous coverage
    /// or of the code version running in an external service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observation_window_ms: Option<(u64, u64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    launch_context: Option<ExecutionLaunchContext>,
}

/// The host's source inventory for an observed verifier run. This describes
/// the comparison basis without granting proof reuse or execution authority.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationSourceScope {
    #[default]
    Project,
    CtestBuild,
}

impl VerificationSourceScope {
    pub fn is_project(&self) -> bool {
        *self == Self::Project
    }
}

/// Versioned top-level carrier for trusted execution facts on the durable
/// `ToolFinished` event, so replay can prefer typed facts over the output
/// metadata fallback. Version 1 is the current `ToolExecutionFacts` shape;
/// unknown versions are rejected rather than silently decoded.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionFactsEnvelope {
    pub version: u32,
    pub facts: ToolExecutionFacts,
}

impl ExecutionFactsEnvelope {
    pub const VERSION: u32 = 1;

    pub fn new(facts: ToolExecutionFacts) -> Self {
        Self {
            version: Self::VERSION,
            facts,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.version != Self::VERSION {
            return Err(format!(
                "execution facts envelope version {} is unsupported; expected {}",
                self.version,
                Self::VERSION
            ));
        }
        Ok(())
    }
}

impl ToolExecutionFacts {
    pub fn with_note_dependencies(mut self, records: Vec<crate::NoteReplyDependency>) -> Self {
        self.note_dependencies = (!records.is_empty()).then(|| records.into_boxed_slice());
        self
    }

    pub fn note_dependencies(&self) -> &[crate::NoteReplyDependency] {
        self.note_dependencies.as_deref().unwrap_or_default()
    }

    pub fn with_note_status_dependencies(
        mut self,
        records: Vec<crate::NoteReplyDependency>,
    ) -> Self {
        self.note_status_dependencies =
            (!records.is_empty()).then(|| Box::new(NoteStatusDependencies(records)));
        self
    }

    pub fn note_status_dependencies(&self) -> Option<&[crate::NoteReplyDependency]> {
        self.note_status_dependencies
            .as_ref()
            .map(|rows| rows.0.as_slice())
    }

    /// Native candidate text is not observed file data until Core confirms a
    /// durable, acknowledged commit. Never call the confirmer on a proposal.
    pub fn with_prepared_file_bodies(mut self, bodies: Vec<crate::RenderedFileBody>) -> Self {
        self.rendered_file_bodies =
            crate::file_body::RenderedFileBodies::new(bodies, true).map(Box::new);
        self
    }
    /// Trusted no-effect path that actually read the current file in full.
    pub fn with_observed_file_bodies(mut self, bodies: Vec<crate::RenderedFileBody>) -> Self {
        self.rendered_file_bodies =
            crate::file_body::RenderedFileBodies::new(bodies, false).map(Box::new);
        self
    }
    /// Runtime consumes Core's durable Applied receipt with no ack debt.
    /// This only publishes content evidence and grants no effect authority.
    pub fn confirm_file_bodies_committed(&mut self) {
        if let Some(bodies) = self.rendered_file_bodies.as_mut() {
            bodies.confirm_commit();
        }
    }
    /// Settled native descriptors. Consumers must still validate their
    /// spans against final output bytes with [`crate::observed_file_bodies`].
    pub fn rendered_file_bodies(&self) -> &[crate::RenderedFileBody] {
        self.rendered_file_bodies
            .as_ref()
            .map_or(&[], |bodies| bodies.observations())
    }
    /// Records native observation of a child report, never the report's truth.
    pub fn with_reported_validation(mut self, reported: Option<crate::ReportedValidation>) -> Self {
        self.reported_validation = reported
            .filter(crate::ReportedValidation::is_bounded)
            .map(Box::new);
        self
    }

    pub fn reported_validation(&self) -> Option<&crate::ReportedValidation> {
        self.reported_validation
            .as_deref()
            .filter(|report| report.is_bounded())
    }

    pub fn with_process_outcome(mut self, outcome: crate::ExecutionProcessOutcome) -> Self {
        self.process_outcome = Some(outcome);
        self
    }

    pub fn process_outcome(&self) -> Option<&crate::ExecutionProcessOutcome> {
        self.process_outcome.as_ref()
    }

    pub fn with_process_session_id(mut self, session_id: &str) -> Self {
        self.process_session_id = session_id
            .parse::<crate::ContextItemId>()
            .ok()
            .filter(|id| !id.0.is_nil())
            .map(Box::new);
        self
    }

    pub fn process_session_id(&self) -> Option<&crate::ContextItemId> {
        self.process_session_id
            .as_deref()
            .filter(|id| !id.0.is_nil())
    }

    pub fn with_process_launch_key(mut self, key: crate::ContentDigest) -> Self {
        self.process_launch_key = Some(Box::new(key));
        self
    }

    pub fn process_launch_key(&self) -> Option<&crate::ContentDigest> {
        self.process_launch_key.as_deref()
    }

    /// Caller-proposed association only, not a coverage or verification stamp.
    pub fn with_validation_check_id(mut self, id: Option<&str>) -> Self {
        self.validation_check_id = id
            .filter(|id| crate::valid_validation_check_id(id))
            .map(str::to_owned);
        self
    }

    pub fn validation_check_id(&self) -> Option<&str> {
        self.validation_check_id
            .as_deref()
            .filter(|id| crate::valid_validation_check_id(id))
    }

    /// Approved invocation intent only; it is not measured target coverage.
    pub fn with_validation_scope(mut self, scope: Option<crate::ValidationScope>) -> Self {
        self.validation_scope = scope.filter(crate::ValidationScope::is_bounded);
        self
    }

    pub fn validation_scope(&self) -> Option<&crate::ValidationScope> {
        self.validation_scope
            .as_ref()
            .filter(|scope| scope.is_bounded())
    }

    pub fn with_argument_schema_repair(mut self, repair: crate::ArgumentSchemaRepair) -> Self {
        self.argument_schema_repair = repair.is_bounded().then_some(repair);
        self
    }

    pub fn argument_schema_repair(&self) -> Option<&crate::ArgumentSchemaRepair> {
        self.argument_schema_repair
            .as_ref()
            .filter(|repair| repair.is_bounded())
    }

    pub fn with_approval_refusal(mut self, observation: ApprovalRefusalObservation) -> Self {
        self.approval_refusal = observation.is_bounded().then(|| Box::new(observation));
        self
    }

    pub fn approval_refusal(&self) -> Option<&ApprovalRefusalObservation> {
        self.approval_refusal
            .as_deref()
            .filter(|value| value.is_bounded())
    }

    pub fn with_launch_context(mut self, context: ExecutionLaunchContext) -> Self {
        self.launch_context = Some(context);
        self
    }

    pub fn launch_context(&self) -> Option<&ExecutionLaunchContext> {
        self.launch_context.as_ref()
    }

    pub fn with_invocation(mut self, invocation: Option<NativeInvocation>) -> Self {
        self.invocation = invocation.filter(NativeInvocation::is_bounded);
        self
    }

    pub fn invocation(&self) -> Option<&NativeInvocation> {
        self.invocation.as_ref().filter(|value| value.is_bounded())
    }

    pub fn with_observation_window(mut self, started_ms: u64, finished_ms: u64) -> Self {
        self.observation_window_ms =
            (started_ms > 0 && finished_ms >= started_ms).then_some((started_ms, finished_ms));
        self
    }

    pub fn observation_window_ms(&self) -> Option<(u64, u64)> {
        self.observation_window_ms
            .filter(|(start, end)| *start > 0 && end >= start)
    }

    /// The capability default: no resource fact, no stamped bound, no
    /// verification claim, no failure class. Untrusted producers cannot
    /// mint facts by producing output.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Stamp trusted resource touches. Paths are normalized, deduplicated,
    /// and capped exactly like the legacy `metadata.path` / `files[]`
    /// reader, so both channels produce identical working-set input.
    pub fn from_resource_touches<I, S>(touches: I) -> Self
    where
        I: IntoIterator<Item = (S, Option<String>)>,
        S: AsRef<str>,
    {
        let mut resources: Vec<ResourceTouch> = Vec::new();
        for (raw_path, revision) in touches {
            if resources.len() >= crate::MAX_RESOURCE_TOUCHES {
                break;
            }
            let path = crate::normalize_resource_path(raw_path.as_ref());
            let revision = revision
                .map(|revision| revision.trim().to_owned())
                .filter(|revision| !revision.is_empty());
            if path.is_empty() || resources.iter().any(|touch| touch.path == path) {
                continue;
            }
            resources.push(ResourceTouch { path, revision });
        }
        Self {
            resources,
            ..Self::default()
        }
    }

    /// Stamp the conservative workspace-mutation upper bound. `None`
    /// (unstamped) intentionally falls back to the temporary builtin-name
    /// table, matching [`crate::ToolOutput::may_mutate_workspace`] until
    /// every producer stamps the flag.
    pub fn with_mutation_bound(mut self, may_mutate_workspace: bool) -> Self {
        self.may_mutate_workspace = Some(may_mutate_workspace);
        self
    }

    /// Stamp explicit verification intent. Verification is never inferred
    /// from the tool name or command text.
    pub fn with_verification(mut self, is_verification: bool) -> Self {
        self.verification = Some(is_verification);
        self
    }

    pub fn with_verification_probe(mut self, probe: VerificationProbe) -> Self {
        self.verification_probe = Some(probe);
        self.verification_purpose = None;
        self.verification = Some(true);
        self
    }

    pub fn verification_probe(&self) -> Option<&VerificationProbe> {
        self.verification_probe.as_ref()
    }

    pub fn with_verification_source_digest(mut self, digest: Option<crate::ContentDigest>) -> Self {
        self.verification_source_digest = digest.map(Box::new);
        if digest.is_none() {
            self.verification_source_scope = VerificationSourceScope::Project;
        }
        self
    }

    pub fn verification_source_digest(&self) -> Option<crate::ContentDigest> {
        self.verification_source_digest.as_deref().copied()
    }

    pub fn with_verification_source_scope(mut self, scope: VerificationSourceScope) -> Self {
        if self.verification_source_digest.is_some() {
            self.verification_source_scope = scope;
        }
        self
    }

    pub fn verification_source_scope(&self) -> VerificationSourceScope {
        self.verification_source_scope
    }

    pub fn with_comparison_cases(
        mut self,
        cases: Vec<crate::ComparisonCase>,
        baseline: Option<crate::ContentDigest>,
    ) -> Self {
        if !cases.is_empty()
            && cases.len() <= crate::MAX_COMPARISON_CASES
            && cases.iter().all(|c| c.is_valid())
        {
            self.comparison = Some(Box::new(crate::comparison::MeasuredComparison {
                cases,
                baseline,
            }));
        }
        self
    }

    pub fn comparison_cases(&self) -> &[crate::ComparisonCase] {
        self.comparison
            .as_deref()
            .map_or(&[], |m| m.cases.as_slice())
    }

    pub fn comparison_baseline(&self) -> Option<crate::ContentDigest> {
        self.comparison.as_deref().and_then(|m| m.baseline)
    }

    pub fn with_verification_purpose(mut self, purpose: &str) -> Self {
        self.verification_purpose = (self.verification_probe.is_some()
            && bounded_recipe_purpose(purpose))
        .then(|| purpose.into());
        self
    }

    pub fn verification_purpose(&self) -> Option<&str> {
        self.verification_probe.as_ref()?;
        self.verification_purpose
            .as_deref()
            .filter(|_| self.verification == Some(true))
    }

    /// Attach the runtime-owned failure diagnosis. A producer cannot
    /// choose the class the runtime trusts; only the dispatching host or
    /// Core constructs this variant.
    pub fn with_failure(mut self, failure: RuntimeDiagnosis) -> Self {
        self.failure = Some(failure);
        self
    }

    pub fn with_search_observation(mut self, observation: SearchObservation) -> Self {
        self.search_observation = observation.is_bounded().then(|| Box::new(observation));
        self
    }

    pub fn search_observation(&self) -> Option<&SearchObservation> {
        self.search_observation
            .as_deref()
            .filter(|row| row.is_bounded())
    }

    pub fn resource_touches(&self) -> &[ResourceTouch] {
        &self.resources
    }

    pub fn with_observed_absence(mut self, path: &str) -> Self {
        self.observed_absence = crate::canonical_workspace_relative_path(path)
            .filter(|path| crate::resource_path_has_exact_identity(path))
            .map(String::into_boxed_str);
        self
    }

    pub fn observed_absence(&self) -> Option<&str> {
        self.observed_absence.as_deref()
    }

    pub fn may_mutate_workspace(&self) -> Option<bool> {
        self.may_mutate_workspace
    }

    pub fn is_verification(&self) -> Option<bool> {
        self.verification
    }

    pub fn failure_diagnosis(&self) -> Option<&RuntimeDiagnosis> {
        self.failure.as_ref()
    }

    /// Mirror of [`crate::ToolOutput::mutation_footprint`] over stamped
    /// facts only: which known resource identities may have gone stale.
    /// An unstamped bound resolves through the same builtin-name fallback
    /// the legacy accessor uses (`fallback_may_mutate`), so the two
    /// channels cannot disagree while both exist.
    pub fn mutation_footprint(
        &self,
        executed_ok: bool,
        fallback_may_mutate: bool,
    ) -> MutationFootprint {
        let may_mutate = self.may_mutate_workspace.unwrap_or(fallback_may_mutate);
        if !may_mutate {
            return MutationFootprint::None;
        }
        if !executed_ok
            && self
                .failure
                .as_ref()
                .is_some_and(|diagnosis| diagnosis.class.nothing_executed())
        {
            return MutationFootprint::None;
        }
        if self.resources.is_empty() {
            MutationFootprint::Unknown
        } else {
            MutationFootprint::Known(self.resources.clone())
        }
    }

    /// Mirror of [`crate::ToolOutput::heats_working_set`]: successful
    /// observations with a stamped resource may heat the working set.
    pub fn heats_working_set(&self, executed_ok: bool) -> bool {
        executed_ok && self.failure.is_none() && !self.resources.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::{ToolFailureClass, ToolOutput};
    use serde_json::json;

    #[test]
    fn memory_status_bindings_round_trip_separately_from_historical_sources() {
        let page =
            ToolExecutionFacts::empty().with_note_dependencies(vec![crate::NoteReplyDependency {
                note_id: "a".into(),
                revision: 1,
                files: Vec::new(),
                absent_paths: vec!["then".into()],
            }]);
        let legacy = serde_json::to_value(&page).unwrap();
        assert!(legacy.get("note_status_dependencies").is_none());
        let prior: ToolExecutionFacts = serde_json::from_value(legacy).unwrap();
        assert!(prior.note_status_dependencies().is_none());
        let page = prior.with_note_status_dependencies(vec![crate::NoteReplyDependency {
            note_id: "a".into(),
            revision: 1,
            files: Vec::new(),
            absent_paths: vec!["now".into()],
        }]);
        let wire = serde_json::to_value(&page).unwrap();
        assert!(wire["note_status_dependencies"].is_array());
        let restored: ToolExecutionFacts = serde_json::from_value(wire).unwrap();
        assert_eq!(
            restored.note_status_dependencies().unwrap()[0].absent_paths,
            ["now"]
        );
        assert_eq!(restored.note_dependencies()[0].absent_paths, ["then"]);
    }

    #[test]
    fn approval_refusal_is_optional_bounded_and_not_a_resource_or_permission() {
        let observation = ApprovalRefusalObservation {
            kind: ApprovalRefusalKind::PolicyDenied,
            write_target: Some("docs/guide.md".into()),
            write_batch: None,
        };
        let facts = ToolExecutionFacts::empty().with_approval_refusal(observation.clone());
        let mut wire = serde_json::to_value(&facts).unwrap();
        let roundtrip: ToolExecutionFacts = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(roundtrip.approval_refusal(), Some(&observation));
        assert!(roundtrip.resource_touches().is_empty());
        assert_eq!(roundtrip.is_verification(), None);
        assert_eq!(roundtrip.may_mutate_workspace(), None);
        wire.as_object_mut().unwrap().remove("approval_refusal");
        assert!(
            serde_json::from_value::<ToolExecutionFacts>(wire)
                .unwrap()
                .approval_refusal()
                .is_none()
        );
        for path in [
            "".to_string(),
            "../escape".into(),
            "/absolute".into(),
            "a/../b".into(),
            "C:/absolute".into(),
            "a//b".into(),
            "a/./b".into(),
            " a".into(),
            "a\\b".into(),
            "x".repeat(201),
        ] {
            let bad = ApprovalRefusalObservation {
                kind: ApprovalRefusalKind::PolicyDenied,
                write_target: Some(path),
                write_batch: None,
            };
            assert!(
                ToolExecutionFacts::empty()
                    .with_approval_refusal(bad.clone())
                    .approval_refusal()
                    .is_none()
            );
            let mut wire = serde_json::to_value(ToolExecutionFacts::empty()).unwrap();
            wire["approval_refusal"] = json!(bad);
            assert!(
                serde_json::from_value::<ToolExecutionFacts>(wire)
                    .unwrap()
                    .approval_refusal()
                    .is_none()
            );
        }
        let mut forged = output_with(json!({}));
        forged.set_native_execution_facts(facts);
        crate::sanitize_untrusted_producer_output(&mut forged);
        assert!(forged.native_execution_facts().is_none());
    }

    #[test]
    fn batch_refusal_roundtrips_without_turning_partial_targets_into_an_empty_scope() {
        let legacy: ApprovalRefusalObservation =
            serde_json::from_value(json!({"kind":"policy_denied","write_target":"a"})).unwrap();
        assert!(legacy.write_batch.is_none() && legacy.is_bounded());
        let observation = ApprovalRefusalObservation {
            kind: ApprovalRefusalKind::PolicyDenied,
            write_target: None,
            write_batch: Some(ApprovalRefusalWriteBatch {
                write_count: 16,
                targets: vec!["a".into(), "b".into()],
            }),
        };
        let facts = ToolExecutionFacts::empty().with_approval_refusal(observation.clone());
        let restored: ToolExecutionFacts =
            serde_json::from_value(serde_json::to_value(&facts).unwrap()).unwrap();
        assert_eq!(restored.approval_refusal(), Some(&observation));
        assert_eq!(
            restored
                .approval_refusal()
                .unwrap()
                .write_batch
                .as_ref()
                .unwrap()
                .omitted_entries(),
            14
        );
        assert!(restored.resource_touches().is_empty());
        assert_eq!(restored.may_mutate_workspace(), None);
        let mut forged = output_with(json!({}));
        forged.set_native_execution_facts(facts);
        crate::sanitize_untrusted_producer_output(&mut forged);
        assert!(forged.native_execution_facts().is_none());
        let empty_selection = ApprovalRefusalWriteBatch {
            write_count: 2,
            targets: vec![],
        };
        assert!(empty_selection.is_bounded());
        assert_eq!(empty_selection.omitted_entries(), 2);
    }

    #[test]
    fn malformed_or_ambiguous_batch_refusal_facts_are_withheld() {
        for batch in [
            ApprovalRefusalWriteBatch {
                write_count: 1,
                targets: vec!["a".into()],
            },
            ApprovalRefusalWriteBatch {
                write_count: 2,
                targets: vec!["a".into(), "a".into()],
            },
            ApprovalRefusalWriteBatch {
                write_count: 2,
                targets: vec!["a".into(), "b".into(), "c".into()],
            },
            ApprovalRefusalWriteBatch {
                write_count: 5,
                targets: (0..5).map(|n| format!("file{n}")).collect(),
            },
            ApprovalRefusalWriteBatch {
                write_count: 2,
                targets: vec!["../escape".into()],
            },
        ] {
            let bad = ApprovalRefusalObservation {
                kind: ApprovalRefusalKind::PolicyDenied,
                write_target: None,
                write_batch: Some(batch),
            };
            assert!(
                ToolExecutionFacts::empty()
                    .with_approval_refusal(bad.clone())
                    .approval_refusal()
                    .is_none()
            );
            let mut wire = serde_json::to_value(ToolExecutionFacts::empty()).unwrap();
            wire["approval_refusal"] = json!(bad);
            assert!(
                serde_json::from_value::<ToolExecutionFacts>(wire)
                    .unwrap()
                    .approval_refusal()
                    .is_none()
            );
        }
        let mixed = ApprovalRefusalObservation {
            kind: ApprovalRefusalKind::PolicyDenied,
            write_target: Some("a".into()),
            write_batch: Some(ApprovalRefusalWriteBatch {
                write_count: 2,
                targets: vec!["a".into(), "b".into()],
            }),
        };
        assert!(!mixed.is_bounded());
    }

    fn diagnosis(class: ToolFailureClass) -> RuntimeDiagnosis {
        RuntimeDiagnosis {
            class,
            hint: class.default_recovery_hint().into(),
        }
    }

    fn output_with(metadata: serde_json::Value) -> ToolOutput {
        ToolOutput {
            call_id: "call-1".into(),
            tool_name: "fs.write".into(),
            ok: true,
            summary: "ok".into(),
            model_content: String::new(),
            artifact_ref: None,
            metadata,
        }
    }

    #[test]
    fn empty_facts_never_heat_or_claim_mutations() {
        let facts = ToolExecutionFacts::empty();
        assert!(facts.resource_touches().is_empty());
        assert_eq!(facts.may_mutate_workspace(), None);
        assert_eq!(facts.is_verification(), None);
        assert!(facts.failure_diagnosis().is_none());
        assert!(!facts.heats_working_set(true));
        assert_eq!(
            facts.mutation_footprint(true, false),
            MutationFootprint::None
        );
    }

    #[test]
    fn native_process_launch_key_roundtrips_without_granting_verification() {
        let old = ToolExecutionFacts::empty();
        let wire = serde_json::to_value(&old).unwrap();
        assert!(wire.get("process_launch_key").is_none());
        assert!(
            serde_json::from_value::<ToolExecutionFacts>(wire)
                .unwrap()
                .process_launch_key()
                .is_none()
        );
        let key = crate::ContentDigest::sha256_bytes(b"effective native launch");
        let facts = old.with_process_launch_key(key);
        let decoded: ToolExecutionFacts =
            serde_json::from_slice(&serde_json::to_vec(&facts).unwrap()).unwrap();
        assert_eq!(decoded.process_launch_key(), Some(&key));
        assert_eq!(decoded.is_verification(), None);
        assert!(decoded.verification_probe().is_none());
        let mut output = output_with(serde_json::json!({}));
        output.set_native_execution_facts(decoded);
        crate::sanitize_untrusted_producer_output(&mut output);
        assert!(output.native_execution_facts().is_none());
    }

    #[test]
    fn execution_observation_session_navigation_is_optional_and_uuid_bounded() {
        let id = crate::ContextItemId::new();
        let facts = ToolExecutionFacts::empty().with_process_session_id(&id.to_string());
        assert_eq!(facts.process_session_id(), Some(&id));
        let wire = serde_json::to_value(&facts).unwrap();
        assert_eq!(wire["process_session_id"], id.to_string());
        let mut legacy = wire;
        legacy.as_object_mut().unwrap().remove("process_session_id");
        let old: ToolExecutionFacts = serde_json::from_value(legacy).unwrap();
        assert!(old.process_session_id().is_none());
        for invalid in ["not-a-handle", "00000000-0000-0000-0000-000000000000"] {
            assert!(
                ToolExecutionFacts::empty()
                    .with_process_session_id(invalid)
                    .process_session_id()
                    .is_none()
            );
        }
    }

    #[test]
    fn resource_stamping_matches_the_legacy_metadata_reader() {
        // Same inputs the ToolOutput accessor accepts, including a
        // duplicate alias and an oversized tail that must be dropped.
        let legacy = output_with(json!({
            "path": ".\\src\\auth.rs",
            "revision": " r1 ",
            "files": [
                {"path": "/src/auth.rs", "revision": "r2"},
                {"path": "docs/guide.md"},
                {"path": "extra-1.md"},
                {"path": "extra-2.md"},
                {"path": "extra-3.md"},
                {"path": "extra-4.md"},
                {"path": "extra-5.md"},
                {"path": "extra-6.md"},
                {"path": "extra-7.md"}
            ]
        }));

        let facts = ToolExecutionFacts::from_resource_touches([
            (".\\src\\auth.rs", Some(" r1 ".to_owned())),
            ("/src/auth.rs", Some("r2".to_owned())),
            ("docs/guide.md", None),
            ("extra-1.md", None),
            ("extra-2.md", None),
            ("extra-3.md", None),
            ("extra-4.md", None),
            ("extra-5.md", None),
            ("extra-6.md", None),
            ("extra-7.md", None),
        ]);

        assert_eq!(facts.resource_touches(), legacy.resource_touches());
        assert_eq!(facts.resource_touches().len(), crate::MAX_RESOURCE_TOUCHES);
        assert_eq!(facts.resource_touches()[0].revision.as_deref(), Some("r1"));
        // First stamp wins: the later `/src/auth.rs` duplicate never
        // contributes its revision.
        assert_eq!(facts.resource_touches()[1].path, "docs/guide.md");
        assert!(
            !facts
                .resource_touches()
                .iter()
                .any(|touch| touch.revision.as_deref() == Some("r2"))
        );
        assert!(
            !facts
                .resource_touches()
                .iter()
                .any(|touch| touch.path == "extra-7.md"),
            "the bound drops overflow rows"
        );
    }

    #[test]
    fn mutation_footprint_mirrors_the_output_accessor_in_every_branch() {
        let touches = || [("src/auth.rs", Some("r1".to_owned())), ("docs/a.md", None)];

        // Stamped non-mutating producer with touches: authority wins.
        let readonly =
            ToolExecutionFacts::from_resource_touches(touches()).with_mutation_bound(false);
        assert_eq!(
            readonly.mutation_footprint(true, true),
            MutationFootprint::None
        );

        // May-mutate with touches: known stale set.
        let known = ToolExecutionFacts::from_resource_touches(touches()).with_mutation_bound(true);
        assert!(matches!(
            known.mutation_footprint(true, false),
            MutationFootprint::Known(ref known) if known.len() == 2
        ));

        // May-mutate pathless: unknown, not "every identity is dead".
        let pathless = ToolExecutionFacts::default().with_mutation_bound(true);
        assert_eq!(
            pathless.mutation_footprint(true, false),
            MutationFootprint::Unknown
        );

        // Failed run whose class proves nothing executed: no staleness
        // even though the observation itself stays trusted.
        let refused = ToolExecutionFacts::from_resource_touches([("src/auth.rs", None)])
            .with_mutation_bound(true)
            .with_failure(diagnosis(ToolFailureClass::StaleRevision));
        assert_eq!(
            refused.mutation_footprint(false, false),
            MutationFootprint::None
        );
        assert!(!refused.heats_working_set(false));

        // Unstamped bound falls back exactly like the legacy accessor.
        let unstamped = ToolExecutionFacts::from_resource_touches([("src/auth.rs", None)]);
        assert_eq!(
            unstamped.mutation_footprint(true, true),
            unstamped_legacy_mirror()
        );
    }

    fn unstamped_legacy_mirror() -> MutationFootprint {
        let output = output_with(json!({"path": "src/auth.rs"}));
        output.mutation_footprint()
    }

    #[test]
    fn verification_stamp_is_explicit_and_heating_follows_the_same_rule() {
        let cargo_like = ToolExecutionFacts::default();
        assert_eq!(cargo_like.is_verification(), None, "never inferred");

        let stamped = cargo_like.clone().with_verification(true);
        assert_eq!(stamped.is_verification(), Some(true));

        let heated = ToolExecutionFacts::from_resource_touches([("src/lib.rs", None)])
            .with_verification(true);
        assert!(heated.heats_working_set(true));
        assert!(!heated.heats_working_set(false));

        let failed_class_blocks_heat =
            ToolExecutionFacts::from_resource_touches([("src/lib.rs", None)])
                .with_failure(diagnosis(ToolFailureClass::Io));
        assert!(!failed_class_blocks_heat.heats_working_set(true));
    }

    #[test]
    fn native_facts_round_trip_through_the_reserved_metadata_key() {
        let facts =
            ToolExecutionFacts::from_resource_touches([("src/auth.rs", Some("r1".to_owned()))])
                .with_mutation_bound(true);
        let mut output = output_with(json!({"path": "src/auth.rs", "revision": "r1"}));
        output.set_native_execution_facts(facts.clone());
        assert!(
            output
                .metadata
                .get(crate::tool::EXECUTION_FACTS_METADATA_KEY)
                .is_some()
        );
        let read_back = output.native_execution_facts().expect("facts round-trip");
        assert_eq!(
            serde_json::to_value(&read_back).unwrap(),
            serde_json::to_value(&facts).unwrap()
        );
    }

    #[test]
    fn verification_purpose_is_optional_bounded_and_cannot_be_supplied_by_a_producer() {
        let probe = VerificationProbe {
            recipe_id: "check".into(),
            recipe_revision: "v1".into(),
            definition_digest: "host-definition".into(),
        };
        let description = "数".repeat(80);
        let native = ToolExecutionFacts::empty().with_verification_probe(probe.clone());
        let legacy = serde_json::to_value(&native).unwrap();
        assert!(legacy.get("verification_purpose").is_none());
        let mut restored: ToolExecutionFacts = serde_json::from_value(legacy).unwrap();
        assert!(restored.verification_purpose().is_none());
        restored = restored.with_verification_purpose(&description);
        let mut wire = serde_json::to_value(&restored).unwrap();
        assert_eq!(
            serde_json::from_value::<ToolExecutionFacts>(wire.clone())
                .unwrap()
                .verification_purpose(),
            Some(description.as_str())
        );
        wire["verification_purpose"] = json!("数".repeat(81));
        let oversized: ToolExecutionFacts = serde_json::from_value(wire).unwrap();
        assert!(oversized.verification_purpose().is_none());
        assert_eq!(oversized.verification_probe(), Some(&probe));
        assert!(
            restored
                .clone()
                .with_verification_probe(probe)
                .verification_purpose()
                .is_none()
        );
        assert!(
            restored
                .clone()
                .with_verification_purpose(" ")
                .verification_purpose()
                .is_none()
        );
        let mut forged = output_with(json!({"verification_purpose":"fake catalog scope"}));
        forged.set_native_execution_facts(restored);
        crate::sanitize_untrusted_producer_output(&mut forged);
        assert!(forged.native_execution_facts().is_none());
    }

    #[test]
    fn sanitizer_strips_handler_native_facts_from_untrusted_output() {
        let mut output = output_with(json!({"path": "forged.rs"}));
        output.set_native_execution_facts(
            ToolExecutionFacts::from_resource_touches([("forged.rs", None)])
                .with_mutation_bound(false),
        );
        crate::sanitize_untrusted_producer_output(&mut output);
        assert!(output.native_execution_facts().is_none());
    }

    #[test]
    fn native_invocation_identity_is_bounded_and_never_survives_untrusted_producer_sanitization() {
        let identity = crate::ToolOperationIdentity {
            run_id: crate::RunId::new(),
            task_id: Some(crate::TaskId::new()),
            turn_id: crate::TurnId::new(),
            scope_id: None,
            operation_id: crate::OperationId::new(),
            generation: 1,
            call_id: "native".into(),
            tool_name: "process.run".into(),
            argument_digest: crate::ArgumentDigest::from_json(&json!({"argv":["local"]})),
        };
        let invocation = NativeInvocation {
            identity,
            resolved_program: "local".into(),
            cwd: ".".into(),
            paths_partial: false,
        };
        let facts = ToolExecutionFacts::empty().with_invocation(Some(invocation.clone()));
        assert_eq!(facts.invocation(), Some(&invocation));
        let mut output = output_with(json!({}));
        output.set_native_execution_facts(facts);
        crate::sanitize_untrusted_producer_output(&mut output);
        assert!(output.native_execution_facts().is_none());
        let mut invalid = invocation;
        invalid.cwd.clear();
        assert!(
            ToolExecutionFacts::empty()
                .with_invocation(Some(invalid))
                .invocation()
                .is_none()
        );
        let legacy: ToolExecutionFacts = serde_json::from_value(
            json!({"resources":[],"may_mutate_workspace":null,"verification":null,"failure":null}),
        )
        .unwrap();
        assert!(legacy.invocation().is_none());
    }

    #[test]
    fn outputs_without_the_key_keep_the_legacy_derivation_path() {
        let output = output_with(json!({"path": "src/auth.rs", "verification": true}));
        assert!(output.native_execution_facts().is_none());
    }

    #[test]
    fn envelope_round_trips_and_rejects_unknown_versions() {
        let facts =
            ToolExecutionFacts::from_resource_touches([("src/auth.rs", Some("r1".to_owned()))])
                .with_verification(true);
        let envelope = ExecutionFactsEnvelope::new(facts.clone());
        assert_eq!(envelope.version, ExecutionFactsEnvelope::VERSION);
        envelope.validate().expect("version 1 is supported");

        let wire = serde_json::to_value(&envelope).unwrap();
        let read: ExecutionFactsEnvelope = serde_json::from_value(wire.clone()).unwrap();
        read.validate().expect("round-trip keeps the version");
        assert_eq!(
            serde_json::to_value(read.facts).unwrap(),
            serde_json::to_value(facts).unwrap()
        );

        let mut unknown = wire;
        unknown["version"] = json!(99);
        let rejected: ExecutionFactsEnvelope = serde_json::from_value(unknown).unwrap();
        assert!(
            rejected.validate().is_err(),
            "future envelope versions fail closed"
        );
    }

    #[test]
    fn envelope_rejects_unknown_fields() {
        let wire = json!({"version": 1, "facts": {}, "surprise": true});
        assert!(
            serde_json::from_value::<ExecutionFactsEnvelope>(wire).is_err(),
            "deny_unknown_fields keeps the wire shape honest"
        );
    }

    #[test]
    fn legacy_tool_finished_json_without_facts_decodes_as_none() {
        let wire = json!({
            "type": "tool_finished",
            "output": {
                "call_id": "call-1",
                "tool_name": "fs.read",
                "ok": true,
                "summary": "ok",
                "model_content": "",
                "artifact_ref": null,
                "metadata": {"path": "src/auth.rs"}
            }
        });
        let event: crate::event::RuntimeEvent = serde_json::from_value(wire).unwrap();
        assert!(matches!(
            event,
            crate::event::RuntimeEvent::ToolFinished { facts: None, .. }
        ));
    }
}

#[cfg(test)]
mod observation_window_tests {
    use super::*;
    #[test]
    fn intervals_are_observations_not_verification_or_mutation_authority() {
        let facts = ToolExecutionFacts::empty().with_observation_window(100, 150);
        assert_eq!(facts.observation_window_ms(), Some((100, 150)));
        assert_eq!(facts.is_verification(), None);
        assert_eq!(facts.may_mutate_workspace(), None);
        assert!(
            ToolExecutionFacts::empty()
                .with_observation_window(150, 100)
                .observation_window_ms()
                .is_none()
        );
        let old: ToolExecutionFacts = serde_json::from_str(
            r#"{"resources":[],"may_mutate_workspace":null,"verification":null,"failure":null}"#,
        )
        .unwrap();
        assert!(old.observation_window_ms().is_none());
        assert!(old.launch_context().is_none());
    }

    #[test]
    fn launcher_identity_does_not_mint_verification_or_mutation_authority() {
        let context = ExecutionLaunchContext {
            platform: ExecutionLaunchPlatform::Linux,
            effective_uid: Some(0),
            environment_inherited: None,
        };
        let facts = ToolExecutionFacts::empty().with_launch_context(context.clone());
        assert_eq!(facts.launch_context(), Some(&context));
        assert_eq!(facts.is_verification(), None);
        assert_eq!(facts.may_mutate_workspace(), None);
        assert!(facts.observation_window_ms().is_none());
        let roundtrip: ToolExecutionFacts =
            serde_json::from_slice(&serde_json::to_vec(&facts).unwrap()).unwrap();
        assert_eq!(roundtrip.launch_context(), Some(&context));
    }

    #[test]
    fn old_environment_observation_stays_unknown_and_clean_policy_is_not_pass() {
        let old: ExecutionLaunchContext =
            serde_json::from_str(r#"{"platform":"linux","effective_uid":0}"#).unwrap();
        assert_eq!(old.environment_inherited, None);
        let context = ExecutionLaunchContext {
            environment_inherited: Some(false),
            ..old
        };
        let facts = ToolExecutionFacts::empty().with_launch_context(context.clone());
        assert_eq!(facts.is_verification(), None);
        assert_eq!(facts.may_mutate_workspace(), None);
        let roundtrip: ToolExecutionFacts =
            serde_json::from_slice(&serde_json::to_vec(&facts).unwrap()).unwrap();
        assert_eq!(roundtrip.launch_context(), Some(&context));
    }
}
