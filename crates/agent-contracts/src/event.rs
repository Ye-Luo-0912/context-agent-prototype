use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::{
    AgentResult, CompactionReason, ContextConsumptionAck, ContextDiagnostics, ContextGcReport,
    ContextMaintenanceReport, ContextMaintenanceTrigger, ContextMaterializationMisses,
    ContextSelection, ContextStateTransition, EffectAckDebt, EffectReconciliation, OperationId,
    OperationSnapshot, RunId, RuntimeFailureClass, RuntimeInputEnvelope, ScopeId, StorageGcReport,
    TaskId, ToolCall, ToolLeaseReconcileReport, ToolOutput, ToolSurfacePlanReport,
    ToolSurfaceRequirement, TurnId,
};

/// Cap on `RuntimeEvent::Pinned` content: a pinned constraint is model-facing
/// event text and shares the anchor text bound of other task-owned strings.
/// Oversized pins are rejected before the engine or the journal sees them.
pub const MAX_PINNED_CONTENT_CHARS: usize = 2_000;

/// Why read-only research stopped without a complete advisory, or withdrew one
/// whose source evidence could no longer be confirmed. These facts contain no
/// provider message, source path, or report text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResearchStopReason {
    /// The parent explicitly requested gaps only and no page was missing.
    ParentPagesVisible,
    /// The child read the explicitly requested lines. No model verdict.
    TargetLinesRead,
    /// The child stopped before all requested lines could be collected.
    CollectionIncomplete,
    MissingWorkspace,
    UnsupportedModel,
    SharedDecisionBudget,
    SharedProviderBudget,
    ChildDecisionLimit,
    InvalidResearchInput,
    ContextPreparationFailed,
    ContextWindowExceeded,
    PreparationTimedOut,
    EmptyResponse,
    NonFinalResponse,
    InvalidReadBatch,
    ReadBatchLimit,
    ReadWorkerFailed,
    ReadTimedOut,
    NoSuccessfulReads {
        failed_reads: usize,
    },
    SourceVersionChanged,
    SourceRevalidationFailed,
    RevalidationTimedOut,
    ModelFailed {
        class: RuntimeFailureClass,
        usage_covers_dispatch: bool,
    },
    TurnInterrupted {
        cancellation: crate::TurnCancellationReason,
    },
}

/// Bounded accounting of duplicate-read advice at the final model boundary.
/// Counts contain no prompt, file body, argv or environment values.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReadExposureFeedbackStats {
    pub candidate_reads: u64,
    pub rendered_rows: u64,
    pub rendered_reads: u64,
    pub revalidated_after_unknown: u64,
    pub withheld_unrevalidated: u64,
    pub withheld_changed: u64,
    pub packing_omitted: bool,
}

/// Identity of the applied user source governing this model decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectiveSource {
    pub task_id: TaskId,
    pub input_id: crate::RuntimeInputId,
    pub revision: u64,
    pub digest: crate::ContentDigest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeEventEnvelope {
    pub run_id: RunId,
    /// Cursor in the durable event journal for this run. Journaled events
    /// advance it exactly once and are therefore contiguous from 1.
    /// `ModelDelta` and `ModelRetrying` are live-only: they repeat the cursor
    /// of the preceding durable event and never consume a durable sequence
    /// number. Live consumers use their turn/operation/generation identity
    /// as the supersession fence, not this cursor as a delivery counter.
    pub seq: u64,
    pub timestamp_ms: u64,
    pub event: RuntimeEvent,
}

/// Old / restored / effective values of one runtime revision across a
/// restore. `effective` is what the live runtime uses after rebase — it
/// never moves backwards, so an old checkpoint cannot alias a surface
/// prepared before the restore.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestoreRevision {
    /// Value the live runtime had before the restore.
    pub old: u64,
    /// Value recorded in the checkpoint.
    pub restored: u64,
    /// Value in effect after the rebase (max of the two, plus the restore
    /// epoch bump where the runtime owns the revision).
    pub effective: u64,
}

/// The runtime transaction whose audit prefix one explicit durable barrier
/// commits. Recovery keys off this marker itself rather than inferring
/// durability from unrelated lifecycle event names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeCommitKind {
    /// Durable marker that opts this run into explicit-barrier replay. It
    /// commits no model turn, but prevents a partially appended first turn
    /// from being mistaken for a legacy `TurnCompleted`-only trace.
    RunStart,
    Turn,
    TaskCompletion,
}

/// Attribution of a successfully committed turn. Optional on legacy barriers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnCommitIdentity {
    pub task_id: TaskId,
    pub turn_id: TurnId,
}

/// Authority split of one task-anchor patch. Autonomous patches touch only
/// host/runtime-ingested fields (interpretation, plan, open loops, completion
/// policy/criteria and refs) and apply without confirmation; boundary patches
/// touch user authority (goal, constraints/waiver) and must clear the approval
/// gate first. Model-routable `task.manage` cannot submit completion authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorPatchKind {
    /// Runtime-evolvable fields only; applied directly, no approval round.
    #[default]
    Autonomous,
    /// Goal / constraints / waiver touched; the patch had to clear the
    /// approval gate before it reached the task table.
    Boundary,
}

/// Runtime decision boundary that caused optional schema leases to be
/// reconciled. This is lifecycle provenance, not a timeout or planning hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolLeaseBoundary {
    /// The first model request for a newly applied user directive. Ephemeral
    /// leases from an aborted/older directive cannot cross this boundary;
    /// explicit loads are re-established only by the new directive's model
    /// decisions.
    DirectiveStart,
    /// A successful model decision consumed the preceding results. Tools the
    /// decision calls are rooted until their results reach the next decision;
    /// the bounded explicit-load cohort may keep its tools rooted across the
    /// rest of the non-empty directive.
    ModelDecision,
}

