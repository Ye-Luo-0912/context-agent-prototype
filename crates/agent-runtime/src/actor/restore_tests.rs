use super::*;
use crate::checkpoint::{RUNTIME_CHECKPOINT_VERSION, RunMetadata, TaskManagerSnapshot};
use agent_contracts::ModelRequest;
use agent_contracts::{
    ArgumentDigest, AuthorityRecoveryStatus, ContextDiagnostics, ContextEngine, ContextIngress,
    ContextItemSummary, ContextMaintenanceReport, EffectId, MaterializedContext, ModelCapabilities,
    ModelOutput, ModelTransport, OPERATION_JOURNAL_VERSION, OperationJournal,
    OperationJournalRecord, OperationJournalRecovery, OperationJournalTransition,
    OperationQueryResult, OperationSnapshot, OperationState, OperationTerminal, ToolCall,
    ToolDispatcher, ToolExecutionRequest, ToolOperationIdentity, ToolRisk, ToolSpec,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use async_trait::async_trait;
use std::sync::{
    Mutex,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};
use tokio::sync::{mpsc, oneshot};

/// W04: a model round now starts with a spawned maintenance completion.
/// Process those transparently until the round's real completion has been
/// handled.
async fn next_round_completion(
    actor: &mut RuntimeActor,
    op_rx: &mut mpsc::Receiver<OperationCompletion>,
    op_tx: &mpsc::Sender<OperationCompletion>,
    proof_tx: &mpsc::Sender<turn::DeferredProofRefresh>,
) {
    loop {
        let completion = op_rx.recv().await.unwrap();
        // EXEC-1: a round's completions now include the spawned
        // materialization between maintenance and the terminal model op.
        // Pump through the internal preparation operations; only a terminal
        // (model/tool) completion ends the round.
        let internal = matches!(
            completion.kind,
            super::OpKind::Maintenance | super::OpKind::Materialize | super::OpKind::Revalidate
        );
        actor
            .on_operation_completed(completion, op_tx, proof_tx)
            .await;
        if !internal {
            return;
        }
    }
}

#[derive(Debug)]
struct TestContext;

#[async_trait]
impl ContextEngine for TestContext {
    async fn ingest(&self, _ingress: ContextIngress) -> AgentResult<()> {
        Ok(())
    }
    async fn maintain(
        &self,
        _trigger: ContextMaintenanceTrigger,
    ) -> AgentResult<ContextMaintenanceReport> {
        Ok(ContextMaintenanceReport::default())
    }
    async fn materialize(&self, _query: ContextQuery) -> AgentResult<MaterializedContext> {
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
    async fn open_scope(&self, _kind: ScopeKind, _parent: Option<ScopeId>) -> AgentResult<ScopeId> {
        Ok(ScopeId::new())
    }
    async fn close_scope(
        &self,
        _scope_id: ScopeId,
    ) -> AgentResult<Vec<agent_contracts::ContextStateTransition>> {
        Ok(Vec::new())
    }
    async fn diagnostics(&self) -> AgentResult<ContextDiagnostics> {
        Ok(ContextDiagnostics::default())
    }
    async fn inspect(&self, _limit: usize) -> AgentResult<Vec<ContextItemSummary>> {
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
struct TestModel;

struct DirectiveCountingContext(Arc<AtomicUsize>);
#[async_trait]
impl ContextEngine for DirectiveCountingContext {
    async fn ingest(&self, ingress: ContextIngress) -> AgentResult<()> {
        if matches!(ingress, ContextIngress::ContextDirective { .. }) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }
    async fn maintain(
        &self,
        trigger: ContextMaintenanceTrigger,
    ) -> AgentResult<ContextMaintenanceReport> {
        TestContext.maintain(trigger).await
    }
    async fn materialize(&self, query: ContextQuery) -> AgentResult<MaterializedContext> {
        TestContext.materialize(query).await
    }
    async fn open_scope(&self, kind: ScopeKind, parent: Option<ScopeId>) -> AgentResult<ScopeId> {
        TestContext.open_scope(kind, parent).await
    }
    async fn close_scope(
        &self,
        id: ScopeId,
    ) -> AgentResult<Vec<agent_contracts::ContextStateTransition>> {
        TestContext.close_scope(id).await
    }
    async fn diagnostics(&self) -> AgentResult<ContextDiagnostics> {
        TestContext.diagnostics().await
    }
    async fn inspect(&self, limit: usize) -> AgentResult<Vec<ContextItemSummary>> {
        TestContext.inspect(limit).await
    }
    async fn checkpoint(&self) -> AgentResult<serde_json::Value> {
        TestContext.checkpoint().await
    }
    async fn restore(&self, data: serde_json::Value) -> AgentResult<()> {
        TestContext.restore(data).await
    }
}

#[tokio::test]
async fn a_current_tool_directive_cannot_cross_an_existing_recovery_fence() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let directives = Arc::new(AtomicUsize::new(0));
    let services = Arc::new(RuntimeServices::new(
        CoreAuthorityConfig::default(),
        Arc::new(DirectiveCountingContext(directives.clone())),
        Arc::new(OneToolModel::default()),
        Arc::new(LateValueTool {
            entered: entered.clone(),
            release: release.clone(),
            request_identity: None,
            dispatch_completed: None,
            risk: ToolRisk::ReadOnly,
        }),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    ));
    let mut actor = RuntimeActor::new(services.core_port(), services);
    mark_actor_serving(&mut actor);
    let (op_tx, mut op_rx) = mpsc::channel(8);
    let (proof_tx, _) = mpsc::channel(8);
    let (reply_tx, reply_rx) = oneshot::channel();
    actor
        .start_turn("a current accepted control result".into(), reply_tx, &op_tx)
        .await;
    next_round_completion(&mut actor, &mut op_rx, &op_tx, &proof_tx).await;
    reply_rx.await.unwrap().unwrap();
    entered.notified().await;
    release.notify_one();
    let mut completion = op_rx.recv().await.unwrap();
    assert_eq!(completion.kind, OpKind::Tool);
    completion.directive = Some(RuntimeDirective::Context(
        agent_contracts::ContextAction::GcHint {
            item_id: agent_contracts::ContextItemId::new(),
            keep_alive: true,
        },
    ));
    actor
        .require_effect_recovery("controlled unresolved usage boundary".into())
        .await;
    let before = directives.load(Ordering::SeqCst);
    actor
        .on_operation_completed(completion, &op_tx, &proof_tx)
        .await;
    assert_eq!(
        directives.load(Ordering::SeqCst),
        before,
        "a current generation is not authority to mutate after recovery was required"
    );
}

#[tokio::test]
async fn stale_user_input_maintenance_cannot_consume_a_new_turn_continuation() {
    let services = Arc::new(RuntimeServices::new(
        CoreAuthorityConfig::default(),
        Arc::new(TestContext),
        Arc::new(TestModel),
        Arc::new(TestTools),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    ));
    let mut actor = RuntimeActor::new(services.core_port(), services);
    mark_actor_serving(&mut actor);
    let (op_tx, mut op_rx) = mpsc::channel(1);
    let (proof_tx, _) = mpsc::channel(1);
    let (old_tx, old_rx) = oneshot::channel();
    actor.start_turn("old input".into(), old_tx, &op_tx).await;
    // The engine finished, but the actor has not admitted its completion.
    let stale = op_rx.recv().await.unwrap();
    actor
        .cancel_turn(TurnCancellationReason::Requested, None)
        .await
        .unwrap();
    assert!(matches!(old_rx.await.unwrap(), Err(AgentError::Cancelled)));
    let (new_tx, new_rx) = oneshot::channel();
    actor.start_turn("new input".into(), new_tx, &op_tx).await;
    let current_id = actor
        .state
        .turn
        .as_ref()
        .unwrap()
        .op
        .as_ref()
        .unwrap()
        .operation_id;
    actor.on_operation_completed(stale, &op_tx, &proof_tx).await;
    assert_eq!(
        actor
            .state
            .turn
            .as_ref()
            .unwrap()
            .op
            .as_ref()
            .unwrap()
            .operation_id,
        current_id
    );
    assert!(actor.state.maintenance.is_some());
    let current = op_rx.recv().await.unwrap();
    actor
        .on_operation_completed(current, &op_tx, &proof_tx)
        .await;
    new_rx.await.unwrap().unwrap();
    assert_eq!(
        actor.state.turn.as_ref().unwrap().turn_frame.user_message,
        "new input"
    );
    actor
        .cancel_turn(TurnCancellationReason::Requested, None)
        .await
        .unwrap();
}

#[tokio::test]
async fn after_model_completion_and_cancel_keep_one_terminal_at_the_actor_fence() {
    for cancel_first in [true, false] {
        let services = Arc::new(RuntimeServices::new(
            CoreAuthorityConfig::default(),
            Arc::new(TestContext),
            Arc::new(OneToolModel {
                rounds: AtomicUsize::new(1),
            }),
            Arc::new(TestTools),
            Arc::new(PolicyApprovalGate::read_only()),
            None,
        ));
        let core = services.core_port();
        let mut events = core.event_sender().subscribe();
        let mut actor = RuntimeActor::new(core, services);
        mark_actor_serving(&mut actor);
        let (op_tx, mut op_rx) = mpsc::channel(1);
        let (proof_tx, _) = mpsc::channel(1);
        let (reply_tx, reply_rx) = oneshot::channel();
        actor
            .start_turn("finish once".into(), reply_tx, &op_tx)
            .await;
        next_round_completion(&mut actor, &mut op_rx, &op_tx, &proof_tx).await;
        reply_rx.await.unwrap().unwrap();
        assert_eq!(
            actor.state.turn.as_ref().unwrap().turn_state,
            TurnState::Committing
        );
        let completed = op_rx.recv().await.unwrap();
        if cancel_first {
            assert!(matches!(
                actor
                    .cancel_turn(TurnCancellationReason::Requested, None)
                    .await,
                Err(AgentError::RecoveryRequired(_))
            ));
            actor
                .on_operation_completed(completed, &op_tx, &proof_tx)
                .await;
        } else {
            actor
                .on_operation_completed(completed, &op_tx, &proof_tx)
                .await;
            assert!(matches!(
                actor
                    .cancel_turn(TurnCancellationReason::Requested, None)
                    .await
                    .unwrap(),
                TurnCancelAck::NoActiveTurn
            ));
        }
        assert!(actor.state.turn.is_none() && actor.state.maintenance.is_none());
        assert_eq!(actor.state.recovery_required, cancel_first);
        let mut committed = 0;
        let mut failed = 0;
        while let Ok(envelope) = events.try_recv() {
            match envelope.event {
                RuntimeEvent::TurnCompleted => committed += 1,
                RuntimeEvent::TurnCommitFailed { .. } => failed += 1,
                _ => {}
            }
        }
        assert_eq!(
            (committed, failed),
            if cancel_first { (0, 1) } else { (1, 0) }
        );
    }
}

#[async_trait]
impl ModelTransport for TestModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
        unreachable!("restore fencing test never reaches the model")
    }
}

#[derive(Debug)]
struct TestTools;

#[async_trait]
impl ToolDispatcher for TestTools {
    fn specs(&self) -> Vec<ToolSpec> {
        Vec::new()
    }
    async fn execute(&self, _request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        unreachable!("restore fencing test never executes a tool")
    }
}

struct RecoveredOperationJournal {
    recovery: OperationJournalRecovery,
    seq: AtomicU64,
    transitions: Mutex<Vec<OperationJournalTransition>>,
}

impl OperationJournal for RecoveredOperationJournal {
    fn append_and_sync(
        &self,
        transition: &OperationJournalTransition,
    ) -> AgentResult<OperationJournalRecord> {
        let seq = self.seq.fetch_add(1, Ordering::AcqRel) + 1;
        self.transitions.lock().unwrap().push(transition.clone());
        Ok(OperationJournalRecord {
            version: OPERATION_JOURNAL_VERSION,
            seq,
            transition: transition.clone(),
        })
    }

    fn recover(&self) -> AgentResult<OperationJournalRecovery> {
        Ok(self.recovery.clone())
    }
}

struct FailAtOperationJournal {
    recovery: OperationJournalRecovery,
    seq: AtomicU64,
    fail_at: AtomicU64,
    transitions: Mutex<Vec<OperationJournalTransition>>,
}

impl OperationJournal for FailAtOperationJournal {
    fn append_and_sync(
        &self,
        transition: &OperationJournalTransition,
    ) -> AgentResult<OperationJournalRecord> {
        let seq = self.seq.fetch_add(1, Ordering::AcqRel) + 1;
        if self.fail_at.load(Ordering::Acquire) == seq {
            return Err(AgentError::Storage(
                "injected operation authority journal failure".into(),
            ));
        }
        self.transitions.lock().unwrap().push(transition.clone());
        Ok(OperationJournalRecord {
            version: OPERATION_JOURNAL_VERSION,
            seq,
            transition: transition.clone(),
        })
    }

    fn recover(&self) -> AgentResult<OperationJournalRecovery> {
        Ok(self.recovery.clone())
    }
}

#[derive(Debug, Default)]
struct OneToolModel {
    rounds: AtomicUsize,
}

#[async_trait]
impl ModelTransport for OneToolModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            tool_calls: true,
            ..ModelCapabilities::default()
        }
    }

    async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
        if self.rounds.fetch_add(1, Ordering::SeqCst) == 0 {
            Ok(ModelOutput {
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: "late-value-call".into(),
                    name: "test.late_value".into(),
                    arguments: serde_json::json!({}),
                }],
                usage: Default::default(),
                response_state: None,
            })
        } else {
            Ok(ModelOutput {
                content: "done".into(),
                tool_calls: Vec::new(),
                usage: Default::default(),
                response_state: None,
            })
        }
    }
}

