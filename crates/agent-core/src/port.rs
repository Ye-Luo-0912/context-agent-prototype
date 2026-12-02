//! Narrow in-process authority port from the Platform actor to trusted Core.
//!
//! This is deliberately not a wire protocol and does not own task/turn
//! scheduling.  It hides Core's component authorities behind operation-shaped
//! calls, so Runtime cannot obtain an approval or effect authority object and
//! bypass the request checks. Core owns a monotonic authority
//! epoch and an optional synchronous operation journal that persists identity,
//! state and epoch transitions across restart. A composition-provided effect
//! reconciler may prove managed outcomes after a crash; unknown outcomes stay
//! fenced rather than being replayed.

use std::sync::Arc;

use agent_contracts::{
    AgentError, AgentResult, ApprovalGate, ArgumentDigest, AuthorityCheckpointMarker,
    AuthorityLease, AuthorityRecoveryStatus, CancellationToken, ContextConsumptionAck,
    ContextEngine, Effect, EffectAckDebt, EffectId, EffectReceipt, EffectReconciler,
    EffectReconciliation, EngineQuery, EventJournal, OperationId, OperationQueryResult,
    OperationSnapshot, OperationState, OperationTerminal, RunId, RuntimeEvent,
    RuntimeEventEnvelope, TaskId, ToolCall, ToolDispatcher, ToolOperationIdentity, ToolOutcome,
    ToolOutput, ToolSpec, ToolSurfaceSnapshot, TurnId,
};
use async_trait::async_trait;
use tokio::sync::broadcast;

use crate::{ApprovalVerdict, CoreAuthorityConfig, kernel::CoreAuthority};

/// Construct one trusted Core instance and expose only its narrow port.
/// Composition retains no concrete facade or component-authority handles.
pub fn build_core_port(
    config: CoreAuthorityConfig,
    context: Arc<dyn ContextEngine>,
    tools: Arc<dyn ToolDispatcher>,
    approval: Arc<dyn ApprovalGate>,
    journal: Option<Arc<dyn EventJournal>>,
) -> Arc<dyn CorePort> {
    try_build_core_port(config, context, tools, approval, journal, None, None)
        .expect("in-memory Core construction cannot fail")
}

/// Fallible trusted-composition constructor used when Core authority state
/// is recovered from a durable operation journal.
pub fn try_build_core_port(
    config: CoreAuthorityConfig,
    context: Arc<dyn ContextEngine>,
    tools: Arc<dyn ToolDispatcher>,
    approval: Arc<dyn ApprovalGate>,
    journal: Option<Arc<dyn EventJournal>>,
    operation_journal: Option<Arc<dyn agent_contracts::OperationJournal>>,
    effect_reconciler: Option<Arc<dyn EffectReconciler>>,
) -> AgentResult<Arc<dyn CorePort>> {
    Ok(Arc::new(CoreAuthority::try_new(
        config,
        context,
        tools,
        approval,
        journal,
        operation_journal,
        effect_reconciler,
    )?))
}

/// A request to commit one already-prepared effect.
///
/// `turn_id` and `operation_id` are carried for audit/recovery continuity.
/// Core independently validates the current authority epoch, exact admitted
/// operation identity and its issued lease. Effect-specific crash
/// reconciliation remains platform-level work.
pub struct EffectCommitRequest {
    pub run_id: RunId,
    pub turn_id: TurnId,
    pub operation_id: OperationId,
    pub effect_id: EffectId,
    pub argument_digest: ArgumentDigest,
    pub generation: u64,
    pub lease: Option<AuthorityLease>,
    pub effect: Box<dyn Effect>,
}

