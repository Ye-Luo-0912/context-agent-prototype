//! The runtime actor: owns the mutable runtime state and drives the turn
//! execution state machine. Model rounds and tool calls are *operations*:
//! they execute as spawned tasks and report an `OperationResult`; the actor
//! validates the result against the current generation and only then commits
//! it (context ingest/maintenance, turn-frame pushes, events). Stale results
//! are dropped — they never race into the new state.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
    time::Duration,
};

use agent_contracts::tokens::approx_tokens;
use agent_contracts::{
    AgentError, AgentResult, AnchorPatchKind, ArgumentDigest, ArtifactLocator, AuthorityLease,
    AuthorityRecoveryStatus, CAPABILITY_MANAGE, CONTEXT_CONSUMPTION_ACK_ITEM_CAP, CONTEXT_MANAGE,
    CancellationToken, CompletionOpportunityDisposition, CompletionProposal, ContentDigest,
    ContextConsumptionAck, ContextHints, ContextIngress, ContextMaintenanceReport,
    ContextMaintenanceTrigger, ContextMaterializationIdentity, ContextMaterializationMiss,
    ContextMaterializationMissReason, ContextQuery, ContextRetention, DiscoveryTurnBudget, Effect,
    EffectAckDebt, EffectDurability, EffectId, EffectReceipt, FocusState, FsRereadClass,
    InputAuthority, InputKind, InputLifecycle, InputSource, MAX_COMPLETION_ARTIFACTS,
    MAX_MODEL_TOOL_CALLS_PER_ROUND, MAX_PINNED_CONTENT_CHARS, MAX_TASK_ANCHOR_TEXT_CHARS,
    MaterializedContext, MaterializedItem, ModelCompletionValidity, ModelInput, OperationId,
    OperationOutcome, OperationQueryResult, OperationResult, OperationState, OperationTerminal,
    ResourceFreshness, ResourceKey, ResourceVersionOracle, RestoreRevision, RunId,
    RuntimeCommitKind, RuntimeDirective, RuntimeEvent, RuntimeFailureClass, RuntimeInputEnvelope,
    RuntimeInputId, ScopeId, ScopeKind, StatePatchProposal, TaskAnchorView, TaskId,
    TaskProgressProposal, TaskProgressView, ToolCall, ToolLeaseBoundary, ToolOperationIdentity,
    ToolOutcome, ToolOutput, ToolResultDisposition, ToolSpec, ToolSurfaceBlock,
    ToolSurfaceBlockReason, ToolSurfaceDemand, ToolSurfaceRequirement, ToolSurfaceSnapshot,
    TurnCancelAck, TurnCancellationReason, TurnFrame, TurnFrameStep, TurnId,
    USER_INPUT_ARTIFACT_OWNER, USER_INPUT_MAX_BYTES, USER_INPUT_PREVIEW_CHARS,
    USER_INPUT_QUEUE_CAP, apply_runtime_diagnosis, bounded_preview, bounded_text_chars,
    context_maintenance_events, discovery_search_from_call, path_exactly_in_directive,
};
use agent_core::{
    ApprovalVerdict, CorePort, EffectCommitDisposition, EffectCommitRejection, EffectCommitRequest,
    EffectRollbackRequest, OperationCancelDisposition, ToolOperationAdmission,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::budget::{
    DEFAULT_OUTPUT_RESERVE, MAX_TOOL_SURFACE_TOKENS, ModelBudget, approx_layer_tokens,
    engine_pack_window, provider_send_window,
};
use crate::checkpoint::RuntimeCheckpoint;
use crate::command::{Reply, RuntimeCommand, RuntimeHandle, RuntimeObservation};
use crate::execution::{ExecutionState, RoundExecutionSnapshot, RuntimeExecutionAttribution};
use crate::output::bound_tool_output;
use crate::prompt::PromptAssembler;
use crate::services::RuntimeServices;
use crate::sink::LiveSink;
use crate::surface::{RoundSurfacePlan, SurfaceReportContext};
use crate::task::{
    AnchorPatch, CompletionBlocker, CompletionIntent, CompletionReadiness, CompletionSafety,
    TaskManager, changed_fields_kind, derive_completion_readiness_with_probe_policy,
    validate_completion_proposal,
};

mod autonomy;
mod commands;
mod direction_history;
mod evidence_review;
mod lifecycle;
mod maintenance;
mod model;
mod model_attempt;
mod project_memory;
mod read_view;
mod research;
mod restore;
#[cfg(test)]
mod restore_tests;
mod revalidation;
mod view_evidence;
pub(crate) use revalidation::{REVALIDATION_TIMEOUT, RecipeScanWait, scan_recipe_sources};
mod note_outcomes;
mod safepoint;
mod steering;
mod task_notes;
mod tools;
mod turn;
mod user_directives;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default()
}

/// Catalog views and pre-dispatch surface refusals are turn-local protocol
/// facts; they must not become task observations or completion debt.
fn tool_value_disposition(output: &ToolOutput) -> ToolResultDisposition {
    if output.failure_class() == Some(agent_contracts::ToolFailureClass::SurfaceUnavailable) {
        return ToolResultDisposition::TransientNoPersist;
    }
    if output.tool_name != CAPABILITY_MANAGE {
        return ToolResultDisposition::PersistObservation;
    }
    match output.metadata.get("op").and_then(|v| v.as_str()) {
        Some("search" | "inspect") => ToolResultDisposition::TransientNoPersist,
        _ => ToolResultDisposition::PersistObservation,
    }
}

fn settled_tool_disposition(
    output: &ToolOutput,
    original: ToolResultDisposition,
) -> ToolResultDisposition {
    // The note itself lives in ExecutionState. Its current validity and
    // the tool receipt belong to this exchange and the audit journal.
    if matches!(
        output.tool_name.as_str(),
        "task.notes" | agent_contracts::PROJECT_MEMORY_TOOL
    ) {
        return ToolResultDisposition::TransientNoPersist;
    }
    if output.tool_name == "process.session"
        && output.failure_class() == Some(agent_contracts::ToolFailureClass::DuplicateNoProgress)
        && output.metadata["executed"] == false
        && output.metadata["duplicate_session_refused"] == true
    {
        // This guard prevented a redundant new launch. It is not a failed
        // application check and must not demand stop/restart to clear debt.
        // The durable ToolFinished receipt and current protocol feedback stay.
        return ToolResultDisposition::TransientNoPersist;
    }
    if output.tool_name == "task.complete"
        && output
            .metadata
            .get("refused")
            .and_then(|value| value.as_str())
            == Some("completion_gate")
    {
        // The current turn receives the refusal directly. Cross-round repair
        // is re-derived from task/world state, so stale instructions must not
        // become a long-term Context observation.
        ToolResultDisposition::TransientNoPersist
    } else {
        original
    }
}

#[cfg(test)]
mod discovery_tests {
    use super::*;

    fn output(name: &str, op: &str) -> ToolOutput {
        ToolOutput {
            call_id: "c1".into(),
            tool_name: name.into(),
            ok: true,
            summary: "ok".into(),
            model_content: "ok".into(),
            artifact_ref: None,
            metadata: serde_json::json!({ "op": op }),
        }
    }

    #[test]
    fn capability_search_and_inspect_are_transient() {
        assert_eq!(
            tool_value_disposition(&output(CAPABILITY_MANAGE, "search")),
            ToolResultDisposition::TransientNoPersist
        );
        assert_eq!(
            tool_value_disposition(&output(CAPABILITY_MANAGE, "inspect")),
            ToolResultDisposition::TransientNoPersist
        );
        assert_eq!(
            tool_value_disposition(&output(CAPABILITY_MANAGE, "load")),
            ToolResultDisposition::PersistObservation
        );
        assert_eq!(
            tool_value_disposition(&output("fs.read", "search")),
            ToolResultDisposition::PersistObservation
        );
    }

    #[test]
    fn off_surface_refusal_is_an_attempt_incident_not_task_history() {
        let mut refused = output("shell.exec", "");
        refused.ok = false;
        agent_contracts::attach_failure_class(
            &mut refused.metadata,
            agent_contracts::ToolFailureClass::SurfaceUnavailable,
        );

        assert_eq!(
            tool_value_disposition(&refused),
            ToolResultDisposition::TransientNoPersist
        );
    }

    #[test]
    fn completion_gate_refusal_stays_out_of_long_term_context() {
        let mut refused = output("task.complete", "");
        refused.ok = false;
        refused.metadata = serde_json::json!({"refused": "completion_gate"});
        assert_eq!(
            settled_tool_disposition(&refused, ToolResultDisposition::PersistObservation),
            ToolResultDisposition::TransientNoPersist
        );
    }
}

/// Which operation a spawned task is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpKind {
    Model,
    Tool,
    /// Context maintenance runs as a spawned operation so
    /// the actor loop keeps processing commands while it awaits the engine;
    /// cancellation aborts the future at its next await point and the
    /// engine's fold guard returns every moved record.
    Maintenance,
    /// EXEC-1: the round's context materialization runs as a spawned
    /// operation for the same reason. `materialize` is the engine's
    /// documented non-consuming preview — aborting the future releases the
    /// engine gate/state locks and leaves no consumption committed, so a
    /// cancelled wait claims neither a preview nor a cost.
    Materialize,
    /// Read-only hash revalidation, cancellable without provider usage.
    Revalidate,
    /// EXEC-7 (R2-08): full-GC passes, the completion storage boundary, and
    /// checkpoint-trigger maintenance run as spawned operations so a slow
    /// engine (gated store, real compactor calls) never occupies the actor's
    /// command branch. Turn-scoped GC work cancels like maintenance (abort =
    /// the pass never committed); idle boundary work is joined by shutdown
    /// and never fakes a rollback of landed physical deletes.
    Gc,
}

const TOOL_SCOPE_CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const TOOL_SCOPE_CLOSE_TOTAL_TIMEOUT: Duration = Duration::from_secs(5);
const SHUTDOWN_OPERATION_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Identity of one in-flight operation, captured when it is spawned so its
/// late completion can be validated before any commit.
struct InFlightOp {
    operation_id: OperationId,
    turn_id: TurnId,
    generation: u64,
    kind: OpKind,
    /// The tool scope opened for this operation (tool ops only).
    scope_id: Option<ScopeId>,
    /// Full tool-operation identity lets cancellation reserve the exact
    /// terminal in Core even if it races ahead of Core's normal admission.
    /// Model operations do not use the tool-operation registry.
    tool_identity: Option<ToolOperationIdentity>,
    cancel: CancellationToken,
    /// Hard abort for spawned operations whose engine path has no
    /// cooperative token (W04 maintenance). Dropping the future is the
    /// engine-documented safe failure: the fold guard returns records.
    abort: Option<tokio::task::AbortHandle>,
}

/// Bounded retries of a structurally empty provider completion (empty
/// content, no tool calls, 0/0 usage) when this turn has no persistable
/// tool delta yet. The first empty response plus this many retries.
const MAX_STRUCTURALLY_EMPTY_RETRIES: u8 = 2;

/// One trusted topology-recovery surface request derived from a typed tool
/// refusal. Body-free and hard-bounded; only the runtime's typed recovery
/// pipeline constructs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RecoverySurfaceRequest {
    /// The exact host-owned tool to prefer for the next decision.
    pub(crate) tool_name: String,
    /// The typed recovery target (e.g. the first missing directory), used
    /// for audit and deduplication only.
    pub(crate) target: String,
}