/// Deliberately violates cooperative cancellation: its result arrives
/// only after the test releases it, even if Runtime cancelled its token.
#[derive(Debug)]
struct LateValueTool {
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    request_identity: Option<Arc<Mutex<Option<ToolOperationIdentity>>>>,
    dispatch_completed: Option<Arc<tokio::sync::Notify>>,
    risk: ToolRisk,
}

#[async_trait]
impl ToolDispatcher for LateValueTool {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "test.late_value".into(),
            description: "returns a late read-only value".into(),
            input_schema: serde_json::json!({"type": "object"}),
            risk: self.risk,
            output_budget: None,
            roles: Vec::new(),
        }]
    }

    async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        if let Some(identity) = &self.request_identity {
            *identity.lock().unwrap() = request
                .effect_context
                .as_ref()
                .map(|context| context.identity.clone());
        }
        self.entered.notify_one();
        self.release.notified().await;
        if let Some(completed) = &self.dispatch_completed {
            completed.notify_one();
        }
        Ok(ToolOutcome::Value(ToolOutput {
            call_id: request.call.id,
            tool_name: request.call.name,
            ok: true,
            summary: "late value".into(),
            model_content: "late value".into(),
            artifact_ref: None,
            metadata: serde_json::Value::Null,
        }))
    }
}

fn checkpoint(run_id: RunId) -> RuntimeCheckpoint {
    RuntimeCheckpoint {
        version: RUNTIME_CHECKPOINT_VERSION,
        run_metadata: RunMetadata {
            task_workspace_binding: None,
            run_id,
            created_at_ms: 0,
            provider_profile_digest: String::new(),
            system_policy_pin: None,
        },
        tasks: TaskManagerSnapshot {
            tasks: Vec::new(),
            active: None,
            completed: Vec::new(),
        },
        current_task_id: None,
        focus_revision: 0,
        last_surface_revision: 0,
        context: serde_json::Value::Null,
        capabilities: Vec::new(),
        authority: None,
        snapshot_sequence: 0,
        capability_generation: 0,
        unresolved_ack_debts: Vec::new(),
        event_cover_seq: 0,
        terminal_commit: false,
    }
}

async fn process_command(actor: &mut RuntimeActor, command: RuntimeCommand) {
    let (op_tx, _op_rx) = mpsc::channel(1);
    actor.process(command, &op_tx).await;
}

/// These unit tests exercise restore/operation internals without running the
/// actor loop. Put their actor at the already-proven startup boundary; startup
/// ordering itself is covered by the integration barrier tests.
fn mark_actor_serving(actor: &mut RuntimeActor) {
    actor.state.lifecycle = ActorLifecycle::Serving;
}

struct RejectCompactionAudit(std::sync::atomic::AtomicUsize);
#[async_trait]
impl agent_contracts::EventJournal for RejectCompactionAudit {
    async fn append(&self, event: &agent_contracts::RuntimeEventEnvelope) -> AgentResult<()> {
        if matches!(event.event, RuntimeEvent::ContextCompacted { .. }) {
            self.0.fetch_add(1, Ordering::SeqCst);
            return Err(AgentError::Io("injected compaction audit failure".into()));
        }
        Ok(())
    }
    async fn flush(&self) -> AgentResult<()> {
        Ok(())
    }
}

#[tokio::test]
async fn stale_compaction_audit_failure_is_not_marked_settled_or_replayed() {
    let journal = Arc::new(RejectCompactionAudit(AtomicUsize::new(0)));
    let services = Arc::new(RuntimeServices::new(
        CoreAuthorityConfig::default(),
        Arc::new(TestContext),
        Arc::new(TestModel),
        Arc::new(TestTools),
        Arc::new(PolicyApprovalGate::read_only()),
        Some(journal.clone()),
    ));
    let mut actor = RuntimeActor::new(services.core_port(), services);
    mark_actor_serving(&mut actor);
    let id = OperationId::new();
    let completion = || OperationCompletion {
        operation: OperationResult {
            run_id: actor.core.run_id(),
            turn_id: TurnId::new(),
            task_id: None,
            scope_id: None,
            operation_id: id,
            generation: 0,
            outcome: OperationOutcome::Completed,
        },
        kind: OpKind::Maintenance,
        model_role: None,
        malformed_model_tool_call: false,
        effect: None,
        lease: None,
        effect_id: None,
        argument_digest: None,
        attribution: None,
        verification_call: None,
        tool_identity: None,
        value_completion_pending: false,
        recovery_required: None,
        directive: None,
        disposition: ToolResultDisposition::TransientNoPersist,
        context_ack: None,
        materialization: None,
        gc: None,
        task_note_write: None,
        maintenance: Some(Ok(ContextMaintenanceReport {
            compactions: vec![agent_contracts::ContextCompaction {
                reason: agent_contracts::CompactionReason::RollingFold,
                input_tokens: 123,
                output_tokens: 7,
                source_items: 1,
                usage_identity: agent_contracts::UsageIdentity::Observed,
                cached_input_tokens: None,
                cache_write_input_tokens: None,
                cache_miss_input_tokens: None,
                attempts: 1,
                retries: 0,
            }],
            ..Default::default()
        })),
    };
    let first = completion();
    let duplicate = completion();
    let (op_tx, _) = mpsc::channel(1);
    let (proof_tx, _) = mpsc::channel(1);
    actor.on_operation_completed(first, &op_tx, &proof_tx).await;
    assert!(actor.state.recovery_required);
    assert!(actor.state.usage_audit_failures.contains(&id));
    assert!(!actor.usage_settled(id));
    actor
        .on_operation_completed(duplicate, &op_tx, &proof_tx)
        .await;
    assert_eq!(
        journal.0.load(Ordering::SeqCst),
        1,
        "an unconfirmed append cannot be retried as another compaction row"
    );
}

