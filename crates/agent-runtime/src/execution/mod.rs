//! Execution Coherence V1: provable world state, not a planner.
//!
//! `TaskAnchor` remains the only task authority. This module is the
//! checkpointable operational subset formerly called `ResumePoint` — not a
//! second task table. The LLM still chooses actions. Runtime only
//! maintains what the world can currently prove.
//!
//! Four phases, in order:
//!
//! ```text
//! World Facts (path@rev / errors)
//!   → Freshness Engine (Fresh / NeedsRevalidation / Missing)
//!   → Obligation Ledger (verify / failure / unresolved evidence)
//!   → Round Projection (due_now / foreground refs / missing evidence)
//!        → Prompt and Tool roles
//!        → LLM
//! ```
//!
//! Invariants:
//!
//! 1. Unknown ≠ False, and NeedsRevalidation ≠ Fresh. Do not delete facts
//!    to hide uncertainty.
//! 2. Obligation exists ≠ Due now. Do not wipe a real obligation just to
//!    avoid surfacing Verify.
//! 3. Resource identity known ≠ body available in prompt. Historical body
//!    omission requires exact same-request body presence; TaskProgress
//!    identity alone never qualifies.
//!
//! 4. One model round = one [`RoundExecutionSnapshot`]. Prompt, hints,
//!    and tool-surface policy all read that snapshot. Do not clone
//!    `ExecutionState` and replay `TurnFrame` per consumer.
//!
//! Prompt assembly reads `TaskAnchor` + `TurnIntent` + one
//! [`RoundExecutionSnapshot`] captured from the active turn's ephemeral
//! [`ExecutionState`]. Tool-surface policy maps [`RoundNeeds`] onto catalog
//! `ToolSpec.roles`. Evidence gaps PreferSurface `context.manage` when
//! Warm/Cold/Stored catalog entries, TaskAnchor `evidence_refs`, or open
//! loops exist. Runtime does not PreferSurface Read/Search/Mutate as an
//! action plan.
//!
//! Phase 2 ([`memo`]) stays unwired. [`memo::lookup`] is always a miss.
//! When it is wired, the first version caches only `fs.read` keyed by
//! path + line range + content revision. `search.grep` / `git.diff` /
//! `git.status` wait for a workspace snapshot identity. Memo never
//! intercepts writes, patches, or shell side-effects, and it cannot
//! replace this algorithm (the model round has already happened).

pub mod body_cache;
mod classify;
mod freshness;
pub(crate) use freshness::{
    ResourceRevisionChecks, check_resource_revisions_until, revision_checks,
};
mod instances;
pub mod task_notes;
pub use instances::{NativeRuntimeHistory, NativeRuntimeInstance, ValidationDispatchContext};
pub mod memo;
mod needs;
mod origins;
#[doc(hidden)]
pub use origins::DocumentOrigin;
pub(crate) use origins::references as references_document;
mod output_limit;
pub use output_limit::ModelOutputRecovery;
pub(crate) use output_limit::ModelOutputRejection;
pub(crate) mod read_views;
mod repair;
#[doc(hidden)]
pub use read_views::Investigation;
pub use repair::RepairFocus;
#[cfg(test)]
mod repair_tests;
mod snapshot;
mod state;

pub(crate) const INDEPENDENT_HANDOFF: &str = "review.handoff";
pub(crate) const DOCUMENT_PAIR: &str = "review.document_pair";
pub(crate) const BLIND_DECISION: &str = "review.decision.blind";
pub(crate) const SHARED_DECISION: &str = "review.decision.shared";
pub(crate) const MAX_DECISION_RECORDS: usize = 8;
pub(crate) use state::MAX_INTERPRETATION_WINDOWS;
#[doc(hidden)]
pub use state::{AnsweredReads, HistoricalEvidenceReview, InterpretationBasis};
pub(crate) use state::{
    MAX_HISTORICAL_FILE_REVIEW_CHARS, MAX_HISTORICAL_REVIEW_CHARS, MAX_HISTORICAL_REVIEWS,
    MAX_REVALIDATE_PER_ROUND,
};
mod validation;

pub use classify::{classify_fs_read_motive, stamp_fs_read_motive};
pub(crate) use classify::{
    classify_fs_read_motive_with_protocol_exposure, prior_protocol_exposure_covers,
};
pub use needs::{
    ExecutionNeeds, RoundNeeds, catalog_has_external_context, derive_execution_needs,
    derive_round_needs,
};
pub(crate) use snapshot::RecipeFailureFollowUp;
pub use snapshot::RoundExecutionSnapshot;
pub use snapshot::VerificationProjection;
#[cfg(test)]
pub(crate) use state::VerificationRecipeObservation;
pub use state::{
    CompletionRepairPotential, CompletionRepairRecord, ExecutionState, FrontierObservation,
    NegativeExecutionFact, NegativeFactTransition, ResourceFact, ResourceFactKind,
    ResourceProvenance, RuntimeExecutionAttribution, UnresolvedFailureOverflow, VerificationCause,
    VerificationCoverage, VerificationFact, VerificationPassTransition, VerificationSourceLease,
    VerificationState,
};
/// Test-only: unit tests construct typed obligations/facts directly.
#[cfg(test)]
pub use state::{ExecutionObligation, FailedCommandFact};

/// Checkpoint/wire name for [`ExecutionState`]. The `TaskRecord` field is
/// still `resume` so existing checkpoints load. Prefer `ExecutionState` in
/// new code; do not introduce a third operational table.
#[allow(dead_code)]
pub type ResumePoint = ExecutionState;

pub(crate) use state::validate_execution_state as validate_resume;

#[cfg(test)]
mod tests;