/// Pure derivation of a trusted topology-recovery surface request from one
/// terminal tool result. Only a typed `parent_path_not_found` whose
/// `next_directory` names the first creatable component qualifies: the
/// recovery contract requires topology mutation, so the next decision gets
/// the host-owned `fs.mkdir`. Unrelated missing reads (no `next_directory`)
/// and non-mutating producers never qualify.
pub(super) fn derive_recovery_surface_request(
    output: &agent_contracts::ToolOutput,
) -> Option<RecoverySurfaceRequest> {
    if output.ok {
        return None;
    }
    let target = output
        .metadata
        .get("next_directory")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())?;
    if !output.may_mutate_workspace() {
        return None;
    }
    let mut target = target.to_string();
    if target.chars().count() > 512 {
        target = target.chars().take(512).collect();
    }
    Some(RecoverySurfaceRequest {
        tool_name: "fs.mkdir".into(),
        target,
    })
}

#[cfg(test)]
mod recovery_surface_tests {
    use super::*;

    fn failed_write_output(next_directory: Option<&str>) -> ToolOutput {
        let mut metadata = serde_json::json!({});
        if let Some(dir) = next_directory {
            metadata["next_directory"] = serde_json::json!(dir);
        }
        ToolOutput {
            call_id: "c1".into(),
            tool_name: "fs.write".into(),
            ok: false,
            summary: "fs.write refused: parent_path_not_found".into(),
            model_content: "parent directory does not exist".into(),
            artifact_ref: None,
            metadata,
        }
    }

    #[test]
    fn failed_mutating_output_with_next_directory_arms_request() {
        let request = derive_recovery_surface_request(&failed_write_output(Some("a/b")));
        let request = request.expect("typed recovery target must arm the request");
        assert_eq!(request.tool_name, "fs.mkdir");
        assert_eq!(request.target, "a/b");
    }

    #[test]
    fn ok_output_never_arms_request() {
        let ok = ToolOutput {
            call_id: "c1".into(),
            tool_name: "fs.write".into(),
            ok: true,
            summary: "written".into(),
            model_content: "ok".into(),
            artifact_ref: None,
            metadata: serde_json::json!({"next_directory": "a/b"}),
        };
        assert!(derive_recovery_surface_request(&ok).is_none());
    }

    #[test]
    fn missing_or_empty_next_directory_never_arms_request() {
        assert!(derive_recovery_surface_request(&failed_write_output(None)).is_none());
        assert!(derive_recovery_surface_request(&failed_write_output(Some(""))).is_none());
    }

    #[test]
    fn observation_missing_read_without_next_directory_never_arms_request() {
        // A `path_not_found` from a read carries no `next_directory`; the
        // recovery contract there is observation-only, not topology mutation.
        let read = ToolOutput {
            call_id: "c1".into(),
            tool_name: "fs.read".into(),
            ok: false,
            summary: "fs.read refused: path_not_found".into(),
            model_content: "no such file".into(),
            artifact_ref: None,
            metadata: serde_json::json!({"failure_class": "PathNotFound"}),
        };
        assert!(derive_recovery_surface_request(&read).is_none());
    }

    #[test]
    fn non_mutating_producer_never_arms_request() {
        // A search tool with a typed `next_directory` metadata key must not
        // qualify: only workspace-mutating producers may prove the recovery
        // contract requires topology mutation.
        let search = ToolOutput {
            call_id: "c1".into(),
            tool_name: "search.grep".into(),
            ok: false,
            summary: "search failed".into(),
            model_content: "no match".into(),
            artifact_ref: None,
            metadata: serde_json::json!({"next_directory": "a/b"}),
        };
        assert!(derive_recovery_surface_request(&search).is_none());
    }

    #[test]
    fn target_is_truncated_to_bounded_length() {
        let long = "长".repeat(1000);
        let request = derive_recovery_surface_request(&failed_write_output(Some(&long)))
            .expect("a long but valid target must still arm the request");
        assert_eq!(request.target.chars().count(), 512);
    }
}

/// The runtime's view of the active turn: the execution stack (TurnFrame),
/// how many model rounds ran, tool calls still waiting to run, and the
/// One turn's mutable state: the model round counter, the tool calls the
/// model queued for execution, the in-flight operation, and the tool
/// surface snapshot captured at the round start — budget, prompt and
/// tool-call validation all share it.
const MAX_REPEATED_EXHAUSTED_GRANT_DENIALS: u8 = 16;

struct ActiveTurn {
    /// A first-turn allocation only. Cumulative debits belong to the
    /// task's durable autonomous budget, including on resume or retry.
    initial_handoff: bool,
    /// A real packed request already removed at least one tool exchange.
    background_roll_seen: bool,
    autonomous_deadline: Option<tokio::time::Instant>,
    autonomous_report: Option<Box<autonomy::BoundExecutionReport>>,
    autonomous_review_pending: bool,
    autonomous_read_review: Option<autonomy::ReadReviewBasis>,
    /// Live-turn cursor for no-work continue/final cycles, not completion evidence.
    autonomous_continue_cursor: Option<autonomy::ContinueCursor>,
    autonomous_negative_cursor: Option<autonomy::NegativeReadCursor>,
    turn_id: TurnId,
    turn_frame: TurnFrame,
    prior_user_directives: Vec<agent_contracts::UserDirectiveView>,
    /// Staged in this live turn only, until the turn barrier succeeds.
    nonempty_reply_emitted: bool,
    /// Settled tool results before this position already entered Context in
    /// this live turn. The normal end/cancel paths ingest only the suffix.
    context_ingested_steps: usize,
    pressure_gc_passes: usize,
    last_pressure_gc_round: usize,
    model_round: usize,
    /// Runtime liveness only: Core owns every denial and grant counter. A
    /// fresh turn starts a fresh observation episode, never fresh authority.
    exhausted_grant_denials: HashMap<String, u8>,
    pending_tools: VecDeque<ToolCall>,
    /// EXEC-7 (R2-08): a `context.collect` directive whose full GC pass is
    /// parked as a spawned boundary operation. Set at the directive's
    /// operation-commit time; the next model-round funnel
    /// (`spawn_model_operation`) exchanges it for the pass, so the collect
    /// still lands before the next model decision without blocking the
    /// actor's command branch.
    deferred_context_collect: bool,
    /// Optional tools explicitly loaded by the model but not yet called in
    /// this directive. Unlike a time-to-live lease, this set advances on a
    /// semantic event: using the exact tool consumes its pending-load root.
    /// Sibling loads therefore remain available while the model assembles a
    /// small task-specific tool cohort. The set is unique, turn-scoped and
    /// never checkpointed or copied into Context.
    pending_loaded_tools: Vec<String>,
    /// Explicitly loaded tools remain rooted for the rest of this active
    /// directive, including after an intervening read/edit or a prior call.
    /// This is a bounded continuity cohort, not an authority grant: Core
    /// surface validation and approval still gate every execution. The cohort
    /// is cleared when the turn ends or the model explicitly unloads a tool.
    directive_loaded_tools: Vec<String>,
    /// Exact tools selected by the last successful model decision. Their
    /// schemas stay rooted while the calls run and until the following model
    /// decision consumes their results. The following decision either renews
    /// the lease by calling the tool again or releases it. Bounded by the
    /// model tool-call batch contract; never checkpointed across directives.
    result_delivery_tools: Vec<String>,
    /// Current model-requested action batch. It is bounded by
    /// `MAX_MODEL_TOOL_CALLS_PER_ROUND`, contains counters only, and never
    /// enters Context, prompt history or a checkpoint.
    action_batch: Option<TurnActionBatch>,
    /// The tool surface of the current model round, captured once after the
    /// tool lifecycle GC. `None` only before the first round starts.
    tool_surface: Option<ToolSurfaceSnapshot>,
    model_finalization: Option<crate::surface::TextOnlyFinalizationReason>,
    /// Immutable receipt identity used by the dispatched answer, independent
    /// of why the round exposes no tools.
    suite_reply_basis: Option<model::SuiteReplyBasis>,
    reply_evidence: model::ReplyEvidence,
    /// The version named by the current input before a model-authored update.
    earlier_named_task_notes: Vec<crate::execution::task_notes::EarlierTaskNote>,
    /// Transient mirror of a proposed catalog revision. Install only on
    /// this operation's durable, acknowledged effect receipt.
    staged_project_revision: Option<(OperationId, Box<agent_contracts::TaskNote>)>,
    // Named file selections become resumable only after the turn barrier.
    staged_investigations: Option<Vec<crate::execution::Investigation>>,
    // Cold windows requested exclusively by a view, not implicit user demand.
    investigation_only: Vec<agent_contracts::FileBodyWindow>,
    view_usage: view_evidence::ViewUsage,
    /// Where the turn is in its commit lifecycle (see `TurnState`).
    turn_state: TurnState,
    op: Option<InFlightOp>,
    /// Ephemeral execution projection for this turn. Seeded from
    /// `TaskRecord.resume` at turn start; observed on persistable tool
    /// results; installed back onto the task only after TurnCompleted.
    /// Cancel / fail / stale drops this value.
    execution: ExecutionState,
    /// deterministically-refused edit attempts this turn.
    /// An identical retry (same argument digest) against unchanged file
    /// identities is refused without dispatch. Turn-scoped on purpose:
    /// a new user directive may legitimately ask for the same edit.
    edit_attempts: Vec<EditAttemptFact>,
    /// 本轮的程序解析失败记录（可证等价重试域）。同轮内
    /// 同参数重试在版本未推进时被无派发拒绝。
    launch_failures: Vec<LaunchResolutionFact>,
    /// 本轮协议正文缓存。只在组装下一轮请求时按严格
    /// 条件回注；不进 Context、不被 admit、不落盘。
    protocol_bodies: crate::execution::body_cache::ProtocolBodyCache,
    revalidate_entry: bool,
    workspace_observation: Option<Box<crate::workspace_changes::Observation>>,
    project_recall: project_memory::ProjectRecall,
    /// Captured once per BeforeModel after revalidate. Prompt, ContextHints,
    /// and tool-surface policy all read this — not per-consumer clones.
    round_snapshot: Option<RoundExecutionSnapshot>,
    /// A structured completion proposal the model attached to a tool call
    /// (`task.complete`). Committed at the turn's safe point — after the
    /// turn commits — through the shared commit transaction, so completion
    /// never races an in-flight operation.
    pending_completion: Option<CompletionProposal>,
    /// Advisory completion-opportunity: opportunity key whose
    /// one-decision lease is outstanding — `task.complete` is preferred on
    /// this decision's surface and the prompt carries the bounded
    /// statement. Dies with the turn on cancel/fail (retraction); cleared
    /// after one decision regardless of outcome.
    opportunity_lease: Option<String>,
    /// Trusted runtime-derived recovery source for the NEXT decision only:
    /// a typed `parent_path_not_found` proved topology mutation is the
    /// recovery, so the host-owned `fs.mkdir` schema is preferred exactly
    /// once, then cleared. Model calls cannot create this state; unrelated
    /// missing reads never touch it.
    recovery_surface_request: Option<RecoverySurfaceRequest>,
    /// 本轮 Applied 对话。Consumed / Archived / InterruptCommitted 复用同一条。
    applied_input: Option<RuntimeInputEnvelope>,
    /// 已经为这条 applied input 发过 Consumed。
    input_consumed: bool,
    /// Provider 0/0 empty completions retried this turn. Not checkpointed.
    structurally_empty_retries: u8,
    /// Tool scopes whose results have landed and still need their context
    /// close. Enqueued exactly once when a result settles; drained at the
    /// next round boundary or on cancellation. Replaces rescanning the
    /// whole turn frame every round (O(R²) with repeated no-op closes
    /// inflating `event_seq`).
    pending_scope_closes: VecDeque<agent_contracts::ScopeId>,
    evidence_review: evidence_review::EvidenceReview,
    research: research::ResearchState,
}