#[tokio::test]
async fn usage_audit_overflow_cannot_be_erased_by_checkpoint_restore() {
    let services = Arc::new(RuntimeServices::new(
        CoreAuthorityConfig::default(),
        Arc::new(TestContext),
        Arc::new(TestModel),
        Arc::new(TestTools),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    ));
    let mut actor = RuntimeActor::new(services.core_port(), services);
    mark_actor_serving(&mut actor);
    for _ in 0..=MAX_USAGE_ACCOUNTED_OPS {
        actor.note_usage_audit_failure(OperationId::new());
    }
    assert_eq!(
        actor.state.usage_audit_failures.len(),
        MAX_USAGE_ACCOUNTED_OPS
    );
    assert!(actor.state.usage_audit_overflow);
    actor.state.usage_audit_failures.clear();
    let snapshot = checkpoint(actor.core.run_id());
    assert!(matches!(
        actor.prepare_restore(snapshot).await,
        Err(AgentError::RecoveryRequired(_))
    ));
}

#[tokio::test]
async fn failed_budget_receipt_does_not_book_the_same_usage_twice() {
    let services = Arc::new(RuntimeServices::new(
        CoreAuthorityConfig::default(),
        Arc::new(TestContext),
        Arc::new(TestModel),
        Arc::new(TestTools),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    ));
    let mut actor = RuntimeActor::new(services.core_port(), services);
    mark_actor_serving(&mut actor);
    let mut events = actor.core.event_sender().subscribe();
    let task_id = TaskId::new();
    let operation_id = OperationId::new();
    actor.state.autonomous_budgets.insert(
        task_id,
        crate::autonomy::AutonomousRunBudget {
            owner_run_id: actor.core.run_id(),
            decision_limit: 8,
            decisions_used: 1,
            review_limit: 2,
            reviews_used: 0,
            transport_recoveries_used: 0,
            started_at_ms: 1,
            deadline_ms: 60_001,
            observed_at_ms: 2,
            stop_reason: None,
            durable_receipt: Some(crate::autonomy::AutonomousBudgetReceipt {
                last_dispatch: Some(operation_id),
                pending_usage: true,
                earlier_usage_unknown: false,
                origin: Some(crate::autonomy::DispatchOrigin {
                    run_id: actor.core.run_id(),
                    turn_id: TurnId::new(),
                    decision: 1,
                    checkpoint_sequence: 0,
                    previous_dispatch: None,
                }),
            }),
        },
    );
    let usage = agent_contracts::ModelUsage {
        input_tokens: Some(12),
        output_tokens: Some(3),
        ..Default::default()
    };
    let role = agent_contracts::ModelCallRole::Main;
    assert!(matches!(
        actor
            .record_model_usage(operation_id, role, &usage, true)
            .await,
        Err(AgentError::RecoveryRequired(_))
    ));
    assert!(actor.usage_settled(operation_id));
    assert_eq!(
        actor
            .pending_durable_autonomous_dispatch(operation_id)
            .map(|(task, _)| task),
        Some(task_id)
    );
    actor
        .record_model_usage(operation_id, role, &usage, true)
        .await
        .unwrap();
    let mut bookings = 0;
    while let Ok(envelope) = events.try_recv() {
        if matches!(envelope.event, RuntimeEvent::ModelUsed { .. }) {
            bookings += 1;
        }
    }
    assert_eq!(bookings, 1);
}

#[test]
fn actor_starts_fenced_when_core_recovery_is_unresolved() {
    let effect_id = EffectId::new();
    let operation_id = OperationId::new();
    let journal = Arc::new(RecoveredOperationJournal {
        recovery: OperationJournalRecovery {
            authority_epoch: 4,
            operations: vec![OperationSnapshot {
                identity: ToolOperationIdentity {
                    run_id: RunId::new(),
                    task_id: None,
                    turn_id: TurnId::new(),
                    scope_id: None,
                    operation_id,
                    generation: 4,
                    call_id: "generic-process".into(),
                    tool_name: "process.run".into(),
                    argument_digest: ArgumentDigest::sha256_bytes(b"process args"),
                },
                state: OperationState::Executing {
                    effect_id: Some(effect_id),
                },
            }],
            ..OperationJournalRecovery::default()
        },
        seq: AtomicU64::new(0),
        transitions: Mutex::new(Vec::new()),
    });
    let services = Arc::new(
        RuntimeServices::try_new(
            CoreAuthorityConfig::default(),
            Arc::new(TestContext),
            Arc::new(TestModel),
            Arc::new(TestTools),
            Arc::new(PolicyApprovalGate::read_only()),
            None,
            crate::services::AuthorityRecoveryServices::new(journal, None),
        )
        .unwrap(),
    );
    let core = services.core_port();
    assert!(matches!(
        core.recovery_status(),
        AuthorityRecoveryStatus::RecoveryRequired { .. }
    ));

    let actor = RuntimeActor::new(core, services);
    assert!(actor.state.recovery_required);
    assert_eq!(actor.state.generation, 5);
}

#[tokio::test]
async fn operation_query_remains_available_behind_the_recovery_fence() {
    let effect_id = EffectId::new();
    let operation_id = OperationId::new();
    let identity = ToolOperationIdentity {
        run_id: RunId::new(),
        task_id: None,
        turn_id: TurnId::new(),
        scope_id: None,
        operation_id,
        generation: 4,
        call_id: "query-recovery".into(),
        tool_name: "process.run".into(),
        argument_digest: ArgumentDigest::sha256_bytes(b"query recovery"),
    };
    let journal = Arc::new(RecoveredOperationJournal {
        recovery: OperationJournalRecovery {
            authority_epoch: 4,
            operations: vec![OperationSnapshot {
                identity: identity.clone(),
                state: OperationState::Executing {
                    effect_id: Some(effect_id),
                },
            }],
            ..OperationJournalRecovery::default()
        },
        seq: AtomicU64::new(0),
        transitions: Mutex::new(Vec::new()),
    });
    let services = Arc::new(
        RuntimeServices::try_new(
            CoreAuthorityConfig::default(),
            Arc::new(TestContext),
            Arc::new(TestModel),
            Arc::new(TestTools),
            Arc::new(PolicyApprovalGate::read_only()),
            None,
            crate::services::AuthorityRecoveryServices::new(journal, None),
        )
        .unwrap(),
    );
    let mut actor = RuntimeActor::new(services.core_port(), services);
    mark_actor_serving(&mut actor);
    assert!(actor.state.recovery_required);

    let (query_tx, query_rx) = oneshot::channel();
    process_command(
        &mut actor,
        RuntimeCommand::QueryOperation {
            operation_id,
            reply: query_tx,
        },
    )
    .await;
    let OperationQueryResult::Found { snapshot } = query_rx.await.unwrap().unwrap() else {
        panic!("recovery tooling must retain exact operation truth")
    };
    assert_eq!(snapshot.identity, identity);

    let (cancel_tx, cancel_rx) = oneshot::channel();
    process_command(
        &mut actor,
        RuntimeCommand::CancelOperation {
            identity,
            reply: cancel_tx,
        },
    )
    .await;
    assert!(matches!(
        cancel_rx.await.unwrap(),
        Err(AgentError::RecoveryRequired(_))
    ));
}

#[tokio::test]
async fn prepared_restore_stays_fenced_and_unpublished_until_finalize() {
    let services = Arc::new(RuntimeServices::new(
        CoreAuthorityConfig::default(),
        Arc::new(TestContext),
        Arc::new(TestModel),
        Arc::new(TestTools),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    ));
    let core = services.core_port();
    let mut events = core.event_sender().subscribe();
    let run_id = core.run_id();
    let mut actor = RuntimeActor::new(core, services);
    mark_actor_serving(&mut actor);

    let (prepare_tx, prepare_rx) = oneshot::channel();
    process_command(
        &mut actor,
        RuntimeCommand::PrepareRestore {
            checkpoint: checkpoint(run_id),
            reply: prepare_tx,
        },
    )
    .await;
    let restore_id = prepare_rx.await.unwrap().unwrap();

    assert!(actor.state.recovery_required);
    assert!(actor.state.pending_restore.is_some());
    assert!(events.try_recv().is_err(), "prepare must publish no event");

    let (mutation_tx, mutation_rx) = oneshot::channel();
    process_command(
        &mut actor,
        RuntimeCommand::SetFocus {
            goal: "must remain fenced".into(),
            reply: mutation_tx,
        },
    )
    .await;
    assert!(matches!(
        mutation_rx.await.unwrap(),
        Err(AgentError::RecoveryRequired(_))
    ));

    // A newer prepare replaces the pending attempt. Its token prevents
    // a delayed finalize from the old caller from committing/unfencing
    // this newer actor state.
    let (new_prepare_tx, new_prepare_rx) = oneshot::channel();
    process_command(
        &mut actor,
        RuntimeCommand::PrepareRestore {
            checkpoint: checkpoint(run_id),
            reply: new_prepare_tx,
        },
    )
    .await;
    let new_restore_id = new_prepare_rx.await.unwrap().unwrap();
    assert_ne!(restore_id, new_restore_id);

    let (stale_tx, stale_rx) = oneshot::channel();
    process_command(
        &mut actor,
        RuntimeCommand::FinalizeRestore {
            restore_id,
            capabilities_applied: true,
            reply: stale_tx,
        },
    )
    .await;
    assert!(matches!(
        stale_rx.await.unwrap(),
        Err(AgentError::InvalidRequest(_))
    ));
    assert!(actor.state.recovery_required);
    assert_eq!(
        actor
            .state
            .pending_restore
            .as_ref()
            .map(|pending| pending.restore_id),
        Some(new_restore_id)
    );
    assert!(
        events.try_recv().is_err(),
        "stale finalize publishes nothing"
    );

    let (finalize_tx, finalize_rx) = oneshot::channel();
    process_command(
        &mut actor,
        RuntimeCommand::FinalizeRestore {
            restore_id: new_restore_id,
            capabilities_applied: true,
            reply: finalize_tx,
        },
    )
    .await;
    finalize_rx.await.unwrap().unwrap();
    assert!(!actor.state.recovery_required);
    assert!(actor.state.pending_restore.is_none());
    let restored = events.try_recv().expect("finalize publishes restore event");
    assert!(matches!(
        restored.event,
        RuntimeEvent::RuntimeRestored {
            capabilities_applied: true,
            ..
        }
    ));
}