/// Lifecycle of one bounded, workspace-version-bound negative execution
/// fact. These events contain identities only and are sufficient to audit why
/// a speculative miss was remembered, reused, invalidated or promoted into a
/// task obligation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NegativeFactEventKind {
    #[default]
    Recorded,
    Reused,
    Invalidated,
    Promoted,
    Resolved,
}

/// Lifecycle of one exact verification PASS receipt. A recorded receipt is
/// reusable only while every identity carried by its event remains current;
/// reuse is a no-dispatch terminal tool result, not a synthetic model turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationPassEventKind {
    #[default]
    Recorded,
    Reused,
}

/// How a reused PASS relates to the request it satisfied. `Exact` is the
/// landed same-recipe identity; `DomainEquivalent` marks a sibling recipe
/// from one host-declared coverage class. The domain id is a bounded
/// host-chosen label, never command text.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VerificationPassEquivalence {
    #[default]
    Exact,
    DomainEquivalent {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        domain_id: String,
    },
}

/// Lifecycle of one derived completion-opportunity observation. The
/// opportunity is advisory: it never commits a task by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompletionOpportunityDisposition {
    /// The derivation ran and the task is not closure-ready; `reason`
    /// names the blocking class.
    #[default]
    NotReady,
    /// The opportunity became eligible and Runtime leased `task.complete`
    /// onto the next decision surface.
    Offered,
    /// The model called `task.complete` while (or after) an offer was live.
    Called,
    /// The leased decision ended without calling; the lease is spent.
    Ignored,
    /// The proposal was refused by the acceptance gate.
    Refused,
    /// A typed CompletionRecord was committed for the task.
    Completed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RuntimeEvent {
    RunStarted,
    TaskNoteRecorded {
        task_id: TaskId,
        note_id: String,
        revision: u64,
    },
    /// A presentation-only change to a saved revision. No new claim.
    TaskNoteAttentionChanged {
        task_id: TaskId,
        note_id: String,
        revision: u64,
        attention: crate::TaskNoteAttention,
    },
    /// Operator feedback is audit data, never an approval or a task close.
    GuideReplyReported {
        task_id: TaskId,
        turn_id: TurnId,
        feedback_revision: u64,
        result: crate::ReplyResult,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<crate::GuideFeedbackReason>,
    },
    GuideAssessed {
        task_id: TaskId,
        memory_id: crate::ContentDigest,
        revision: u64,
        verdict: crate::GuideVerdict,
    },
    GuideLearningChanged {
        task_id: TaskId,
        memory_id: crate::ContentDigest,
        revision: u64,
        binding: crate::ContentDigest,
        action: crate::GuideLearningAction,
        visits: u8,
        replies: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trial: Option<crate::GuideTrialEdit>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        method: Option<crate::GuideMethodEdit>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        method_decision: Option<crate::GuideMethodDecision>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        method_control: Option<Box<crate::GuideMethodControl>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        method_review: Option<Box<crate::GuideMethodReview>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        strategy: Option<Box<crate::GuideStrategyEdit>>,
    },
    /// 用户输入入账。`input.lifecycle` 区分 Applied（已 ingest）与
    /// Rejected（忙/非法，未 ingest）。事件名保留兼容；不是“一律成功”。
    UserMessageAccepted {
        #[serde(flatten)]
        input: RuntimeInputEnvelope,
    },
    FocusChanged {
        task_id: TaskId,
        goal: String,
    },
    FocusCleared,
    /// The runtime-owned tool-requirement slice of a Task changed through a
    /// bounded whole-set CAS update. Requirements describe task demand only;
    /// they do not enable capabilities or grant effect authority.
    TaskToolRequirementsChanged {
        task_id: TaskId,
        revision: u64,
        requirements: Vec<ToolSurfaceRequirement>,
    },
    Pinned {
        content: String,
    },
    ContextPrepared {
        diagnostics: ContextDiagnostics,
        #[serde(default)]
        selected: Vec<ContextSelection>,
        /// Engine materialization latency in milliseconds (the engine's
        /// own `materialize` call, not the runtime's later rendering
        /// overhead). Default preserves old wire/checkpoint rows.
        #[serde(default)]
        materialize_ms: u64,
    },
    /// A plain final was retained as assistant history and the same live
    /// turn is taking another bounded decision. No new user input is minted.
    AutonomousExecutionReviewed {
        task_id: TaskId,
        turn_id: TurnId,
        review: u8,
        review_limit: u8,
        decisions_used: usize,
    },
    /// An explicit, current Continue claim retained a final as history and
    /// continued this live turn. It consumes no unclassified-final repair
    /// allowance and never refills the decision/time budget.
    AutonomousExecutionContinued {
        task_id: TaskId,
        turn_id: TurnId,
        decisions_used: usize,
        decision_limit: usize,
    },
    /// A run/turn stop, separate from durable TaskCompleted and Core recovery.
    AutonomousExecutionStopped {
        task_id: TaskId,
        turn_id: TurnId,
        reason: crate::AutonomousStopReason,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_report: Option<Box<crate::ExecutionDispositionReport>>,
        decisions_used: usize,
        decision_limit: usize,
        reviews_used: u8,
    },
    /// Durable observed usage for one exact autonomous dispatch. This marks
    /// accounting only. A recovered actor never reapplies the model output.
    AutonomousDispatchAccounted {
        task_id: TaskId,
        turn_id: TurnId,
        operation_id: OperationId,
        decision: usize,
    },
    /// An operator allowed restoring a decision-bounded checkpoint with
    /// earlier usage unknown. This records authorization, not settlement.
    AutonomousUsageGapResumeAuthorized {
        task_id: TaskId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_accounted_operation_id: Option<OperationId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_failed_operation_id: Option<OperationId>,
        checkpoint_sequence: u64,
        decisions_used: usize,
        deadline_ms: u64,
    },
    /// The operator selected a different provider for one recovered Task.
    /// This authorization carries only the already settled decision budget.
    AutonomousModelChangeAuthorized {
        task_id: TaskId,
        checkpoint_sequence: u64,
        previous_profile: String,
        current_profile: String,
        decisions_used: usize,
        deadline_ms: u64,
    },
    /// Durable accounting evidence at the physical provider boundary.
    /// Consumers book token totals from ModelUsed to avoid double counting.
    ModelAttempt {
        attempt: crate::ModelAttempt,
        state: crate::ModelAttemptState,
    },
    /// Bounded final-frame degradation report. Required misses participate
    /// in completion readiness; optional misses are observability only. The
    /// event carries identities and reasons, never context bodies.
    ContextDegraded {
        turn_id: TurnId,
        #[serde(default)]
        model_round: usize,
        #[serde(default)]
        materialization_id: u64,
        #[serde(default)]
        required_misses: ContextMaterializationMisses,
        #[serde(default)]
        optional_misses: ContextMaterializationMisses,
    },
    /// A successful model operation consumed exactly this bounded subset of
    /// one materialization preview. Failed/cancelled/refused/stale operations
    /// emit no acknowledgement and receive no access reinforcement.
    ContextConsumed {
        ack: ContextConsumptionAck,
    },
    /// Exact packed selection for a dispatch attempt. Only a matching
    /// ContextConsumed commits exposure. The version identifies this
    /// evidence contract independently of engine scoring or prompt layout.
    ModelDispatchRecordedV1 {
        context: Box<ContextConsumptionAck>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        directive: Option<DirectiveSource>,
    },
    ContextMaintained {
        #[serde(default)]
        trigger: ContextMaintenanceTrigger,
        report: ContextMaintenanceReport,
    },
    /// One bounded compaction pass. Cost accounting sums these events
    /// instead of guessing from diagnostics snapshots or maintain deltas.
    /// E05.3/COST-1: the compaction's own usage evidence identity travels
    /// with the event — the projection must not lose what the typed report
    /// carried. Legacy rows (before the field) default to `Unknown`: their
    /// zero counters are not observed consumption.
    ContextCompacted {
        reason: CompactionReason,
        input_tokens: u64,
        output_tokens: u64,
        source_items: usize,
        #[serde(default = "unknown_usage_identity")]
        usage_identity: crate::model::UsageIdentity,
        /// COST-2 (E05.4)/COST-7 (R2-11): the compressor call's cache-read
        /// counter. `None` (also the legacy default) when the provider did
        /// not report one — a missing report is never an observed zero;
        /// COST-2-era rows keep their historical `0` bytes as `Some(0)`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cached_input_tokens: Option<u64>,
        /// COST-7 (R2-11): the compressor call's explicit cache-write and
        /// cache-miss counters — same rule, unreported stays off the wire.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_write_input_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_miss_input_tokens: Option<u64>,
        /// COST-2 (E05.4): the transport's attempt/retry accounting for
        /// the compressor call (legacy rows: 0 = unknown).
        #[serde(default)]
        attempts: u32,
        #[serde(default)]
        retries: u32,
    },
    /// A full GC pass ran: roots were marked, unmarked items were evicted to
    /// the reversible buffer and/or reactivated. The report explains every
    /// eviction and reactivation.
    ContextGc {
        report: ContextGcReport,
    },
    /// A conservative Storage GC pass ran at a runtime boundary (task
    /// completion): semantically dead, retention-expired store entries with
    /// no live dependency were permanently deleted. Storage GC is the only
    /// place information is deleted, it never runs on the per-model hot
    /// path, and the report names every deletion reason.
    StorageGc {
        report: StorageGcReport,
    },
    /// One bounded, schema-free account of the final round surface decision.
    /// A Ready report is emitted before ModelStarted; an Unsatisfiable report
    /// means the provider was not called.
    ToolSurfacePlanned {
        report: ToolSurfacePlanReport,
    },
    /// One body-free account of optional schema residency reconciled from
    /// typed roots. Emitted only when a dispatcher had optional loaded rows
    /// to examine; the report's totals remain exact if its name sample is
    /// truncated.
    ToolLeasesReconciled {
        turn_id: TurnId,
        model_round: usize,
        boundary: ToolLeaseBoundary,
        report: ToolLeaseReconcileReport,
    },
    /// A model round started. Carries the operation identity so live
    /// consumers (the UI's run-state aggregator) can fence streamed deltas:
    /// a delta whose turn/operation/generation no longer matches the
    /// current round belongs to a superseded turn and must be dropped.
    ModelStarted {
        turn_id: TurnId,
        operation_id: OperationId,
        generation: u64,
        #[serde(default)]
        surface_revision: u64,
        #[serde(default)]
        model_round: usize,
        #[serde(default)]
        prompt_layers: crate::PromptLayerCosts,
        /// Bounded TurnFrame projection accounting. Old traces default to
        /// zero; receipt text never enters the durable event stream.
        #[serde(default)]
        turn_checkpoint: crate::TurnCheckpointStats,
    },
    /// A scoped child stopped without an advisory, or withdrew a stale one.
    /// The operation ID joins the native model attempt ledger when a child
    /// decision had been scheduled.
    ResearchStopped {
        task_id: Option<TaskId>,
        turn_id: TurnId,
        operation_id: Option<OperationId>,
        child_decisions: usize,
        reason: ResearchStopReason,
    },
    /// Live streamed text delta. Never journaled (the final `AssistantMessage`
    /// carries the complete content); only forwarded to live subscribers.
    /// The operation identity is the fence: a late delta from a cancelled
    /// turn must not be rendered into the next turn's transcript.
    ModelDelta {
        turn_id: TurnId,
        operation_id: OperationId,
        generation: u64,
        delta: String,
    },
    AssistantMessage {
        content: String,
    },
    /// Core durably admitted one logical tool operation before Runtime made
    /// it executable. The full bounded snapshot is the discovery identity
    /// for authorized Platform observers; Core's operation WAL, not this
    /// event stream, remains the query/recovery authority.
    OperationAccepted {
        snapshot: Box<OperationSnapshot>,
    },
    ToolStarted {
        call: ToolCall,
    },
    ToolFinished {
        output: ToolOutput,
        /// Top-level trusted execution facts for this finished tool,
        /// versioned on the event wire. Replay prefers them over the
        /// output metadata fallback; older events without the field keep
        /// deriving from the reserved metadata key.
        #[serde(default)]
        facts: Option<crate::execution_facts::ExecutionFactsEnvelope>,
    },
    /// One model-requested tool batch settled in the actor. This body-free
    /// accounting is orthogonal to Context persistence: transient catalog /
    /// context reads and no-dispatch refusals still terminate actions here.
    /// `missing_terminal` and `unexpected_terminal` are hard integrity
    /// signals and should remain zero on a normally settled batch.
    ExecutionBatchSettled {
        turn_id: TurnId,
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
        missing_terminal: usize,
        unexpected_terminal: usize,
    },
    /// 证据前沿账目：每个持久化工具观察一条。收敛指标（前沿推进数 /
    /// 冗余证据调用 / 无推进动作连击 / 证据失效数）从这里确定性聚合；
    /// 字段全部有界，不含任何工具正文。
    ExecutionFrontier {
        #[serde(default)]
        delta: crate::FrontierDelta,
        #[serde(default)]
        actions_since_frontier_advance: u32,
        /// 无交付推进的动作连击（只读知识更新——包括反复读到被外部控制器
        /// 改写的外部反馈文件——不解除）。0 也表示旧 journal 或未启用该
        /// 口径的生产者；它只用于观测与评测，不改变任何执行决定。
        #[serde(default)]
        actions_since_delivery_advance: u32,
        #[serde(default)]
        evidence_revision: u64,
        /// 本轮因 world revision 推进而失效的前沿证据条数。
        #[serde(default)]
        invalidated: u64,
        /// 派生结算标签；仅在标签变化时填充，供结算后尾部
        /// rounds/calls 从事件流重建。
        #[serde(default)]
        settlement: Option<crate::SettlementLabel>,
    },
    /// 当轮正文缓存账目，每次模型输入组装出一条增量。
    /// eligible/hit/miss 为本次组装真实 checkpoint demand / 回注 /
    /// 未回注行数（仍在 retained tail 的缓存行不计 demand）；
    /// invalidated 为物理丢弃条数（Known mutation / LRU 挤出），
    /// suspended 为 Unknown footprint 挂起（休眠保留）的条数，
    /// oversize 为因超限拒缓存的条数；restored_body_tokens 为本次
    /// 回注正文的近似 token。恢复率由此可从事件流独立验证。
    ProtocolBodyCacheStats {
        #[serde(default)]
        eligible: u64,
        #[serde(default)]
        hit: u64,
        #[serde(default)]
        miss: u64,
        #[serde(default)]
        invalidated: u64,
        #[serde(default)]
        suspended: u64,
        #[serde(default)]
        oversize: u64,
        #[serde(default)]
        restored_body_tokens: u64,
        #[serde(default)]
        read_feedback: ReadExposureFeedbackStats,
    },
    /// 义务账本生命周期事件（typed、有界，不含任何工具
    /// 正文）。kind ∈ opened / attempted / precondition_changed /
    /// resolved / dropped / overflowed；scope_digest 是稳定的血统身份
    /// （ExecutableResolution = 解析上下文 digest），epoch 是前置指纹
    /// 的代数。收敛报告由此验证 max_attempts_per_epoch /
    /// max_total_attempts_per_lineage 等指标。
    ExecutionObligation {
        #[serde(default)]
        kind: crate::ObligationEventKind,
        #[serde(default)]
        domain: crate::ToolFailureDomain,
        #[serde(default)]
        scope_digest: String,
        #[serde(default)]
        epoch: u32,
        #[serde(default)]
        attempts_in_epoch: u32,
        #[serde(default)]
        total_attempts: u32,
    },
    /// A speculative, trusted path miss changed lifecycle. The event is
    /// body-free and revision-bound; it is not a transcript message or a
    /// task obligation by itself.
    ExecutionNegativeFact {
        #[serde(default)]
        kind: NegativeFactEventKind,
        tool_name: String,
        target: String,
        failure: crate::ToolFailureClass,
        #[serde(default)]
        workspace_revision: u64,
    },
    /// A trusted exact verifier recorded or reused a PASS under the same
    /// bounded task/directive/world/recipe identity. The event carries no
    /// verification body or command arguments.
    ExecutionVerificationPass {
        #[serde(default)]
        kind: VerificationPassEventKind,
        /// How the reuse relates to the skipped dispatch. Old events
        /// deserialize as `Exact`.
        #[serde(default)]
        equivalence: VerificationPassEquivalence,
        tool_name: String,
        argument_digest: String,
        /// SHA-256 digest of the host recipe/profile/policy/environment
        /// identity material; raw host environment data never enters events.
        verification_identity: String,
        #[serde(default)]
        anchor_revision: u64,
        #[serde(default)]
        directive_revision: u64,
        #[serde(default)]
        workspace_revision: u64,
    },
    /// Runtime minted criterion-addressed acceptance receipts from one
    /// already-observed trusted PASS. This event is body-free and bounded;
    /// its identities are sufficient to audit the matching decision and the
    /// corresponding TaskAnchor checkpoint state.
    AcceptanceReceiptsRecorded {
        task_id: TaskId,
        anchor_revision: u64,
        verification_revision: u64,
        criterion_indices: Vec<u32>,
        coverage_domain: String,
        domain_declaration_revision: u64,
        #[serde(default)]
        domain_source_digest: String,
        directive_revision: u64,
        workspace_revision: u64,
        verification_identity: String,
    },
    /// A tool frame closed: the runtime published the lifecycle transitions
    /// the close produced (durable outcomes promoted out of the tool frame),
    /// so a tool scope close is an auditable result instead of a silent
    /// discard. A failed close is reported as an `Error` event instead.
    ToolScopeClosed {
        scope_id: ScopeId,
        #[serde(default)]
        transitions: Vec<ContextStateTransition>,
    },
    Diagnostics {
        diagnostics: ContextDiagnostics,
    },
    Warning {
        message: String,
    },
    Error {
        message: String,
    },
    /// A typed execution failure. Consumers use `class` for policy and keep
    /// `message` only as bounded diagnostics; provider/runtime attribution
    /// must never be reconstructed from message text.
    Failure {
        class: RuntimeFailureClass,
        #[serde(default)]
        retryable: bool,
        message: String,
    },
    /// A failed turn finished its usage settlement and actor cleanup.
    /// This is the lifecycle counterpart to [`Self::TurnCompleted`]: it is
    /// not a successful commit and never closes the task, but consumers can
    /// stop waiting without guessing from a diagnostic `Failure` row.
    TurnFailed {
        turn_id: TurnId,
        task_id: Option<TaskId>,
        class: RuntimeFailureClass,
        retryable: bool,
    },
    /// A retryable provider attempt ended before emitting a usable result.
    /// This live-only progress signal keeps outer watchdogs honest while the
    /// transport performs its bounded retry policy.
    ModelRetrying {
        turn_id: TurnId,
        operation_id: OperationId,
        generation: u64,
        attempt: u32,
        delay_ms: u64,
    },
    /// One task completed: the runtime committed a typed CompletionRecord
    /// for it. Carries the task/result identity (task id and the anchor
    /// revision the outcome was measured against) plus the bounded summary;
    /// the full record lives in the runtime's task catalog, not the event.
    /// EXEC-8 (R2-09): the bounded artifact references and the final-output
    /// digest ride along so a completion that later leaves the hot task
    /// window stays reviewable from the durable journal alone. Legacy rows
    /// decode with empty artifacts and no digest.
    TaskCompleted {
        task_id: TaskId,
        anchor_revision: u64,
        summary: String,
        #[serde(default)]
        artifacts: Vec<String>,
        #[serde(default)]
        final_output_digest: Option<String>,
    },
    /// A task's anchor was replaced through whole-set CAS. The event is the
    /// bounded audit row: task identity, the resulting revision, the names
    /// of the fields whose content moved (capped), and the authority split
    /// of the patch that moved them. Full anchor content lives in
    /// RuntimeCheckpoint, never in the event stream.
    TaskAnchorChanged {
        task_id: TaskId,
        revision: u64,
        #[serde(default)]
        changed_fields: Vec<String>,
        /// Whether the patch applied autonomously (runtime-evolvable
        /// fields only) or after clearing the approval gate (goal /
        /// constraints / waiver touched). Default preserves old
        /// wire/checkpoint rows.
        #[serde(default)]
        patch_kind: AnchorPatchKind,
    },
    /// An explicit operator retirement, approved by Core. Original bodies
    /// remain in their sealed input artifacts; no text is copied into this row.
    TaskUserDirectionsChanged {
        task_id: TaskId,
        directive_revision: u64,
        retired_input_ids: Vec<crate::RuntimeInputId>,
    },
    /// A `task.manage` progress proposal settled. On success this follows
    /// the matching `TaskAnchorChanged`; on refusal the task state is
    /// unchanged and `reason` names the refusal class (for example a stale
    /// base revision), so eval can prove CAS outcomes from JSONL alone.
    TaskProgressUpdated {
        task_id: TaskId,
        accepted: bool,
        /// Resulting anchor revision on success; unchanged revision on an
        /// idempotent no-op.
        #[serde(default)]
        anchor_revision: u64,
        #[serde(default)]
        changed_fields: Vec<String>,
        #[serde(default)]
        reason: String,
    },
    /// One body-free completion-opportunity observation (advisory, derived;
    /// never completion authority). `key` is the stable opportunity identity
    /// (empty for `not_ready`), `reason` carries the typed blocker class or
    /// the lease outcome. Emitted only while the host switch is enabled.
    CompletionOpportunity {
        disposition: CompletionOpportunityDisposition,
        task_id: TaskId,
        #[serde(default)]
        key: String,
        #[serde(default)]
        anchor_revision: u64,
        #[serde(default)]
        reason: String,
    },
    /// A fully settled batch carried checkpoint debt, so the runtime
    /// installed the bounded `ExecutionState` into the task resume and
    /// scheduled one atomic checkpoint write. `debt` names the coalesced
    /// reasons (anchor change, durable workspace mutation, verification
    /// change); read-only exploration never produces this event.
    TaskResumeCommitted {
        task_id: TaskId,
        #[serde(default)]
        anchor_revision: u64,
        #[serde(default)]
        debt: Vec<String>,
        /// Actor-owned monotonic snapshot sequence allocated for the frozen
        /// snapshot. Ordering authority for durability — independent of
        /// task-anchor revisions, so same-anchor snapshots and cross-task
        /// switches never alias.
        #[serde(default)]
        sequence: u64,
    },
    /// The scheduled background checkpoint write landed durably. Only after
    /// this event may the run be described as safely resumable up to the
    /// write's sequence. `sequence` is the actor-owned snapshot identity the
    /// artifact was captured under; `revision` remains the legacy anchor
    /// revision for observability only and carries no ordering meaning.
    /// `checksum` pins the artifact contents.
    CheckpointDurable {
        #[serde(default)]
        bytes: u64,
        /// Bounded file name of the atomic checkpoint artifact.
        #[serde(default)]
        artifact: String,
        /// Legacy anchor revision at capture; superseded by `sequence`.
        #[serde(default)]
        revision: u64,
        /// Bounded sha256 hex of the stored envelope, when recorded.
        #[serde(default)]
        checksum: String,
        /// Snapshot sequence this acknowledgement covers.
        #[serde(default)]
        sequence: u64,
        /// Capability-surface generation the captured plane was verified
        /// stable against. Zero when the composition runs without a
        /// capability registry.
        #[serde(default)]
        capability_generation: u64,
    },
    /// The background checkpoint write failed. Accrued debt stays visible
    /// and retryable at the next safe point; nothing may claim safe
    /// resumability from a run whose last write ended here.
    CheckpointWriteFailed {
        #[serde(default)]
        reason: String,
    },
    /// `continue_active_task` started a fresh active turn from the same
    /// task id, current directive, anchor and resume state. No new user
    /// instruction was minted and no directive identity changed.
    TaskContinuationStarted {
        task_id: TaskId,
        #[serde(default)]
        anchor_revision: u64,
    },
    /// Explicit commit marker appended in the same durable batch as the
    /// lifecycle events it covers. `checkpoint_sequence` is present for a
    /// terminal task commit whose task/context planes were first frozen in
    /// one atomic runtime checkpoint.
    RuntimeCommitBarrier {
        kind: RuntimeCommitKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checkpoint_sequence: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<TurnCommitIdentity>,
    },
    /// The turn fully committed its model result and every mandatory context
    /// write. It is lifecycle audit inside the same durable batch as the
    /// explicit `RuntimeCommitBarrier`; recovery keys off that marker.
    TurnCompleted,
    /// The runtime fenced an active turn without committing it. This event
    /// has its own durability barrier, but it is deliberately not a
    /// `TurnCompleted`: recovery must never count cancellation as a
    /// successful model/context commit.
    TurnCancelled {
        turn_id: TurnId,
        task_id: Option<TaskId>,
        operation_id: Option<OperationId>,
        cancelled_generation: u64,
        effective_generation: u64,
        reason: crate::TurnCancellationReason,
    },
    /// A mandatory turn-commit step failed: the model answered, but the
    /// runtime did not durably commit the turn (observation ingest,
    /// maintenance, GC or a journal event failed). The turn is NOT
    /// completed; `phase` names the exact step recovery must look at. The
    /// runtime drops the turn frame on the first failure — later writes
    /// would compound the inconsistency.
    TurnCommitFailed {
        phase: String,
        message: String,
    },
    /// A model-authored completion proposal was accepted by the operation
    /// gate, but its deferred terminal transaction did not commit. The task
    /// remains active and the bounded failure is also checkpointed in its
    /// resume projection so a later decision can correct or retry it.
    CompletionCommitFailed {
        task_id: TaskId,
        #[serde(default)]
        retryable: bool,
        reason: String,
    },
    /// The runtime detected state it cannot reconcile by itself (a failed
    /// turn commit, a journal/effect disagreement). Operators and future
    /// crash-recovery machinery must intervene before normal operation
    /// resumes with full consistency guarantees.
    RecoveryRequired,
    /// A committed effect's typed settlement could not be durably
    /// acknowledged. The receipt already happened (an applied effect is
    /// never rolled back); this debt names the broker reservation that must
    /// be reconciled before later mutation or completion proceeds.
    EffectAckDebt {
        debt: EffectAckDebt,
    },
    /// A persisted ACK debt was reconciled against the broker journal's
    /// durable truth. The typed resolution (Applied / NotApplied /
    /// Ambiguous) is the audit record: resolved debts leave the runtime's
    /// bounded checkpoint set, while an Ambiguous resolution keeps the
    /// recovery fence until an operator resolves the disagreement.
    EffectAckDebtResolved {
        debt: EffectAckDebt,
        resolution: EffectReconciliation,
    },
    /// A restore committed: context + task authority were transactionally
    /// restored, and the host re-applied the checkpoint's capability flags.
    /// This is the bounded audit record of that commit. If it cannot be
    /// journaled, the runtime keeps the restored state but demands
    /// recovery — a restore must not outrun its own audit event.
    RuntimeRestored {
        checkpoint_version: u32,
        /// Run that produced the checkpoint (the restored run identity).
        restored_run_id: RunId,
        /// Last source event covered by the checkpoint. Older traces may
        /// carry a restore edge without a verifiable source boundary.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_event_cover_seq: Option<u64>,
        /// Run that restored it (the live run; equal to `restored_run_id`
        /// for an in-process round-trip).
        current_run_id: RunId,
        focus_revision: RestoreRevision,
        surface_revision: RestoreRevision,
        /// How many task tool-requirement revisions were rebased past the
        /// live high-water mark so they cannot move backwards.
        rebased_tasks: usize,
        /// Capped sample of the rebased task ids (artifact spill carries
        /// the full detail).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        rebased_task_sample: Vec<TaskId>,
        /// Whether the checkpoint carried capability surface state that
        /// the host re-applied.
        capabilities_applied: bool,
    },
    /// A model round completed and the provider reported usage. Emitted at
    /// turn-commit time, so live consumers (the eval harness, a token meter)
    /// can measure the true cost of a turn without parsing provider
    /// internals. `input_tokens`/`output_tokens` are `0` when the provider
    /// did not report them. `attempts`/`retries` come from the transport;
    /// failed attempts usually have no usage, so tokens are a lower bound
    /// whenever `retries > 0`.
    ///
    /// CORE-4: `usage_identity` says what the counters are — `observed`
    /// (provider-reported, or zero because no call happened), `estimated`
    /// (runtime approximation), `unknown` (aborted round, usage-less
    /// failure, or a legacy row predating this field). Unknown is never
    /// zero consumption: legacy rows and cancelled in-flight rounds carry
    /// `unknown` precisely so no consumer sums them as real zeros.
    /// `usage` carries the exact typed report when one arrived (per-field
    /// `Option`, including the cache counter); `None` on legacy rows.
    ModelUsed {
        input_tokens: u64,
        output_tokens: u64,
        /// Provider-reported prefix-cached input tokens for this round;
        /// `0` when the provider did not report cache details.
        #[serde(default)]
        cached_input_tokens: u64,
        #[serde(default)]
        attempts: u32,
        #[serde(default)]
        retries: u32,
        #[serde(default = "unknown_usage_identity")]
        usage_identity: crate::model::UsageIdentity,
        /// COST-7 (R2-11): which call lane produced this row. The main
        /// rounds and the maintenance/compactor lane are different cost
        /// centers — an unknown row must say where the unknown cost sits.
        /// Legacy rows default to the main lane.
        #[serde(default)]
        role: crate::model::ModelCallRole,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<crate::model::ModelUsage>,
    },
    /// A shadow-mode approval decision (ACI v2 compatibility order step 4):
    /// the v2 intent-derived verdict recorded beside the legacy gate. Only
    /// emitted when a shadow gate is configured; the legacy gate's decision
    /// is the one that runs. `legacy_allowed` records whether the legacy
    /// path allowed the call, so the invariant trace can prove the shadow
    /// gate never grants beyond the legacy gate.
    /// EXEC-3 (E07): the restore itself committed, but not every protected
    /// predecessor reference could be admitted into the new run's bounded
    /// artifact lineage. The named runs' sealed reads keep failing closed
    /// until an operator restores again or re-admits them — this is the
    /// typed distinction between "restore succeeded" and "every restored
    /// evidence reference stays readable".
    RestoreEvidenceDegraded {
        /// The predecessor runs that could not be admitted (bounded).
        unadmitted_runs: Vec<String>,
        /// Unique typed references that could not enter the bounded
        /// admission candidate set. Their names are intentionally omitted.
        /// None means a legacy producer did not report this coverage.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        omitted_runs: Option<usize>,
    },
    ShadowDecision {
        call_name: String,
        legacy_allowed: bool,
        shadow: crate::approval::ShadowVerdict,
    },
    /// Shadow Context Frame manifest (bounded JSON), emitted only when the
    /// composition root enables the shadow frame compiler. Never an input
    /// to the model: it is the measurement record of what the structured
    /// frame would have contained, for cost/coverage comparison.
    ContextFrameShadow {
        manifest: String,
    },
    /// A short-lived authority lease was minted for one side-effecting
    /// tool call (ACI v2 §6): the legacy path allowed the call, and the
    /// runtime now holds a bounded commit-time authorization for its
    /// operation generation. The audit row carries the lease identity,
    /// the call, the covering grant (when the v2 shadow gate granted the
    /// intent) and the expiry; the full lease (intent, issued instant)
    /// travels with the operation, not the event.
    LeaseIssued {
        lease_id: String,
        call_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant_id: Option<String>,
        expires_at_ms: u64,
    },
    RunCompleted,
}