#[derive(Debug, Clone, Copy)]
enum ActionDispatch {
    Spawned,
    Refused,
    Reused,
}

/// Actor-local, body-free accounting for one model tool-call batch.
#[derive(Debug, Clone)]
struct TurnActionBatch {
    model_round: usize,
    requested: usize,
    terminal: usize,
    spawned: usize,
    refused: usize,
    reused: usize,
    persist_observation: usize,
    transient_no_persist: usize,
    access_event_only: usize,
    succeeded: usize,
    failed: usize,
    known_mutation_results: usize,
    typed_verification_results: usize,
    unknown_invalidations: usize,
    completion_proposals: usize,
    outcome_advances: usize,
    no_outcome_results: usize,
}

impl TurnActionBatch {
    fn new(model_round: usize, requested: usize) -> Self {
        Self {
            model_round,
            requested,
            terminal: 0,
            spawned: 0,
            refused: 0,
            reused: 0,
            persist_observation: 0,
            transient_no_persist: 0,
            access_event_only: 0,
            succeeded: 0,
            failed: 0,
            known_mutation_results: 0,
            typed_verification_results: 0,
            unknown_invalidations: 0,
            completion_proposals: 0,
            outcome_advances: 0,
            no_outcome_results: 0,
        }
    }

    /// A provider batch rejected as one bounded protocol unit before any
    /// individual call is admitted. Each requested call receives the same
    /// terminal no-dispatch refusal so `requested == terminal` still holds;
    /// no call body, arguments or synthetic ToolOutput is retained.
    fn refused_before_dispatch(model_round: usize, requested: usize) -> Self {
        let mut batch = Self::new(model_round, requested);
        batch.terminal = requested;
        batch.refused = requested;
        batch.transient_no_persist = requested;
        batch.failed = requested;
        batch.no_outcome_results = requested;
        batch
    }

    fn record(
        &mut self,
        output: &ToolOutput,
        disposition: ToolResultDisposition,
        mut dispatch: ActionDispatch,
        trusted_verification: Option<bool>,
        facts: &agent_contracts::ToolExecutionFacts,
    ) {
        self.terminal = self.terminal.saturating_add(1);
        if matches!(dispatch, ActionDispatch::Spawned)
            && output
                .metadata
                .get("executed")
                .and_then(|value| value.as_bool())
                == Some(false)
        {
            dispatch = ActionDispatch::Refused;
        }
        match dispatch {
            ActionDispatch::Spawned => self.spawned = self.spawned.saturating_add(1),
            ActionDispatch::Refused => self.refused = self.refused.saturating_add(1),
            ActionDispatch::Reused => self.reused = self.reused.saturating_add(1),
        }
        match disposition {
            ToolResultDisposition::PersistObservation => {
                self.persist_observation = self.persist_observation.saturating_add(1)
            }
            ToolResultDisposition::TransientNoPersist => {
                self.transient_no_persist = self.transient_no_persist.saturating_add(1)
            }
            ToolResultDisposition::AccessEventOnly => {
                self.access_event_only = self.access_event_only.saturating_add(1)
            }
        }
        if output.ok {
            self.succeeded = self.succeeded.saturating_add(1);
        } else {
            self.failed = self.failed.saturating_add(1);
        }

        // the ledger consumes typed facts from the dispatcher
        // lane. For untrusted producers the facts are empty and the
        // mutation bound falls back exactly like the legacy accessor; for
        // the trusted builtin host the stamps arrive pre-translated.
        let footprint = facts.mutation_footprint(output.ok, output.may_mutate_workspace());
        let known_mutation = output.ok
            && matches!(
                &footprint,
                agent_contracts::MutationFootprint::Known(touches) if !touches.is_empty()
            );
        let verification = trusted_verification
            .or(facts.is_verification())
            .unwrap_or(false);
        let unknown = matches!(footprint, agent_contracts::MutationFootprint::Unknown);
        let completion = output.ok && output.tool_name == "task.complete";
        self.known_mutation_results = self
            .known_mutation_results
            .saturating_add(usize::from(known_mutation));
        self.typed_verification_results = self
            .typed_verification_results
            .saturating_add(usize::from(verification));
        self.unknown_invalidations = self
            .unknown_invalidations
            .saturating_add(usize::from(unknown));
        self.completion_proposals = self
            .completion_proposals
            .saturating_add(usize::from(completion));
        if known_mutation || verification {
            self.outcome_advances = self.outcome_advances.saturating_add(1);
        } else {
            self.no_outcome_results = self.no_outcome_results.saturating_add(1);
        }
    }
}

/// Raw assistant evidence is ephemeral runtime state, not task authority.
/// Carry both identities so a later `/done` can never attach the previous
/// task's response after a focus switch, and diagnostics can name the exact
/// turn that produced the artifact.
#[derive(Debug, Clone)]
struct AssistantArtifactEvidence {
    task_id: TaskId,
    turn_id: TurnId,
    reference: String,
}

/// one deterministically-refused edit attempt. The
/// `OperationAttemptKey` is tool + argument digest; the trusted target
/// observations (`path@digest`) captured at refusal time prove the retry
/// would hit identical file identities.
#[derive(Debug, Clone)]
struct EditAttemptFact {
    tool_name: String,
    argument_digest: String,
    targets: Vec<String>,
    failure_class: agent_contracts::ToolFailureClass,
}

/// 一次程序解析失败的可证等价记录。参数摘要覆盖 argv0/cwd/env
/// 覆盖项；世界版本未推进 ⇒ 解析输入未变 ⇒ 同参数重试可证等价，可
/// 硬拒绝。残余假设：运行外环境（如 PATH）变化不在观察模型内，由
/// 收敛债务软性兜底；不做按名字的 K-strikes 硬封禁——listing 有界、
/// PATH/扩展名/后续构建都可能改变结论。
#[derive(Debug, Clone)]
struct LaunchResolutionFact {
    tool_name: String,
    argument_digest: String,
    argv0: String,
    workspace_revision: u64,
    failure_class: agent_contracts::ToolFailureClass,
}

/// Bounded attempt ledger: the retry loop the runtime cares about is
/// recent, not historical.
const MAX_EDIT_ATTEMPTS: usize = 8;
/// A directive may keep at most one model-round batch of explicit loads
/// resident. Beyond this bound the catalog remains discoverable/reloadable,
/// but the continuity root is deliberately capped to keep lease state bounded.
const MAX_DIRECTIVE_LOADED_TOOLS: usize = MAX_MODEL_TOOL_CALLS_PER_ROUND;

impl ActiveTurn {
    fn verification_directives(
        &self,
        task: &crate::task::TaskRecord,
    ) -> (&str, &[agent_contracts::UserDirectiveView]) {
        // A control-only "continue" can retain the current user instruction.
        // The maintenance lane already resolved and checked its full body.
        let retained = task
            .current_directive
            .as_ref()
            .and_then(|directive| directive.input.input_id)
            .and_then(|id| {
                self.prior_user_directives
                    .iter()
                    .position(|row| row.input_id == id)
            });
        match retained {
            Some(index) => (
                &self.prior_user_directives[index].content,
                &self.prior_user_directives[..index],
            ),
            None => (&self.turn_frame.user_message, &self.prior_user_directives),
        }
    }

    /// Whether `call` repeats a deterministic edit refusal whose target
    /// identities are all still Fresh and unchanged. Such a call is
    /// provably going to fail the same way, so the runtime refuses it
    /// without dispatch. Process/shell tools are never deduplicated:
    /// time and environment make them non-deterministic.
    fn duplicate_edit_attempt(&self, call: &ToolCall) -> Option<EditAttemptFact> {
        if !matches!(call.name.as_str(), "edit.replace" | "edit.patch") {
            return None;
        }
        let digest = ArgumentDigest::from_json(&call.arguments).to_string();
        self.edit_attempts
            .iter()
            .find(|attempt| {
                attempt.tool_name == call.name
                    && attempt.argument_digest == digest
                    && attempt.targets.iter().all(|target| {
                        target.split_once('@').is_some_and(|(path, digest)| {
                            self.execution.fact_for(path).is_some_and(|fact| {
                                fact.freshness == ResourceFreshness::Fresh && fact.digest == digest
                            })
                        })
                    })
            })
            .cloned()
    }

    /// Record (or clear) the attempt for one completed edit call.
    fn record_edit_attempt(&mut self, output: &ToolOutput, digest: &ArgumentDigest) {
        if !matches!(output.tool_name.as_str(), "edit.replace" | "edit.patch") {
            return;
        }
        let digest = digest.to_string();
        // A success consumed the attempt: the world moved enough for the
        // same arguments to apply, so a later retry is not a duplicate.
        if output.ok {
            self.edit_attempts.retain(|attempt| {
                !(attempt.tool_name == output.tool_name && attempt.argument_digest == digest)
            });
            return;
        }
        let Some(class) = output.failure_class() else {
            return;
        };
        if !matches!(
            class,
            agent_contracts::ToolFailureClass::StaleRevision
                | agent_contracts::ToolFailureClass::NoExactMatch
                | agent_contracts::ToolFailureClass::AmbiguousMatch
        ) {
            return;
        }
        // the refusal's trusted path+revision stamps are the
        // file identities a retry must still match to be a duplicate.
        let targets: Vec<String> = output
            .resource_touches()
            .into_iter()
            .filter_map(|touch| {
                touch
                    .revision
                    .filter(|revision| !revision.is_empty())
                    .map(|revision| format!("{}@{}", touch.path, revision))
            })
            .collect();
        if targets.is_empty() {
            return;
        }
        self.edit_attempts.retain(|attempt| {
            !(attempt.tool_name == output.tool_name && attempt.argument_digest == digest)
        });
        self.edit_attempts.push(EditAttemptFact {
            tool_name: output.tool_name.clone(),
            argument_digest: digest,
            targets,
            failure_class: class,
        });
        let excess = self.edit_attempts.len().saturating_sub(MAX_EDIT_ATTEMPTS);
        self.edit_attempts.drain(0..excess);
    }

    /// Whether `call` repeats a provably-equivalent launch failure: same
    /// tool, same argument digest (covers argv0/cwd/env overrides), and
    /// no world-revision advance since the failure. Such a retry resolves
    /// the same program and fails the same way; the runtime refuses it
    /// without dispatch.
    fn duplicate_launch_failure(&self, call: &ToolCall) -> Option<LaunchResolutionFact> {
        if !matches!(call.name.as_str(), "process.run" | "shell.exec") {
            return None;
        }
        let digest = ArgumentDigest::from_json(&call.arguments).to_string();
        self.launch_failures
            .iter()
            .find(|fact| {
                fact.tool_name == call.name
                    && fact.argument_digest == digest
                    && fact.workspace_revision == self.execution.workspace_revision
            })
            .cloned()
    }

    /// Record (or clear) the launch-failure domain for one completed
    /// process/shell call. A success consumes the attempt: the world or
    /// environment moved enough for the same arguments to resolve now.
    fn record_launch_failure(&mut self, output: &ToolOutput, digest: &ArgumentDigest) {
        if !matches!(output.tool_name.as_str(), "process.run" | "shell.exec") {
            return;
        }
        let digest = digest.to_string();
        if output.ok {
            self.launch_failures.retain(|fact| {
                !(fact.tool_name == output.tool_name && fact.argument_digest == digest)
            });
            return;
        }
        // 只有可证等价域（程序解析）入账；超时/退出码等非确定失败
        // 永不硬拒绝，只走收敛债务。
        if output.failure_domain() != agent_contracts::ToolFailureDomain::ExecutableResolution {
            return;
        }
        let Some(argv0) = output
            .metadata
            .get("argv0")
            .and_then(|value| value.as_str())
            .filter(|argv0| !argv0.is_empty())
            .map(str::to_owned)
        else {
            return;
        };
        let Some(class) = output.failure_class() else {
            return;
        };
        self.launch_failures
            .retain(|fact| !(fact.tool_name == output.tool_name && fact.argument_digest == digest));
        self.launch_failures.push(LaunchResolutionFact {
            tool_name: output.tool_name.clone(),
            argument_digest: digest,
            argv0,
            workspace_revision: self.execution.workspace_revision,
            failure_class: class,
        });
        let excess = self.launch_failures.len().saturating_sub(MAX_EDIT_ATTEMPTS);
        self.launch_failures.drain(0..excess);
    }