#[tokio::test]
async fn actor_epoch_mismatch_poison_is_fail_closed() {
    let services = Arc::new(RuntimeServices::new(
        CoreAuthorityConfig::default(),
        Arc::new(TestContext),
        Arc::new(TestModel),
        Arc::new(TestTools),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    ));
    let core = services.core_port();
    let mut actor = RuntimeActor::new(core.clone(), services);
    mark_actor_serving(&mut actor);
    let actor_epoch = actor.state.generation;
    core.advance_authority_epoch(actor_epoch).unwrap();

    assert!(matches!(
        actor.bump_generation(),
        Err(AgentError::RecoveryRequired(_))
    ));
    assert!(actor.state.recovery_required);
    assert_eq!(actor.state.generation, actor_epoch);

    let (mutation_tx, mutation_rx) = oneshot::channel();
    process_command(
        &mut actor,
        RuntimeCommand::SetFocus {
            goal: "must remain fenced".into(),
            reply: mutation_tx,
        },
    )
    .await;
    assert!(matches!(
        mutation_rx.await.unwrap(),
        Err(AgentError::RecoveryRequired(_))
    ));
}

#[tokio::test]
async fn cancelled_late_tool_value_stays_cancelled_in_core_operation_truth() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let services = Arc::new(RuntimeServices::new(
        CoreAuthorityConfig::default(),
        Arc::new(TestContext),
        Arc::new(OneToolModel::default()),
        Arc::new(LateValueTool {
            entered: entered.clone(),
            release: release.clone(),
            request_identity: None,
            dispatch_completed: None,
            risk: ToolRisk::ReadOnly,
        }),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    ));
    let core = services.core_port();
    let (handle, task) = spawn_runtime(services);
    let mut events = handle.subscribe();
    handle.start().await.unwrap();
    handle
        .user_message("run the late tool".into())
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .expect("tool did not enter execution");
    let cancelled_operation = match handle.cancel_turn().await.unwrap() {
        TurnCancelAck::Cancelled {
            operation_id: Some(operation_id),
            ..
        } => operation_id,
        acknowledgement => {
            panic!("active tool cancellation must name its operation: {acknowledgement:?}")
        }
    };
    let OperationQueryResult::Found { snapshot } = core.query_operation(cancelled_operation) else {
        panic!("the cancelled operation must remain queryable after turn cancellation")
    };
    assert!(matches!(
        snapshot.state,
        OperationState::Terminal {
            effect_id: None,
            terminal: OperationTerminal::CancelledBeforeCommit,
        }
    ));

    release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let envelope = events.recv().await.unwrap();
            if matches!(
                envelope.event,
                RuntimeEvent::Warning { ref message }
                    if message.contains("stale tool result dropped")
            ) {
                break;
            }
        }
    })
    .await
    .expect("actor did not process the late tool completion");

    let OperationQueryResult::Found { snapshot } = core.query_operation(cancelled_operation) else {
        panic!("the terminal operation must remain queryable")
    };
    assert!(matches!(
        snapshot.state,
        OperationState::Terminal {
            effect_id: None,
            terminal: OperationTerminal::CancelledBeforeCommit,
        }
    ));

    handle.stop().await.unwrap();
    task.await.unwrap();
}

#[tokio::test]
async fn precise_operation_cancel_rejects_identity_drift_and_returns_core_truth() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let observed_identity = Arc::new(Mutex::new(None));
    let services = Arc::new(RuntimeServices::new(
        CoreAuthorityConfig::default(),
        Arc::new(TestContext),
        Arc::new(OneToolModel::default()),
        Arc::new(LateValueTool {
            entered: entered.clone(),
            release: release.clone(),
            request_identity: Some(observed_identity.clone()),
            dispatch_completed: None,
            risk: ToolRisk::WorkspaceWrite,
        }),
        Arc::new(PolicyApprovalGate::permissive()),
        None,
    ));
    let (handle, task) = spawn_runtime(services);
    handle.start().await.unwrap();
    handle
        .user_message("run the precise-cancel tool".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .expect("tool did not enter execution");
    let identity = observed_identity
        .lock()
        .unwrap()
        .clone()
        .expect("Core must pass the admitted operation identity to the dispatcher");

    let OperationQueryResult::Found { snapshot } =
        handle.query_operation(identity.operation_id).await.unwrap()
    else {
        panic!("the active operation must be queryable")
    };
    assert_eq!(snapshot.identity, identity);
    assert!(matches!(
        snapshot.state,
        OperationState::Executing { effect_id: Some(_) }
    ));

    let mut drifted = identity.clone();
    drifted.call_id.push_str("-forged");
    assert!(matches!(
        handle.cancel_operation(drifted).await,
        Err(AgentError::InvalidRequest(_))
    ));
    assert!(matches!(
        handle.query_operation(identity.operation_id).await.unwrap(),
        OperationQueryResult::Found { ref snapshot }
            if matches!(snapshot.state, OperationState::Executing { .. })
    ));

    let OperationQueryResult::Found { snapshot } =
        handle.cancel_operation(identity.clone()).await.unwrap()
    else {
        panic!("successful precise cancellation must return retained Core truth")
    };
    assert_eq!(snapshot.identity, identity);
    assert!(matches!(
        snapshot.state,
        OperationState::Terminal {
            effect_id: Some(_),
            terminal: OperationTerminal::CancelledBeforeCommit,
        }
    ));

    assert!(matches!(
        handle.cancel_operation(identity).await,
        Err(AgentError::InvalidRequest(_))
    ));
    release.notify_one();
    handle.stop().await.unwrap();
    task.await.unwrap();
}

#[tokio::test]
async fn operation_cancel_losing_to_a_core_terminal_returns_truth_without_fencing() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let dispatch_completed = Arc::new(tokio::sync::Notify::new());
    let observed_identity = Arc::new(Mutex::new(None));
    let services = Arc::new(RuntimeServices::new(
        CoreAuthorityConfig::default(),
        Arc::new(TestContext),
        Arc::new(OneToolModel::default()),
        Arc::new(LateValueTool {
            entered: entered.clone(),
            release: release.clone(),
            request_identity: Some(observed_identity.clone()),
            dispatch_completed: Some(dispatch_completed.clone()),
            risk: ToolRisk::WorkspaceWrite,
        }),
        Arc::new(PolicyApprovalGate::permissive()),
        None,
    ));
    let core = services.core_port();
    let mut actor = RuntimeActor::new(core.clone(), services);
    mark_actor_serving(&mut actor);
    let (op_tx, mut op_rx) = mpsc::channel(1);
    let (proof_tx, _proof_rx) = mpsc::channel(8);

    let (focus_tx, focus_rx) = oneshot::channel();
    actor
        .process(
            RuntimeCommand::SetFocus {
                goal: "late cancel race".into(),
                reply: focus_tx,
            },
            &op_tx,
        )
        .await;
    focus_rx.await.unwrap().unwrap();
    let (message_tx, message_rx) = oneshot::channel();
    actor
        .process(
            RuntimeCommand::UserMessage {
                content: "run the late tool".into(),
                reply: message_tx,
            },
            &op_tx,
        )
        .await;
    next_round_completion(&mut actor, &mut op_rx, &op_tx, &proof_tx).await;
    message_rx.await.unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .expect("tool did not enter execution");
    let identity = observed_identity
        .lock()
        .unwrap()
        .clone()
        .expect("side-effecting dispatch carries the admitted identity");

    release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), dispatch_completed.notified())
        .await
        .expect("tool dispatch did not finish");
    let completion = op_rx.recv().await.expect("tool completion must be queued");
    core.cancel_operation(identity.clone()).unwrap();
    let epoch_before = actor.state.generation;

    let (cancel_tx, cancel_rx) = oneshot::channel();
    actor
        .process(
            RuntimeCommand::CancelOperation {
                identity: identity.clone(),
                reply: cancel_tx,
            },
            &op_tx,
        )
        .await;
    let OperationQueryResult::Found { snapshot } = cancel_rx.await.unwrap().unwrap() else {
        panic!("a cancellation race loser must receive retained Core truth")
    };
    assert_eq!(snapshot.identity, identity);
    assert!(matches!(
        snapshot.state,
        OperationState::Terminal {
            terminal: OperationTerminal::CancelledBeforeCommit,
            ..
        }
    ));
    assert_eq!(actor.state.generation, epoch_before);
    assert!(!actor.state.recovery_required);
    assert!(actor.state.turn.is_some());

    actor
        .on_operation_completed(completion, &op_tx, &proof_tx)
        .await;
}