impl RuntimeEvent {
    /// 短对话入账：预览即正文。回放场景与旧测试用。
    pub fn user_message_accepted(body: &str) -> Self {
        Self::UserMessageAccepted {
            input: RuntimeInputEnvelope::from_preview(body),
        }
    }

    /// The two live-only variants (see the `seq` contract on
    /// [`RuntimeEventEnvelope`]): `ModelDelta` and `ModelRetrying` repeat the
    /// preceding durable cursor, never consume a sequence number, and never
    /// enter any snapshot. Delivery cursors must not filter them — the
    /// supersession fence is turn/operation/generation identity, and the
    /// durable truth arrives later in the journal (`AssistantMessage`).
    pub fn is_live_only(&self) -> bool {
        matches!(self, Self::ModelDelta { .. } | Self::ModelRetrying { .. })
    }
}

/// Emit `ContextCompacted` rows then the `ContextMaintained` audit.
/// Serde default for usage-identity fields: legacy rows predate typed
/// evidence, so their zeros must not read as observed consumption.
pub(crate) fn unknown_usage_identity() -> crate::model::UsageIdentity {
    crate::model::UsageIdentity::Unknown
}

pub fn context_maintenance_events(
    trigger: ContextMaintenanceTrigger,
    report: ContextMaintenanceReport,
) -> Vec<RuntimeEvent> {
    let mut events: Vec<RuntimeEvent> = report
        .compactions
        .iter()
        .map(|compaction| RuntimeEvent::ContextCompacted {
            reason: compaction.reason,
            input_tokens: compaction.input_tokens,
            output_tokens: compaction.output_tokens,
            source_items: compaction.source_items,
            usage_identity: compaction.usage_identity,
            cached_input_tokens: compaction.cached_input_tokens,
            cache_write_input_tokens: compaction.cache_write_input_tokens,
            cache_miss_input_tokens: compaction.cache_miss_input_tokens,
            attempts: compaction.attempts,
            retries: compaction.retries,
        })
        .collect();
    events.push(RuntimeEvent::ContextMaintained { trigger, report });
    events
}