    /// 把成功观察到的正文记入当轮缓存。唯一正文来源
    /// 是 fs.read 或经过 Core 提交确认的完整正文描述。
    /// 普通 patch echo 不构成 exact body。失效规则：Known mutation 使被触 path
    /// 失效；Unknown mutation 全部作废。
    ///
    /// 同时保存这次读取真实暴露的范围与完整性：缓存只证明「这些行被
    /// 读过」，不证明「整个文件已可见」（F01）。
    fn record_protocol_body(&mut self, output: &ToolOutput) {
        if output.tool_name == "fs.read"
            && output
                .metadata
                .get("path")
                .and_then(serde_json::Value::as_str)
                .is_none_or(|path| !agent_contracts::resource_path_has_exact_identity(path))
        {
            return;
        }
        let facts = output.native_execution_facts();
        let touches = facts
            .as_ref()
            .map(|facts| facts.resource_touches().to_vec())
            .unwrap_or_else(|| output.resource_touches());
        let footprint = facts
            .as_ref()
            .map(|facts| facts.mutation_footprint(output.ok, output.may_mutate_workspace()))
            .unwrap_or_else(|| output.mutation_footprint());
        match footprint {
            agent_contracts::MutationFootprint::Unknown => {
                // Unknown 只挂起不删除——字节保留、资格
                // 冻结；BeforeModel 重验证同身份后可再次回注。
                self.protocol_bodies.suspend_all();
            }
            agent_contracts::MutationFootprint::Known(mutated) => {
                for touch in mutated {
                    self.protocol_bodies.invalidate_path(&touch.path);
                }
            }
            agent_contracts::MutationFootprint::None => {}
        }
        if !output.ok {
            return;
        }
        if output.tool_name != "fs.read" {
            if let Some(facts) = facts.as_ref() {
                for body in agent_contracts::observed_file_bodies(output, facts) {
                    if let Some(text) = body.restoration_body(&output.model_content) {
                        self.protocol_bodies.record(
                            &body.path,
                            &body.revision,
                            &text,
                            Some(body.window()),
                        );
                    }
                }
            }
            return;
        }
        let Some(touch) = touches.first() else {
            return;
        };
        let Some(digest) = touch.revision.clone().filter(|digest| !digest.is_empty()) else {
            return;
        };
        let window = crate::prompt::file_read_window_from_output(output, touch);
        self.protocol_bodies
            .record(&touch.path, &digest, &output.model_content, window);
    }
}

#[cfg(test)]
mod edit_attempt_tests {
    use super::*;
    use agent_contracts::ToolFailureClass;

    pub(super) fn turn_with_fact(
        path: &str,
        digest: &str,
        freshness: ResourceFreshness,
    ) -> ActiveTurn {
        let mut turn = ActiveTurn {
            initial_handoff: false,
            background_roll_seen: false,
            autonomous_deadline: None,
            autonomous_report: None,
            autonomous_review_pending: false,
            autonomous_read_review: None,
            autonomous_continue_cursor: None,
            autonomous_negative_cursor: None,
            pressure_gc_passes: 0,
            last_pressure_gc_round: 0,
            turn_id: TurnId::new(),
            turn_frame: TurnFrame::new("edit the file"),
            prior_user_directives: Vec::new(),
            nonempty_reply_emitted: false,
            context_ingested_steps: 0,
            model_round: 1,
            exhausted_grant_denials: HashMap::new(),
            pending_tools: VecDeque::new(),
            deferred_context_collect: false,
            pending_loaded_tools: Vec::new(),
            directive_loaded_tools: Vec::new(),
            result_delivery_tools: Vec::new(),
            action_batch: None,
            tool_surface: None,
            model_finalization: None,
            suite_reply_basis: None,
            reply_evidence: Default::default(),
            earlier_named_task_notes: Vec::new(),
            staged_project_revision: None,
            staged_investigations: None,
            investigation_only: Vec::new(),
            view_usage: Default::default(),
            turn_state: TurnState::Running,
            op: None,
            execution: ExecutionState::default(),
            edit_attempts: Vec::new(),
            launch_failures: Vec::new(),
            protocol_bodies: crate::execution::body_cache::ProtocolBodyCache::default(),
            project_recall: Default::default(),
            revalidate_entry: false,
            workspace_observation: None,
            round_snapshot: None,
            pending_completion: None,
            opportunity_lease: None,
            recovery_surface_request: None,
            applied_input: None,
            input_consumed: false,
            structurally_empty_retries: 0,
            pending_scope_closes: VecDeque::new(),
            evidence_review: Default::default(),
            research: Default::default(),
        };
        turn.execution
            .checked_files
            .push(crate::execution::ResourceFact {
                path: path.into(),
                digest: digest.into(),
                freshness,
                turn: 1,
                provenance: crate::execution::ResourceProvenance::Read,
                kind: crate::execution::ResourceFactKind::FileBody,
            });
        turn
    }

    #[test]
    fn failed_opaque_execution_suspends_cached_body_until_revalidation() {
        let mut turn = turn_with_fact("a.rs", "v1", ResourceFreshness::Fresh);
        turn.protocol_bodies
            .record("a.rs", "v1", "exact body", None);
        let failed = ToolOutput {
            call_id: "failed-child".into(),
            tool_name: "process.run".into(),
            ok: false,
            summary: "failed after possible writes".into(),
            model_content: "failure".into(),
            artifact_ref: None,
            metadata: serde_json::json!({}),
        }
        .with_native_execution_facts(
            agent_contracts::ToolExecutionFacts::empty().with_mutation_bound(true),
        );
        turn.record_protocol_body(&failed);
        assert!(turn.protocol_bodies.eligible_rows(&[]).is_empty());
        assert_eq!(
            turn.protocol_bodies
                .eligible_rows(&[("a.rs".into(), "v1".into())])
                .len(),
            1
        );
        assert!(
            turn.protocol_bodies
                .eligible_rows(&[("a.rs".into(), "v2".into())])
                .is_empty()
        );
    }

    fn refused_output(path: &str, revision: &str, class: ToolFailureClass) -> ToolOutput {
        ToolOutput {
            call_id: "c".into(),
            tool_name: "edit.replace".into(),
            ok: false,
            summary: "refused".into(),
            model_content: "refused".into(),
            artifact_ref: None,
            metadata: serde_json::json!({
                "path": path,
                "revision": revision,
                "failure_class": class.as_str(),
            }),
        }
    }

    fn edit_call(arguments: serde_json::Value) -> ToolCall {
        ToolCall {
            id: "c".into(),
            name: "edit.replace".into(),
            arguments,
        }
    }

    #[test]
    fn identical_retry_against_unchanged_facts_is_a_duplicate() {
        let args = serde_json::json!({"path": "src/a.rs", "old": "x", "new": "y"});
        let call = edit_call(args.clone());
        let mut turn = turn_with_fact("src/a.rs", "rev1", ResourceFreshness::Fresh);
        assert!(
            turn.duplicate_edit_attempt(&call).is_none(),
            "no recorded attempt yet"
        );

        turn.record_edit_attempt(
            &refused_output("src/a.rs", "rev1", ToolFailureClass::NoExactMatch),
            &ArgumentDigest::from_json(&args),
        );
        assert!(
            turn.duplicate_edit_attempt(&call).is_some(),
            "identical arguments against an unchanged Fresh fact is a duplicate"
        );

        // Different arguments: the model changed strategy — dispatch.
        let mut changed_args = args.clone();
        changed_args["new"] = serde_json::json!("z");
        assert!(
            turn.duplicate_edit_attempt(&edit_call(changed_args))
                .is_none()
        );

        // The file moved on: the retry would see different content.
        turn.execution.checked_files[0].digest = "rev2".into();
        assert!(turn.duplicate_edit_attempt(&call).is_none());

        // The fact identity is unproven (NeedsRevalidation): fail open.
        turn.execution.checked_files[0].digest = "rev1".into();
        turn.execution.checked_files[0].freshness = ResourceFreshness::NeedsRevalidation;
        assert!(turn.duplicate_edit_attempt(&call).is_none());
    }

    #[test]
    fn a_later_success_consumes_the_attempt() {
        let args = serde_json::json!({"path": "src/a.rs", "old": "x", "new": "y"});
        let digest = ArgumentDigest::from_json(&args);
        let mut turn = turn_with_fact("src/a.rs", "rev1", ResourceFreshness::Fresh);
        turn.record_edit_attempt(
            &refused_output("src/a.rs", "rev1", ToolFailureClass::StaleRevision),
            &digest,
        );
        assert!(
            turn.duplicate_edit_attempt(&edit_call(args.clone()))
                .is_some()
        );
        // The same arguments now succeed (the world moved enough): the
        // attempt is consumed so a later retry dispatches again.
        let mut success = refused_output("src/a.rs", "rev1", ToolFailureClass::StaleRevision);
        success.ok = true;
        turn.record_edit_attempt(&success, &digest);
        assert!(turn.duplicate_edit_attempt(&edit_call(args)).is_none());
    }

    #[test]
    fn non_dedupable_failures_and_tools_stay_out_of_the_ledger() {
        let mut turn = turn_with_fact("src/a.rs", "rev1", ResourceFreshness::Fresh);
        let args = serde_json::json!({"path": "src/a.rs", "old": "x", "new": "y"});
        let digest = ArgumentDigest::from_json(&args);
        // A process failure never enters the ledger.
        let mut process_failure =
            refused_output("src/a.rs", "rev1", ToolFailureClass::NoExactMatch);
        process_failure.tool_name = "shell.exec".into();
        process_failure.metadata = serde_json::json!({
            "command": "cargo test",
            "failure_class": "process_exit",
        });
        turn.record_edit_attempt(&process_failure, &digest);
        assert!(turn.edit_attempts.is_empty());
        // An edit failure without a stamped revision cannot be proven
        // deterministic: no ledger entry.
        let mut no_revision = refused_output("src/a.rs", "", ToolFailureClass::NoExactMatch);
        no_revision
            .metadata
            .as_object_mut()
            .unwrap()
            .remove("revision");
        turn.record_edit_attempt(&no_revision, &digest);
        assert!(turn.edit_attempts.is_empty());
    }

    // ---- 程序解析重试域（可证等价才硬拒绝）----

    fn launch_failure(argv0: &str, class: ToolFailureClass) -> ToolOutput {
        ToolOutput {
            call_id: "c".into(),
            tool_name: "process.run".into(),
            ok: false,
            summary: format!("program `{argv0}` was not found"),
            model_content: String::new(),
            artifact_ref: None,
            metadata: serde_json::json!({
                "argv": [argv0],
                "cwd": ".",
                "argv0": argv0,
                "failure_class": class.as_str(),
            }),
        }
    }

    fn launch_call(arguments: serde_json::Value) -> ToolCall {
        ToolCall {
            id: "c2".into(),
            name: "process.run".into(),
            arguments,
        }
    }