#[tokio::test]
async fn partial_atomic_cancel_wal_failure_fences_actor_and_stays_queryable() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let observed_identity = Arc::new(Mutex::new(None));
    let journal = Arc::new(FailAtOperationJournal {
        recovery: OperationJournalRecovery::default(),
        seq: AtomicU64::new(0),
        fail_at: AtomicU64::new(u64::MAX),
        transitions: Mutex::new(Vec::new()),
    });
    let services = Arc::new(
        RuntimeServices::try_new(
            CoreAuthorityConfig::default(),
            Arc::new(TestContext),
            Arc::new(OneToolModel::default()),
            Arc::new(LateValueTool {
                entered: entered.clone(),
                release: release.clone(),
                request_identity: Some(observed_identity.clone()),
                dispatch_completed: None,
                risk: ToolRisk::WorkspaceWrite,
            }),
            Arc::new(PolicyApprovalGate::permissive()),
            None,
            crate::services::AuthorityRecoveryServices::new(journal.clone(), None),
        )
        .unwrap(),
    );
    let core = services.core_port();
    let mut actor = RuntimeActor::new(core.clone(), services);
    mark_actor_serving(&mut actor);
    let (op_tx, mut op_rx) = mpsc::channel(1);
    let (proof_tx, _proof_rx) = mpsc::channel(8);

    let (focus_tx, focus_rx) = oneshot::channel();
    actor
        .process(
            RuntimeCommand::SetFocus {
                goal: "atomic cancellation WAL fault".into(),
                reply: focus_tx,
            },
            &op_tx,
        )
        .await;
    focus_rx.await.unwrap().unwrap();
    let (message_tx, message_rx) = oneshot::channel();
    actor
        .process(
            RuntimeCommand::UserMessage {
                content: "run the tool".into(),
                reply: message_tx,
            },
            &op_tx,
        )
        .await;
    next_round_completion(&mut actor, &mut op_rx, &op_tx, &proof_tx).await;
    message_rx.await.unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .expect("tool did not enter execution");
    let identity = observed_identity
        .lock()
        .unwrap()
        .clone()
        .expect("side-effecting dispatch carries the admitted identity");

    // The atomic cancel writes EpochAdvanced first and the exact
    // cancellation terminal second. Fail only the second record: Core
    // must keep its in-memory epoch/state unpublished and both layers
    // must become observably fenced.
    let next = journal.seq.load(Ordering::Acquire) + 2;
    journal.fail_at.store(next, Ordering::Release);
    let mut events = core.event_sender().subscribe();
    let generation_before = actor.state.generation;
    let (cancel_tx, cancel_rx) = oneshot::channel();
    actor
        .process(
            RuntimeCommand::CancelOperation {
                identity: identity.clone(),
                reply: cancel_tx,
            },
            &op_tx,
        )
        .await;
    assert!(matches!(
        cancel_rx.await.unwrap(),
        Err(AgentError::RecoveryRequired(_))
    ));
    assert!(actor.state.recovery_required);
    assert_eq!(actor.state.generation, generation_before);
    assert_eq!(core.current_authority_epoch(), generation_before);
    assert!(matches!(
        core.recovery_status(),
        AuthorityRecoveryStatus::RecoveryRequired { .. }
    ));
    assert!(matches!(
        core.query_operation(identity.operation_id),
        OperationQueryResult::Found { ref snapshot }
            if matches!(snapshot.state, OperationState::Executing { .. })
    ));
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(1), events.recv())
            .await
            .unwrap()
            .unwrap()
            .event,
        RuntimeEvent::RecoveryRequired
    ));

    release.notify_one();
    let completion = tokio::time::timeout(Duration::from_secs(2), op_rx.recv())
        .await
        .expect("late tool completion timed out")
        .expect("late tool completion channel closed");
    actor
        .on_operation_completed(completion, &op_tx, &proof_tx)
        .await;
}

#[tokio::test]
async fn stale_resource_revalidation_cannot_overwrite_or_drop_a_new_operation() {
    struct Oracle {
        calls: AtomicUsize,
        release: tokio::sync::Notify,
    }
    #[async_trait]
    impl ResourceVersionOracle for Oracle {
        async fn revision(&self, _: &str) -> AgentResult<Option<String>> {
            let first = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
            if !first {
                self.release.notified().await;
            }
            Ok(Some(if first { "old-result" } else { "new-result" }.into()))
        }
    }
    let oracle = Arc::new(Oracle {
        calls: AtomicUsize::new(0),
        release: tokio::sync::Notify::new(),
    });
    let services = Arc::new(
        RuntimeServices::new(
            CoreAuthorityConfig::default(),
            Arc::new(TestContext),
            Arc::new(TestModel),
            Arc::new(TestTools),
            Arc::new(PolicyApprovalGate::read_only()),
            None,
        )
        .with_resource_version_oracle(oracle.clone()),
    );
    let mut actor = RuntimeActor::new(services.core_port(), services);
    mark_actor_serving(&mut actor);
    let (op_tx, mut op_rx) = mpsc::channel(4);
    let (proof_tx, _) = mpsc::channel(1);
    let mut stale = None;
    for text in ["old input", "new input"] {
        let (reply_tx, reply_rx) = oneshot::channel();
        actor.start_turn(text.into(), reply_tx, &op_tx).await;
        let input = op_rx.recv().await.unwrap();
        actor.on_operation_completed(input, &op_tx, &proof_tx).await;
        reply_rx.await.unwrap().unwrap();
        actor.state.turn.as_mut().unwrap().execution.checked_files =
            vec![crate::execution::ResourceFact {
                path: "source.txt".into(),
                digest: text.into(),
                freshness: ResourceFreshness::NeedsRevalidation,
                turn: 1,
                provenance: Default::default(),
                kind: Default::default(),
            }];
        let before_model = op_rx.recv().await.unwrap();
        assert_eq!(before_model.kind, OpKind::Maintenance);
        actor
            .on_operation_completed(before_model, &op_tx, &proof_tx)
            .await;
        assert_eq!(
            actor.state.turn.as_ref().unwrap().op.as_ref().unwrap().kind,
            OpKind::Revalidate
        );
        if text == "old input" {
            stale = Some(op_rx.recv().await.unwrap());
            actor
                .cancel_turn(TurnCancellationReason::Requested, None)
                .await
                .unwrap();
        }
    }
    let current_id = actor
        .state
        .turn
        .as_ref()
        .unwrap()
        .op
        .as_ref()
        .unwrap()
        .operation_id;
    actor
        .on_operation_completed(stale.unwrap(), &op_tx, &proof_tx)
        .await;
    assert_eq!(
        actor
            .state
            .turn
            .as_ref()
            .unwrap()
            .op
            .as_ref()
            .unwrap()
            .operation_id,
        current_id
    );
    assert!(actor.state.revalidation.is_some());
    assert_eq!(
        actor.state.turn.as_ref().unwrap().execution.checked_files[0].digest,
        "new input"
    );
    oracle.release.notify_one();
    let current = op_rx.recv().await.unwrap();
    actor
        .on_operation_completed(current, &op_tx, &proof_tx)
        .await;
    assert_eq!(
        actor.state.turn.as_ref().unwrap().execution.checked_files[0].digest,
        "new-result"
    );
    actor
        .cancel_turn(TurnCancellationReason::Requested, None)
        .await
        .unwrap();
}

fn test_active_turn(turn_id: TurnId, msg: &str) -> ActiveTurn {
    ActiveTurn {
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
        turn_id,
        turn_frame: TurnFrame::new(msg),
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
        revalidate_entry: false,
        workspace_observation: None,
        project_recall: Default::default(),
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
    }
}