/// A complete projection of the events needed for a task completion
/// lookup in one partition. Ancestors are distinct and newest first.
#[derive(Debug)]
pub struct IndexedRunHistory {
    pub completion: Option<RuntimeEventEnvelope>,
    pub predecessors: Vec<RunId>,
}

#[async_trait]
pub trait EventJournal: Send + Sync {
    async fn append(&self, envelope: &RuntimeEventEnvelope) -> AgentResult<()>;

    async fn flush(&self) -> AgentResult<()> {
        Ok(())
    }

    /// An optional point lookup for a completion in this exact partition.
    /// Backends verify the indexed event against the underlying journal.
    /// An absent result says nothing about whether the task was completed.
    async fn indexed_task_completion(
        &self,
        _run_id: RunId,
        _task_id: TaskId,
    ) -> AgentResult<Option<RuntimeEventEnvelope>> {
        Ok(None)
    }

    /// Verify a compact projection against the source partition. `None`
    /// means incomplete coverage, including a missing source or index.
    /// A returned projection may omit unrelated events and must include
    /// the newest completion of this task and every restore edge.
    async fn indexed_run_history(
        &self,
        _run_id: RunId,
        _task_id: TaskId,
    ) -> AgentResult<Option<IndexedRunHistory>> {
        Ok(None)
    }