    #[test]
    fn identical_launch_retry_at_unchanged_revision_is_provably_equivalent() {
        let args = serde_json::json!({"argv": ["protocol_tests.exe"], "cwd": "."});
        let call = launch_call(args.clone());
        let mut turn = turn_with_fact("src/a.rs", "rev1", ResourceFreshness::Fresh);
        assert!(turn.duplicate_launch_failure(&call).is_none());

        turn.record_launch_failure(
            &launch_failure("protocol_tests.exe", ToolFailureClass::PathNotFound),
            &ArgumentDigest::from_json(&args),
        );
        assert!(
            turn.duplicate_launch_failure(&call).is_some(),
            "same argv/cwd + unchanged world revision is a provable retry"
        );

        // 世界推进（例如刚完成一次构建）：结论可能改变，必须放行。
        turn.execution.workspace_revision += 1;
        assert!(turn.duplicate_launch_failure(&call).is_none());
    }

    #[test]
    fn launch_success_consumes_the_resolution_fact() {
        let args = serde_json::json!({"argv": ["app.exe"], "cwd": "."});
        let digest = ArgumentDigest::from_json(&args);
        let mut turn = turn_with_fact("src/a.rs", "rev1", ResourceFreshness::Fresh);
        turn.record_launch_failure(
            &launch_failure("app.exe", ToolFailureClass::PathNotFound),
            &digest,
        );
        assert!(
            turn.duplicate_launch_failure(&launch_call(args.clone()))
                .is_some()
        );

        let mut success = launch_failure("app.exe", ToolFailureClass::PathNotFound);
        success.ok = true;
        success.metadata["exit_code"] = serde_json::json!(0);
        turn.record_launch_failure(&success, &digest);
        assert!(turn.duplicate_launch_failure(&launch_call(args)).is_none());
    }

    #[test]
    fn non_deterministic_and_non_process_failures_stay_out_of_the_launch_ledger() {
        let mut turn = turn_with_fact("src/a.rs", "rev1", ResourceFreshness::Fresh);
        // 退出码失败属于非确定域：重试结果不可证，永不硬拒绝。
        turn.record_launch_failure(
            &launch_failure("cargo", ToolFailureClass::ProcessExit),
            &ArgumentDigest::from_json(&serde_json::json!({"argv": ["cargo"]})),
        );
        // 文件工具的 PathNotFound 是资源路径域，不是程序解析。
        let mut fs_miss = launch_failure("missing.txt", ToolFailureClass::PathNotFound);
        fs_miss.tool_name = "fs.read".into();
        turn.record_launch_failure(
            &fs_miss,
            &ArgumentDigest::from_json(&serde_json::json!({"path": "missing.txt"})),
        );
        assert!(turn.launch_failures.is_empty());
    }
}

/// The commit lifecycle of a turn. `ModelFinished` means the model has
/// answered but the runtime has not persisted this turn yet; only after
/// every mandatory state write succeeds does the turn reach `Committed`
/// and `TurnCompleted` is emitted. A turn that fails mid-commit is dropped
/// and `RecoveryRequired` is journaled — "the model answered" and "the
/// runtime durably committed this turn" are two different facts, and the
/// latter is the only one that completes a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnState {
    /// The turn is executing (model round or tool loop in flight).
    Running,
    /// The model produced its final message; finalization has not started.
    ModelFinished,
    /// Finalization is writing the mandatory state (ingest/maintain/GC).
    Committing,
    /// Every mandatory state write succeeded; the turn is durable.
    Committed,
}

/// Which mandatory finalization step failed, so the journaled
/// `TurnCommitFailed` names the exact place recovery must look at.
#[derive(Debug, Clone, Copy)]
enum TurnCommitPhase {
    ToolObservationIngest,
    AfterToolMaintain,
    AfterToolMaintainedEvent,
    AssistantMessageArtifact,
    AssistantMessageIngest,
    AssistantMessageEvent,
    AfterModelMaintain,
    AfterModelMaintainedEvent,
    Gc,
    GcEvent,
    TurnCompletedEvent,
}

impl TurnCommitPhase {
    fn as_str(self) -> &'static str {
        match self {
            TurnCommitPhase::ToolObservationIngest => "tool_observation_ingest",
            TurnCommitPhase::AfterToolMaintain => "after_tool_maintain",
            TurnCommitPhase::AfterToolMaintainedEvent => "after_tool_maintained_event",
            TurnCommitPhase::AssistantMessageArtifact => "assistant_message_artifact",
            TurnCommitPhase::AssistantMessageIngest => "assistant_message_ingest",
            TurnCommitPhase::AssistantMessageEvent => "assistant_message_event",
            TurnCommitPhase::AfterModelMaintain => "after_model_maintain",
            TurnCommitPhase::AfterModelMaintainedEvent => "after_model_maintained_event",
            TurnCommitPhase::Gc => "gc",
            TurnCommitPhase::GcEvent => "gc_event",
            TurnCommitPhase::TurnCompletedEvent => "turn_completed_event",
        }
    }
}

/// What a spawned operation reports when it finishes.
pub(crate) struct OperationCompletion {
    operation: OperationResult,
    kind: OpKind,
    /// Dispatch role survives the active turn reaching its cancellation
    /// barrier before the worker returns usage.
    model_role: Option<agent_contracts::ModelCallRole>,
    malformed_model_tool_call: bool,
    /// A staged side effect the tool prepared but did not apply. The actor
    /// commits it only after the generation fence passes; a stale operation
    /// must roll it back so the effect never lands (tool computation is
    /// separate from side-effect commit).
    effect: Option<Box<dyn Effect>>,
    /// The short-lived authority lease minted for this operation's side
    /// effect (ACI v2 §6). The actor validates it again at commit time —
    /// operation generation must match and the lease must not have expired
    /// — before any staged effect lands; a refused lease rolls the effect
    /// back and reports a failed tool result.
    lease: Option<AuthorityLease>,
    /// Core-assigned identity of a prepared world mutation, if any.
    effect_id: Option<EffectId>,
    /// Digest Core admitted for this tool operation.
    argument_digest: Option<ArgumentDigest>,
    /// Host purpose plus Runtime task relevance captured before dispatch.
    /// Output metadata cannot modify this after the operation runs.
    attribution: Option<RuntimeExecutionAttribution>,
    /// Original call retained only for exact verification. Runtime recomputes
    /// host identity after execution and records a reusable PASS only when the
    /// pre/post identities match; external changes during a verifier cannot
    /// manufacture a receipt for a mixed world.
    verification_call: Option<ToolCall>,
    /// Exact Core operation identity for tool cancellation/late-result
    /// terminalization. Model operations do not enter this registry.
    tool_identity: Option<ToolOperationIdentity>,
    /// Core keeps a dispatched non-effect operation in `Executing` until
    /// Runtime admits its result after the current-turn fence. Refusals and
    /// prepared effects are terminalized through their own paths.
    value_completion_pending: bool,
    /// Core detected unresolved preparation cleanup while executing the tool.
    /// This is trusted, bounded, and always fences later mutation.
    recovery_required: Option<String>,
    /// A runtime directive (context control) the tool attached to its
    /// output. Executed at commit time, right after the effect — so a
    /// "manual collect now" is actually now, not at turn end.
    directive: Option<RuntimeDirective>,
    /// Whether the result persists as a long-term observation at turn end.
    /// Engine-query results (context search/inspect/fetch) are transient:
    /// they must not duplicate fetched evidence under a new id.
    disposition: ToolResultDisposition,
    /// Exact final context projection associated with a model operation.
    /// Committed only after a non-stale successful ModelOutput; tool,
    /// failed and cancelled operations carry/commit none.
    context_ack: Option<ContextConsumptionAck>,
    /// W04: the engine's maintenance report (or its failure) for a
    /// `OpKind::Maintenance` completion. Its parked actor phase resumes
    /// after the generation fence passes.
    maintenance: Option<AgentResult<agent_contracts::ContextMaintenanceReport>>,
    /// EXEC-1: the engine's materialization preview (or its failure) for a
    /// `OpKind::Materialize` completion. Resumes the parked round tail only
    /// after the generation fence passes; a stale preview is dropped —
    /// nothing was consumed.
    materialization: Option<AgentResult<agent_contracts::MaterializedContext>>,
    /// EXEC-7 (R2-08): the boundary work result for a `OpKind::Gc`
    /// completion, dispatched against the parked `gc_work` continuation
    /// instead of the turn fence.
    gc: Option<maintenance::GcOutcome>,
    /// Receipt from the same admitted tool after asynchronous note I/O.
    task_note_write: Option<Box<AgentResult<task_notes::NoteChange>>>,
}

/// Actor-side restore data that cannot be published until the host has
/// applied the independent capability plane. Keeping the bounded event
/// fields here makes the interval explicit: while this value exists the
/// actor stays behind `recovery_required` and accepts no normal mutation.
struct PendingRestore {
    restore_id: u64,
    checkpoint_version: u32,
    restored_run_id: RunId,
    source_event_cover_seq: Option<u64>,
    focus_revision: RestoreRevision,
    surface_revision: RestoreRevision,
    rebased_tasks: usize,
    rebased_task_sample: Vec<TaskId>,
    /// EXEC-6 (R2-02): the predecessor runs the RESTORED checkpoint's own
    /// typed fields still name through canonical sealed locators — captured
    /// while the decoded checkpoint is at hand, so finalization never needs
    /// to re-read or scan any payload.
    protected_runs: Vec<RunId>,
    /// Unique typed references beyond the bounded admission candidate set.
    omitted_protected_runs: usize,
}

/// Latest final-packed mandatory-context result for the active task. The
/// root digest ignores TaskAnchor's record revision: receipt/progress-only
/// CAS updates do not change what material must be present, while any actual
/// PromptRequired claim change produces a new digest and invalidates this
/// observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ContextRequirementObservation {
    task_id: TaskId,
    anchor_revision: u64,
    root_digest: ContentDigest,
    required_misses: u32,
}

fn context_requirement_root_digest(
    mut roots: Vec<agent_contracts::AnchorRootClaim>,
) -> ContentDigest {
    roots.retain(|claim| claim.strength.requires_prompt());
    // Record revisions move for receipt/progress-only CAS updates. They
    // remain provenance on miss rows, but are not requirement identity.
    for root in &mut roots {
        root.anchor_revision = 0;
    }
    let bytes = serde_json::to_vec(&roots).expect("anchor root claims are infallibly serializable");
    ContentDigest::sha256_bytes(&bytes)
}

fn observed_context_requirement_misses(
    basis: ContextRequirementObservation,
    observed: Option<ContextRequirementObservation>,
    has_prompt_required_roots: bool,
) -> u32 {
    match observed {
        Some(observed)
            if observed.task_id == basis.task_id && observed.root_digest == basis.root_digest =>
        {
            if observed.anchor_revision > basis.anchor_revision {
                // Actor-local revisions must not move backwards. Treat an
                // impossible reverse basis as unknown rather than reusing a
                // future observation.
                1
            } else {
                observed.required_misses
            }
        }
        // The PromptRequired set moved after the last model frame. Force
        // another materialization before accepting a model proposal.
        _ if has_prompt_required_roots => 1,
        _ => 0,
    }
}

#[cfg(test)]
mod context_requirement_observation_tests {
    use super::*;

    fn claim(item_ref: &str, anchor_revision: u64) -> agent_contracts::AnchorRootClaim {
        agent_contracts::AnchorRootClaim {
            item_ref: item_ref.into(),
            strength: agent_contracts::AnchorRootStrength::PromptRequired,
            source_field_id: "evidence_refs".into(),
            anchor_revision,
            reason: agent_contracts::RootReason::CompletionEvidence,
        }
    }