#[tokio::test]
async fn evidence_review_settlement_and_followup_main_dispatch_reconcile_across_non_mutating_tail()
{
    let dir = tempfile::tempdir().unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let event_journal = Arc::new(
        agent_storage::FileEventJournal::open(workspace.state_dir().join("traces"))
            .await
            .unwrap(),
    );
    let mut services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        Arc::new(TestContext),
        Arc::new(TestModel),
        Arc::new(TestTools),
        Arc::new(PolicyApprovalGate::read_only()),
        Some(event_journal.clone()),
        crate::services::AuthorityRecoveryServices::new(
            Arc::new(
                agent_storage::FileOperationJournal::open(dir.path().join("operations.jsonl"))
                    .unwrap()
                    .0,
            ),
            None,
        ),
    )
    .unwrap()
    .with_artifact_workspace(workspace);
    services.set_autonomous_budget_publisher(agent_storage::publish_synced_file);
    let mut actor = RuntimeActor::new(services.core_port(), Arc::new(services));
    mark_actor_serving(&mut actor);
    let authority = actor.core.authority_checkpoint_marker().unwrap().unwrap();
    actor.state.autonomous_budget_journal = Some(authority.journal_id);

    let run_id = actor.core.run_id();
    let task_id = TaskId::new();
    let turn_id = TurnId::new();
    let op_main_1 = OperationId::new();
    let op_review = OperationId::new();
    let op_main_2 = OperationId::new();
    let snapshot_seq = 7u64;
    actor.state.task_id = Some(task_id);
    actor.state.durable_sequence = Some(snapshot_seq);
    let mut turn = test_active_turn(turn_id, "verify");
    turn.evidence_review.set_started_for_test(
        op_review,
        "verify-1",
        "python.unittest",
        "artifact://v1/r/p/d",
    );
    actor.state.turn = Some(turn);

    let observed = crate::autonomy::AutonomousRunBudget {
        owner_run_id: run_id,
        decision_limit: 10,
        decisions_used: 1,
        review_limit: 2,
        reviews_used: 0,
        transport_recoveries_used: 0,
        started_at_ms: 100,
        deadline_ms: 60_100,
        observed_at_ms: 110,
        stop_reason: None,
        durable_receipt: Some(crate::autonomy::AutonomousBudgetReceipt {
            last_dispatch: Some(op_main_1),
            pending_usage: false,
            earlier_usage_unknown: false,
            origin: Some(crate::autonomy::DispatchOrigin {
                run_id,
                turn_id,
                decision: 1,
                checkpoint_sequence: snapshot_seq,
                previous_dispatch: None,
            }),
        }),
    };
    let mut live_budget = observed.clone();
    live_budget.decisions_used = 2;
    actor.state.autonomous_budgets.insert(task_id, live_budget);

    // 1. Admit & settle evidence_review dispatch, then append non-mutating
    // preparation events before crash (ContextMaintained, Warning).
    actor
        .admit_durable_autonomous_dispatch(turn_id, op_review)
        .await
        .unwrap();
    actor
        .core
        .emit_event_durable(RuntimeEvent::AutonomousDispatchAccounted {
            task_id,
            turn_id,
            operation_id: op_review,
            decision: 2,
        })
        .await
        .unwrap();
    actor
        .settle_durable_autonomous_dispatch(task_id)
        .await
        .unwrap();
    actor
        .core
        .emit_event_durable(RuntimeEvent::ContextMaintained {
            trigger: ContextMaintenanceTrigger::BeforeModel,
            report: Default::default(),
        })
        .await
        .unwrap();
    actor
        .core
        .emit_event_durable(RuntimeEvent::Warning {
            message: "advisory preparation note".into(),
        })
        .await
        .unwrap();

    let binding = actor.autonomous_budget_binding().unwrap();
    let review_record = crate::autonomous_budget_store::BudgetRecord::new(
        task_id,
        binding,
        actor.state.autonomous_budgets[&task_id].clone(),
    );
    assert!(
        actor
            .dispatch_has_terminal_accounting(&review_record, &observed, snapshot_seq)
            .await,
        "settled evidence_review followed only by non-mutating preparation rows must not trigger CheckpointMismatch"
    );

    // 2. Follow-up main dispatch on the SAME checkpoint_sequence must preserve
    // checkpoint baseline `previous_dispatch = Some(op_main_1)` so crashing
    // after main settles also reconciles cleanly.
    actor
        .state
        .autonomous_budgets
        .get_mut(&task_id)
        .unwrap()
        .decisions_used = 3;
    actor
        .admit_durable_autonomous_dispatch(turn_id, op_main_2)
        .await
        .unwrap();
    let main_origin = actor.state.autonomous_budgets[&task_id]
        .durable_receipt
        .as_ref()
        .unwrap()
        .origin
        .as_ref()
        .unwrap();
    assert_eq!(main_origin.previous_dispatch, Some(op_main_1));

    actor
        .core
        .emit_event_durable(RuntimeEvent::AutonomousDispatchAccounted {
            task_id,
            turn_id,
            operation_id: op_main_2,
            decision: 3,
        })
        .await
        .unwrap();
    actor
        .settle_durable_autonomous_dispatch(task_id)
        .await
        .unwrap();
    let binding2 = actor.autonomous_budget_binding().unwrap();
    let main_record = crate::autonomous_budget_store::BudgetRecord::new(
        task_id,
        binding2,
        actor.state.autonomous_budgets[&task_id].clone(),
    );
    assert!(
        actor
            .dispatch_has_terminal_accounting(&main_record, &observed, snapshot_seq)
            .await,
        "main dispatch after settled read-only evidence_review on the same checkpoint must reconcile"
    );

    // 3. Negative control: a mutating/tool event after settlement MUST fail closed.
    actor
        .core
        .emit_event_durable(RuntimeEvent::ToolStarted {
            call: ToolCall {
                id: "call-1".into(),
                name: "fs.write".into(),
                arguments: serde_json::json!({}),
            },
        })
        .await
        .unwrap();
    assert!(
        !actor
            .dispatch_has_terminal_accounting(&main_record, &observed, snapshot_seq)
            .await,
        "a mutating tool event after settlement must still fail closed"
    );
}

#[tokio::test]
async fn cancel_pending_maintenance_records_unknown_usage_when_engine_work_started() {
    let entered = Arc::new(tokio::sync::Notify::new());
    struct HangingMaintainContext(Arc<tokio::sync::Notify>);
    #[async_trait]
    impl ContextEngine for HangingMaintainContext {
        async fn ingest(&self, _ingress: ContextIngress) -> AgentResult<()> {
            Ok(())
        }
        async fn maintain(
            &self,
            _trigger: ContextMaintenanceTrigger,
        ) -> AgentResult<ContextMaintenanceReport> {
            self.0.notify_one();
            std::future::pending::<()>().await;
            unreachable!()
        }
        async fn materialize(&self, query: ContextQuery) -> AgentResult<MaterializedContext> {
            TestContext.materialize(query).await
        }
        async fn open_scope(
            &self,
            kind: ScopeKind,
            parent: Option<ScopeId>,
        ) -> AgentResult<ScopeId> {
            TestContext.open_scope(kind, parent).await
        }
        async fn close_scope(
            &self,
            scope_id: ScopeId,
        ) -> AgentResult<Vec<agent_contracts::ContextStateTransition>> {
            TestContext.close_scope(scope_id).await
        }
        async fn diagnostics(&self) -> AgentResult<ContextDiagnostics> {
            TestContext.diagnostics().await
        }
        async fn inspect(&self, limit: usize) -> AgentResult<Vec<ContextItemSummary>> {
            TestContext.inspect(limit).await
        }
        async fn checkpoint(&self) -> AgentResult<serde_json::Value> {
            TestContext.checkpoint().await
        }
        async fn restore(&self, data: serde_json::Value) -> AgentResult<()> {
            TestContext.restore(data).await
        }
    }

    let services = Arc::new(RuntimeServices::new(
        CoreAuthorityConfig::default(),
        Arc::new(HangingMaintainContext(entered.clone())),
        Arc::new(TestModel),
        Arc::new(TestTools),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    ));
    let mut actor = RuntimeActor::new(services.core_port(), services);
    mark_actor_serving(&mut actor);
    let mut events = actor.core.event_sender().subscribe();
    let (op_tx, _op_rx) = mpsc::channel(4);
    actor.state.turn = Some(test_active_turn(TurnId::new(), "run maintenance"));

    actor.spawn_maintenance(maintenance::MaintenanceContinuation::BeforeModel, &op_tx);
    entered.notified().await;
    let op_id = actor
        .state
        .turn
        .as_ref()
        .unwrap()
        .op
        .as_ref()
        .unwrap()
        .operation_id;
    actor
        .state
        .turn
        .as_ref()
        .unwrap()
        .op
        .as_ref()
        .unwrap()
        .abort
        .as_ref()
        .unwrap()
        .abort();
    actor.cancel_pending_maintenance(None).await.unwrap();

    assert!(actor.usage_already_accounted(op_id));
    let mut saw_unknown_maintenance = false;
    while let Ok(envelope) = events.try_recv() {
        if let RuntimeEvent::ModelUsed {
            role,
            usage_identity,
            ..
        } = envelope.event
            && role == agent_contracts::ModelCallRole::Maintenance
            && usage_identity == agent_contracts::UsageIdentity::Unknown
        {
            saw_unknown_maintenance = true;
        }
    }
    assert!(
        saw_unknown_maintenance,
        "cancelling in-flight maintenance after engine work started must emit an unknown Maintenance usage row"
    );
}