    /// EXEC-8 (R2-09): read at most `max` envelopes from the tail of one
    /// run's durable journal, oldest first, plus whether the window is
    /// COMPLETE (`false` = the journal holds more rows before this window,
    /// so an absent fact is not proof of absence). Memory stays bounded by
    /// `max` rows regardless of journal size. `Ok(None)` = this backend
    /// cannot serve read-back at all; callers must answer "beyond window",
    /// never "does not exist".
    async fn read_tail(
        &self,
        _run_id: RunId,
        _max: usize,
    ) -> AgentResult<Option<(Vec<RuntimeEventEnvelope>, bool)>> {
        Ok(None)
    }

    /// Bounded durable suffix ending at the exact source sequence. A lost
    /// or unsupported boundary is unknown, even if newer rows are available.
    async fn read_tail_through(
        &self,
        run_id: RunId,
        through: u64,
        max: usize,
    ) -> AgentResult<Option<(Vec<RuntimeEventEnvelope>, bool)>> {
        let Some((mut rows, complete)) = self.read_tail(run_id, max).await? else {
            return Ok(None);
        };
        rows.retain(|row| row.seq <= through);
        Ok((rows.last().map(|row| row.seq) == Some(through)).then_some((rows, complete)))
    }
}

#[cfg(test)]
mod restoration_coverage_tests {
    use super::*;