    #[test]
    fn receipt_only_revision_keeps_miss_but_root_change_stales_it() {
        let task_id = TaskId::new();
        let observed = ContextRequirementObservation {
            task_id,
            anchor_revision: 7,
            root_digest: context_requirement_root_digest(vec![claim("context://run/a", 7)]),
            required_misses: 3,
        };
        let receipt_only_basis = ContextRequirementObservation {
            task_id,
            anchor_revision: 8,
            root_digest: context_requirement_root_digest(vec![claim("context://run/a", 8)]),
            required_misses: 0,
        };
        assert_eq!(
            observed_context_requirement_misses(receipt_only_basis, Some(observed), true),
            3,
            "receipt/progress CAS must not clear an unresolved hard miss"
        );

        let changed_root_basis = ContextRequirementObservation {
            root_digest: context_requirement_root_digest(vec![claim("context://run/b", 9)]),
            anchor_revision: 9,
            ..receipt_only_basis
        };
        assert_eq!(
            observed_context_requirement_misses(changed_root_basis, Some(observed), true),
            1,
            "a changed required root needs a fresh materialization"
        );
    }
}

/// Mutable runtime state, owned exclusively by the actor loop. Callers never
/// touch it: everything goes through `RuntimeCommand`.
#[derive(Default)]
struct ActorState {
    /// Host configuration and the Actor-owned debit high-waters.
    autonomous_policy: Option<crate::AutonomousExecutionPolicy>,
    /// Immutable host execution target, independent of Task completion authority.
    autonomous_require_verified_completion: bool,
    autonomous_transport_recovery_limit: u8,
    retain_settled_probe_failures: bool,
    work_task_defaults: Option<crate::WorkTaskDefaults>,
    autonomous_budgets: HashMap<TaskId, crate::autonomy::AutonomousRunBudget>,
    autonomous_recovery_blocks: HashMap<TaskId, crate::autonomy::AutonomousRecoveryView>,
    /// Immutable journal identity cached once, avoiding a state digest on
    /// every durable decision. Restore independently verifies the Core prefix.
    autonomous_budget_journal: Option<agent_contracts::AuthorityJournalId>,
    /// Explicit local operator permission, scoped to the checkpoint's active Task.
    autonomous_resume_with_unknown_usage: Option<TaskId>,
    autonomous_resume_with_model_change: Option<TaskId>,
    /// Local host policy, not checkpoint/task truth or a model directive.
    durable_turn_admission: bool,
    /// Admission tail parked behind an existing idle boundary owner.
    pending_directive_admission: Option<maintenance::PendingDirectiveAdmission>,
    /// One deferred completion awaiting its background host proof refresh.
    /// Cancelled with the turn, aborted on shutdown, and re-fenced against
    /// turn identity + generation when the verifier finishes.
    pending_proof_refresh: Option<turn::PendingProofRefresh>,
    /// Process-local startup gate. A durable startup marker must commit before
    /// any command can create task/context/model state. Startup failure is
    /// terminal for this actor: retrying in place could let a later marker
    /// sweep a partially appended prefix into replay truth.
    lifecycle: ActorLifecycle,
    /// Focus epoch. Bumped on every accepted turn, focus change and cancel;
    /// operations tagged with an older generation are stale.
    generation: u64,
    /// Runtime-owned revision of the active focus input used to explain the
    /// source of a derived round surface. This is independent of the
    /// operation generation fence above.
    focus_revision: u64,
    /// Last issued immutable round-surface identity. Persisted in the
    /// runtime checkpoint so restore never reuses a revision.
    last_surface_revision: u64,
    /// The task the runtime believes is current (updated by `set_focus`).
    task_id: Option<TaskId>,
    /// Long-lived task records; focus is attention inside the current task.
    tasks: TaskManager,
    /// Per-process CAS high-water marks survive live restore even when an
    /// older checkpoint temporarily removes a task. Old actor handles cannot
    /// exist after a process restart, so this fence is intentionally not
    /// checkpoint authority.
    task_requirement_high_water: HashMap<TaskId, u64>,
    /// Process-local CAS floor for user-source management, independent of
    /// execution evidence. A scalar survives task hot eviction without
    /// retaining an unbounded history of completed TaskIds. None marks a
    /// fresh actor whose first cold checkpoint keeps its saved revisions.
    user_direction_management_high_water: Option<u64>,
    /// The runtime can no longer prove that ordinary mutation has a safe
    /// base: for example, a context rollback failed, a mandatory audit gap
    /// opened, or an effect was applied without a durable/knowable outcome.
    /// No later command mutation is accepted until the process is recovered
    /// from a known-good RuntimeCheckpoint.
    recovery_required: bool,
    /// Persisted effect-acknowledgement debts restored from the checkpoint
    /// (or recorded live). Each entry re-fences mutation until it is
    /// reconciled against the broker journal's durable truth; a checkpoint
    /// capture refuses more than `MAX_CHECKPOINT_ACK_DEBTS` entries.
    unresolved_ack_debts: Vec<EffectAckDebt>,
    /// A full restore whose actor-owned planes are installed but whose host
    /// capability plane and durable commit record are not yet finalized.
    pending_restore: Option<PendingRestore>,
    /// EXEC-6 (R2-02): bounded, re-obtainable facts about the current run's
    /// restoration evidence — the predecessor runs whose sealed references
    /// could NOT be admitted into this run's artifact lineage. Empty is a
    /// complete result only when restore_evidence_omitted_runs is also zero.
    /// Surfaced on the typed status snapshot; a fire-once event alone is not
    /// a queryable fact.
    restore_evidence_degraded: Vec<String>,
    /// Typed references omitted before lineage admission; an empty named
    /// degradation set is not complete when this count is nonzero.
    restore_evidence_omitted_runs: usize,
    /// The runtime's view of the current scope (filled once the context
    /// engine exposes its scope tree through the contract).
    scope_id: Option<ScopeId>,
    /// The tool call currently executing, if any. The active-call policy
    /// reads this at the BeforeModel safe point so the round that consumes
    /// a tool's result still offers the tool.
    active_tool: Option<String>,
    turn: Option<ActiveTurn>,
    /// One parked continuation on the existing operation lane. Its task
    /// must stop before cancellation restores context or admits new work.
    maintenance: Option<maintenance::PendingMaintenance>,
    /// EXEC-1: the parked round plan waiting for a spawned materialization.
    /// Held separately from `turn.op` so the completion can resume exactly
    /// this round's prepared tail; cancellation joins the task before any
    /// new state is admitted.
    materialization: Option<maintenance::PendingMaterialization>,
    revalidation: Option<revalidation::PendingRevalidation>,
    /// EXEC-7 (R2-08): one parked boundary operation (full GC, completion
    /// storage boundary, or checkpoint maintenance) and the continuation
    /// that resumes the interrupted commit tail. Turn-scoped work also owns
    /// the turn's `InFlightOp`; idle work (completion boundary, checkpoint
    /// maintenance) runs without a turn and is joined by shutdown.
    gc_work: Option<maintenance::PendingGc>,
    /// A failed-turn safe-point tail waiting behind an older idle boundary.
    /// Keeping this separate from `gc_work` preserves the older operation's
    /// ownership while allowing the actor loop to continue serving control
    /// commands.
    pending_failed_turn_checkpoint: Option<maintenance::PendingFailedTurnCheckpoint>,
    /// The actor's own operation-completion channel handle, stored at run
    /// entry so internal paths can spawn boundary work without threading
    /// the sender through every signature.
    op_tx: Option<mpsc::Sender<OperationCompletion>>,
    /// EXEC-7 (R2-08): a safe-point checkpoint whose Checkpoint-trigger
    /// maintenance runs as a spawned prepare task. The frozen debt and the
    /// allocated sequence live here until the barrier (`await_pending_checkpoint`)
    /// or the settled-batch pump lands the prepare and hands the bytes to
    /// the in-flight write — the synchronous durability protocol keeps every
    /// barrier observable exactly as before, while the actor's command
    /// branch stays free during a slow engine.
    checkpoint_prepare: Option<safepoint::PendingCheckpointPrepare>,
    /// CTX-8 接线 (R3-08): the engine's store-outage backpressure, observed
    /// at the latest boundary pass (turn-final, completion boundary, or
    /// explicit collect). `Some(false)` = the last pass ran clean;
    /// `Some(true)` = the store is failing and NEW body production is
    /// throttled; `None` = no pass has run yet.
    store_backpressure: Option<crate::work::StoreBackpressure>,
    /// EXEC-8 (R2-09): this run plus the runs it restored from, oldest
    /// registration first — cold completion lookups scan each run's durable
    /// journal partition under one bounded window each. Bounded like the
    /// artifact lineage; a restore chain past the cap degrades the lookup
    /// to beyond-window honestly rather than growing unbounded.
    journal_runs: Vec<RunId>,
    /// 上次随 ExecutionFrontier 上报的派生结算标签。进程内记忆，
    /// 不进 checkpoint：标签是重算派生态，checkpoint 不携带决策。
    last_reported_settlement: Option<agent_contracts::SettlementLabel>,
    /// A cancelled tool operation whose completion may still own a prepared
    /// effect. Ordinary mutation waits for this single cleanup result; Stop
    /// drains it with a hard deadline so dropping the actor never silently
    /// replaces explicit rollback.
    pending_tool_cleanup: Option<OperationId>,
    pending_task_note: Option<task_notes::PendingTaskNote>,
    effect_commit: Option<tools::CommitWorker>,
    commit_interrupt: Option<TurnCancellationReason>,
    inbox: steering::Inbox,
    observations: Option<mpsc::Receiver<RuntimeObservation>>,
    // Queue notifications waiting behind an owned Core write. The inbox
    // holds the authoritative receipt independently of this buffer.
    deferred_input_events: Vec<RuntimeInputEnvelope>,
    deferred_input_event_omissions: usize,
    stopping: bool,
    tool_cleanup_deadline: Option<tokio::time::Instant>,
    /// Ref of the most recent assistant-response artifact (raw-evidence
    /// retention): `finalize_turn` records it after persisting the full
    /// final response, and `commit_completion` attaches it to the task's
    /// CompletionRecord so the complete raw output is reachable even when
    /// the model's self-declared artifact list omits it.
    last_assistant_artifact: Option<AssistantArtifactEvidence>,
    /// Per-user-turn discovery search caps. Reset in `start_turn`.
    discovery_budget: DiscoveryTurnBudget,
    /// 周转中最多一条待处理对话（CTX-EVENT-02）。进程内有效，不进 checkpoint。
    pending_user_input: Option<QueuedUserDialogue>,
    /// Bounded process-lifetime work-submission ledger backing the P1
    /// idempotent-retry receipts. Deliberately not checkpoint authority: a
    /// restarted runtime treats old client request ids as unknown, and the
    /// caller must query instead of assuming exactly-once.
    work_submissions: VecDeque<crate::work::WorkSubmissionRecord>,
    /// Coalesced reasons the next settled batch owes a durable resume
    /// checkpoint. Read-only exploration leaves this empty. Freezing a
    /// snapshot MOVES this set into the in-flight write; a reason frozen
    /// there can accrue again (a same-type mutation after the freeze) and
    /// stays in this live set until a LATER snapshot captures it — an
    /// acknowledgement retires only the exact set it froze.
    checkpoint_debt: Vec<crate::checkpoint::CheckpointDebtReason>,
    /// In-flight background checkpoint write plus the snapshot identity it
    /// was captured under and the exact debt set it froze (moved out of
    /// the live set at freeze time), so a durable ack retires only what
    /// this artifact covers while debt accrued after the freeze survives
    /// for the following capture; a failed write restores its frozen set.
    checkpoint_write: Option<self::safepoint::InFlightCheckpoint>,
    /// Last background write ended in `CheckpointWriteFailed` and has not
    /// been followed by a durable one yet.
    checkpoint_write_failed: bool,
    /// When `checkpoint_before_autonomous_effect` already completed before a
    /// `project.memory` write prepared (and acquired the shared OS writer
    /// lock), record `(operation_id, durable_sequence)` so effect commit does
    /// not re-run checkpoint I/O while holding `writer.lock`.
    pre_effect_checkpoint: Option<(OperationId, u64)>,
    /// Actor-owned monotonic allocator for safe-point snapshots. Independent
    /// of task-anchor revisions so same-anchor distinct snapshots and
    /// cross-task switches stay ordered; persisted through the checkpoint
    /// lineage so a restore cannot move it backwards.
    snapshot_sequence: u64,
    /// Durability watermarks for one process segment as snapshot sequences:
    /// the latest frozen snapshot continuation waits on, and the latest
    /// durably acknowledged sequence. Process-local by design — a restored
    /// runtime inherits durability through the loaded checkpoint itself.
    required_sequence: Option<u64>,
    durable_sequence: Option<u64>,
    /// Turn id whose completion-gate refusal was already surfaced, so one
    /// unresolved proposal warns once instead of every round.
    completion_refusal_surfaced_for: Option<TurnId>,
    /// Not checkpointed: a restored/continued model round must materialize
    /// again before its completion proposal can rely on context readiness.
    context_requirement_observation: Option<ContextRequirementObservation>,
    /// COST-7 (R2-11): operations whose cost is already in the account (a
    /// cancellation's unknown row, or a stale completion's usage
    /// supplement). The fence keeps cancel-vs-late-completion and duplicate
    /// arrivals from counting one cost twice; bounded FIFO, process-local,
    /// never checkpoint authority.
    usage_accounted_ops: VecDeque<OperationId>,
    /// W4 (V7): operations whose LATE known usage already supplemented the
    /// cancellation's unknown row, so a duplicate stale cancelled arrival
    /// cannot repeat the supplement. Same bounds and lifetime as the
    /// account fence above.
    usage_supplemented_ops: VecDeque<OperationId>,
    /// Failed account writes survive checkpoint rollback in this live actor.
    /// Only a persisted usage observation for that operation clears a debt.
    usage_audit_failures: Vec<OperationId>,
    usage_audit_overflow: bool,
    /// Bounded, process-local diagnostics only; never checkpoint or task truth.
    cache_diagnostics: agent_contracts::ModelCacheDiagnostics,
}