#[tokio::test]
async fn evidence_review_lifecycle_handles_empty_unverified_newer_verify_failures_and_audit_fence()
{
    #[derive(Debug)]
    struct ReviewCapableModel;
    #[async_trait]
    impl ModelTransport for ReviewCapableModel {
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities {
                streaming: false,
                tool_calls: true,
                max_output_tokens: 2048,
                context_window: Some(32_000),
            }
        }
        async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
            unreachable!("evidence review lifecycle unit test never invokes the network transport")
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let services = Arc::new(
        RuntimeServices::new(
            CoreAuthorityConfig::default(),
            Arc::new(TestContext),
            Arc::new(ReviewCapableModel),
            Arc::new(TestTools),
            Arc::new(PolicyApprovalGate::read_only()),
            None,
        )
        .with_artifact_workspace(workspace.clone())
        .with_evidence_review(true),
    );
    let mut actor = RuntimeActor::new(services.core_port(), services);
    mark_actor_serving(&mut actor);
    let mut events = actor.core.event_sender().subscribe();
    let (op_tx, _op_rx) = mpsc::channel(4);
    let (proof_tx, _proof_rx) = mpsc::channel(1);
    let task_id = TaskId::new();
    let turn_id = TurnId::new();
    actor.state.task_id = Some(task_id);
    actor.state.turn = Some(test_active_turn(turn_id, "verify changes"));

    // MA-0FA-2a: structured JSON with `unverified: []` must be cleared after
    // parent consumes it once (never re-injected on later rounds).
    let review_op = OperationId::new();
    let parent_op = OperationId::new();
    let run_id = actor.core.run_id();
    let digest_v1 = ContentDigest::sha256_bytes(b"source-v1");
    let receipt_v1 = format!("artifact://v1/{run_id}/process/{digest_v1}");
    actor
        .state
        .turn
        .as_mut()
        .unwrap()
        .evidence_review
        .set_started_with_digest_for_test(
            review_op,
            "v1",
            "python.unittest",
            &receipt_v1,
            digest_v1,
        );
    assert!(
        actor
            .settle_evidence_review(
                review_op,
                r#"{"observed":"All 5 cases passed.","unverified":[]}"#,
                &[],
            )
            .await
    );
    assert_eq!(
        actor.mark_packed_evidence_review(parent_op, None, None),
        Some(review_op)
    );
    actor.settle_packed_evidence_review(parent_op);
    assert!(
        !actor
            .state
            .turn
            .as_ref()
            .unwrap()
            .evidence_review
            .has_report_for_test(),
        "empty unverified: [] must clear ReviewReport::Full after parent consumes it"
    );

    // MA-0FA-2b: unstructured prose degrades to compact Limits instead of keeping Full.
    assert!(
        actor
            .settle_evidence_review(review_op, "All cases ran; check timeout edge case.", &[])
            .await
    );
    assert_eq!(
        actor.mark_packed_evidence_review(parent_op, None, None),
        Some(review_op)
    );
    actor.settle_packed_evidence_review(parent_op);
    assert!(
        actor
            .state
            .turn
            .as_ref()
            .unwrap()
            .evidence_review
            .is_limits_for_test(),
        "unstructured prose must degrade from Full to compact Limits after parent consumes it"
    );

    // MA-1: when a newer valid verification run `v2` supersedes `v1` for the
    // same recipe, current_evidence_review_report must return None (NOT a false
    // "Evidence review of v1 was withheld ... source_unconfirmed" that suppresses
    // verified_closeout), AND prepare_evidence_review must admit a fresh review
    // for `v2` rather than returning None because `started.is_some()`.
    let digest_v2 = ContentDigest::sha256_bytes(b"source-v2");
    let mut draft = workspace
        .create_artifact(run_id, "process", "log")
        .await
        .unwrap();
    tokio::io::AsyncWriteExt::write_all(&mut draft, b"Ran 5 tests\nOK\n")
        .await
        .unwrap();
    let receipt_v2 = workspace.seal_artifact(draft).await.unwrap();
    let v2_output = ToolOutput {
        call_id: "v2".into(),
        tool_name: "verify.run".into(),
        ok: true,
        summary: "passed".into(),
        model_content: "Ran 5 tests\nOK\n".into(),
        artifact_ref: Some(receipt_v2.clone()),
        metadata: serde_json::json!({
            "artifact_truncated": false,
            "runner_evidence": {"reported_counts": {"executed": 5, "passed": 5}},
        }),
    };
    let v2_facts = agent_contracts::ToolExecutionFacts::empty()
        .with_process_outcome(agent_contracts::ExecutionProcessOutcome {
            state: agent_contracts::ExecutionProcessState::Exited,
            exit_code: Some(0),
            success: Some(true),
            output_pending: false,
        })
        .with_verification_probe(agent_contracts::VerificationProbe {
            recipe_id: "python.unittest".into(),
            recipe_revision: "fixture".into(),
            definition_digest: format!("sha256-{digest_v2}"),
        })
        .with_verification_source_digest(Some(digest_v2));
    {
        let turn = actor.state.turn.as_mut().unwrap();
        turn.execution
            .verifications
            .push(crate::execution::VerificationFact {
                summary: "passed".into(),
                ok: true,
                turn: 1,
                anchor_revision: 0,
                workspace_revision: 0,
                source_tool_name: "verify.run".into(),
                argument_digest: ArgumentDigest::from_json(&serde_json::json!({"call": "v2"}))
                    .to_string(),
                verification_identity: "verify.run:python.unittest".into(),
                directive_revision: 0,
                evidence_ref: Some(receipt_v2.clone()),
                recipe_provenance: None,
                observation_window_ms: None,
                recipe_observation: Some(Box::new(
                    crate::execution::VerificationRecipeObservation {
                        probe: agent_contracts::VerificationProbe {
                            recipe_id: "python.unittest".into(),
                            recipe_revision: "fixture".into(),
                            definition_digest: format!("sha256-{digest_v2}"),
                        },
                        purpose: None,
                        exited: true,
                        source_read_only: true,
                        source_digest: Some(digest_v2),
                        source_scope: agent_contracts::VerificationSourceScope::Project,
                        reported_counts: Some(agent_contracts::SuiteCounts {
                            executed: 5,
                            ..Default::default()
                        }),
                        reported_selection: None,
                        procedural_receipt: None,
                        source_changed: false,
                        source_unconfirmed: false,
                        read_only_failure_witness: None,
                        comparable_failure_exit: None,
                        failure_excerpt: None,
                    },
                )),
            });
        turn.turn_frame.steps.push(TurnFrameStep::ToolResult {
            output: v2_output,
            scope_id: None,
            disposition: ToolResultDisposition::PersistObservation,
            facts: Some(Box::new(v2_facts)),
        });
    }
    assert!(
        actor.current_evidence_review_report().is_none(),
        "a newer valid verification receipt must supersede the older review without emitting a stale withheld warning"
    );
    let parent_with_task_manage = ModelInput {
        tool_schemas: vec![ToolSpec {
            name: "task.manage".into(),
            description: "Manage persistent task state".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string" },
                    "next_action": { "type": "string" },
                    "evidence_refs": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["action"]
            }),
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            roles: Vec::new(),
        }],
        ..ModelInput::default()
    };
    let original_schema = parent_with_task_manage.tool_schemas[0].input_schema.clone();
    let packet_v2 = actor
        .prepare_evidence_review(
            &parent_with_task_manage,
            &crate::prompt::ProtocolBodyAssemblyStats::default(),
            16_000,
            false,
        )
        .await;
    assert!(
        packet_v2.is_some(),
        "a newer verify.run call `v2` must be eligible for a fresh review even though `v1` was reviewed earlier in the same turn"
    );
    assert_eq!(
        parent_with_task_manage.tool_schemas[0].input_schema, original_schema,
        "evidence review pricing must never mutate parent task.manage schema (MA-0FA-1)"
    );

    // MA-2: reviewer failure WITHOUT complete usage (e.g. 45s timeout with
    // usage: None) must degrade gracefully with a warning and unknown usage row
    // instead of failing the parent turn.
    let failing_review_op = OperationId::new();
    let turn = actor.state.turn.as_mut().unwrap();
    turn.evidence_review.set_started_with_digest_for_test(
        failing_review_op,
        "v2",
        "python.unittest",
        &receipt_v2,
        digest_v2,
    );
    turn.op = Some(InFlightOp {
        operation_id: failing_review_op,
        turn_id,
        generation: actor.state.generation,
        kind: OpKind::Model,
        scope_id: None,
        tool_identity: None,
        cancel: CancellationToken::new(),
        abort: None,
    });
    actor
        .on_operation_completed(
            OperationCompletion {
                operation: OperationResult {
                    run_id,
                    turn_id,
                    task_id: Some(task_id),
                    scope_id: None,
                    operation_id: failing_review_op,
                    generation: actor.state.generation,
                    outcome: OperationOutcome::Failed {
                        class: RuntimeFailureClass::Runtime,
                        retryable: false,
                        message: "independent evidence review exceeded its time budget".into(),
                        usage: None,
                    },
                },
                kind: OpKind::Model,
                model_role: Some(agent_contracts::ModelCallRole::EvidenceReview),
                malformed_model_tool_call: false,
                effect: None,
                lease: None,
                effect_id: None,
                argument_digest: None,
                attribution: None,
                verification_call: None,
                tool_identity: None,
                value_completion_pending: false,
                recovery_required: None,
                directive: None,
                disposition: ToolResultDisposition::PersistObservation,
                context_ack: None,
                maintenance: None,
                materialization: None,
                gc: None,
                task_note_write: None,
            },
            &op_tx,
            &proof_tx,
        )
        .await;
    assert!(
        actor.state.turn.is_some(),
        "reviewer timeout without usage must NOT kill the parent turn"
    );
    assert!(actor.usage_already_accounted(failing_review_op));
    let mut saw_warning = false;
    let mut saw_failure = false;
    let mut saw_unknown_review_usage = false;
    while let Ok(envelope) = events.try_recv() {
        match envelope.event {
            RuntimeEvent::Warning { message }
                if message.contains("Independent evidence review could not produce a report") =>
            {
                saw_warning = true;
            }
            RuntimeEvent::Failure { .. } | RuntimeEvent::TurnFailed { .. } => {
                saw_failure = true;
            }
            RuntimeEvent::ModelUsed {
                role,
                usage_identity,
                ..
            } if role == agent_contracts::ModelCallRole::EvidenceReview
                && usage_identity == agent_contracts::UsageIdentity::Unknown =>
            {
                saw_unknown_review_usage = true;
            }
            _ => {}
        }
    }
    assert!(saw_warning);
    assert!(
        !saw_failure,
        "reviewer failure must not emit Failure/TurnFailed"
    );
    assert!(saw_unknown_review_usage);

    // Clean up spawned maintenance from advance_turn before testing MA-3 fence.
    actor
        .cancel_turn(TurnCancellationReason::Requested, None)
        .await
        .unwrap();

    // MA-3: unresolved usage_audit_failures must block prepare_evidence_review
    // and fence dispatch_evidence_review.
    let mut fenced_turn = test_active_turn(TurnId::new(), "verify fenced");
    fenced_turn
        .turn_frame
        .steps
        .push(TurnFrameStep::ToolResult {
            output: ToolOutput {
                call_id: "v3".into(),
                tool_name: "verify.run".into(),
                ok: true,
                summary: "passed".into(),
                model_content: "Ran 5 tests\nOK\n".into(),
                artifact_ref: Some(receipt_v2.clone()),
                metadata: serde_json::json!({
                    "artifact_truncated": false,
                    "runner_evidence": {"reported_counts": {"executed": 5}},
                }),
            },
            scope_id: None,
            disposition: ToolResultDisposition::PersistObservation,
            facts: None,
        });
    actor.state.turn = Some(fenced_turn);
    actor.state.usage_audit_failures.push(OperationId::new());
    assert!(
        actor
            .prepare_evidence_review(
                &ModelInput::default(),
                &crate::prompt::ProtocolBodyAssemblyStats::default(),
                16_000,
                false,
            )
            .await
            .is_none(),
        "prepare_evidence_review must return None while usage_audit_failures is non-empty"
    );
    let packet = evidence_review::ReviewPacket::for_test("v3", "python.unittest");
    actor.dispatch_evidence_review(packet, &op_tx).await;
    assert!(
        actor.state.recovery_required,
        "dispatch_evidence_review must respect usage_audit_failures fence"
    );
}