    #[test]
    fn omitted_run_coverage_distinguishes_legacy_unknown_from_known_zero() {
        for (json, expected) in [
            (
                serde_json::json!({"type":"restore_evidence_degraded","unadmitted_runs":[]}),
                None,
            ),
            (
                serde_json::json!({"type":"restore_evidence_degraded","unadmitted_runs":[],"omitted_runs":null}),
                None,
            ),
            (
                serde_json::json!({"type":"restore_evidence_degraded","unadmitted_runs":[],"omitted_runs":0}),
                Some(0),
            ),
            (
                serde_json::json!({"type":"restore_evidence_degraded","unadmitted_runs":[],"omitted_runs":6}),
                Some(6),
            ),
        ] {
            let event: RuntimeEvent = serde_json::from_value(json).unwrap();
            let RuntimeEvent::RestoreEvidenceDegraded { omitted_runs, .. } = &event else {
                panic!("wrong event")
            };
            assert_eq!(*omitted_runs, expected);
            let encoded = serde_json::to_value(event).unwrap();
            assert_eq!(
                encoded
                    .get("omitted_runs")
                    .and_then(serde_json::Value::as_u64),
                expected.map(|n| n as u64)
            );
            assert_eq!(encoded.get("omitted_runs").is_some(), expected.is_some());
        }
        assert!(serde_json::from_value::<RuntimeEvent>(serde_json::json!({"type":"restore_evidence_degraded","unadmitted_runs":[],"omitted_runs":-1})).is_err());
    }
}