/// Bounded window for the usage dedupe fence: cancellations and stale
/// completions race within one turn's lifetime, so a small FIFO is enough.
const MAX_USAGE_ACCOUNTED_OPS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ActorLifecycle {
    #[default]
    NotStarted,
    Serving,
    StartFailed,
}

/// 已入账但尚未开转的对话。`input` 是 Queued 信封，`content` 是 ingest 全文。
struct QueuedUserDialogue {
    content: String,
    input: RuntimeInputEnvelope,
}

pub(crate) struct RuntimeActor {
    /// Narrow authority port: events, approval, effect admission/commit,
    /// output, and tool-execution wiring. Component authority objects and
    /// the concrete Core implementation never enter Runtime. Scheduling —
    /// context maintenance, model calls, tool lifecycle — lives on `services`.
    core: Arc<dyn CorePort>,
    /// The scheduling seam: context/model/tool/config operations the actor
    /// triggers. The actor decides every trigger and order; the services
    /// execute the call.
    services: Arc<RuntimeServices>,
    /// Owns the system prompt and Runtime Facts and renders the model input.
    /// The context engine only ever returns structured items.
    assembler: PromptAssembler,
    state: ActorState,
}

impl RuntimeActor {
    pub(crate) fn new(core: Arc<dyn CorePort>, services: Arc<RuntimeServices>) -> Self {
        let recovery_required = matches!(
            core.recovery_status(),
            agent_contracts::AuthorityRecoveryStatus::RecoveryRequired { .. }
        );
        let state = ActorState {
            durable_turn_admission: false,
            pending_directive_admission: None,
            generation: core.current_authority_epoch(),
            recovery_required,
            ..ActorState::default()
        };
        Self {
            assembler: {
                let assembler = PromptAssembler::new(services.system_prompt())
                    .with_layout(services.prompt_layout())
                    .with_goal_outcomes(services.goal_outcomes)
                    .with_context_blocks(services.context_blocks, services.context_choices)
                    .with_answer_review(
                        services.answer_review && services.resource_version_oracle().is_some(),
                    )
                    .with_read_focus(services.natural_focus, services.range_views())
                    .with_stable_optional_order(services.compact_background_reads)
                    .with_verified_file_context(
                        services.verified_file_context
                            && services.resource_version_oracle().is_some(),
                    )
                    .with_compact_carried_headers(
                        services.handoff_reserve
                            && services.independent_handoff
                            && services.handoff_choice,
                    )
                    .with_compact_verification_receipts(services.compact_receipts);
                match services.artifact_workspace() {
                    Some(workspace) => assembler.with_runtime_facts(workspace.runtime_facts()),
                    None => assembler,
                }
            },
            core,
            services,
            state,
        }
    }

    fn refresh_runtime_fact_markers(&mut self) {
        let Some(workspace) = self.services.artifact_workspace() else {
            return;
        };
        self.assembler.refresh_markers(workspace.project_markers());
    }

    fn active_context_requirement_basis(&self) -> Option<ContextRequirementObservation> {
        let task_id = self.state.tasks.active()?;
        let task = self.state.tasks.get(task_id)?;
        Some(ContextRequirementObservation {
            task_id,
            anchor_revision: task.anchor.revision,
            root_digest: context_requirement_root_digest(crate::task::anchor_root_claims(
                &task.anchor,
            )),
            required_misses: 0,
        })
    }

    fn record_context_requirement_observation(&mut self, required_misses: u32) {
        self.state.context_requirement_observation =
            self.active_context_requirement_basis().map(|mut basis| {
                basis.required_misses = required_misses;
                basis
            });
    }

    fn required_context_misses_for_completion(&self) -> u32 {
        let Some(basis) = self.active_context_requirement_basis() else {
            return 0;
        };
        let has_prompt_required_roots = self.state.tasks.get(basis.task_id).is_some_and(|task| {
            crate::task::anchor_root_claims(&task.anchor)
                .iter()
                .any(|claim| claim.strength.requires_prompt())
        });
        observed_context_requirement_misses(
            basis,
            self.state.context_requirement_observation,
            has_prompt_required_roots,
        )
    }

    /// The one actor adapter from mutable runtime state to the pure completion
    /// decision. Callers may supply the exact execution projection whose
    /// frontier they are labeling; commit paths use the live turn/resume.
    fn completion_readiness(
        &self,
        intent: CompletionIntent,
        execution: Option<&crate::execution::ExecutionState>,
    ) -> CompletionReadiness {
        self.completion_readiness_inner(intent, execution, false)
    }

    /// Proposal admission checks semantic authority now but deliberately
    /// defers operation/pending-sibling safety to the settled batch edge.
    /// The proposal changes no task/context plane, so treating sibling work
    /// as an immediate commit would reject the very intent the batch join is
    /// designed to settle conservatively.
    fn completion_proposal_readiness(
        &self,
        execution: Option<&crate::execution::ExecutionState>,
    ) -> CompletionReadiness {
        self.completion_readiness_inner(CompletionIntent::ModelProposal, execution, true)
    }

    fn completion_readiness_inner(
        &self,
        intent: CompletionIntent,
        execution: Option<&crate::execution::ExecutionState>,
        defer_batch_safety: bool,
    ) -> CompletionReadiness {
        let active_task = self
            .state
            .tasks
            .active()
            .and_then(|task_id| self.state.tasks.get(task_id));
        let execution = execution.or_else(|| {
            self.state
                .turn
                .as_ref()
                .map(|turn| &turn.execution)
                .or_else(|| active_task.map(|task| &task.resume))
        });
        let turn = self.state.turn.as_ref();
        derive_completion_readiness_with_probe_policy(
            intent,
            self.state.task_id,
            active_task,
            execution,
            CompletionSafety {
                recovery_required: self.state.recovery_required,
                cancel_cleanup_pending: self.state.pending_tool_cleanup.is_some()
                    || self.proof_cleanup_pending(),
                operation_in_flight: !defer_batch_safety
                    && turn.is_some_and(|turn| turn.op.is_some()),
                pending_tool_work: !defer_batch_safety
                    && turn.is_some_and(|turn| !turn.pending_tools.is_empty()),
                required_context_misses: self.required_context_misses_for_completion(),
            },
            self.services.verification_coverage_declarations(),
            self.state.retain_settled_probe_failures,
        )
    }

    /// Task-aware settlement is the model-proposal decision rendered as a
    /// label; it is not a second predicate.
    fn task_settlement_label(
        &self,
        execution: &crate::execution::ExecutionState,
    ) -> agent_contracts::SettlementLabel {
        use agent_contracts::SettlementLabel;
        let local = execution.settlement();
        let host_criteria = self
            .state
            .task_id
            .and_then(|id| self.state.tasks.get(id))
            .is_some_and(|task| !task.anchor.acceptance_criteria.is_empty());
        if (local == SettlementLabel::VerifiedCurrent
            || host_criteria
            || self.state.retain_settled_probe_failures)
            && self
                .completion_readiness(CompletionIntent::ModelProposal, Some(execution))
                .settled_candidate()
        {
            SettlementLabel::SettledCandidate
        } else {
            local
        }
    }