#[tokio::test]
async fn work_task_defaults_apply_evidence_required_criteria_and_tools_to_new_start_work_tasks_only()
 {
    let services = Arc::new(RuntimeServices::new(
        CoreAuthorityConfig::default(),
        Arc::new(TestContext),
        Arc::new(TestModel),
        Arc::new(TestTools),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    ));
    let mut actor = RuntimeActor::new(services.core_port(), services);
    mark_actor_serving(&mut actor);
    let (op_tx, _op_rx) = mpsc::channel(8);

    // Reject EvidenceRequired without criteria fail-closed.
    let (reply_tx, reply_rx) = oneshot::channel();
    actor
        .process(
            RuntimeCommand::ConfigureWorkTaskDefaults {
                defaults: crate::WorkTaskDefaults {
                    completion_policy: Some(crate::task::TaskCompletionPolicy::EvidenceRequired),
                    acceptance_criteria: Vec::new(),
                    required_tools: Vec::new(),
                    capture_project_baseline: false,
                },
                reply: reply_tx,
            },
            &op_tx,
        )
        .await;
    assert!(
        reply_rx.await.unwrap().is_err(),
        "EvidenceRequired work task defaults without criteria must fail closed"
    );

    // Install valid operator defaults before any task exists.
    let criterion = crate::task::AcceptanceCriterion {
        description: "Unit tests pass".into(),
        coverage_domain: "unit".into(),
        domain_declaration_revision: 1,
        domain_source_digest: ContentDigest::sha256_bytes(b"direct.exact").to_string(),
    };
    let (reply_tx, reply_rx) = oneshot::channel();
    actor
        .process(
            RuntimeCommand::ConfigureWorkTaskDefaults {
                defaults: crate::WorkTaskDefaults {
                    completion_policy: Some(crate::task::TaskCompletionPolicy::EvidenceRequired),
                    acceptance_criteria: vec![criterion.clone()],
                    required_tools: vec![ToolSurfaceRequirement {
                        tool_name: "verify.run".into(),
                        demand: ToolSurfaceDemand::MustSurface,
                        reason: "operator session requirement".into(),
                    }],
                    capture_project_baseline: false,
                },
                reply: reply_tx,
            },
            &op_tx,
        )
        .await;
    reply_rx.await.unwrap().unwrap();

    // StartWork creates a brand-new task and atomically installs EvidenceRequired,
    // operator criteria, operator required_tools, and task.manage.
    let submission = actor
        .start_work("verify the module".into(), "req-1".into(), &op_tx)
        .await
        .unwrap();
    let task = actor.state.tasks.get(submission.task_id).unwrap();
    assert_eq!(
        task.anchor.completion_policy,
        crate::task::TaskCompletionPolicy::EvidenceRequired
    );
    assert_eq!(task.anchor.acceptance_criteria, vec![criterion]);
    assert!(
        task.tool_requirements
            .entries
            .iter()
            .any(|req| req.tool_name == "verify.run")
    );
    assert!(
        task.tool_requirements
            .entries
            .iter()
            .any(|req| req.tool_name == "task.manage")
    );
    let revision_after_create = task.anchor.revision;

    actor
        .cancel_turn(TurnCancellationReason::Requested, None)
        .await
        .unwrap();

    // Re-configuring defaults after a task exists must fail closed.
    let (reply_tx, reply_rx) = oneshot::channel();
    actor
        .process(
            RuntimeCommand::ConfigureWorkTaskDefaults {
                defaults: crate::WorkTaskDefaults::default(),
                reply: reply_tx,
            },
            &op_tx,
        )
        .await;
    assert!(reply_rx.await.unwrap().is_err());

    // Resuming the same task via StartWork must NOT re-patch its existing anchor.
    let resumed = actor
        .start_work("verify the module".into(), "req-2".into(), &op_tx)
        .await
        .unwrap();
    assert_eq!(resumed.task_id, submission.task_id);
    assert_eq!(
        actor
            .state
            .tasks
            .get(resumed.task_id)
            .unwrap()
            .anchor
            .revision,
        revision_after_create
    );
    actor
        .cancel_turn(TurnCancellationReason::Requested, None)
        .await
        .unwrap();
}

#[tokio::test]
async fn pre_effect_checkpoint_marker_skips_redundant_checkpoint_while_holding_effect_lock() {
    #[derive(Debug)]
    struct NoopEffect;
    #[async_trait]
    impl Effect for NoopEffect {
        fn describe(&self) -> String {
            "noop project memory effect".into()
        }
        async fn commit(self: Box<Self>) -> EffectReceipt {
            EffectReceipt::Applied {
                durability: EffectDurability::Durable,
                evidence: Some("project-memory:test:1".into()),
            }
        }
        async fn rollback(self: Box<Self>, _reason: &str) -> AgentResult<()> {
            Ok(())
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
    let services = Arc::new(
        RuntimeServices::try_new(
            CoreAuthorityConfig::default(),
            Arc::new(TestContext),
            Arc::new(TestModel),
            Arc::new(TestTools),
            Arc::new(PolicyApprovalGate::read_only()),
            None,
            crate::services::AuthorityRecoveryServices::new(
                Arc::new(
                    agent_storage::FileOperationJournal::open(dir.path().join("operations.jsonl"))
                        .unwrap()
                        .0,
                ),
                None,
            ),
        )
        .unwrap()
        .with_artifact_workspace(workspace),
    );
    let mut actor = RuntimeActor::new(services.core_port(), services);
    mark_actor_serving(&mut actor);
    let authority = actor.core.authority_checkpoint_marker().unwrap().unwrap();
    actor.state.autonomous_budget_journal = Some(authority.journal_id);
    let (op_tx, _op_rx) = mpsc::channel(4);
    let (proof_tx, _proof_rx) = mpsc::channel(1);
    let task_id = actor.apply_focus("publish note".into()).await.unwrap();
    let turn_id = TurnId::new();
    let op_id = OperationId::new();
    let run_id = actor.core.run_id();
    actor.state.snapshot_sequence = 5;
    actor.state.durable_sequence = Some(5);
    actor.state.checkpoint_debt.clear();
    actor.state.pre_effect_checkpoint = Some((op_id, 5));

    let mut turn = test_active_turn(turn_id, "publish note");
    turn.op = Some(InFlightOp {
        operation_id: op_id,
        turn_id,
        generation: actor.state.generation,
        kind: OpKind::Tool,
        scope_id: None,
        tool_identity: None,
        cancel: CancellationToken::new(),
        abort: None,
    });
    actor.state.turn = Some(turn);

    actor
        .on_operation_completed(
            OperationCompletion {
                operation: OperationResult {
                    run_id,
                    turn_id,
                    task_id: Some(task_id),
                    scope_id: None,
                    operation_id: op_id,
                    generation: actor.state.generation,
                    outcome: OperationOutcome::ToolOutput(ToolOutput {
                        call_id: "pm-1".into(),
                        tool_name: agent_contracts::PROJECT_MEMORY_TOOL.into(),
                        ok: true,
                        summary: "published".into(),
                        model_content: "published".into(),
                        artifact_ref: None,
                        metadata: serde_json::json!({}),
                    }),
                },
                kind: OpKind::Tool,
                model_role: None,
                malformed_model_tool_call: false,
                effect: Some(Box::new(NoopEffect)),
                lease: None,
                effect_id: Some(EffectId::new()),
                argument_digest: Some(ArgumentDigest::from_json(&serde_json::json!({}))),
                attribution: None,
                verification_call: None,
                tool_identity: None,
                value_completion_pending: false,
                recovery_required: None,
                directive: None,
                disposition: ToolResultDisposition::TransientNoPersist,
                context_ack: None,
                maintenance: None,
                materialization: None,
                gc: None,
                task_note_write: None,
            },
            &op_tx,
            &proof_tx,
        )
        .await;

    assert_eq!(
        actor.state.snapshot_sequence, 5,
        "covered pre_effect_checkpoint must NOT re-run checkpoint_before_autonomous_effect while holding the prepared effect lock"
    );
    assert!(
        actor.state.effect_commit.is_some(),
        "effect commit worker must be spawned immediately without waiting on checkpoint I/O"
    );
    if let Some(worker) = actor.state.effect_commit.take() {
        let _ = worker.await;
    }
}