/// The Actor captures the task note before dispatch. Core invokes its
/// preparation only after authorizing the exact project write and reserving
/// an effect identity. The closure can stage data but cannot commit it.
pub type ProjectMemoryPreparer = Box<
    dyn FnOnce(
            agent_contracts::OperationEffectContext,
            CancellationToken,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = AgentResult<ToolOutcome>> + Send>,
        > + Send,
>;

/// A trusted source check for an admitted verification call. Core runs it
/// after approval and before reserving an effect or starting the operation.
pub type VerificationPrelaunchCheck =
    Box<dyn FnOnce() -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>> + Send>;

pub const VERIFICATION_PRELAUNCH_UNCONFIRMED: &str = "core.verification_prelaunch_unconfirmed";

/// A request to release a prepared effect without applying it.
///
/// Rollback is cleanup, so Core always attempts it even when request identity
/// is invalid.  The returned error still exposes the rejected authority
/// identity to the caller.
pub struct EffectRollbackRequest {
    pub run_id: RunId,
    pub turn_id: TurnId,
    pub operation_id: OperationId,
    pub effect_id: Option<EffectId>,
    pub argument_digest: ArgumentDigest,
    pub generation: u64,
    pub lease: Option<AuthorityLease>,
    pub effect: Box<dyn Effect>,
    pub reason: String,
}

/// Core's disposition for one commit request. Authority rejection stays
/// distinct from an effect's own receipt so Runtime never parses strings to
/// explain an expired, missing, or foreign authorization.
#[derive(Debug, Clone)]
pub enum EffectCommitDisposition {
    Receipt {
        receipt: EffectReceipt,
        /// Typed unresolved debt when the broker acknowledgement could not
        /// be persisted. The receipt stays the caller's truth; Runtime must
        /// surface the debt and fence later mutation until the broker
        /// journal is reconciled.
        ack_debt: Option<EffectAckDebt>,
    },
    Rejected(EffectCommitRejection),
    /// The effect receipt is the best-known world-state truth, but rollback
    /// cleanup or the matching terminal authority record could not be
    /// confirmed. Runtime must preserve the receipt and enter recovery rather
    /// than treating a truthful `NotApplied` receipt as a settled rollback.
    AuthorityRecordFailed {
        receipt: EffectReceipt,
        error: String,
    },
}

fn bounded_effect_error(message: &str) -> String {
    let mut end = message
        .len()
        .min(agent_contracts::MAX_OPERATION_DIAGNOSTIC_BYTES);
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    message[..end].to_string()
}

fn operation_needs_rollback_terminal(
    core: &CoreAuthority,
    operation_id: OperationId,
    effect_id: EffectId,
    argument_digest: ArgumentDigest,
) -> bool {
    matches!(
        core.query_operation(operation_id),
        OperationQueryResult::Found { snapshot }
            if snapshot.identity.argument_digest == argument_digest
                && matches!(
                    snapshot.state,
                    OperationState::Prepared { effect_id: recorded }
                        | OperationState::Terminal {
                            effect_id: Some(recorded),
                            terminal: OperationTerminal::CancelledBeforeCommit,
                        } if recorded == effect_id
                )
    )
}

async fn settle_rejected_effect(
    core: &CoreAuthority,
    operation_id: OperationId,
    effect_id: EffectId,
    argument_digest: ArgumentDigest,
    effect: Box<dyn Effect>,
    reason: String,
) -> Result<(), String> {
    let terminal_required =
        operation_needs_rollback_terminal(core, operation_id, effect_id, argument_digest);
    if let Err(error) = core.effect().rollback(effect, &reason).await {
        let message = bounded_effect_error(&format!(
            "prepared-effect rollback could not be confirmed: {error}"
        ));
        core.require_operation_recovery(&message);
        return Err(message);
    }
    if terminal_required
        && let Err(error) = core.abort_prepared_operation(operation_id, effect_id, argument_digest)
    {
        let message = bounded_effect_error(&format!(
            "rolled-back prepared operation could not be terminalized: {error}"
        ));
        core.require_operation_recovery(&message);
        return Err(message);
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectCommitRejection {
    ForeignRun,
    StaleEpoch,
    MissingLease,
    InvalidLease,
    InvalidOperation,
    /// the effect itself reported an actual workspace write
    /// to a path the leased intent never approved. Authority widening at
    /// commit time — rollback, never commit.
    ActualExceedsApproved,
    /// Broker barrier: the broker could not reserve the approved effect
    /// before dispatch. Nothing was applied; the prepared effect is
    /// settled as NotApplied and the decision returns as a rejection.
    BrokerUnavailable,
    /// Revocation fence: the tool's admitted binding was explicitly
    /// revoked or replaced after this lease was minted, so its authority
    /// was withdrawn. Fenced per binding — other tools' in-flight
    /// operations are unaffected. Nothing was applied.
    BindingRevoked,
}

/// Reserved/dispatch/ack barrier — phase 1 input: the approved
/// authority shape of one effect, registered with the broker BEFORE any
/// mutation applies. Carries identities and the leased intent only;
/// never argument bodies or effect internals.
#[derive(Debug, Clone)]
pub struct EffectReservation {
    pub run_id: RunId,
    pub operation_id: OperationId,
    pub effect_id: EffectId,
    pub argument_digest: ArgumentDigest,
    pub generation: u64,
    /// The leased intent when a lease exists. A remote broker sees the
    /// authority shape it may be asked to coordinate; `None` follows the
    /// legacy no-lease read-only path.
    pub intent: Option<agent_contracts::EffectIntent>,
}

/// Phase 2 input: the reservation plus the prepared effect to apply.
pub struct ReservedEffect {
    pub reservation: EffectReservation,
    /// Opaque broker-assigned identity from [`EffectBroker::reserve`].
    pub reservation_id: String,
    pub effect: Box<dyn agent_contracts::Effect>,
}

/// Phase 3 input: durable acknowledgement keyed by the reservation.
/// Carries the typed settlement, never a boolean: `Unknown` and
/// `Applied { durability: DurabilityFailed }` receipts must stay weak through
/// broker persistence and recovery instead of being laundered into durable
/// success.
pub struct EffectAck {
    pub reservation_id: String,
    pub operation_id: OperationId,
    pub settlement: agent_contracts::EffectAckSettlement,
    /// Bounded receipt summary for broker-side audit.
    pub receipt_summary: String,
}

/// The reserved/dispatch/ack barrier every committed effect crosses.
/// The default [`LocalEffectBroker`] preserves today's inline behavior
/// exactly; a remote coordinator implements the same three calls so a
/// future HTTP/gRPC broker can own execution without changing Core's
/// authority checks or Runtime's actor.
#[async_trait::async_trait]
pub trait EffectBroker: Send + Sync {
    /// Reserve the approved effect before dispatch. An error fences
    /// dispatch: nothing was applied and the commit settles rejected.
    async fn reserve(&self, reservation: EffectReservation) -> AgentResult<String>;
    /// Apply the prepared effect under its reservation, exactly once.
    async fn dispatch(&self, reserved: ReservedEffect) -> EffectReceipt;
    /// Acknowledge the outcome after the receipt is known. A failure is
    /// surfaced but never rolls an already-applied effect back — the
    /// operation terminal record remains Core's durability barrier.
    async fn ack(&self, ack: EffectAck) -> AgentResult<()>;

    /// 崩溃后按效果身份分类本经纪的持久预留；None 表示没有可查询
    /// 的预留面（默认实现，本地经纪即如此）。启动对账只在工作区
    /// 对账器回答 NotManaged 时咨询它，分类直接复用对账枚举。
    fn reconcile_reservation(
        &self,
        _context: &agent_contracts::OperationEffectContext,
    ) -> AgentResult<Option<agent_contracts::EffectReconciliation>> {
        Ok(None)
    }

    /// 按效果身份直接分类持久预留，供运行时恢复持久化的 ACK 债务。
    /// 调用方（恢复出的债务）只携带效果身份，没有派发时快照，因此
    /// 实现不做快照漂移检查；None = 本经纪没有该效果的预留记录。
    fn reconcile_effect_id(
        &self,
        _effect_id: &EffectId,
    ) -> AgentResult<Option<agent_contracts::EffectReconciliation>> {
        Ok(None)
    }
}

/// The default in-process broker: reserve derives a bounded id from the
/// request identities, dispatch commits the prepared effect, ack is a
/// no-op (durability stays with the operation terminal record).
pub struct LocalEffectBroker;

#[async_trait::async_trait]
impl EffectBroker for LocalEffectBroker {
    async fn reserve(&self, reservation: EffectReservation) -> AgentResult<String> {
        Ok(format!(
            "local/{}/{}/g{}",
            reservation.run_id, reservation.operation_id, reservation.generation
        ))
    }

    async fn dispatch(&self, reserved: ReservedEffect) -> EffectReceipt {
        reserved.effect.commit().await
    }

    async fn ack(&self, _ack: EffectAck) -> AgentResult<()> {
        Ok(())
    }
}

/// Atomic Core result for Runtime's exact-current-operation cancellation.
/// `Cancelled` installs the new authority epoch and cancellation terminal in
/// one Core critical section. `AlreadySettled` means Core truth won the race;
/// Runtime must return it without advancing its scheduling mirror.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationCancelDisposition {
    Cancelled {
        effective_epoch: u64,
        result: OperationQueryResult,
    },
    AlreadySettled(OperationQueryResult),
}

pub struct CoreToolExecution {
    pub outcome: ToolOutcome,
    pub lease: Option<AuthorityLease>,
    pub effect_id: Option<EffectId>,
    pub argument_digest: ArgumentDigest,
    /// A dispatched, non-effect result remains `Executing` until Runtime has
    /// passed its current-turn fence and admitted the result/directive. Core
    /// refusals are already terminal and prepared effects terminate through
    /// commit/rollback instead.
    pub value_completion_pending: bool,
    /// A trusted bounded signal that execution could not settle preparation
    /// cleanup. Runtime must publish recovery and must not record this as an
    /// ordinary completed value.
    pub recovery_required: Option<String>,
}

/// One-shot proof that Core durably admitted exactly one tool operation.
///
/// The fields are private, and this type intentionally implements neither
/// `Clone` nor serialization. It is an in-process linear capability, not a
/// bearer token or wire credential. It cannot execute a tool: Core must first
/// consume it while publishing the admitted identity and `ToolStarted`, then
/// return a [`PublishedToolPermit`].
///
/// The compiler enforces single consumption:
///
/// ```compile_fail
/// fn duplicate(permit: agent_core::AdmittedToolPermit) {
///     let _second = permit.clone();
/// }
/// ```
///
/// External callers also cannot forge a permit from an operation identity:
///
/// ```compile_fail
/// fn forge(identity: agent_contracts::ToolOperationIdentity) -> agent_core::AdmittedToolPermit {
///     agent_core::AdmittedToolPermit { identity }
/// }
/// ```
///
/// An admitted permit is deliberately not executable; publication changes
/// its type:
///
/// ```compile_fail
/// fn skip_publication(
///     permit: agent_core::AdmittedToolPermit,
/// ) -> agent_core::PublishedToolPermit {
///     permit
/// }
/// ```
#[derive(Debug)]
pub struct AdmittedToolPermit {
    pub(crate) identity: ToolOperationIdentity,
}

/// One-shot proof that the WAL-backed identity and tool start were published.
///
/// Only Core can upgrade an [`AdmittedToolPermit`] into this type, and only
/// after both lifecycle events succeed. It intentionally implements neither
/// `Clone` nor serialization, so dispatch cannot be duplicated or reached by
/// a caller that skipped publication.
#[derive(Debug)]
pub struct PublishedToolPermit {
    pub(crate) identity: ToolOperationIdentity,
}

/// Result of Core's WAL-first operation admission.
///
/// An exact retry observes `AlreadyKnown` and receives no permit, so it can
/// report/query existing truth but can never dispatch the operation again.
#[derive(Debug)]
pub enum ToolOperationAdmission {
    Accepted {
        snapshot: Box<OperationSnapshot>,
        permit: AdmittedToolPermit,
    },
    AlreadyKnown {
        snapshot: Box<OperationSnapshot>,
    },
}

/// The object-safe authority surface available to the sole RuntimeActor.
///
/// Context/model/tool scheduling remains in `agent-runtime::RuntimeServices`.
/// The live event sender and sequence are a temporary trusted-observability
/// capability used only for provider streaming; they grant no operation
/// authority and should eventually become a narrower live-event sink.
#[async_trait]
pub trait CorePort: Send + Sync {
    fn run_id(&self) -> RunId;

    fn current_authority_epoch(&self) -> u64;

    fn recovery_status(&self) -> AuthorityRecoveryStatus;
    fn recovery_operations(&self) -> Vec<agent_contracts::OperationSnapshot>;

    /// Runtime may report an unresolved boundary to Core. This can only
    /// raise the authority fence; it grants no execution or recovery-clear
    /// capability and is never a remote command or producer metadata.
    fn require_recovery(&self, reason: &str);

    /// Reconcile one persisted effect-ack debt against the broker's durable
    /// reservation record, classified by the debt's effect identity.
    /// `None` means no composition-side reservation surface could answer
    /// (the default in-process composition); the caller keeps the debt
    /// unresolved and stays fenced.
    fn reconcile_effect(&self, _debt: &EffectAckDebt) -> AgentResult<Option<EffectReconciliation>> {
        let _ = _debt;
        Ok(None)
    }

    /// Read-only reference to the current durable Core authority truth.
    /// `None` means this composition has no persistent operation journal.
    fn authority_checkpoint_marker(&self) -> AgentResult<Option<AuthorityCheckpointMarker>>;

    /// Prove that a marker names an ancestor of the current durable Core
    /// authority. This comparison never restores or rewinds Core state.
    fn validate_authority_checkpoint_marker(
        &self,
        expected: &AuthorityCheckpointMarker,
    ) -> AgentResult<()>;

    /// 折叠权威 WAL。无持久 journal 时返回 `None`。压缩不改 in-memory
    /// registry，只换代际存储。
    fn compact_authority_journal(&self) -> AgentResult<Option<AuthorityCheckpointMarker>>;

    fn advance_authority_epoch(&self, expected: u64) -> AgentResult<u64>;

    fn event_sender(&self) -> broadcast::Sender<RuntimeEventEnvelope>;

    /// Read-only durable journal cursor for live-only events. A live sink
    /// repeats this cursor and cannot consume a recoverable sequence number.
    fn event_sequence(&self) -> u64;
    /// Capture an event cursor whose prefix has crossed the journal barrier.
    async fn checkpoint_event_sequence(&self) -> AgentResult<u64>;

    async fn start(&self) -> AgentResult<()>;

    async fn stop(&self) -> AgentResult<()>;

    async fn emit_event(&self, event: RuntimeEvent) -> AgentResult<()>;

    async fn emit_event_durable(&self, event: RuntimeEvent) -> AgentResult<()>;

    /// Append and flush a bounded ordered event transaction, then publish
    /// its members in the same order.
    async fn emit_events_durable(&self, events: Vec<RuntimeEvent>) -> AgentResult<()>;

    async fn emit_warning(&self, message: String) -> AgentResult<()>;

    async fn authorize(
        &self,
        call: &ToolCall,
        spec: &ToolSpec,
        cancel: &CancellationToken,
    ) -> ApprovalVerdict;

    async fn acknowledge_context_consumption(&self, ack: ContextConsumptionAck) -> AgentResult<()>;

    async fn resolve_engine_query(&self, output: ToolOutput, query: EngineQuery) -> ToolOutput;

    /// Validate and durably admit a tool operation before Runtime publishes
    /// acceptance. Only a newly appended `Accepted` record carries the
    /// one-shot permit required by `publish_tool_operation`.
    fn admit_tool_operation(
        &self,
        identity: ToolOperationIdentity,
        call: &ToolCall,
        generation: u64,
    ) -> AgentResult<ToolOperationAdmission>;

    /// Consume an admitted permit, publish the exact WAL-backed identity and
    /// tool-start lifecycle events, and return the only permit executable by
    /// `execute_published_tool`.
    async fn publish_tool_operation(
        &self,
        permit: AdmittedToolPermit,
        call: &ToolCall,
    ) -> AgentResult<PublishedToolPermit>;

    /// Consume a Core-issued, publication-backed permit and execute that
    /// exact call.
    async fn execute_published_tool(
        &self,
        permit: PublishedToolPermit,
        call: ToolCall,
        cancel: CancellationToken,
        surface: &ToolSurfaceSnapshot,
    ) -> CoreToolExecution;

    async fn execute_published_checked_verification(
        &self,
        permit: PublishedToolPermit,
        call: ToolCall,
        cancel: CancellationToken,
        surface: &ToolSurfaceSnapshot,
        check: VerificationPrelaunchCheck,
    ) -> CoreToolExecution;

    async fn execute_published_project_memory_write(
        &self,
        permit: PublishedToolPermit,
        call: ToolCall,
        cancel: CancellationToken,
        surface: &ToolSurfaceSnapshot,
        prepare: ProjectMemoryPreparer,
    ) -> CoreToolExecution;

    fn query_operation(&self, operation_id: OperationId) -> OperationQueryResult;

    fn finish_value_operation(
        &self,
        operation_id: OperationId,
        argument_digest: ArgumentDigest,
        generation: u64,
    ) -> AgentResult<()>;

    fn cancel_operation(&self, identity: ToolOperationIdentity) -> AgentResult<()>;

    fn cancel_operation_and_advance(
        &self,
        identity: ToolOperationIdentity,
        expected_epoch: u64,
    ) -> AgentResult<OperationCancelDisposition>;

    async fn commit_effect(&self, request: EffectCommitRequest) -> EffectCommitDisposition;

    async fn rollback_effect(&self, request: EffectRollbackRequest) -> AgentResult<()>;

    async fn emit_diagnostics(&self) -> AgentResult<()>;

    async fn checkpoint(&self) -> AgentResult<serde_json::Value>;

    async fn restore(
        &self,
        data: serde_json::Value,
        expected_task_id: Option<TaskId>,
    ) -> AgentResult<()>;
}

#[async_trait]
impl CorePort for CoreAuthority {
    fn require_recovery(&self, reason: &str) {
        self.require_operation_recovery(reason);
    }
    fn run_id(&self) -> RunId {
        CoreAuthority::run_id(self)
    }

    fn current_authority_epoch(&self) -> u64 {
        CoreAuthority::current_authority_epoch(self)
    }

    fn recovery_status(&self) -> AuthorityRecoveryStatus {
        CoreAuthority::recovery_status(self)
    }

    fn recovery_operations(&self) -> Vec<agent_contracts::OperationSnapshot> {
        CoreAuthority::recovery_operations(self)
    }

    fn reconcile_effect(&self, debt: &EffectAckDebt) -> AgentResult<Option<EffectReconciliation>> {
        CoreAuthority::reconcile_effect(self, debt)
    }

    fn authority_checkpoint_marker(&self) -> AgentResult<Option<AuthorityCheckpointMarker>> {
        CoreAuthority::authority_checkpoint_marker(self)
    }

    fn validate_authority_checkpoint_marker(
        &self,
        expected: &AuthorityCheckpointMarker,
    ) -> AgentResult<()> {
        CoreAuthority::validate_authority_checkpoint_marker(self, expected)
    }

    fn compact_authority_journal(&self) -> AgentResult<Option<AuthorityCheckpointMarker>> {
        CoreAuthority::compact_authority_journal(self)
    }

    fn advance_authority_epoch(&self, expected: u64) -> AgentResult<u64> {
        CoreAuthority::advance_authority_epoch(self, expected)
    }

    fn event_sender(&self) -> broadcast::Sender<RuntimeEventEnvelope> {
        CoreAuthority::event_sender(self)
    }

    fn event_sequence(&self) -> u64 {
        CoreAuthority::event_sequence(self)
    }

    async fn checkpoint_event_sequence(&self) -> AgentResult<u64> {
        CoreAuthority::checkpoint_event_sequence(self).await
    }

    async fn start(&self) -> AgentResult<()> {
        CoreAuthority::start(self).await
    }

    async fn stop(&self) -> AgentResult<()> {
        CoreAuthority::stop(self).await
    }

    async fn emit_event(&self, event: RuntimeEvent) -> AgentResult<()> {
        CoreAuthority::emit_event(self, event).await
    }

    async fn emit_event_durable(&self, event: RuntimeEvent) -> AgentResult<()> {
        CoreAuthority::emit_event_durable(self, event).await
    }

    async fn emit_events_durable(&self, events: Vec<RuntimeEvent>) -> AgentResult<()> {
        CoreAuthority::emit_events_durable(self, events).await
    }

    async fn emit_warning(&self, message: String) -> AgentResult<()> {
        CoreAuthority::emit_warning(self, message).await
    }

    async fn authorize(
        &self,
        call: &ToolCall,
        spec: &ToolSpec,
        cancel: &CancellationToken,
    ) -> ApprovalVerdict {
        if let Err(error) = self.ensure_mutation_allowed() {
            return ApprovalVerdict::Failed(error.to_string());
        }
        self.approval().authorize(call, spec, cancel).await
    }

    async fn acknowledge_context_consumption(&self, ack: ContextConsumptionAck) -> AgentResult<()> {
        CoreAuthority::acknowledge_context_consumption(self, ack).await
    }

    async fn resolve_engine_query(&self, output: ToolOutput, query: EngineQuery) -> ToolOutput {
        CoreAuthority::resolve_engine_query(self, output, query).await
    }

    fn admit_tool_operation(
        &self,
        identity: ToolOperationIdentity,
        call: &ToolCall,
        generation: u64,
    ) -> AgentResult<ToolOperationAdmission> {
        CoreAuthority::admit_tool_operation(self, identity, call, generation)
    }

    async fn publish_tool_operation(
        &self,
        permit: AdmittedToolPermit,
        call: &ToolCall,
    ) -> AgentResult<PublishedToolPermit> {
        CoreAuthority::publish_tool_operation(self, permit, call).await
    }

    async fn execute_published_tool(
        &self,
        permit: PublishedToolPermit,
        call: ToolCall,
        cancel: CancellationToken,
        surface: &ToolSurfaceSnapshot,
    ) -> CoreToolExecution {
        CoreAuthority::execute_published_tool(self, permit, call, cancel, surface, None, None).await
    }

    async fn execute_published_checked_verification(
        &self,
        permit: PublishedToolPermit,
        call: ToolCall,
        cancel: CancellationToken,
        surface: &ToolSurfaceSnapshot,
        check: VerificationPrelaunchCheck,
    ) -> CoreToolExecution {
        CoreAuthority::execute_published_tool(
            self,
            permit,
            call,
            cancel,
            surface,
            None,
            Some(check),
        )
        .await
    }

    async fn execute_published_project_memory_write(
        &self,
        permit: PublishedToolPermit,
        call: ToolCall,
        cancel: CancellationToken,
        surface: &ToolSurfaceSnapshot,
        prepare: ProjectMemoryPreparer,
    ) -> CoreToolExecution {
        CoreAuthority::execute_published_tool(
            self,
            permit,
            call,
            cancel,
            surface,
            Some(prepare),
            None,
        )
        .await
    }

    fn query_operation(&self, operation_id: OperationId) -> OperationQueryResult {
        CoreAuthority::query_operation(self, operation_id)
    }

    fn finish_value_operation(
        &self,
        operation_id: OperationId,
        argument_digest: ArgumentDigest,
        generation: u64,
    ) -> AgentResult<()> {
        CoreAuthority::finish_value_operation_if_current(
            self,
            generation,
            operation_id,
            argument_digest,
        )
    }

    fn cancel_operation(&self, identity: ToolOperationIdentity) -> AgentResult<()> {
        CoreAuthority::cancel_operation(self, identity)
    }

    fn cancel_operation_and_advance(
        &self,
        identity: ToolOperationIdentity,
        expected_epoch: u64,
    ) -> AgentResult<OperationCancelDisposition> {
        CoreAuthority::cancel_operation_and_advance(self, identity, expected_epoch)
    }

    async fn commit_effect(&self, request: EffectCommitRequest) -> EffectCommitDisposition {
        let EffectCommitRequest {
            run_id,
            turn_id,
            operation_id,
            effect_id,
            argument_digest,
            generation,
            lease,
            effect,
        } = request;
        if let Err(error) = self.ensure_mutation_allowed() {
            let rollback_error = self
                .effect()
                .rollback(effect, &format!(
                    "effect commit blocked by Core recovery fence (turn {turn_id}, operation {operation_id}, generation {generation}): {error}"
                ))
                .await
                .err()
                .map(|rollback| format!("; prepared-effect rollback failed: {rollback}"))
                .unwrap_or_default();
            return EffectCommitDisposition::AuthorityRecordFailed {
                receipt: EffectReceipt::NotApplied {
                    error: "effect commit was blocked by the Core recovery fence".into(),
                },
                error: bounded_effect_error(&format!("{error}{rollback_error}")),
            };
        }
        let refusal = if run_id != self.run_id() {
            Some(EffectCommitRejection::ForeignRun)
        } else {
            match lease.as_ref() {
                None => Some(EffectCommitRejection::MissingLease),
                Some(lease)
                    if lease.decision != agent_contracts::ApprovalDecision::Allow
                        || !self.issued_lease_matches(operation_id, lease)
                        || !lease.valid_at(now_ms(), generation, operation_id, argument_digest) =>
                {
                    Some(EffectCommitRejection::InvalidLease)
                }
                Some(lease) => {
                    // 撤销围栏：仅当租约盖过绑定纪元且当前纪元已变。
                    // 工具名取自 Core 自己的操作记录，不信任提交方；查不到
                    // 记录的租约按已撤销处理，从未盖纪元的租约（内置授权）
                    // 不围栏。
                    let fenced = match &lease.binding_epoch {
                        Some(leased_epoch) => match self.operation_tool_name(operation_id) {
                            Some(tool_name) => {
                                self.current_binding_epoch(&tool_name) != Some(*leased_epoch)
                            }
                            None => true,
                        },
                        None => false,
                    };
                    if fenced {
                        Some(EffectCommitRejection::BindingRevoked)
                    } else {
                        None
                    }
                }
            }
        };

        if let Some(rejection) = refusal {
            if let Err(error) = settle_rejected_effect(
                self,
                operation_id,
                effect_id,
                argument_digest,
                effect,
                format!(
                    "effect commit rejected ({rejection:?}; turn {turn_id}, operation {operation_id}, generation {generation})"
                ),
            )
            .await
            {
                return EffectCommitDisposition::AuthorityRecordFailed {
                    receipt: EffectReceipt::NotApplied {
                        error: format!("effect commit was rejected before application: {rejection:?}"),
                    },
                    error,
                };
            }
            EffectCommitDisposition::Rejected(rejection)
        } else {
            // Actual ⊆ Approved at commit: when the leased
            // intent is a workspace write and the prepared effect reports
            // its canonical actual writes, every actual path must be one
            // the intent approved. An effect that cannot report its
            // targets (`None`) keeps the legacy identity-only check; a
            // reporting effect can never widen a single-path or set intent
            // into paths the approval never named. Bytes are *not*
            // compared here: patch intents carry delta estimates by
            // design, and real-byte caps are enforced by the workspace
            // mutation itself.
            if let Some(lease) = lease.as_ref() {
                let outside_approved = match (&lease.intent, effect.actual_project_memory_write()) {
                    (agent_contracts::EffectIntent::ProjectMemory(approved), actual) => (actual
                        != Some(approved)
                        || effect
                            .actual_workspace_writes()
                            .is_some_and(|writes| !writes.is_empty()))
                    .then(|| "project memory change differs from the approved target".into()),
                    (_, Some(_)) => Some("project memory change has no matching lease".into()),
                    (_, None) => {
                        let approved_paths = lease.intent.approved_workspace_paths();
                        effect
                            .actual_workspace_writes()
                            .filter(|_| !approved_paths.is_empty())
                            .and_then(|writes| {
                                writes.into_iter().find(|write| {
                                    agent_contracts::canonical_workspace_relative_path(&write.path)
                                        .is_none_or(|path| !approved_paths.contains(&path))
                                })
                            })
                            .map(|write| {
                                format!(
                                    "actual workspace write '{}' is outside the approved intent",
                                    write.path
                                )
                            })
                    }
                };
                if let Some(reason) = outside_approved {
                    if let Err(error) = settle_rejected_effect(
                        self,
                        operation_id,
                        effect_id,
                        argument_digest,
                        effect,
                        reason,
                    )
                    .await
                    {
                        return EffectCommitDisposition::AuthorityRecordFailed {
                            receipt: EffectReceipt::NotApplied {
                                error: "effect commit was rejected because its target exceeded approved authority".into(),
                            },
                            error,
                        };
                    }
                    return EffectCommitDisposition::Rejected(
                        EffectCommitRejection::ActualExceedsApproved,
                    );
                }
            }
            if let Err(error) = self.begin_operation_commit_if_current(
                generation,
                operation_id,
                effect_id,
                argument_digest,
            ) {
                let rejection = if matches!(error, AgentError::StaleEpoch { .. }) {
                    EffectCommitRejection::StaleEpoch
                } else {
                    EffectCommitRejection::InvalidOperation
                };
                if let Err(rollback_error) = settle_rejected_effect(
                    self,
                    operation_id,
                    effect_id,
                    argument_digest,
                    effect,
                    format!("operation registry rejected commit: {error}"),
                )
                .await
                {
                    return EffectCommitDisposition::AuthorityRecordFailed {
                        receipt: EffectReceipt::NotApplied {
                            error: format!(
                                "effect commit was rejected before application: {error}"
                            ),
                        },
                        error: rollback_error,
                    };
                }
                return EffectCommitDisposition::Rejected(rejection);
            }
            // Reserved/dispatch/ack barrier: reserve BEFORE anything
            // applies. A reservation failure fences dispatch — the effect
            // settles NotApplied and the commit returns rejected.
            let reservation = EffectReservation {
                run_id,
                operation_id,
                effect_id,
                argument_digest,
                generation,
                intent: lease.as_ref().map(|lease| lease.intent.clone()),
            };
            let reservation_id = match self.broker().reserve(reservation).await {
                Ok(reservation_id) => reservation_id,
                Err(error) => {
                    if let Err(settle_error) = settle_rejected_effect(
                        self,
                        operation_id,
                        effect_id,
                        argument_digest,
                        effect,
                        format!("broker could not reserve the approved effect: {error}"),
                    )
                    .await
                    {
                        return EffectCommitDisposition::AuthorityRecordFailed {
                            receipt: EffectReceipt::NotApplied {
                                error:
                                    "effect commit was rejected because its broker reservation failed"
                                        .into(),
                            },
                            error: settle_error,
                        };
                    }
                    return EffectCommitDisposition::Rejected(
                        EffectCommitRejection::BrokerUnavailable,
                    );
                }
            };
            let receipt = self
                .broker()
                .dispatch(ReservedEffect {
                    reservation: EffectReservation {
                        run_id,
                        operation_id,
                        effect_id,
                        argument_digest,
                        generation,
                        intent: lease.as_ref().map(|lease| lease.intent.clone()),
                    },
                    reservation_id: reservation_id.clone(),
                    effect,
                })
                .await;
            let settlement = match &receipt {
                EffectReceipt::NotApplied { .. } => {
                    agent_contracts::EffectAckSettlement::NotApplied
                }
                EffectReceipt::Applied { durability, .. } => {
                    agent_contracts::EffectAckSettlement::Applied {
                        durability: durability.clone(),
                    }
                }
                EffectReceipt::Unknown { .. } => agent_contracts::EffectAckSettlement::Unknown,
            };
            let settlement_label = settlement.label();
            let mut ack_debt: Option<EffectAckDebt> = None;
            if let Err(error) = self
                .broker()
                .ack(EffectAck {
                    reservation_id: reservation_id.clone(),
                    operation_id,
                    settlement: settlement.clone(),
                    receipt_summary: format!("settlement={settlement_label}"),
                })
                .await
            {
                // The effect already applied (or truthfully reported
                // NotApplied); an ack failure never rolls it back. Keep the
                // typed settlement as a debt that Runtime surfaces, and
                // write the operation terminal first so the receipt truth is
                // durable before the recovery fence blocks further mutation.
                ack_debt = Some(EffectAckDebt {
                    operation_id,
                    effect_id,
                    reservation_id,
                    settlement,
                    error: bounded_effect_error(&error.to_string()),
                });
            }
            if let Err(error) = self.finish_operation_effect(operation_id, &receipt) {
                tracing::error!(%error, %operation_id, "operation terminal record failed");
                return EffectCommitDisposition::AuthorityRecordFailed {
                    receipt,
                    error: format!("operation terminal record failed: {error}"),
                };
            }
            // The receipt truth is durable; the missing acknowledgement is
            // Runtime's debt to surface and fence (the active turn must
            // still carry the truthful receipt back to the model), and a
            // restart reconciles it through the broker journal.
            EffectCommitDisposition::Receipt { receipt, ack_debt }
        }
    }

    async fn rollback_effect(&self, request: EffectRollbackRequest) -> AgentResult<()> {
        let EffectRollbackRequest {
            run_id,
            turn_id,
            operation_id,
            effect_id,
            argument_digest,
            generation,
            lease,
            effect,
            reason,
        } = request;
        let identity_error = (run_id != self.run_id()).then(|| {
            AgentError::InvalidRequest(format!(
                "effect rollback run {run_id} does not match Core run {}",
                self.run_id()
            ))
        });
        let lease_id = lease
            .as_ref()
            .map(|lease| lease.lease_id.as_str())
            .unwrap_or("none");
        let rollback_reason = bounded_effect_error(&format!(
            "{reason} (turn {turn_id}, operation {operation_id}, generation {generation}, lease {lease_id})"
        ));
        if let Err(error) = self.effect().rollback(effect, &rollback_reason).await {
            let message = bounded_effect_error(&format!(
                "operation {operation_id} prepared-effect rollback could not be confirmed: {error}"
            ));
            self.require_operation_recovery(&message);
            return Err(AgentError::RecoveryRequired(message));
        }
        if let Some(effect_id) = effect_id
            && let Err(error) =
                self.abort_prepared_operation(operation_id, effect_id, argument_digest)
        {
            let message = bounded_effect_error(&format!(
                "operation {operation_id} rollback cleanup succeeded, but its authority terminal could not be confirmed: {error}"
            ));
            self.require_operation_recovery(&message);
            return Err(AgentError::RecoveryRequired(message));
        }
        match identity_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    async fn emit_diagnostics(&self) -> AgentResult<()> {
        CoreAuthority::emit_diagnostics(self).await
    }

    async fn checkpoint(&self) -> AgentResult<serde_json::Value> {
        CoreAuthority::checkpoint(self).await
    }

    async fn restore(
        &self,
        data: serde_json::Value,
        expected_task_id: Option<TaskId>,
    ) -> AgentResult<()> {
        CoreAuthority::restore(self, data, expected_task_id).await
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{
        ApprovalDecision, ArgumentDigest, AuthorityRecoveryStatus, ContextDiagnostics,
        ContextIngress, ContextMaintenanceReport, EffectDurability, EffectReconciler,
        EffectReconciliation, MaterializedContext, OperationEffectContext, OperationSnapshot,
        OperationState, OperationTerminal, ShadowVerdict, ToolExecutionRequest,
    };
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    struct RecoveredJournal {
        recovery: agent_contracts::OperationJournalRecovery,
        transitions: Mutex<Vec<agent_contracts::OperationJournalTransition>>,
    }

    struct ToggleFailJournal {
        fail: AtomicBool,
        transitions: Mutex<Vec<agent_contracts::OperationJournalTransition>>,
    }

    struct FixedReconciler {
        result: AgentResult<EffectReconciliation>,
        seen: Mutex<Vec<OperationEffectContext>>,
    }

    impl FixedReconciler {
        fn new(result: EffectReconciliation) -> Arc<Self> {
            Arc::new(Self {
                result: Ok(result),
                seen: Mutex::new(Vec::new()),
            })
        }
    }

    impl EffectReconciler for FixedReconciler {
        fn reconcile(&self, context: &OperationEffectContext) -> AgentResult<EffectReconciliation> {
            self.seen.lock().unwrap().push(context.clone());
            match &self.result {
                Ok(result) => Ok(result.clone()),
                Err(error) => Err(AgentError::RecoveryRequired(error.to_string())),
            }
        }
    }

    impl agent_contracts::OperationJournal for RecoveredJournal {
        fn append_and_sync(
            &self,
            transition: &agent_contracts::OperationJournalTransition,
        ) -> AgentResult<agent_contracts::OperationJournalRecord> {
            let mut transitions = self.transitions.lock().unwrap();
            transitions.push(transition.clone());
            Ok(agent_contracts::OperationJournalRecord {
                version: agent_contracts::OPERATION_JOURNAL_VERSION,
                seq: self.recovery.last_seq + transitions.len() as u64,
                transition: transition.clone(),
            })
        }

        fn recover(&self) -> AgentResult<agent_contracts::OperationJournalRecovery> {
            Ok(self.recovery.clone())
        }
    }

    impl agent_contracts::OperationJournal for ToggleFailJournal {
        fn append_and_sync(
            &self,
            transition: &agent_contracts::OperationJournalTransition,
        ) -> AgentResult<agent_contracts::OperationJournalRecord> {
            if self.fail.load(Ordering::SeqCst) {
                return Err(AgentError::Io("injected admission WAL failure".into()));
            }
            let mut transitions = self.transitions.lock().unwrap();
            transitions.push(transition.clone());
            Ok(agent_contracts::OperationJournalRecord {
                version: agent_contracts::OPERATION_JOURNAL_VERSION,
                seq: transitions.len() as u64,
                transition: transition.clone(),
            })
        }

        fn recover(&self) -> AgentResult<agent_contracts::OperationJournalRecovery> {
            Ok(agent_contracts::OperationJournalRecovery::default())
        }
    }

    #[derive(Debug)]
    struct StubContext;

    #[async_trait]
    impl ContextEngine for StubContext {
        async fn ingest(&self, _ingress: ContextIngress) -> AgentResult<()> {
            Ok(())
        }

        async fn maintain(
            &self,
            _trigger: agent_contracts::ContextMaintenanceTrigger,
        ) -> AgentResult<ContextMaintenanceReport> {
            Ok(ContextMaintenanceReport::default())
        }

        async fn materialize(
            &self,
            _query: agent_contracts::ContextQuery,
        ) -> AgentResult<MaterializedContext> {
            Ok(MaterializedContext {
                materialization_id: 0,
                focus: None,
                task: None,
                items: Vec::new(),
                external: Default::default(),
                selected: Vec::new(),
                approx_tokens: 0,
                foreground: Vec::new(),
                required_item_ids: Vec::new(),
                required_misses: Default::default(),
                optional_misses: Default::default(),
                diagnostics: ContextDiagnostics::default(),
            })
        }

        async fn open_scope(
            &self,
            _kind: agent_contracts::ScopeKind,
            _parent: Option<agent_contracts::ScopeId>,
        ) -> AgentResult<agent_contracts::ScopeId> {
            Ok(agent_contracts::ScopeId::new())
        }

        async fn close_scope(
            &self,
            _scope_id: agent_contracts::ScopeId,
        ) -> AgentResult<Vec<agent_contracts::ContextStateTransition>> {
            Ok(Vec::new())
        }

        async fn diagnostics(&self) -> AgentResult<ContextDiagnostics> {
            Ok(ContextDiagnostics::default())
        }

        async fn inspect(
            &self,
            _limit: usize,
        ) -> AgentResult<Vec<agent_contracts::ContextItemSummary>> {
            Ok(Vec::new())
        }

        async fn checkpoint(&self) -> AgentResult<serde_json::Value> {
            Ok(serde_json::Value::Null)
        }

        async fn restore(&self, _data: serde_json::Value) -> AgentResult<()> {
            Ok(())
        }
    }

    #[derive(Debug)]
    struct StubTools;

    #[async_trait]
    impl ToolDispatcher for StubTools {
        fn specs(&self) -> Vec<ToolSpec> {
            Vec::new()
        }

        async fn execute(&self, _request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
            unreachable!("effect-port tests never execute a tool")
        }
    }

    struct PreparedEffectTools {
        state: Arc<Mutex<String>>,
        risk: agent_contracts::ToolRisk,
        /// Actual writes the staged effect reports to Core
        /// (`None` = the legacy non-reporting behavior).
        actual: Option<Vec<agent_contracts::ActualWorkspaceWrite>>,
        /// Tool name the dispatcher advertises; tests use a builtin name
        /// (`fs.write`) when the host policy must derive a real intent.
        name: &'static str,
    }

    #[async_trait]
    impl ToolDispatcher for PreparedEffectTools {
        fn specs(&self) -> Vec<ToolSpec> {
            vec![ToolSpec {
                name: self.name.into(),
                description: "stages one recording effect".into(),
                input_schema: serde_json::json!({"type": "object"}),
                risk: self.risk,
                output_budget: None,
                roles: Vec::new(),
            }]
        }

        async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
            request.validate().map_err(AgentError::InvalidRequest)?;
            match self.risk {
                agent_contracts::ToolRisk::ReadOnly => {
                    assert!(request.effect_context.is_none());
                }
                _ => {
                    request
                        .effect_context
                        .as_ref()
                        .expect("side-effecting dispatch receives a stable effect identity");
                }
            }
            Ok(ToolOutcome::PreparedEffect {
                output: ToolOutput {
                    call_id: request.call.id,
                    tool_name: request.call.name,
                    ok: true,
                    summary: "staged".into(),
                    model_content: "staged".into(),
                    artifact_ref: None,
                    metadata: serde_json::Value::Null,
                },
                effect: Box::new(RecordingEffect {
                    state: self.state.clone(),
                    actual: self.actual.clone(),
                }),
            })
        }
    }

    struct FailingRollbackPreparedEffectTools;

    #[async_trait]
    impl ToolDispatcher for FailingRollbackPreparedEffectTools {
        fn specs(&self) -> Vec<ToolSpec> {
            vec![ToolSpec {
                name: "prepared.effect.failed-rollback".into(),
                description: "stages an effect whose cleanup fails".into(),
                input_schema: serde_json::json!({"type": "object"}),
                risk: agent_contracts::ToolRisk::ReadOnly,
                output_budget: None,
                roles: Vec::new(),
            }]
        }

        async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
            request.validate().map_err(AgentError::InvalidRequest)?;
            Ok(ToolOutcome::PreparedEffect {
                output: ToolOutput {
                    call_id: request.call.id,
                    tool_name: request.call.name,
                    ok: true,
                    summary: "staged".into(),
                    model_content: "staged".into(),
                    artifact_ref: None,
                    metadata: serde_json::Value::Null,
                },
                effect: Box::new(FailingRollbackEffect),
            })
        }
    }

    struct Allow;

    #[async_trait]
    impl ApprovalGate for Allow {
        async fn authorize(
            &self,
            _call: &ToolCall,
            _spec: &ToolSpec,
            _cancel: &CancellationToken,
        ) -> AgentResult<ApprovalDecision> {
            Ok(ApprovalDecision::Allow)
        }
    }

    struct Deny;

    #[async_trait]
    impl ApprovalGate for Deny {
        async fn authorize(
            &self,
            _call: &ToolCall,
            _spec: &ToolSpec,
            _cancel: &CancellationToken,
        ) -> AgentResult<ApprovalDecision> {
            Ok(ApprovalDecision::Deny)
        }
    }

    struct NeverShadow;

    #[async_trait]
    impl agent_contracts::IntentShadowGate for NeverShadow {
        async fn shadow_verdict(&self, _call: &ToolCall, _spec: &ToolSpec) -> ShadowVerdict {
            std::future::pending().await
        }
    }

    struct CountingTools {
        executions: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl ToolDispatcher for CountingTools {
        fn specs(&self) -> Vec<ToolSpec> {
            vec![ToolSpec {
                name: "counting.read".into(),
                description: "counts dispatches".into(),
                input_schema: serde_json::json!({"type": "object"}),
                risk: agent_contracts::ToolRisk::ReadOnly,
                output_budget: None,
                roles: Vec::new(),
            }]
        }

        async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
            self.executions.fetch_add(1, Ordering::SeqCst);
            let metadata = if request.call.name == "verify.run" {
                serde_json::json!({"code": VERIFICATION_PRELAUNCH_UNCONFIRMED, "executed": false})
            } else {
                serde_json::Value::Null
            };
            Ok(ToolOutcome::Value(ToolOutput {
                call_id: request.call.id,
                tool_name: request.call.name,
                ok: true,
                summary: "executed".into(),
                model_content: "executed".into(),
                artifact_ref: None,
                metadata,
            }))
        }
    }

    fn operation_identity(
        port: &dyn CorePort,
        call: &ToolCall,
        operation_id: OperationId,
        generation: u64,
    ) -> ToolOperationIdentity {
        ToolOperationIdentity {
            run_id: port.run_id(),
            task_id: None,
            turn_id: TurnId::new(),
            scope_id: None,
            operation_id,
            generation,
            call_id: call.id.clone(),
            tool_name: call.name.clone(),
            argument_digest: ArgumentDigest::from_json(&call.arguments),
        }
    }

    async fn admit_and_execute(
        port: &dyn CorePort,
        identity: ToolOperationIdentity,
        call: ToolCall,
        cancel: CancellationToken,
        surface: &ToolSurfaceSnapshot,
    ) -> CoreToolExecution {
        let generation = identity.generation;
        let ToolOperationAdmission::Accepted { permit, .. } = port
            .admit_tool_operation(identity, &call, generation)
            .expect("fresh test operation admission must succeed")
        else {
            panic!("fresh test operation must receive a permit")
        };
        let permit = port
            .publish_tool_operation(permit, &call)
            .await
            .expect("fresh test operation publication must succeed");
        port.execute_published_tool(permit, call, cancel, surface)
            .await
    }

    async fn admitted_verification(
        approval: Arc<dyn ApprovalGate>,
    ) -> (
        Arc<dyn CorePort>,
        Arc<AtomicUsize>,
        ToolOperationIdentity,
        PublishedToolPermit,
        ToolCall,
        ToolSurfaceSnapshot,
    ) {
        let launches = Arc::new(AtomicUsize::new(0));
        let tools = Arc::new(CountingTools {
            executions: launches.clone(),
        });
        let mut spec = tools.specs().pop().unwrap();
        spec.name = "verify.run".into();
        spec.risk = agent_contracts::ToolRisk::ProcessExecution;
        let surface = ToolSurfaceSnapshot {
            specs: vec![spec],
            ..Default::default()
        };
        let port = build_core_port(
            CoreAuthorityConfig::default(),
            Arc::new(StubContext),
            tools,
            approval,
            None,
        );
        let call = ToolCall {
            id: "dependent".into(),
            name: "verify.run".into(),
            arguments: serde_json::json!({"recipe_id": "dependent"}),
        };
        let epoch = port.current_authority_epoch();
        let identity = operation_identity(&*port, &call, OperationId::new(), epoch);
        let ToolOperationAdmission::Accepted { permit, .. } = port
            .admit_tool_operation(identity.clone(), &call, epoch)
            .unwrap()
        else {
            panic!("fresh verification must be admitted");
        };
        let permit = port.publish_tool_operation(permit, &call).await.unwrap();
        (port, launches, identity, permit, call, surface)
    }

    #[tokio::test]
    async fn unconfirmed_prelaunch_verification_refuses_without_reserving_an_effect() {
        let (port, launches, identity, permit, call, surface) =
            admitted_verification(Arc::new(Allow)).await;
        let execution = port
            .execute_published_checked_verification(
                permit,
                call,
                CancellationToken::new(),
                &surface,
                Box::new(|| Box::pin(async { false })),
            )
            .await;
        let ToolOutcome::Value(output) = execution.outcome else {
            panic!("expected refusal")
        };
        assert_eq!(output.metadata["code"], VERIFICATION_PRELAUNCH_UNCONFIRMED);
        assert_eq!(output.metadata["executed"], false);
        assert!(execution.lease.is_none() && execution.effect_id.is_none());
        assert!(!execution.value_completion_pending && execution.recovery_required.is_none());
        assert_eq!(launches.load(Ordering::SeqCst), 0);
        let OperationQueryResult::Found { snapshot } = port.query_operation(identity.operation_id)
        else {
            panic!("missing refused operation")
        };
        assert!(matches!(
            snapshot.state,
            OperationState::Terminal {
                terminal: OperationTerminal::Refused { .. },
                effect_id: None
            }
        ));
    }

    #[tokio::test]
    async fn cancellation_during_verification_prelaunch_prevents_execution() {
        let (port, launches, identity, permit, call, surface) =
            admitted_verification(Arc::new(Allow)).await;
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let check: VerificationPrelaunchCheck = {
            let entered = entered.clone();
            let release = release.clone();
            Box::new(move || {
                Box::pin(async move {
                    entered.notify_one();
                    release.notified().await;
                    true
                })
            })
        };
        let running = {
            let port = port.clone();
            tokio::spawn(async move {
                port.execute_published_checked_verification(
                    permit,
                    call,
                    CancellationToken::new(),
                    &surface,
                    check,
                )
                .await
            })
        };
        tokio::time::timeout(std::time::Duration::from_secs(2), entered.notified())
            .await
            .unwrap();
        assert!(matches!(port.query_operation(identity.operation_id),
            OperationQueryResult::Found { snapshot } if snapshot.state == OperationState::Accepted));
        port.cancel_operation_and_advance(identity.clone(), identity.generation)
            .unwrap();
        release.notify_one();
        let execution = running.await.unwrap();
        assert!(execution.lease.is_none() && execution.recovery_required.is_none());
        assert_eq!(launches.load(Ordering::SeqCst), 0);
        assert!(matches!(port.query_operation(identity.operation_id),
            OperationQueryResult::Found { snapshot } if matches!(snapshot.state,
                OperationState::Terminal { terminal: OperationTerminal::CancelledBeforeCommit, effect_id: None })));
    }

    #[tokio::test]
    async fn dispatched_verification_cannot_mint_the_prelaunch_refusal_code() {
        let (port, launches, _, permit, call, surface) =
            admitted_verification(Arc::new(Allow)).await;
        let execution = port
            .execute_published_checked_verification(
                permit,
                call,
                CancellationToken::new(),
                &surface,
                Box::new(|| Box::pin(async { true })),
            )
            .await;
        let ToolOutcome::Value(output) = execution.outcome else {
            panic!("expected a dispatched value")
        };
        assert!(output.ok);
        assert!(output.metadata.get("code").is_none());
        assert!(execution.value_completion_pending);
        assert_eq!(launches.load(Ordering::SeqCst), 1);
    }

    struct RecordingEffect {
        state: Arc<Mutex<String>>,
        actual: Option<Vec<agent_contracts::ActualWorkspaceWrite>>,
    }

    #[async_trait]
    impl Effect for RecordingEffect {
        fn describe(&self) -> String {
            "recording effect".into()
        }

        fn actual_workspace_writes(&self) -> Option<Vec<agent_contracts::ActualWorkspaceWrite>> {
            self.actual.clone()
        }

        async fn commit(self: Box<Self>) -> EffectReceipt {
            *self.state.lock().unwrap() = "committed".into();
            EffectReceipt::Applied {
                durability: agent_contracts::EffectDurability::Durable,
                evidence: None,
            }
        }

        async fn rollback(self: Box<Self>, reason: &str) -> AgentResult<()> {
            *self.state.lock().unwrap() = format!("rolled back: {reason}");
            Ok(())
        }
    }

    struct FailingRollbackEffect;

    #[async_trait]
    impl Effect for FailingRollbackEffect {
        fn describe(&self) -> String {
            "failing rollback effect".into()
        }

        async fn commit(self: Box<Self>) -> EffectReceipt {
            panic!("failing rollback fixture must not commit")
        }

        async fn rollback(self: Box<Self>, _reason: &str) -> AgentResult<()> {
            Err(AgentError::RecoveryRequired(
                "simulated prepared cleanup failure".into(),
            ))
        }
    }

    fn port() -> Arc<dyn CorePort> {
        build_core_port(
            CoreAuthorityConfig::default(),
            Arc::new(StubContext),
            Arc::new(StubTools),
            Arc::new(Allow),
            None,
        )
    }

    /// Records the barrier phase order and the reservation id that threads
    /// through dispatch/ack; can be told to fail the reserve phase.
    struct RecordingBroker {
        phases: Arc<Mutex<Vec<String>>>,
        fail_reserve: bool,
    }

    #[async_trait::async_trait]
    impl EffectBroker for RecordingBroker {
        async fn reserve(&self, reservation: EffectReservation) -> AgentResult<String> {
            if self.fail_reserve {
                return Err(AgentError::Storage(
                    "simulated broker reservation failure".into(),
                ));
            }
            let id = format!("broker/{}", reservation.operation_id);
            self.phases.lock().unwrap().push(format!("reserve:{id}"));
            Ok(id)
        }

        async fn dispatch(&self, reserved: ReservedEffect) -> EffectReceipt {
            self.phases
                .lock()
                .unwrap()
                .push(format!("dispatch:{}", reserved.reservation_id));
            reserved.effect.commit().await
        }

        async fn ack(&self, ack: EffectAck) -> AgentResult<()> {
            self.phases.lock().unwrap().push(format!(
                "ack:{}:settlement={}",
                ack.reservation_id,
                ack.settlement.label()
            ));
            Ok(())
        }
    }

    /// 效果已应用但应答必然失败：reserve/dispatch 转发给内部经纪，
    /// ack 一律拒绝，用于证明 ack 失败时 receipt 与 typed debt 的
    /// 保留语义（不会假装已应用效果可以回滚）。
    struct FailingAckBroker {
        inner: Arc<dyn EffectBroker>,
    }

    #[async_trait::async_trait]
    impl EffectBroker for FailingAckBroker {
        async fn reserve(&self, reservation: EffectReservation) -> AgentResult<String> {
            self.inner.reserve(reservation).await
        }

        async fn dispatch(&self, reserved: ReservedEffect) -> EffectReceipt {
            self.inner.dispatch(reserved).await
        }

        async fn ack(&self, _ack: EffectAck) -> AgentResult<()> {
            Err(AgentError::Storage(
                "simulated broker acknowledgement failure".into(),
            ))
        }

        fn reconcile_reservation(
            &self,
            context: &OperationEffectContext,
        ) -> AgentResult<Option<EffectReconciliation>> {
            self.inner.reconcile_reservation(context)
        }
    }

    /// 可控绑定纪元的策略桩：只服务撤销围栏行为测试。
    struct EpochPolicies {
        epoch: std::sync::atomic::AtomicU64,
    }

    impl agent_contracts::HostToolPolicies for EpochPolicies {
        fn policy_for(&self, _tool_name: &str) -> Option<&agent_contracts::HostToolPolicy> {
            None
        }
        fn policy_revision(&self) -> Option<u64> {
            Some(self.epoch.load(Ordering::SeqCst))
        }
        fn binding_epoch(&self, _tool_name: &str) -> Option<u64> {
            Some(self.epoch.load(Ordering::SeqCst))
        }
    }

    /// 走生产准入→发布→执行流，拿到一个已盖绑定纪元的租约与已暂存
    /// 效果；提交由调用方在改变（或不改）纪元后自行驱动。
    async fn prepare_leased_effect(
        state: &Arc<Mutex<String>>,
        policies: Arc<EpochPolicies>,
        broker: Option<Arc<dyn EffectBroker>>,
    ) -> (
        Arc<dyn CorePort>,
        OperationId,
        EffectId,
        ArgumentDigest,
        u64,
        AuthorityLease,
        Box<dyn Effect>,
    ) {
        let port = build_core_port(
            CoreAuthorityConfig {
                host_policies: Some(policies),
                effect_broker: broker,
                ..CoreAuthorityConfig::default()
            },
            Arc::new(StubContext),
            Arc::new(PreparedEffectTools {
                state: state.clone(),
                risk: agent_contracts::ToolRisk::WorkspaceWrite,
                actual: None,
                name: "prepared.effect",
            }),
            Arc::new(Allow),
            None,
        );
        let call = ToolCall {
            id: "write-1".into(),
            name: "prepared.effect".into(),
            arguments: serde_json::json!({"path": "src/lib.rs", "content": "x"}),
        };
        let surface = ToolSurfaceSnapshot {
            specs: PreparedEffectTools {
                state: state.clone(),
                risk: agent_contracts::ToolRisk::WorkspaceWrite,
                actual: None,
                name: "prepared.effect",
            }
            .specs(),
            ..ToolSurfaceSnapshot::default()
        };
        let generation = port.current_authority_epoch();
        let operation_id = OperationId::new();
        let argument_digest = ArgumentDigest::from_json(&call.arguments);
        let execution = admit_and_execute(
            port.as_ref(),
            ToolOperationIdentity {
                run_id: port.run_id(),
                task_id: None,
                turn_id: TurnId::new(),
                scope_id: None,
                operation_id,
                generation,
                call_id: call.id.clone(),
                tool_name: call.name.clone(),
                argument_digest,
            },
            call,
            CancellationToken::new(),
            &surface,
        )
        .await;
        let CoreToolExecution {
            outcome,
            lease,
            effect_id,
            ..
        } = execution;
        let ToolOutcome::PreparedEffect { effect, .. } = outcome else {
            panic!("fixture must return a prepared effect")
        };
        let effect_id = effect_id.expect("Core assigns prepared effect identity");
        let lease = lease.expect("write-risk operation receives a lease");
        (
            port,
            operation_id,
            effect_id,
            argument_digest,
            generation,
            lease,
            effect,
        )
    }

    #[tokio::test]
    async fn commit_fences_a_lease_whose_binding_epoch_moved_after_mint() {
        let state = Arc::new(Mutex::new(String::new()));
        let policies = Arc::new(EpochPolicies {
            epoch: std::sync::atomic::AtomicU64::new(5),
        });
        let (port, operation_id, effect_id, argument_digest, generation, lease, effect) =
            prepare_leased_effect(&state, policies.clone(), None).await;
        assert_eq!(
            lease.binding_epoch,
            Some(5),
            "mint must stamp the binding epoch"
        );

        // 绑定被显式撤销/重装：纪元前进，盖着旧纪元的租约按绑定围栏。
        policies.epoch.store(7, Ordering::SeqCst);
        let receipt = port
            .commit_effect(EffectCommitRequest {
                run_id: port.run_id(),
                turn_id: TurnId::new(),
                operation_id,
                effect_id,
                argument_digest,
                generation,
                lease: Some(lease),
                effect,
            })
            .await;
        assert!(matches!(
            receipt,
            EffectCommitDisposition::Rejected(EffectCommitRejection::BindingRevoked)
        ));
        assert!(
            state.lock().unwrap().starts_with("rolled back:"),
            "a fenced effect must be settled NotApplied"
        );
    }

    #[tokio::test]
    async fn commit_stays_allowed_while_the_binding_epoch_holds() {
        let state = Arc::new(Mutex::new(String::new()));
        let policies = Arc::new(EpochPolicies {
            epoch: std::sync::atomic::AtomicU64::new(5),
        });
        let (port, operation_id, effect_id, argument_digest, generation, lease, effect) =
            prepare_leased_effect(&state, policies, None).await;

        // 纪元未变（包括其他工具的准入变动也不推进它）：提交照常。
        let receipt = port
            .commit_effect(EffectCommitRequest {
                run_id: port.run_id(),
                turn_id: TurnId::new(),
                operation_id,
                effect_id,
                argument_digest,
                generation,
                lease: Some(lease),
                effect,
            })
            .await;
        assert!(matches!(
            receipt,
            EffectCommitDisposition::Receipt {
                receipt: EffectReceipt::Applied { .. },
                ack_debt: None
            }
        ));
        assert_eq!(&*state.lock().unwrap(), "committed");
    }

    /// 经纪把效果置为已应用但拒绝持久应答：receipt 保有真实类别，typed
    /// settlement 成为 debt，Core 安装恢复围栏——绝不会假装已应用效果
    /// 可以回滚。
    #[tokio::test]
    async fn ack_failure_preserves_receipt_with_typed_debt_and_fences_later_work() {
        let state = Arc::new(Mutex::new(String::new()));
        let policies = Arc::new(EpochPolicies {
            epoch: std::sync::atomic::AtomicU64::new(5),
        });
        let failing: Arc<dyn EffectBroker> = Arc::new(FailingAckBroker {
            inner: Arc::new(LocalEffectBroker),
        });
        let (port, operation_id, effect_id, argument_digest, generation, lease, effect) =
            prepare_leased_effect(&state, policies, Some(failing)).await;

        let disposition = port
            .commit_effect(EffectCommitRequest {
                run_id: port.run_id(),
                turn_id: TurnId::new(),
                operation_id,
                effect_id,
                argument_digest,
                generation,
                lease: Some(lease),
                effect,
            })
            .await;
        let EffectCommitDisposition::Receipt {
            receipt,
            ack_debt: Some(debt),
        } = disposition
        else {
            panic!(
                "an ack failure must still return the real receipt plus the typed debt: {disposition:?}"
            )
        };
        assert!(matches!(
            receipt,
            EffectReceipt::Applied {
                durability: EffectDurability::Durable,
                ..
            }
        ));
        assert_eq!(
            debt.settlement,
            agent_contracts::EffectAckSettlement::Applied {
                durability: EffectDurability::Durable
            },
            "the debt carries the typed settlement of the real receipt"
        );
        assert_eq!(debt.operation_id, operation_id);
        assert_eq!(debt.effect_id, effect_id);
        assert!(!debt.reservation_id.is_empty());
        debt.validate()
            .expect("the debt must be bounded and well-formed");

        // The receipt truth is durable in the operation registry even though
        // the acknowledgement failed.
        assert!(matches!(
            port.query_operation(operation_id),
            OperationQueryResult::Found { snapshot }
                if matches!(
                    snapshot.state,
                    OperationState::Terminal {
                        terminal: OperationTerminal::Applied { .. },
                        ..
                    }
                )
        ));
        assert!(
            debt.validate().is_ok(),
            "the debt must be bounded and well-formed"
        );

        // Core stays Ready: the runtime actor owns the debt fence so the
        // current turn can still carry the truthful receipt to the model;
        // a restart reconciles the missing acknowledgement via the broker
        // journal instead.
        assert!(
            matches!(port.recovery_status(), AuthorityRecoveryStatus::Ready),
            "the ack debt fences at the runtime actor, not inside Core"
        );
    }

    /// 重启分类：ack 失败时经纪日志如实报告缺失应答（Ambiguous），绝不
    /// 伪造结算；真实 receipt 的分类由调用方保留。
    #[tokio::test]
    async fn ack_failure_debt_is_classified_through_restart() {
        let dir = tempfile::tempdir().unwrap();
        let journal_path = dir.path().join("reservations.jsonl");
        let state = Arc::new(Mutex::new(String::new()));
        let policies = Arc::new(EpochPolicies {
            epoch: std::sync::atomic::AtomicU64::new(5),
        });
        let journaled = Arc::new(
            crate::broker::JournaledEffectBroker::open(Arc::new(LocalEffectBroker), &journal_path)
                .unwrap(),
        );
        let failing: Arc<dyn EffectBroker> = Arc::new(FailingAckBroker { inner: journaled });
        let (port, operation_id, effect_id, argument_digest, generation, lease, effect) =
            prepare_leased_effect(&state, policies, Some(failing)).await;

        // The real commit path: dispatch lands in the broker journal, the
        // acknowledgement fails, and the typed debt names the reservation.
        let disposition = port
            .commit_effect(EffectCommitRequest {
                run_id: port.run_id(),
                turn_id: TurnId::new(),
                operation_id,
                effect_id,
                argument_digest,
                generation,
                lease: Some(lease),
                effect,
            })
            .await;
        let EffectCommitDisposition::Receipt {
            receipt: _,
            ack_debt: Some(debt),
        } = disposition
        else {
            panic!(
                "an ack failure must return the real receipt plus the typed debt: {disposition:?}"
            )
        };

        // Drop the live Core; reopen the same journal file like a fresh
        // process. The reservation was dispatched but never acknowledged:
        // recovery must report Ambiguous — never a fabricated settlement.
        drop(port);
        let reopened =
            crate::broker::JournaledEffectBroker::open(Arc::new(LocalEffectBroker), &journal_path)
                .unwrap();
        let reconciliation = reopened
            .reconcile(&OperationEffectContext {
                identity: ToolOperationIdentity {
                    run_id: RunId::new(),
                    task_id: None,
                    turn_id: TurnId::new(),
                    scope_id: None,
                    operation_id,
                    generation,
                    call_id: "ack-debt".into(),
                    tool_name: "prepared.effect".into(),
                    argument_digest,
                },
                effect_id,
            })
            .unwrap()
            .expect("the broker journal must still hold the reservation");
        assert!(
            matches!(reconciliation, EffectReconciliation::Ambiguous { .. }),
            "a dispatched reservation without an acknowledgement must stay Ambiguous: {reconciliation:?}"
        );
        assert!(
            debt.settlement
                == agent_contracts::EffectAckSettlement::Applied {
                    durability: EffectDurability::Durable
                },
            "the typed debt keeps the real receipt category"
        );
    }

    #[tokio::test]
    async fn startup_reconciles_through_a_configured_journaled_broker() {
        let dir = tempfile::tempdir().unwrap();
        let journal_path = dir.path().join("reservations.jsonl");
        let effect_id = EffectId::new();
        let identity = ToolOperationIdentity {
            run_id: RunId::new(),
            task_id: None,
            turn_id: TurnId::new(),
            scope_id: None,
            operation_id: OperationId::new(),
            generation: 7,
            call_id: "recovered-call".into(),
            tool_name: "cap.remote".into(),
            argument_digest: ArgumentDigest::sha256_bytes(b"recovered-args"),
        };
        use crate::port::EffectBroker as _;

        // 只预约未派发：重开后必须无围栏地终结为 NotApplied。
        {
            let broker = crate::broker::JournaledEffectBroker::open(
                Arc::new(LocalEffectBroker),
                &journal_path,
            )
            .unwrap();
            broker
                .reserve(EffectReservation {
                    run_id: identity.run_id,
                    operation_id: identity.operation_id,
                    effect_id,
                    argument_digest: identity.argument_digest,
                    generation: identity.generation,
                    intent: None,
                })
                .await
                .unwrap();
        }
        let snapshot = OperationSnapshot {
            identity: identity.clone(),
            state: OperationState::Prepared { effect_id },
        };
        let operation_journal = Arc::new(RecoveredJournal {
            recovery: agent_contracts::OperationJournalRecovery {
                authority_epoch: 7,
                operations: vec![snapshot],
                ..agent_contracts::OperationJournalRecovery::default()
            },
            transitions: Mutex::new(Vec::new()),
        });
        let config = CoreAuthorityConfig {
            effect_broker: Some(Arc::new(
                crate::broker::JournaledEffectBroker::open(
                    Arc::new(LocalEffectBroker),
                    &journal_path,
                )
                .unwrap(),
            )),
            ..CoreAuthorityConfig::default()
        };
        let core = try_build_core_port(
            config,
            Arc::new(StubContext),
            Arc::new(StubTools),
            Arc::new(Allow),
            None,
            Some(operation_journal),
            None,
        )
        .unwrap();
        assert_eq!(core.recovery_status(), AuthorityRecoveryStatus::Ready);
        assert!(matches!(
            core.query_operation(identity.operation_id),
            OperationQueryResult::Found { snapshot }
                if matches!(
                    snapshot.state,
                    OperationState::Terminal {
                        effect_id: Some(terminal_effect),
                        terminal: OperationTerminal::NotApplied { .. },
                    } if terminal_effect == effect_id
                )
        ));

        // 已派发未应答：重开必须围栏，绝不猜测。
        let ambiguous_dir = tempfile::tempdir().unwrap();
        let ambiguous_path = ambiguous_dir.path().join("reservations.jsonl");
        let pending = EffectId::new();
        {
            let broker = crate::broker::JournaledEffectBroker::open(
                Arc::new(LocalEffectBroker),
                &ambiguous_path,
            )
            .unwrap();
            broker
                .reserve(EffectReservation {
                    run_id: identity.run_id,
                    operation_id: identity.operation_id,
                    effect_id: pending,
                    argument_digest: identity.argument_digest,
                    generation: identity.generation,
                    intent: None,
                })
                .await
                .unwrap();
            broker
                .dispatch(ReservedEffect {
                    reservation: EffectReservation {
                        run_id: identity.run_id,
                        operation_id: identity.operation_id,
                        effect_id: pending,
                        argument_digest: identity.argument_digest,
                        generation: identity.generation,
                        intent: None,
                    },
                    reservation_id: format!(
                        "local/{}/{}/g{}",
                        identity.run_id, identity.operation_id, identity.generation
                    ),
                    effect: Box::new(RecordingEffect {
                        state: Arc::new(Mutex::new(String::new())),
                        actual: None,
                    }),
                })
                .await;
        }
        let snapshot = OperationSnapshot {
            identity: identity.clone(),
            state: OperationState::Prepared { effect_id: pending },
        };
        let operation_journal = Arc::new(RecoveredJournal {
            recovery: agent_contracts::OperationJournalRecovery {
                authority_epoch: 7,
                operations: vec![snapshot],
                ..agent_contracts::OperationJournalRecovery::default()
            },
            transitions: Mutex::new(Vec::new()),
        });
        let config = CoreAuthorityConfig {
            effect_broker: Some(Arc::new(
                crate::broker::JournaledEffectBroker::open(
                    Arc::new(LocalEffectBroker),
                    &ambiguous_path,
                )
                .unwrap(),
            )),
            ..CoreAuthorityConfig::default()
        };
        let core = try_build_core_port(
            config,
            Arc::new(StubContext),
            Arc::new(StubTools),
            Arc::new(Allow),
            None,
            Some(operation_journal),
            None,
        )
        .unwrap();
        assert!(matches!(
            core.recovery_status(),
            AuthorityRecoveryStatus::RecoveryRequired { .. }
        ));
    }

    #[test]
    fn durable_core_startup_advances_recovered_epoch_before_publication() {
        let journal = Arc::new(RecoveredJournal {
            recovery: agent_contracts::OperationJournalRecovery {
                authority_epoch: 7,
                ..agent_contracts::OperationJournalRecovery::default()
            },
            transitions: Mutex::new(Vec::new()),
        });
        let core = try_build_core_port(
            CoreAuthorityConfig::default(),
            Arc::new(StubContext),
            Arc::new(StubTools),
            Arc::new(Allow),
            None,
            Some(journal.clone()),
            None,
        )
        .unwrap();

        assert_eq!(core.current_authority_epoch(), 8);
        assert_eq!(
            journal.transitions.lock().unwrap().as_slice(),
            &[agent_contracts::OperationJournalTransition::EpochAdvanced { from: 7, to: 8 }]
        );
    }

    fn recovered_snapshot(state: OperationState) -> OperationSnapshot {
        OperationSnapshot {
            identity: ToolOperationIdentity {
                run_id: RunId::new(),
                task_id: None,
                turn_id: TurnId::new(),
                scope_id: None,
                operation_id: OperationId::new(),
                generation: 7,
                call_id: "recovered-call".into(),
                tool_name: "fs.write".into(),
                argument_digest: ArgumentDigest::sha256_bytes(b"recovered-args"),
            },
            state,
        }
    }

    fn recovered_port(
        snapshot: OperationSnapshot,
        reconciler: Option<Arc<dyn EffectReconciler>>,
    ) -> (Arc<dyn CorePort>, Arc<RecoveredJournal>) {
        let journal = Arc::new(RecoveredJournal {
            recovery: agent_contracts::OperationJournalRecovery {
                authority_epoch: 7,
                operations: vec![snapshot],
                ..agent_contracts::OperationJournalRecovery::default()
            },
            transitions: Mutex::new(Vec::new()),
        });
        let core = try_build_core_port(
            CoreAuthorityConfig::default(),
            Arc::new(StubContext),
            Arc::new(StubTools),
            Arc::new(Allow),
            None,
            Some(journal.clone()),
            reconciler,
        )
        .unwrap();
        (core, journal)
    }

    #[test]
    fn restart_terminalizes_pre_effect_states_wal_first_without_a_reconciler() {
        for state in [
            OperationState::Accepted,
            OperationState::Executing { effect_id: None },
        ] {
            let recovered = recovered_snapshot(state);
            let operation_id = recovered.identity.operation_id;
            let (core, journal) = recovered_port(recovered, None);

            assert_eq!(core.recovery_status(), AuthorityRecoveryStatus::Ready);
            assert!(matches!(
                core.query_operation(operation_id),
                OperationQueryResult::Found { snapshot }
                    if snapshot.state == OperationState::Terminal {
                        effect_id: None,
                        terminal: OperationTerminal::CancelledBeforeCommit,
                    }
            ));
            assert!(matches!(
                journal.transitions.lock().unwrap().as_slice(),
                [
                    agent_contracts::OperationJournalTransition::EpochAdvanced { from: 7, to: 8 },
                    agent_contracts::OperationJournalTransition::OperationUpsert { snapshot }
                ] if matches!(snapshot.state, OperationState::Terminal {
                    terminal: OperationTerminal::CancelledBeforeCommit,
                    ..
                })
            ));
        }
    }

    #[test]
    fn restart_reconciles_commit_started_applied_evidence_to_terminal_truth() {
        let effect_id = EffectId::new();
        let recovered = recovered_snapshot(OperationState::CommitStarted { effect_id });
        let expected_identity = recovered.identity.clone();
        let operation_id = expected_identity.operation_id;
        let reconciler = FixedReconciler::new(EffectReconciliation::Applied {
            durability: EffectDurability::Durable,
            evidence: Some("workspace transaction committed".into()),
        });
        let (core, _) = recovered_port(recovered, Some(reconciler.clone()));

        assert_eq!(core.recovery_status(), AuthorityRecoveryStatus::Ready);
        assert_eq!(
            reconciler.seen.lock().unwrap().as_slice(),
            &[OperationEffectContext {
                identity: expected_identity,
                effect_id,
            }]
        );
        let OperationQueryResult::Found { snapshot } = core.query_operation(operation_id) else {
            panic!("reconciled operation must remain queryable")
        };
        assert!(matches!(
            snapshot.state,
            OperationState::Terminal {
                effect_id: Some(recorded),
                terminal: OperationTerminal::Applied {
                    durability: EffectDurability::Durable,
                    evidence: Some(ref evidence),
                },
            } if recorded == effect_id && evidence == "workspace transaction committed"
        ));
    }

    #[tokio::test]
    async fn early_applied_evidence_is_terminalized_honestly_but_keeps_core_fenced() {
        let effect_id = EffectId::new();
        let recovered = recovered_snapshot(OperationState::Prepared { effect_id });
        let operation_id = recovered.identity.operation_id;
        let reconciler = FixedReconciler::new(EffectReconciliation::Applied {
            durability: EffectDurability::Durable,
            evidence: Some("target hash matches after image".into()),
        });
        let (core, _) = recovered_port(recovered, Some(reconciler));

        assert!(matches!(
            core.recovery_status(),
            AuthorityRecoveryStatus::RecoveryRequired { .. }
        ));
        assert!(matches!(
            core.query_operation(operation_id),
            OperationQueryResult::Found { snapshot }
                if matches!(snapshot.state, OperationState::Terminal {
                    effect_id: Some(recorded),
                    terminal: OperationTerminal::Applied {
                        durability: EffectDurability::DurabilityFailed(_),
                        ..
                    },
                } if recorded == effect_id)
        ));
        assert!(matches!(
            core.advance_authority_epoch(core.current_authority_epoch()),
            Err(AgentError::RecoveryRequired(_))
        ));

        let mut events = core.event_sender().subscribe();
        core.start().await.unwrap();
        assert!(matches!(
            events.recv().await.unwrap().event,
            RuntimeEvent::RunStarted
        ));
        assert!(matches!(
            events.recv().await.unwrap().event,
            RuntimeEvent::RuntimeCommitBarrier {
                kind: agent_contracts::RuntimeCommitKind::RunStart,
                checkpoint_sequence: None,
                ..
            }
        ));
        assert!(matches!(
            events.recv().await.unwrap().event,
            RuntimeEvent::Warning { .. }
        ));
        assert!(matches!(
            events.recv().await.unwrap().event,
            RuntimeEvent::RecoveryRequired
        ));
        core.stop().await.unwrap();
    }

    #[test]
    fn completed_value_process_recovery_terminalizes_executing_without_fencing() {
        let effect_id = EffectId::new();
        let recovered = recovered_snapshot(OperationState::Executing {
            effect_id: Some(effect_id),
        });
        let operation_id = recovered.identity.operation_id;
        let (core, _) = recovered_port(
            recovered,
            Some(FixedReconciler::new(EffectReconciliation::CompletedValue {
                evidence: Some("process-pid:7:exit:0".into()),
            })),
        );
        assert_eq!(core.recovery_status(), AuthorityRecoveryStatus::Ready);
        assert!(matches!(
            core.query_operation(operation_id),
            OperationQueryResult::Found { snapshot }
                if matches!(snapshot.state, OperationState::Terminal {
                    effect_id: Some(recorded),
                    terminal: OperationTerminal::CompletedValue,
                } if recorded == effect_id)
        ));
        assert!(
            core.advance_authority_epoch(core.current_authority_epoch())
                .is_ok()
        );
    }

    #[test]
    fn completed_value_from_commit_started_stays_unresolved_and_fences() {
        let effect_id = EffectId::new();
        let recovered = recovered_snapshot(OperationState::CommitStarted { effect_id });
        let operation_id = recovered.identity.operation_id;
        let (core, _) = recovered_port(
            recovered,
            Some(FixedReconciler::new(EffectReconciliation::CompletedValue {
                evidence: Some("process-pid:7:exit:0".into()),
            })),
        );
        assert!(matches!(
            core.recovery_status(),
            AuthorityRecoveryStatus::RecoveryRequired { .. }
        ));
        assert!(matches!(
            core.query_operation(operation_id),
            OperationQueryResult::Found { snapshot }
                if snapshot.state == OperationState::CommitStarted { effect_id }
        ));
    }

    #[test]
    fn ambiguous_or_unmanaged_recovery_keeps_original_state_and_fences_mutation() {
        for result in [
            EffectReconciliation::NotManaged,
            EffectReconciliation::Ambiguous {
                reason: "target matches neither before nor after digest".into(),
            },
        ] {
            let effect_id = EffectId::new();
            let recovered = recovered_snapshot(OperationState::CommitStarted { effect_id });
            let operation_id = recovered.identity.operation_id;
            let (core, _) = recovered_port(recovered, Some(FixedReconciler::new(result)));
            assert!(matches!(
                core.recovery_status(),
                AuthorityRecoveryStatus::RecoveryRequired { .. }
            ));
            assert!(matches!(
                core.query_operation(operation_id),
                OperationQueryResult::Found { snapshot }
                    if snapshot.state == OperationState::CommitStarted { effect_id }
            ));
        }
    }

    #[test]
    fn recovered_terminal_unknown_or_durability_failure_reinstalls_the_fence() {
        for terminal in [
            OperationTerminal::OutcomeUnknown {
                error: "commit crashed without world-state evidence".into(),
            },
            OperationTerminal::Applied {
                durability: EffectDurability::DurabilityFailed(
                    "target landed but directory sync failed".into(),
                ),
                evidence: Some("target hash matches after image".into()),
            },
        ] {
            let effect_id = EffectId::new();
            let recovered = recovered_snapshot(OperationState::Terminal {
                effect_id: Some(effect_id),
                terminal: terminal.clone(),
            });
            let operation_id = recovered.identity.operation_id;
            let (core, journal) = recovered_port(recovered, None);

            assert!(matches!(
                core.recovery_status(),
                AuthorityRecoveryStatus::RecoveryRequired { .. }
            ));
            assert!(matches!(
                core.query_operation(operation_id),
                OperationQueryResult::Found { snapshot }
                    if snapshot.state == OperationState::Terminal {
                        effect_id: Some(effect_id),
                        terminal,
                    }
            ));
            assert_eq!(
                journal.transitions.lock().unwrap().as_slice(),
                &[agent_contracts::OperationJournalTransition::EpochAdvanced { from: 7, to: 8 }],
                "terminal recovery derives a fence without rewriting truth"
            );
        }
    }

    #[test]
    fn early_applied_terminal_reinstalls_fence_on_a_second_restart() {
        let effect_id = EffectId::new();
        let recovered = recovered_snapshot(OperationState::Prepared { effect_id });
        let operation_id = recovered.identity.operation_id;
        let (first, _) = recovered_port(
            recovered,
            Some(FixedReconciler::new(EffectReconciliation::Applied {
                durability: EffectDurability::Durable,
                evidence: Some("after hash matched".into()),
            })),
        );
        let OperationQueryResult::Found { snapshot } = first.query_operation(operation_id) else {
            panic!("first recovery must terminalize the operation")
        };
        assert!(matches!(
            first.recovery_status(),
            AuthorityRecoveryStatus::RecoveryRequired { .. }
        ));

        let (second, _) = recovered_port(snapshot.as_ref().clone(), None);
        assert!(matches!(
            second.recovery_status(),
            AuthorityRecoveryStatus::RecoveryRequired { .. }
        ));
        assert_eq!(
            second.query_operation(operation_id),
            OperationQueryResult::Found { snapshot }
        );
    }

    fn lease(
        generation: u64,
        operation_id: OperationId,
        argument_digest: ArgumentDigest,
        expires_at_ms: u64,
    ) -> AuthorityLease {
        AuthorityLease {
            lease_id: "lease-test".into(),
            operation_id,
            argument_digest,
            operation_generation: generation,
            intent: agent_contracts::EffectIntent::WorkspaceWrite {
                path: "src/lib.rs".into(),
                content_bytes: 1,
            },
            grant_id: None,
            decision: ApprovalDecision::Allow,
            policy_revision: None,
            binding_epoch: None,
            issued_at_ms: 0,
            expires_at_ms,
        }
    }

    fn commit_request(
        port: &dyn CorePort,
        generation: u64,
        operation_id: OperationId,
        lease: Option<AuthorityLease>,
        state: Arc<Mutex<String>>,
    ) -> EffectCommitRequest {
        let argument_digest = ArgumentDigest::sha256_bytes(b"args");
        EffectCommitRequest {
            run_id: port.run_id(),
            turn_id: TurnId::new(),
            operation_id,
            effect_id: EffectId::new(),
            argument_digest,
            generation,
            lease,
            effect: Box::new(RecordingEffect {
                state,
                actual: None,
            }),
        }
    }

    #[tokio::test]
    async fn commit_refuses_missing_lease_and_rolls_back() {
        let port = port();
        let generation = port.current_authority_epoch();
        let state = Arc::new(Mutex::new(String::new()));
        let operation_id = OperationId::new();
        let receipt = port
            .commit_effect(commit_request(
                port.as_ref(),
                generation,
                operation_id,
                None,
                state.clone(),
            ))
            .await;
        assert!(matches!(
            receipt,
            EffectCommitDisposition::Rejected(EffectCommitRejection::MissingLease)
        ));
        assert!(state.lock().unwrap().starts_with("rolled back:"));
    }

    #[tokio::test]
    async fn rejected_commit_with_failed_rollback_requires_core_recovery() {
        let port = port();
        let generation = port.current_authority_epoch();
        let result = port
            .commit_effect(EffectCommitRequest {
                run_id: port.run_id(),
                turn_id: TurnId::new(),
                operation_id: OperationId::new(),
                effect_id: EffectId::new(),
                argument_digest: ArgumentDigest::sha256_bytes(b"args"),
                generation,
                lease: None,
                effect: Box::new(FailingRollbackEffect),
            })
            .await;

        assert!(matches!(
            result,
            EffectCommitDisposition::AuthorityRecordFailed {
                receipt: EffectReceipt::NotApplied { .. },
                error,
            } if error.contains("simulated prepared cleanup failure")
        ));
        assert!(matches!(
            port.recovery_status(),
            AuthorityRecoveryStatus::RecoveryRequired { .. }
        ));
    }

    #[tokio::test]
    async fn commit_refuses_foreign_run_even_with_valid_lease() {
        let port = port();
        let state = Arc::new(Mutex::new(String::new()));
        let operation_id = OperationId::new();
        let argument_digest = ArgumentDigest::sha256_bytes(b"args");
        let mut request = commit_request(
            port.as_ref(),
            4,
            operation_id,
            Some(lease(4, operation_id, argument_digest, u64::MAX)),
            state.clone(),
        );
        request.run_id = RunId::new();
        let receipt = port.commit_effect(request).await;
        assert!(matches!(
            receipt,
            EffectCommitDisposition::Rejected(EffectCommitRejection::ForeignRun)
        ));
        assert!(state.lock().unwrap().starts_with("rolled back:"));
    }

    #[tokio::test]
    async fn commit_crosses_reserve_dispatch_ack_in_order_and_threads_the_reservation() {
        let phases = Arc::new(Mutex::new(Vec::new()));
        let state = Arc::new(Mutex::new(String::new()));
        let port = build_core_port(
            CoreAuthorityConfig {
                effect_broker: Some(Arc::new(RecordingBroker {
                    phases: phases.clone(),
                    fail_reserve: false,
                })),
                ..CoreAuthorityConfig::default()
            },
            Arc::new(StubContext),
            Arc::new(PreparedEffectTools {
                state: state.clone(),
                risk: agent_contracts::ToolRisk::WorkspaceWrite,
                actual: None,
                name: "prepared.effect",
            }),
            Arc::new(Allow),
            None,
        );
        let call = ToolCall {
            id: "write-1".into(),
            name: "prepared.effect".into(),
            arguments: serde_json::json!({"path": "src/lib.rs", "content": "x"}),
        };
        let surface = ToolSurfaceSnapshot {
            specs: PreparedEffectTools {
                state: state.clone(),
                risk: agent_contracts::ToolRisk::WorkspaceWrite,
                actual: None,
                name: "prepared.effect",
            }
            .specs(),
            ..ToolSurfaceSnapshot::default()
        };
        let generation = port.current_authority_epoch();
        let operation_id = OperationId::new();
        let argument_digest = ArgumentDigest::from_json(&call.arguments);
        let execution = admit_and_execute(
            port.as_ref(),
            ToolOperationIdentity {
                run_id: port.run_id(),
                task_id: None,
                turn_id: TurnId::new(),
                scope_id: None,
                operation_id,
                generation,
                call_id: call.id.clone(),
                tool_name: call.name.clone(),
                argument_digest,
            },
            call,
            CancellationToken::new(),
            &surface,
        )
        .await;
        let CoreToolExecution {
            outcome,
            lease,
            effect_id,
            ..
        } = execution;
        let ToolOutcome::PreparedEffect { effect, .. } = outcome else {
            panic!("fixture must return a prepared effect")
        };
        let effect_id = effect_id.expect("Core assigns prepared effect identity");
        let lease = lease.expect("write-risk operation receives a lease");
        let receipt = port
            .commit_effect(EffectCommitRequest {
                run_id: port.run_id(),
                turn_id: TurnId::new(),
                operation_id,
                effect_id,
                argument_digest,
                generation,
                lease: Some(lease),
                effect,
            })
            .await;
        assert!(matches!(
            receipt,
            EffectCommitDisposition::Receipt {
                receipt: EffectReceipt::Applied { .. },
                ack_debt: None
            }
        ));
        let phases = phases.lock().unwrap().clone();
        assert_eq!(phases.len(), 3, "{phases:?}");
        let reservation_id = phases[0]
            .strip_prefix("reserve:")
            .expect("phase 1 is reserve")
            .to_string();
        assert_eq!(phases[1], format!("dispatch:{reservation_id}"));
        assert_eq!(
            phases[2],
            format!("ack:{reservation_id}:settlement=applied_durable")
        );
        assert_eq!(&*state.lock().unwrap(), "committed");
    }

    #[tokio::test]
    async fn failed_broker_reservation_fences_dispatch_and_settles_not_applied() {
        let phases = Arc::new(Mutex::new(Vec::new()));
        let state = Arc::new(Mutex::new(String::new()));
        let port = build_core_port(
            CoreAuthorityConfig {
                effect_broker: Some(Arc::new(RecordingBroker {
                    phases: phases.clone(),
                    fail_reserve: true,
                })),
                ..CoreAuthorityConfig::default()
            },
            Arc::new(StubContext),
            Arc::new(PreparedEffectTools {
                state: state.clone(),
                risk: agent_contracts::ToolRisk::WorkspaceWrite,
                actual: None,
                name: "prepared.effect",
            }),
            Arc::new(Allow),
            None,
        );
        let call = ToolCall {
            id: "write-2".into(),
            name: "prepared.effect".into(),
            arguments: serde_json::json!({"path": "src/lib.rs", "content": "x"}),
        };
        let surface = ToolSurfaceSnapshot {
            specs: PreparedEffectTools {
                state: state.clone(),
                risk: agent_contracts::ToolRisk::WorkspaceWrite,
                actual: None,
                name: "prepared.effect",
            }
            .specs(),
            ..ToolSurfaceSnapshot::default()
        };
        let generation = port.current_authority_epoch();
        let operation_id = OperationId::new();
        let argument_digest = ArgumentDigest::from_json(&call.arguments);
        let execution = admit_and_execute(
            port.as_ref(),
            ToolOperationIdentity {
                run_id: port.run_id(),
                task_id: None,
                turn_id: TurnId::new(),
                scope_id: None,
                operation_id,
                generation,
                call_id: call.id.clone(),
                tool_name: call.name.clone(),
                argument_digest,
            },
            call,
            CancellationToken::new(),
            &surface,
        )
        .await;
        let CoreToolExecution {
            outcome,
            lease,
            effect_id,
            ..
        } = execution;
        let ToolOutcome::PreparedEffect { effect, .. } = outcome else {
            panic!("fixture must return a prepared effect")
        };
        let effect_id = effect_id.expect("Core assigns prepared effect identity");
        let lease = lease.expect("write-risk operation receives a lease");
        let disposition = port
            .commit_effect(EffectCommitRequest {
                run_id: port.run_id(),
                turn_id: TurnId::new(),
                operation_id,
                effect_id,
                argument_digest,
                generation,
                lease: Some(lease),
                effect,
            })
            .await;
        assert!(
            matches!(
                disposition,
                EffectCommitDisposition::Rejected(EffectCommitRejection::BrokerUnavailable)
            ),
            "unexpected disposition: {disposition:?}"
        );
        assert!(
            phases.lock().unwrap().is_empty(),
            "no dispatch or ack may follow a failed reservation"
        );
        assert!(
            state.lock().unwrap().starts_with("rolled back:"),
            "the prepared effect settles NotApplied through rollback"
        );
    }

    #[tokio::test]
    async fn commit_refuses_a_forged_lease_for_an_unadmitted_operation() {
        let port = port();
        let generation = port.current_authority_epoch();
        let state = Arc::new(Mutex::new(String::new()));
        let operation_id = OperationId::new();
        let argument_digest = ArgumentDigest::sha256_bytes(b"args");
        let receipt = port
            .commit_effect(commit_request(
                port.as_ref(),
                generation,
                operation_id,
                Some(lease(generation, operation_id, argument_digest, u64::MAX)),
                state.clone(),
            ))
            .await;
        assert!(matches!(
            receipt,
            EffectCommitDisposition::Rejected(EffectCommitRejection::InvalidLease)
        ));
        assert!(state.lock().unwrap().starts_with("rolled back:"));
    }

    #[test]
    fn authority_epoch_is_core_owned_monotonic_and_compare_and_swapped() {
        let port = port();
        let first = port.current_authority_epoch();
        assert_ne!(first, 0);
        let second = port.advance_authority_epoch(first).unwrap();
        assert_eq!(second, first + 1);
        assert_eq!(port.current_authority_epoch(), second);
        assert!(matches!(
            port.advance_authority_epoch(first),
            Err(AgentError::RecoveryRequired(_))
        ));
        assert_eq!(port.current_authority_epoch(), second);
    }

    #[test]
    fn in_memory_core_does_not_synthesize_durable_checkpoint_authority() {
        let port = port();
        assert_eq!(port.authority_checkpoint_marker().unwrap(), None);
        assert_eq!(port.compact_authority_journal().unwrap(), None);
        let marker = AuthorityCheckpointMarker {
            journal_id: agent_contracts::AuthorityJournalId::new(),
            generation: 1,
            authority_epoch: 1,
            last_seq: 0,
            state_digest: agent_contracts::AuthorityStateDigest::sha256_bytes(b"foreign"),
        };
        assert!(matches!(
            port.validate_authority_checkpoint_marker(&marker),
            Err(AgentError::RecoveryRequired(_))
        ));
    }

    #[tokio::test]
    async fn split_admission_is_observable_before_dispatch_and_duplicate_has_no_permit() {
        let executions = Arc::new(AtomicUsize::new(0));
        let tools = Arc::new(CountingTools {
            executions: executions.clone(),
        });
        let port = build_core_port(
            CoreAuthorityConfig {
                host_policies: Some(Arc::new(tool_runtime::BuiltinToolPolicies)),
                ..CoreAuthorityConfig::default()
            },
            Arc::new(StubContext),
            tools.clone(),
            Arc::new(Allow),
            None,
        );
        let call = ToolCall {
            id: "split-admission".into(),
            name: "counting.read".into(),
            arguments: serde_json::json!({"path": "src/lib.rs"}),
        };
        let surface = ToolSurfaceSnapshot {
            specs: tools.specs(),
            ..ToolSurfaceSnapshot::default()
        };
        let generation = port.current_authority_epoch();
        let operation_id = OperationId::new();
        let identity = operation_identity(port.as_ref(), &call, operation_id, generation);

        let ToolOperationAdmission::Accepted { snapshot, permit } = port
            .admit_tool_operation(identity.clone(), &call, generation)
            .unwrap()
        else {
            panic!("fresh operation must receive a dispatch permit")
        };
        assert_eq!(snapshot.identity, identity);
        assert_eq!(snapshot.state, OperationState::Accepted);
        assert_eq!(executions.load(Ordering::SeqCst), 0);
        assert!(matches!(
            port.query_operation(operation_id),
            OperationQueryResult::Found { snapshot }
                if snapshot.state == OperationState::Accepted
        ));

        let ToolOperationAdmission::AlreadyKnown {
            snapshot: duplicate,
        } = port
            .admit_tool_operation(identity, &call, generation)
            .unwrap()
        else {
            panic!("an exact retry must not receive another permit")
        };
        assert_eq!(duplicate.state, OperationState::Accepted);
        assert_eq!(executions.load(Ordering::SeqCst), 0);

        let permit = port.publish_tool_operation(permit, &call).await.unwrap();
        let execution = port
            .execute_published_tool(permit, call.clone(), CancellationToken::new(), &surface)
            .await;
        assert!(execution.value_completion_pending);
        assert_eq!(executions.load(Ordering::SeqCst), 1);

        port.advance_authority_epoch(generation).unwrap();
        let ToolOperationAdmission::AlreadyKnown {
            snapshot: stale_retry,
        } = port
            .admit_tool_operation(snapshot.identity.clone(), &call, generation)
            .unwrap()
        else {
            panic!("an exact retry remains observable after its epoch advances")
        };
        assert!(matches!(
            stale_retry.state,
            OperationState::Executing { effect_id: None }
        ));
        assert_eq!(executions.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn split_admission_validates_request_and_current_generation_before_recording() {
        let port = port();
        let call = ToolCall {
            id: "validate-admission".into(),
            name: "counting.read".into(),
            arguments: serde_json::json!({"value": 1}),
        };
        let generation = port.current_authority_epoch();

        let mismatched_id = OperationId::new();
        let mut mismatched = operation_identity(port.as_ref(), &call, mismatched_id, generation);
        mismatched.argument_digest = ArgumentDigest::sha256_bytes(b"different arguments");
        assert!(matches!(
            port.admit_tool_operation(mismatched, &call, generation),
            Err(AgentError::InvalidRequest(_))
        ));
        assert_eq!(
            port.query_operation(mismatched_id),
            OperationQueryResult::NotFound
        );

        let stale_id = OperationId::new();
        let stale = operation_identity(port.as_ref(), &call, stale_id, generation);
        port.advance_authority_epoch(generation).unwrap();
        assert!(matches!(
            port.admit_tool_operation(stale, &call, generation),
            Err(AgentError::InvalidRequest(_))
        ));
        assert_eq!(
            port.query_operation(stale_id),
            OperationQueryResult::NotFound
        );
    }

    #[test]
    fn split_admission_wal_failure_returns_no_permit_and_fences_dispatch() {
        let executions = Arc::new(AtomicUsize::new(0));
        let tools = Arc::new(CountingTools {
            executions: executions.clone(),
        });
        let journal = Arc::new(ToggleFailJournal {
            fail: AtomicBool::new(false),
            transitions: Mutex::new(Vec::new()),
        });
        let port = try_build_core_port(
            CoreAuthorityConfig::default(),
            Arc::new(StubContext),
            tools,
            Arc::new(Allow),
            None,
            Some(journal.clone()),
            None,
        )
        .unwrap();
        let call = ToolCall {
            id: "wal-failure".into(),
            name: "counting.read".into(),
            arguments: serde_json::json!({}),
        };
        let generation = port.current_authority_epoch();
        let operation_id = OperationId::new();
        let identity = operation_identity(port.as_ref(), &call, operation_id, generation);
        journal.fail.store(true, Ordering::SeqCst);

        assert!(matches!(
            port.admit_tool_operation(identity, &call, generation),
            Err(AgentError::RecoveryRequired(_))
        ));
        assert_eq!(
            port.query_operation(operation_id),
            OperationQueryResult::NotFound
        );
        assert_eq!(executions.load(Ordering::SeqCst), 0);
        assert!(matches!(
            port.recovery_status(),
            AuthorityRecoveryStatus::RecoveryRequired { .. }
        ));
    }

    #[tokio::test]
    async fn commit_refuses_a_stale_epoch_and_rolls_back() {
        let state = Arc::new(Mutex::new(String::new()));
        let tools = Arc::new(PreparedEffectTools {
            state: state.clone(),
            risk: agent_contracts::ToolRisk::WorkspaceWrite,
            actual: None,
            name: "prepared.effect",
        });
        let port = build_core_port(
            CoreAuthorityConfig {
                host_policies: Some(Arc::new(tool_runtime::BuiltinToolPolicies)),
                ..CoreAuthorityConfig::default()
            },
            Arc::new(StubContext),
            tools.clone(),
            Arc::new(Allow),
            None,
        );
        let call = ToolCall {
            id: "stale-write".into(),
            name: "prepared.effect".into(),
            arguments: serde_json::json!({"path": "src/lib.rs", "content": "x"}),
        };
        let surface = ToolSurfaceSnapshot {
            specs: tools.specs(),
            ..ToolSurfaceSnapshot::default()
        };
        let stale = port.current_authority_epoch();
        let operation_id = OperationId::new();
        let argument_digest = ArgumentDigest::from_json(&call.arguments);
        let execution = admit_and_execute(
            port.as_ref(),
            operation_identity(port.as_ref(), &call, operation_id, stale),
            call,
            CancellationToken::new(),
            &surface,
        )
        .await;
        let ToolOutcome::PreparedEffect { effect, .. } = execution.outcome else {
            panic!("fixture must prepare an effect")
        };
        let effect_id = execution.effect_id.expect("Core assigns an effect id");
        let issued_lease = execution.lease.expect("Core issues a write lease");
        port.advance_authority_epoch(stale).unwrap();
        let result = port
            .commit_effect(EffectCommitRequest {
                run_id: port.run_id(),
                turn_id: TurnId::new(),
                operation_id,
                effect_id,
                argument_digest,
                generation: stale,
                lease: Some(issued_lease),
                effect,
            })
            .await;
        assert!(matches!(
            result,
            EffectCommitDisposition::Rejected(EffectCommitRejection::StaleEpoch)
        ));
        assert!(state.lock().unwrap().starts_with("rolled back:"));
        let OperationQueryResult::Found { snapshot } = port.query_operation(operation_id) else {
            panic!("stale prepared operation must remain queryable")
        };
        assert!(matches!(
            snapshot.state,
            OperationState::Terminal {
                effect_id: Some(recorded),
                terminal: OperationTerminal::CancelledBeforeCommit,
            } if recorded == effect_id
        ));
    }

    /// Drive one `fs.write`-shaped prepared effect to a commit decision,
    /// with the effect reporting the given actual workspace writes.
    async fn actual_vs_approved_commit(
        actual: Option<Vec<agent_contracts::ActualWorkspaceWrite>>,
    ) -> (EffectCommitDisposition, Arc<Mutex<String>>) {
        let state = Arc::new(Mutex::new(String::new()));
        let tools = Arc::new(PreparedEffectTools {
            state: state.clone(),
            risk: agent_contracts::ToolRisk::WorkspaceWrite,
            actual,
            name: "fs.write",
        });
        let port = build_core_port(
            CoreAuthorityConfig {
                host_policies: Some(Arc::new(tool_runtime::BuiltinToolPolicies)),
                ..CoreAuthorityConfig::default()
            },
            Arc::new(StubContext),
            tools.clone(),
            Arc::new(Allow),
            None,
        );
        // A builtin name so the host policy derives a real intent from
        // the arguments: WorkspaceWrite { path: "src/lib.rs" }.
        let call = ToolCall {
            id: "fs-write".into(),
            name: "fs.write".into(),
            arguments: serde_json::json!({"path": "src/lib.rs", "content": "x"}),
        };
        let surface = ToolSurfaceSnapshot {
            specs: tools.specs(),
            ..ToolSurfaceSnapshot::default()
        };
        let generation = port.current_authority_epoch();
        let operation_id = OperationId::new();
        let argument_digest = ArgumentDigest::from_json(&call.arguments);
        let execution = admit_and_execute(
            port.as_ref(),
            operation_identity(port.as_ref(), &call, operation_id, generation),
            call,
            CancellationToken::new(),
            &surface,
        )
        .await;
        let ToolOutcome::PreparedEffect { effect, .. } = execution.outcome else {
            panic!("fixture must prepare an effect");
        };
        let result = port
            .commit_effect(EffectCommitRequest {
                run_id: port.run_id(),
                turn_id: TurnId::new(),
                operation_id,
                effect_id: execution.effect_id.expect("Core assigns an effect id"),
                argument_digest,
                generation,
                lease: execution.lease.clone(),
                effect,
            })
            .await;
        (result, state)
    }

    #[tokio::test]
    async fn commit_refuses_an_actual_write_outside_the_approved_intent() {
        // the approved intent names `src/lib.rs`; the staged
        // effect reports a write to `secret/other.rs`. Authority widened
        // between approval and commit — rollback, never commit.
        let (result, state) =
            actual_vs_approved_commit(Some(vec![agent_contracts::ActualWorkspaceWrite {
                path: "secret/other.rs".into(),
                bytes: 1,
            }]))
            .await;
        assert!(matches!(
            result,
            EffectCommitDisposition::Rejected(EffectCommitRejection::ActualExceedsApproved)
        ));
        assert!(state.lock().unwrap().starts_with("rolled back:"));
    }

    #[tokio::test]
    async fn commit_allows_an_actual_write_inside_the_approved_intent() {
        // The same path the intent approved, slash-form differences
        // canonicalized away: the check must not reject honest effects.
        // The actual write uses the native separator so it is the same
        // canonical file on both Windows (`\`) and POSIX (`/`).
        let (result, state) =
            actual_vs_approved_commit(Some(vec![agent_contracts::ActualWorkspaceWrite {
                path: format!("src{}lib.rs", std::path::MAIN_SEPARATOR),
                bytes: 1,
            }]))
            .await;
        assert!(
            !matches!(
                result,
                EffectCommitDisposition::Rejected(EffectCommitRejection::ActualExceedsApproved)
            ),
            "an in-bounds actual write must pass the containment check: {result:?}"
        );
        assert_eq!(*state.lock().unwrap(), "committed");
    }

    #[tokio::test]
    async fn cancellation_bounds_a_never_returning_shadow_and_terminalizes_operation() {
        let executions = Arc::new(AtomicUsize::new(0));
        let tools = Arc::new(CountingTools {
            executions: executions.clone(),
        });
        let port = build_core_port(
            CoreAuthorityConfig {
                shadow_gate: Some(Arc::new(NeverShadow)),
                ..CoreAuthorityConfig::default()
            },
            Arc::new(StubContext),
            tools.clone(),
            Arc::new(Allow),
            None,
        );
        let call = ToolCall {
            id: "cancel-shadow".into(),
            name: "counting.read".into(),
            arguments: serde_json::json!({}),
        };
        let surface = ToolSurfaceSnapshot {
            specs: tools.specs(),
            ..ToolSurfaceSnapshot::default()
        };
        let generation = port.current_authority_epoch();
        let operation_id = OperationId::new();
        let cancel = CancellationToken::new();
        cancel.cancel();
        tokio::time::timeout(
            std::time::Duration::from_millis(250),
            admit_and_execute(
                port.as_ref(),
                operation_identity(port.as_ref(), &call, operation_id, generation),
                call,
                cancel,
                &surface,
            ),
        )
        .await
        .expect("cancellation must bound shadow evaluation");
        assert_eq!(executions.load(Ordering::SeqCst), 0);
        let OperationQueryResult::Found { snapshot } = port.query_operation(operation_id) else {
            panic!("cancelled operation must remain queryable")
        };
        assert!(matches!(
            snapshot.state,
            OperationState::Terminal {
                effect_id: None,
                terminal: OperationTerminal::CancelledBeforeCommit,
            }
        ));
    }

    #[tokio::test]
    async fn missing_surface_and_approval_denial_terminalize_without_filling_registry() {
        let port = build_core_port(
            CoreAuthorityConfig::default(),
            Arc::new(StubContext),
            Arc::new(StubTools),
            Arc::new(Deny),
            None,
        );
        let generation = port.current_authority_epoch();
        let denied_spec = ToolSpec {
            name: "denied.read".into(),
            description: "always denied".into(),
            input_schema: serde_json::json!({"type": "object"}),
            risk: agent_contracts::ToolRisk::ReadOnly,
            output_budget: None,
            roles: Vec::new(),
        };
        let denied_surface = ToolSurfaceSnapshot {
            specs: vec![denied_spec],
            ..ToolSurfaceSnapshot::default()
        };
        let missing_surface = ToolSurfaceSnapshot::default();
        let mut last_operation = None;
        for index in 0..1_100 {
            let call = if index % 2 == 0 {
                ToolCall {
                    id: format!("missing-{index}"),
                    name: "missing.read".into(),
                    arguments: serde_json::json!({}),
                }
            } else {
                ToolCall {
                    id: format!("denied-{index}"),
                    name: "denied.read".into(),
                    arguments: serde_json::json!({}),
                }
            };
            let surface = if index % 2 == 0 {
                &missing_surface
            } else {
                &denied_surface
            };
            let operation_id = OperationId::new();
            let result = admit_and_execute(
                port.as_ref(),
                operation_identity(port.as_ref(), &call, operation_id, generation),
                call,
                CancellationToken::new(),
                surface,
            )
            .await;
            assert!(!result.value_completion_pending);
            last_operation = Some(operation_id);
        }
        let OperationQueryResult::Found { snapshot } =
            port.query_operation(last_operation.expect("loop admits operations"))
        else {
            panic!("latest refusal must remain queryable")
        };
        assert!(matches!(
            snapshot.state,
            OperationState::Terminal {
                effect_id: None,
                terminal: OperationTerminal::Refused { .. },
            }
        ));
    }

    #[tokio::test]
    async fn foreign_run_rollback_still_cleans_up() {
        let port = port();
        let state = Arc::new(Mutex::new(String::new()));
        let result = port
            .rollback_effect(EffectRollbackRequest {
                run_id: RunId::new(),
                turn_id: TurnId::new(),
                operation_id: OperationId::new(),
                effect_id: None,
                argument_digest: ArgumentDigest::sha256_bytes(b"args"),
                generation: 4,
                lease: None,
                effect: Box::new(RecordingEffect {
                    state: state.clone(),
                    actual: None,
                }),
                reason: "stale".into(),
            })
            .await;
        assert!(matches!(result, Err(AgentError::InvalidRequest(_))));
        assert!(state.lock().unwrap().starts_with("rolled back: stale"));
    }

    #[tokio::test]
    async fn rollback_failure_is_propagated_and_fences_core() {
        let port = port();
        let result = port
            .rollback_effect(EffectRollbackRequest {
                run_id: port.run_id(),
                turn_id: TurnId::new(),
                operation_id: OperationId::new(),
                effect_id: None,
                argument_digest: ArgumentDigest::sha256_bytes(b"args"),
                generation: port.current_authority_epoch(),
                lease: None,
                effect: Box::new(FailingRollbackEffect),
                reason: "stale".into(),
            })
            .await;

        assert!(
            matches!(result, Err(AgentError::RecoveryRequired(message)) if message.contains("simulated prepared cleanup failure"))
        );
        assert!(matches!(
            port.recovery_status(),
            AuthorityRecoveryStatus::RecoveryRequired { .. }
        ));
    }

    #[tokio::test]
    async fn read_only_tool_cannot_smuggle_a_prepared_effect_without_a_lease() {
        let state = Arc::new(Mutex::new(String::new()));
        let port = build_core_port(
            CoreAuthorityConfig::default(),
            Arc::new(StubContext),
            Arc::new(PreparedEffectTools {
                state: state.clone(),
                risk: agent_contracts::ToolRisk::ReadOnly,
                actual: None,
                name: "prepared.effect",
            }),
            Arc::new(Allow),
            None,
        );
        let call = ToolCall {
            id: "call-1".into(),
            name: "prepared.effect".into(),
            arguments: serde_json::json!({}),
        };
        let surface = ToolSurfaceSnapshot {
            specs: PreparedEffectTools {
                state: state.clone(),
                risk: agent_contracts::ToolRisk::ReadOnly,
                actual: None,
                name: "prepared.effect",
            }
            .specs(),
            ..ToolSurfaceSnapshot::default()
        };
        let generation = port.current_authority_epoch();
        let operation_id = OperationId::new();
        let argument_digest = ArgumentDigest::from_json(&call.arguments);
        let execution = admit_and_execute(
            port.as_ref(),
            ToolOperationIdentity {
                run_id: port.run_id(),
                task_id: None,
                turn_id: TurnId::new(),
                scope_id: None,
                operation_id,
                generation,
                call_id: call.id.clone(),
                tool_name: call.name.clone(),
                argument_digest,
            },
            call,
            CancellationToken::new(),
            &surface,
        )
        .await;
        let CoreToolExecution { outcome, lease, .. } = execution;
        assert!(
            lease.is_none(),
            "read-only declarations mint no effect lease"
        );
        assert!(matches!(outcome, ToolOutcome::Value(ref output) if !output.ok));
        assert_eq!(execution.effect_id, None);
        assert!(!execution.value_completion_pending);
        assert!(state.lock().unwrap().starts_with("rolled back:"));
        let OperationQueryResult::Found { snapshot } = port.query_operation(operation_id) else {
            panic!("rejected smuggled effect remains queryable")
        };
        assert!(matches!(
            snapshot.state,
            OperationState::Terminal {
                effect_id: None,
                terminal: OperationTerminal::CancelledBeforeCommit,
            }
        ));
    }

    #[tokio::test]
    async fn rejected_preparation_with_failed_rollback_reports_recovery() {
        let tools = Arc::new(FailingRollbackPreparedEffectTools);
        let port = build_core_port(
            CoreAuthorityConfig {
                host_policies: Some(Arc::new(tool_runtime::BuiltinToolPolicies)),
                ..CoreAuthorityConfig::default()
            },
            Arc::new(StubContext),
            tools.clone(),
            Arc::new(Allow),
            None,
        );
        let call = ToolCall {
            id: "failed-cleanup".into(),
            name: "prepared.effect.failed-rollback".into(),
            arguments: serde_json::json!({}),
        };
        let surface = ToolSurfaceSnapshot {
            specs: tools.specs(),
            ..ToolSurfaceSnapshot::default()
        };
        let generation = port.current_authority_epoch();
        let operation_id = OperationId::new();
        let execution = admit_and_execute(
            port.as_ref(),
            operation_identity(port.as_ref(), &call, operation_id, generation),
            call,
            CancellationToken::new(),
            &surface,
        )
        .await;

        assert!(matches!(execution.outcome, ToolOutcome::Value(ref output) if !output.ok));
        assert!(
            execution
                .recovery_required
                .as_deref()
                .is_some_and(|message| message.contains("simulated prepared cleanup failure"))
        );
        assert!(matches!(
            port.recovery_status(),
            AuthorityRecoveryStatus::RecoveryRequired { .. }
        ));
        let OperationQueryResult::Found { snapshot } = port.query_operation(operation_id) else {
            panic!("unsettled preparation must remain queryable")
        };
        assert!(matches!(snapshot.state, OperationState::Executing { .. }));
    }

    #[tokio::test]
    async fn forged_matching_lease_cannot_authorize_a_prepared_effect() {
        let state = Arc::new(Mutex::new(String::new()));
        let port = build_core_port(
            CoreAuthorityConfig::default(),
            Arc::new(StubContext),
            Arc::new(PreparedEffectTools {
                state: state.clone(),
                risk: agent_contracts::ToolRisk::WorkspaceWrite,
                actual: None,
                name: "prepared.effect",
            }),
            Arc::new(Allow),
            None,
        );
        let call = ToolCall {
            id: "forged-lease".into(),
            name: "prepared.effect".into(),
            arguments: serde_json::json!({}),
        };
        let surface = ToolSurfaceSnapshot {
            specs: PreparedEffectTools {
                state: state.clone(),
                risk: agent_contracts::ToolRisk::WorkspaceWrite,
                actual: None,
                name: "prepared.effect",
            }
            .specs(),
            ..ToolSurfaceSnapshot::default()
        };
        let generation = port.current_authority_epoch();
        let operation_id = OperationId::new();
        let argument_digest = ArgumentDigest::from_json(&call.arguments);
        let execution = admit_and_execute(
            port.as_ref(),
            ToolOperationIdentity {
                run_id: port.run_id(),
                task_id: None,
                turn_id: TurnId::new(),
                scope_id: None,
                operation_id,
                generation,
                call_id: call.id.clone(),
                tool_name: call.name.clone(),
                argument_digest,
            },
            call,
            CancellationToken::new(),
            &surface,
        )
        .await;
        let ToolOutcome::PreparedEffect { effect, .. } = execution.outcome else {
            panic!("fixture must stage an effect")
        };
        let effect_id = execution.effect_id.expect("Core assigns an effect id");
        let forged = lease(generation, operation_id, argument_digest, u64::MAX);
        let result = port
            .commit_effect(EffectCommitRequest {
                run_id: port.run_id(),
                turn_id: TurnId::new(),
                operation_id,
                effect_id,
                argument_digest,
                generation,
                lease: Some(forged),
                effect,
            })
            .await;
        assert!(matches!(
            result,
            EffectCommitDisposition::Rejected(EffectCommitRejection::InvalidLease)
        ));
        assert!(state.lock().unwrap().starts_with("rolled back:"));
    }

    #[tokio::test]
    async fn admitted_prepared_effect_commits_at_most_once_in_process() {
        let state = Arc::new(Mutex::new(String::new()));
        let port = build_core_port(
            CoreAuthorityConfig::default(),
            Arc::new(StubContext),
            Arc::new(PreparedEffectTools {
                state: state.clone(),
                risk: agent_contracts::ToolRisk::WorkspaceWrite,
                actual: None,
                name: "prepared.effect",
            }),
            Arc::new(Allow),
            None,
        );
        let call = ToolCall {
            id: "write-1".into(),
            name: "prepared.effect".into(),
            arguments: serde_json::json!({"path": "src/lib.rs", "content": "x"}),
        };
        let surface = ToolSurfaceSnapshot {
            specs: PreparedEffectTools {
                state: state.clone(),
                risk: agent_contracts::ToolRisk::WorkspaceWrite,
                actual: None,
                name: "prepared.effect",
            }
            .specs(),
            ..ToolSurfaceSnapshot::default()
        };
        let generation = port.current_authority_epoch();
        let operation_id = OperationId::new();
        let argument_digest = ArgumentDigest::from_json(&call.arguments);
        let execution = admit_and_execute(
            port.as_ref(),
            ToolOperationIdentity {
                run_id: port.run_id(),
                task_id: None,
                turn_id: TurnId::new(),
                scope_id: None,
                operation_id,
                generation,
                call_id: call.id.clone(),
                tool_name: call.name.clone(),
                argument_digest,
            },
            call,
            CancellationToken::new(),
            &surface,
        )
        .await;
        let CoreToolExecution {
            outcome,
            lease,
            effect_id,
            ..
        } = execution;
        let ToolOutcome::PreparedEffect { effect, .. } = outcome else {
            panic!("fixture must return a prepared effect")
        };
        let effect_id = effect_id.expect("Core assigns prepared effect identity");
        let lease = lease.expect("write-risk operation receives a lease");
        let first = port
            .commit_effect(EffectCommitRequest {
                run_id: port.run_id(),
                turn_id: TurnId::new(),
                operation_id,
                effect_id,
                argument_digest,
                generation,
                lease: Some(lease.clone()),
                effect,
            })
            .await;
        assert!(matches!(
            first,
            EffectCommitDisposition::Receipt {
                receipt: EffectReceipt::Applied { .. },
                ack_debt: None
            }
        ));
        assert_eq!(&*state.lock().unwrap(), "committed");
        let OperationQueryResult::Found { snapshot } = port.query_operation(operation_id) else {
            panic!("committed operation must remain queryable")
        };
        assert!(matches!(
            snapshot.state,
            agent_contracts::OperationState::Terminal {
                effect_id: Some(recorded),
                terminal: agent_contracts::OperationTerminal::Applied { .. },
            } if recorded == effect_id
        ));

        let duplicate_state = Arc::new(Mutex::new(String::new()));
        let duplicate = port
            .commit_effect(EffectCommitRequest {
                run_id: port.run_id(),
                turn_id: TurnId::new(),
                operation_id,
                effect_id,
                argument_digest,
                generation,
                lease: Some(lease),
                effect: Box::new(RecordingEffect {
                    state: duplicate_state.clone(),
                    actual: None,
                }),
            })
            .await;
        assert!(matches!(
            duplicate,
            EffectCommitDisposition::Rejected(EffectCommitRejection::InvalidLease)
        ));
        assert!(duplicate_state.lock().unwrap().starts_with("rolled back:"));
    }
}