    /// Run the actor loop until `Stop` or all handles are dropped. Commands
    /// and operation completions are handled concurrently so cancellation
    /// can always be processed while an operation is running.
    pub(crate) async fn run(
        mut self,
        mut rx: mpsc::Receiver<RuntimeCommand>,
        observations: mpsc::Receiver<RuntimeObservation>,
        op_tx: mpsc::Sender<OperationCompletion>,
        mut op_rx: mpsc::Receiver<OperationCompletion>,
        proof_tx: mpsc::Sender<turn::DeferredProofRefresh>,
        mut proof_rx: mpsc::Receiver<turn::DeferredProofRefresh>,
    ) {
        self.state.op_tx = Some(op_tx.clone());
        self.state.observations = Some(observations);
        let mut commands_open = true;
        let mut stop_after_owned_cleanup = false;
        loop {
            let deadline = self.active_execution_deadline();
            let cleanup_deadline = self.state.tool_cleanup_deadline;
            let note_checkpoint = self.task_note_checkpoint_pending();
            let idle_checkpoint = self.state.turn.is_none()
                && self.state.gc_work.is_none()
                && self.checkpoint_work_pending();
            tokio::select! {
                observation = async {
                    self.state.observations.as_mut().expect("observation lane").recv().await
                }, if self.state.observations.is_some() => {
                    match observation {
                        Some(observation) => self.observe(observation),
                        None => self.state.observations = None,
                    }
                }
                result = tools::wait_commit(&mut self.state.effect_commit), if self.state.effect_commit.is_some() => {
                    self.finish_effect_commit(result, &op_tx, &proof_tx).await;
                }
                progress = safepoint::wait_checkpoint_progress(
                    &mut self.state.checkpoint_prepare, &mut self.state.checkpoint_write,
                ), if note_checkpoint || idle_checkpoint => {
                    if note_checkpoint {
                        self.on_task_note_checkpoint(progress, &op_tx, &proof_tx).await;
                    } else {
                        let _ = self.land_checkpoint_progress(progress).await;
                    }
                }
                _ = autonomy::wait_execution_deadline(deadline), if deadline.is_some() => {
                    self.expire_active_execution().await;
                }
                _ = autonomy::wait_execution_deadline(cleanup_deadline), if cleanup_deadline.is_some() => {
                    self.state.tool_cleanup_deadline = None;
                    if let Some(operation_id) = self.state.pending_tool_cleanup {
                        self.require_effect_recovery(format!("tool operation {operation_id} cleanup deadline elapsed without a confirmation")).await;
                    }
                }
                command = rx.recv(), if commands_open => {
                    match command {
                        Some(RuntimeCommand::Stop { reply }) => {
                            let result = self.shutdown(&mut op_rx, &op_tx, proof_tx.clone()).await;
                            let _ = reply.send(result);
                            if self.state.pending_proof_refresh.is_none()
                                && self.state.effect_commit.is_none() && self.state.pending_task_note.is_none()
                                && self.state.gc_work.as_ref().is_none_or(maintenance::PendingGc::cleanup_worker_joined) {
                                return;
                            }
                            stop_after_owned_cleanup = true;
                        }
                        Some(command) => self.process(command, &op_tx).await,
                        // Every caller handle was dropped: the run must still
                        // shut down cleanly (cancel, flush, RunCompleted)
                        // instead of silently returning.
                        None => {
                            let _ = self.shutdown(&mut op_rx, &op_tx, proof_tx.clone()).await;
                            if self.state.pending_proof_refresh.is_none()
                                && self.state.effect_commit.is_none() && self.state.pending_task_note.is_none()
                                && self.state.gc_work.as_ref().is_none_or(maintenance::PendingGc::cleanup_worker_joined) {
                                return;
                            }
                            commands_open = false;
                            stop_after_owned_cleanup = true;
                        }
                    }
                }
                _ = tokio::time::sleep(Duration::from_millis(10)), if stop_after_owned_cleanup && self.state.gc_work.as_ref().is_some_and(maintenance::PendingGc::cleanup_waiting) => {},
                completed = op_rx.recv() => {
                    match completed {
                        Some(completion) => {
                            self.expire_active_execution().await;
                            self.on_operation_completed(completion, &op_tx, &proof_tx)
                                .await;
                        }
                        None => {
                            let _ = self.shutdown(&mut op_rx, &op_tx, proof_tx.clone()).await;
                            return;
                        }
                    }
                }
                resumed = proof_rx.recv() => {
                    match resumed {
                        Some(resumed) => {
                            self.expire_active_execution().await;
                            self.on_proof_refresh_completed(resumed, &op_tx).await;
                            self.drain_queued_user_input(&op_tx).await;
                        }
                        None => {
                            let _ = self
                                .shutdown(&mut op_rx, &op_tx, proof_tx.clone())
                                .await;
                            return;
                        }
                    }
                }
            }
            if stop_after_owned_cleanup {
                if self
                    .state
                    .gc_work
                    .as_ref()
                    .is_some_and(|pending| pending.cleanup_ready())
                {
                    let _ = self.cancel_pending_gc_work().await;
                }
                if self.state.pending_proof_refresh.is_none()
                    && self.state.effect_commit.is_none()
                    && self.state.pending_task_note.is_none()
                    && self.state.gc_work.is_none()
                {
                    let _ = self.shutdown(&mut op_rx, &op_tx, proof_tx.clone()).await;
                    return;
                }
                // The worker stopped, but rollback is unresolved. Stop has
                // already reported RecoveryRequired; retaining that fact
                // must not turn shutdown into an endless join of no work.
                if self.state.pending_proof_refresh.is_none()
                    && self.state.effect_commit.is_none()
                    && self.state.pending_task_note.is_none()
                    && self
                        .state
                        .gc_work
                        .as_ref()
                        .is_some_and(maintenance::PendingGc::cleanup_worker_joined)
                {
                    return;
                }
            }
        }
    }

    /// Ordered teardown for the actor: cancel any in-flight turn, then stop
    /// the kernel (journal flush + `RunCompleted`). The kernel stop result is
    /// returned so a flush failure reaches the caller.
    async fn shutdown(
        &mut self,
        op_rx: &mut mpsc::Receiver<OperationCompletion>,
        op_tx: &mpsc::Sender<OperationCompletion>,
        proof_tx: mpsc::Sender<turn::DeferredProofRefresh>,
    ) -> AgentResult<()> {
        self.state.stopping = true;
        // A run that never crossed its startup marker has no lifecycle to
        // complete. In particular, after a partial startup append/flush
        // failure, calling Core::stop would append `RunCompleted` and retry a
        // flush across the uncommitted startup prefix. Leave that prefix
        // forensic and terminate this actor without further journal writes.
        if self.state.lifecycle != ActorLifecycle::Serving {
            self.state.pending_user_input = None;
            return Ok(());
        }
        self.state.pending_user_input = None;
        // A quick commit already in progress used to finish before Stop
        // could be handled. Preserve that graceful shutdown behavior while
        // bounding a slow maintenance pass. Requested CancelTurn still
        // interrupts immediately through its phase-specific recovery path.
        let commit_deadline = tokio::time::Instant::now() + SHUTDOWN_OPERATION_DRAIN_TIMEOUT;
        if self.state.effect_commit.is_some() || self.input_commit_in_progress() {
            self.state.commit_interrupt = Some(TurnCancellationReason::Shutdown);
        }
        if self.task_note_writing() {
            self.defer_task_note_interrupt(Some(TurnCancellationReason::Shutdown));
        }
        while self.state.effect_commit.is_some()
            || self.input_commit_in_progress()
            || self.task_note_writing()
            || self
                .state
                .turn
                .as_ref()
                .is_some_and(|turn| turn.turn_state == TurnState::Committing)
        {
            let note_checkpoint = self.task_note_checkpoint_pending();
            tokio::select! {
                _ = tokio::time::sleep_until(commit_deadline) => break,
                result = tools::wait_commit(&mut self.state.effect_commit), if self.state.effect_commit.is_some() => {
                    self.finish_effect_commit(result, op_tx, &proof_tx).await;
                }
                progress = safepoint::wait_checkpoint_progress(
                    &mut self.state.checkpoint_prepare, &mut self.state.checkpoint_write,
                ), if note_checkpoint => {
                    self.on_task_note_checkpoint(progress, op_tx, &proof_tx).await;
                }
                completed = op_rx.recv() => {
                    let Some(completion) = completed else { break; };
                    self.on_operation_completed(completion, op_tx, &proof_tx).await;
                }
            }
        }
        let cancel = self
            .cancel_turn(TurnCancellationReason::Shutdown, None)
            .await;
        if self.state.effect_commit.is_some() {
            return Err(AgentError::RecoveryRequired(
                "shutdown is waiting for Core effect settlement".into(),
            ));
        }
        if self.task_note_writing() {
            return Err(AgentError::RecoveryRequired(
                "shutdown is waiting for task note commit confirmation".into(),
            ));
        }
        if self.state.pending_proof_refresh.is_some() {
            return Err(AgentError::RecoveryRequired(
                "shutdown is waiting for trusted proof verifier cleanup confirmation".into(),
            ));
        }
        self.state.pending_user_input = None;
        let cleanup = self
            .drain_cancelled_tool_cleanup(op_rx, op_tx, &proof_tx)
            .await;
        // EXEC-7 (R2-08): an idle boundary operation (completion storage
        // boundary, checkpoint maintenance) must not be killed mid-pass
        // silently. One bounded drain lets it land; a boundary that misses
        // the shutdown window is aborted with its landed deletes staying
        // durable facts — never a claimed rollback.
        let boundary = self
            .drain_gc_work_at_shutdown(op_rx, op_tx, &proof_tx)
            .await;
        // An in-flight safe-point write must land before the kernel stops:
        // killing it mid-write leaves a `.tmp` remnant in the store and the
        // run without its resumable checkpoint. Awaiting here also keeps the
        // `CheckpointDurable` audit event inside this journal flush.
        let mut final_checkpoint = self.await_pending_checkpoint().await;
        if final_checkpoint.is_ok()
            && self.state.checkpoint_write_failed
            && self.checkpoint_store().is_some()
            && !self.state.checkpoint_debt.is_empty()
        {
            // An earlier barrier may already have joined the failed write.
            // Give restored debt one final capture if the store has recovered.
            self.safe_point_resume_commit().await;
            final_checkpoint = self.continuation_durability_gate().await;
        }
        let stop = self.core.stop().await;
        let mut errors = Vec::new();
        if let Err(error) = cancel {
            errors.push(format!("turn cancellation failed: {error}"));
        }
        if let Err(error) = cleanup {
            errors.push(format!("cancelled operation cleanup failed: {error}"));
        }
        if let Err(error) = boundary {
            errors.push(format!("boundary operation drain failed: {error}"));
        }
        if let Err(error) = final_checkpoint {
            errors.push(format!("final safe-point write failed: {error}"));
        }
        if let Err(error) = stop {
            errors.push(format!("runtime stop failed: {error}"));
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(AgentError::RecoveryRequired(errors.join("; ")))
        }
    }

    /// The actor's own completion-channel handle, if a run loop owns this
    /// actor. Direct-call constructions (tests) have none and fall back to
    /// inline boundary execution.
    pub(super) fn op_tx(&self) -> Option<mpsc::Sender<OperationCompletion>> {
        self.state.op_tx.clone()
    }

    async fn drain_cancelled_tool_cleanup(
        &mut self,
        op_rx: &mut mpsc::Receiver<OperationCompletion>,
        op_tx: &mpsc::Sender<OperationCompletion>,
        proof_tx: &mpsc::Sender<turn::DeferredProofRefresh>,
    ) -> AgentResult<()> {
        let Some(target) = self.state.pending_tool_cleanup else {
            return Ok(());
        };
        let deadline = tokio::time::Instant::now() + SHUTDOWN_OPERATION_DRAIN_TIMEOUT;
        while self.state.pending_tool_cleanup == Some(target) {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, op_rx.recv()).await {
                Ok(Some(completion)) => {
                    self.on_operation_completed(completion, op_tx, proof_tx)
                        .await
                }
                Ok(None) | Err(_) => break,
            }
        }
        if self.state.pending_tool_cleanup == Some(target) {
            self.state.recovery_required = true;
            let message = format!(
                "cancelled tool operation {target} did not return for explicit effect cleanup before the shutdown deadline"
            );
            let _ = self
                .core
                .emit_event(RuntimeEvent::Error {
                    message: message.clone(),
                })
                .await;
            let _ = self.core.emit_event(RuntimeEvent::RecoveryRequired).await;
            Err(AgentError::RecoveryRequired(message))
        } else {
            Ok(())
        }
    }
}

/// Start the runtime: obtain the narrow authority port from the services,
/// create the actor task and hand back a cloneable handle. The port is shared
/// with the handle (same event channel and run identity).
pub fn spawn_runtime(services: Arc<RuntimeServices>) -> (RuntimeHandle, JoinHandle<()>) {
    let core = services.core_port();
    let (tx, rx) = mpsc::channel(64);
    let (observe_tx, observe_rx) = mpsc::channel(64);
    let (op_tx, op_rx) = mpsc::channel(16);
    let (proof_tx, proof_rx) = mpsc::channel(8);
    let actor = RuntimeActor::new(core.clone(), services);
    let handle = RuntimeHandle::new(tx, Some(observe_tx), core.event_sender(), core.run_id());
    let task = tokio::spawn(actor.run(rx, observe_rx, op_tx, op_rx, proof_tx, proof_rx));
    (handle, task)
}
