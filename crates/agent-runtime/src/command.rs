//! Runtime commands and the handle callers use to drive the actor.

use agent_contracts::{
    AgentError, AgentResult, ContextItemSummary, OperationId, OperationQueryResult, RunId,
    RuntimeEventEnvelope, TaskId, ToolOperationIdentity, ToolSurfaceRequirement, TurnCancelAck,
};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::checkpoint::RuntimeCheckpoint;
use crate::task::{AnchorPatch, TaskAnchor, TaskInfo};
use crate::work::{
    CancelOutcome, ContinueOutcome, RuntimeStatusSnapshot, SteeringOutcome, SuspendOutcome,
    TaskActivation, TaskDetailSnapshot, TurnIdentityExpectation, WorkSubmission,
    WorkSubmissionQuery,
};

/// Reply channel back to the caller of a command.
pub type Reply<T> = oneshot::Sender<T>;

/// Host-installed defaults applied atomically when `StartWork` creates a new
/// task (never overriding existing or restored tasks, never checkpointed, and
/// never model-routable).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkTaskDefaults {
    pub completion_policy: Option<crate::task::TaskCompletionPolicy>,
    pub acceptance_criteria: Vec<crate::task::AcceptanceCriterion>,
    pub required_tools: Vec<ToolSurfaceRequirement>,
    pub capture_project_baseline: bool,
}

/// Everything a caller can ask the runtime to do. Commands are serialized by
/// the actor: no two runtime mutations run concurrently, which removes the
/// structural race where focus/pin/task commands interleaved with a turn.
#[derive(Debug)]
pub enum RuntimeCommand {
    /// A local caller can assess a committed investigation. No model tool
    /// or remote runtime command exposes either entry point.
    GuideResults {
        task_id: TaskId,
        reply: Reply<AgentResult<Vec<agent_contracts::GuideResultView>>>,
    },
    ReportGuideResult {
        task_id: TaskId,
        turn_id: agent_contracts::TurnId,
        expected_revision: u64,
        result: agent_contracts::ReplyResult,
        reason: Option<agent_contracts::GuideFeedbackReason>,
        reply: Reply<AgentResult<u64>>,
    },
    TaskUserDirections {
        reply: Reply<AgentResult<Option<crate::TaskUserDirections>>>,
    },
    ReplaceUserDirections {
        task_id: TaskId,
        base_revision: u64,
        content: String,
        reply: Reply<AgentResult<()>>,
    },
    ForgetUserDirections {
        task_id: TaskId,
        base_revision: u64,
        input_ids: Vec<agent_contracts::RuntimeInputId>,
        reply: Reply<AgentResult<u64>>,
    },
    Start {
        reply: Reply<AgentResult<()>>,
    },
    /// Host opts into durable directive admission on a configured workspace.
    /// Not model-routable and never an effect authorization.
    EnableDurableTurnAdmission {
        reply: Reply<AgentResult<()>>,
    },
    /// Local host enables persistence of autonomous decisions before opening a named session.
    EnableDurableAutonomousBudget {
        resume_with_unknown_usage: Option<TaskId>,
        resume_with_model_change: Option<TaskId>,
        reply: Reply<AgentResult<()>>,
    },
    /// Explicit host policy for a fresh Native execution; never model-routable.
    EnableAutonomousExecution {
        policy: crate::AutonomousExecutionPolicy,
        reply: Reply<AgentResult<()>>,
    },
    /// Host-selected stopping target. Never grants task-completion authority.
    EnableAutonomousVerifiedCompletion {
        policy: crate::AutonomousExecutionPolicy,
        reply: Reply<AgentResult<()>>,
    },
    ConfigureAutonomousTransportRecovery {
        limit: u8,
        reply: Reply<AgentResult<()>>,
    },
    ConfigureSettledProbeCompletion {
        enabled: bool,
        reply: Reply<AgentResult<()>>,
    },
    /// Host-installed defaults for newly created `StartWork` tasks (e.g.
    /// operator profile `require_verified_completion`, `criteria`,
    /// `required_tools`, and project baseline capture). Must be configured
    /// before creating or restoring tasks; never overrides existing tasks.
    ConfigureWorkTaskDefaults {
        defaults: WorkTaskDefaults,
        reply: Reply<AgentResult<()>>,
    },
    /// 用户对话。Actor 收成 `RuntimeInputEnvelope`（Dialogue / UserSteering）。
    /// 周转中最多排队一条；`/cancel` `/focus` `/done` 不走这条命令。
    UserMessage {
        content: String,
        reply: Reply<AgentResult<()>>,
    },
    /// 显式改焦点。直达命令，不经 UserMessage 解释。
    SetFocus {
        goal: String,
        reply: Reply<AgentResult<()>>,
    },
    /// Atomic long-task submission shared by every client (P1): the actor
    /// creates/resumes the task, attaches the `task.manage` surface when the
    /// set is empty and applies the goal as the first input — all inside this
    /// one serialized command, so another client's SetFocus/Submit can never
    /// interleave between them. `client_request_id` is the caller's logical
    /// submission key: same id + same goal is an idempotent retry returning
    /// the original admission; same id + a different goal is rejected.
    StartWork {
        goal: String,
        client_request_id: String,
        reply: Reply<AgentResult<WorkSubmission>>,
    },
    /// F5: in-task steering/correction. Unlike `StartWork` this NEVER creates
    /// or re-focuses a task: it applies the caller's correction to the task
    /// the runtime is already on (or queues it behind the running turn), and
    /// refuses with the live identity attached when `expected_task_id` names a
    /// different task. The comparison happens inside this one serialized
    /// command, so no client can act on a stale snapshot.
    InputReceipts {
        task: TaskId,
        reply: Reply<AgentResult<agent_platform_protocol::TaskInputsResponse>>,
    },
    WorkInput {
        request: agent_platform_protocol::WorkInputRequest,
        reply: Reply<AgentResult<agent_platform_protocol::WorkInputReceipt>>,
    },
    SteerActiveTask {
        instruction: String,
        expected_task_id: Option<TaskId>,
        reply: Reply<AgentResult<SteeringOutcome>>,
    },
    /// Activate an existing task by id (resuming its scopes in the engine).
    /// The id IS the expected identity: an unknown or completed task is a
    /// typed rejection, never a guess at "whatever is current".
    ActivateTask {
        task_id: TaskId,
        reply: Reply<AgentResult<TaskActivation>>,
    },
    /// Suspend the active task without completing it (focus cleared). When
    /// `expected_task_id` is named the actor compares it against the live
    /// active task before suspending anything.
    SuspendTask {
        expected_task_id: Option<TaskId>,
        reply: Reply<AgentResult<SuspendOutcome>>,
    },
    /// List the tasks the runtime knows (for the UI's `/tasks`).
    ListTasks {
        reply: Reply<AgentResult<Vec<TaskInfo>>>,
    },
    /// Read-only projection of the active task's anchor (plan progress,
    /// open loops, next action). Reading never mutates state and never
    /// writes a checkpoint; `None` when no task is active.
    TaskPlanView {
        reply: Reply<AgentResult<Option<agent_contracts::TaskAnchorView>>>,
    },
    /// Atomically replace one task's complete tool-demand set when
    /// `base_revision` still matches.
    ReplaceTaskToolRequirements {
        task_id: TaskId,
        base_revision: u64,
        entries: Vec<ToolSurfaceRequirement>,
        reply: Reply<AgentResult<u64>>,
    },
    /// Atomically replace one task's whole anchor (bounded, versioned) when
    /// `base_revision` still matches.
    UpdateTaskAnchor {
        task_id: TaskId,
        base_revision: u64,
        anchor: TaskAnchor,
        reply: Reply<AgentResult<u64>>,
    },
    /// Atomically apply a bounded, field-level patch to one task's anchor
    /// when `base_revision` still matches. The patch is classified before
    /// it reaches the task table: evolution fields apply autonomously,
    /// goal/constraint fields must clear the approval gate first.
    PatchTaskAnchor {
        task_id: TaskId,
        base_revision: u64,
        patch: AnchorPatch,
        reply: Reply<AgentResult<u64>>,
    },
    Pin {
        content: String,
        reply: Reply<AgentResult<()>>,
    },
    /// `/done`：直达完成命令，不经 UserMessage。
    CompleteTask {
        summary: String,
        reply: Reply<AgentResult<()>>,
    },
    Checkpoint {
        for_persistence: bool,
        reply: Reply<AgentResult<RuntimeCheckpoint>>,
    },
    /// Continue the active task's current directive in a fresh turn after
    /// a stop/restore. No new user instruction is minted and the stored
    /// directive identity does not change. Returns the task the directive
    /// was continued under, so a receipt never has to be inferred from a
    /// second, racy query. `expected_task_id` (F5) makes "continue" precise
    /// for multi-entry clients: a mismatch starts NO turn.
    ContinueActiveTask {
        expected_task_id: Option<TaskId>,
        reply: Reply<AgentResult<ContinueOutcome>>,
    },
    /// Read-only, one-shot typed status snapshot (P2): focus, per-task
    /// revisions and the durable event watermark, read atomically inside
    /// the serialized actor loop. Reading never mutates state.
    StatusSnapshot {
        reply: Reply<AgentResult<RuntimeStatusSnapshot>>,
    },
    StatusSnapshotWithTurnResult {
        reply: Reply<AgentResult<RuntimeStatusSnapshot>>,
    },
    /// Prepare a full restore: transactionally install context + task
    /// authority, then leave the actor fenced until the host has applied
    /// the capability plane and sends `FinalizeRestore`.
    PrepareRestore {
        checkpoint: RuntimeCheckpoint,
        reply: Reply<AgentResult<u64>>,
    },
    /// Publish the durable restore-commit record with the host's actual
    /// capability-application result. Only a successful barrier clears the
    /// recovery fence left by `PrepareRestore`.
    FinalizeRestore {
        restore_id: u64,
        capabilities_applied: bool,
        reply: Reply<AgentResult<()>>,
    },
    EmitDiagnostics {
        reply: Reply<AgentResult<()>>,
    },
    InspectContext {
        limit: usize,
        reply: Reply<AgentResult<Vec<ContextItemSummary>>>,
    },
    /// Read-only projection of ONE task's identity plus its full anchor
    /// (plan progress, acceptance, open loops — the GUI's task detail card).
    /// Reading never mutates state, never blocks on the model and never
    /// writes a checkpoint. Unknown tasks are a typed `InvalidRequest`, not a
    /// guess and not a success.
    TaskDetail {
        task_id: TaskId,
        reply: Reply<AgentResult<TaskDetailSnapshot>>,
    },
    TaskVerification {
        task_id: TaskId,
        reply: Reply<AgentResult<agent_platform_protocol::WorkTaskVerificationResponse>>,
    },
    TaskVerificationActions {
        task_id: TaskId,
        reply: Reply<AgentResult<agent_platform_protocol::WorkTaskVerificationActionsResponse>>,
    },
    /// EXEC-8 (R2-09): read-only cold lookup of one task's completed
    /// outcome. Hot rows answer `Hot`; retired rows are read back from the
    /// durable journal under a bounded window; the answer distinguishes an
    /// honestly-bounded unknown from a covered absence. Reading never
    /// mutates state, never starts a turn, never runs a tool and never
    /// writes a checkpoint.
    TaskCompletionLookup {
        task_id: TaskId,
        reply: Reply<AgentResult<crate::work::TaskCompletionLookup>>,
    },
    /// PLATFORM-1 (F06): read-only exact-request receipt query over the
    /// process-lifetime submission ledger. The caller names its own
    /// `client_request_id` and may name its payload digest (computed over its
    /// own content, never authority); the answer never matches on goal text
    /// and never claims non-execution. Always succeeds — an id the runtime
    /// cannot testify about is `Unknown`, which is a fact, not an error.
    QueryWorkSubmission {
        client_request_id: String,
        payload_digest: Option<String>,
        reply: Reply<AgentResult<WorkSubmissionQuery>>,
    },
    /// Read Core's bounded authority truth for one tool operation. This is
    /// diagnostic/control-plane state, not a request to redispatch work.
    QueryOperation {
        operation_id: OperationId,
        reply: Reply<AgentResult<OperationQueryResult>>,
    },
    /// Cancel only the current in-flight tool operation when every identity
    /// field matches. Historical, model, and partially matching operations
    /// are deliberately outside this V1 control surface.
    CancelOperation {
        identity: ToolOperationIdentity,
        reply: Reply<AgentResult<OperationQueryResult>>,
    },
    /// `/cancel`：直达取消，不经 UserMessage 信封解释。
    /// F5: `expected` lets a multi-entry client cancel exactly the turn it
    /// observed. The actor compares the expectation against the live turn in
    /// this same serialized step and cancels nothing on a mismatch, so a
    /// slow client can never cancel a turn that started after its snapshot.
    CancelTurn {
        expected: Option<TurnIdentityExpectation>,
        interrupt_commit: bool,
        reply: Reply<AgentResult<CancelOutcome>>,
    },
    Stop {
        reply: Reply<AgentResult<()>>,
    },
}

/// Read-only projections the actor can serve during receipt publication.
pub(crate) enum RuntimeObservation {
    Status(Reply<AgentResult<RuntimeStatusSnapshot>>),
    StatusWithTurnResult(Reply<AgentResult<RuntimeStatusSnapshot>>),
    Inputs {
        task: TaskId,
        reply: Reply<AgentResult<agent_platform_protocol::TaskInputsResponse>>,
    },
    Input {
        task: TaskId,
        id: agent_contracts::RuntimeInputId,
        reply: Reply<AgentResult<agent_platform_protocol::WorkInputReceipt>>,
    },
}

/// A cloneable front door to the runtime actor. Every call sends one command
/// and awaits the actor's reply, so callers never mutate runtime state
/// directly.
#[derive(Clone)]
pub struct RuntimeHandle {
    tx: mpsc::Sender<RuntimeCommand>,
    observations: Option<mpsc::Sender<RuntimeObservation>>,
    event_tx: broadcast::Sender<RuntimeEventEnvelope>,
    run_id: RunId,
}

impl RuntimeHandle {
    pub(crate) fn new(
        tx: mpsc::Sender<RuntimeCommand>,
        observations: Option<mpsc::Sender<RuntimeObservation>>,
        event_tx: broadcast::Sender<RuntimeEventEnvelope>,
        run_id: RunId,
    ) -> Self {
        Self {
            tx,
            observations,
            event_tx,
            run_id,
        }
    }

    pub fn run_id(&self) -> RunId {
        self.run_id
    }

    /// Subscribe to the runtime event stream (kernel events plus actor-level
    /// warnings). New subscriptions see events from this point on.
    pub fn subscribe(&self) -> broadcast::Receiver<RuntimeEventEnvelope> {
        self.event_tx.subscribe()
    }

    /// Observe when the actor's existing command receiver stops accepting
    /// commands. Unlike the event stream, this signal cannot be kept open by
    /// a caller retaining a `RuntimeHandle` or another event sender.
    ///
    /// Receiver closure is not proof that the actor task has been joined,
    /// effects have been cleaned up, a cancellation was acknowledged, or a
    /// task durably completed. It gives clients a read-only failure boundary;
    /// queued typed events and Core authority retain their own meanings.
    pub async fn actor_closed(&self) {
        self.tx.closed().await;
    }

    /// Start the runtime (emits `RunStarted`). Subscribe first to see it.
    pub async fn start(&self) -> AgentResult<()> {
        self.call(|reply| RuntimeCommand::Start { reply }).await
    }

    /// Require a full checkpoint of each newly applied directive before its
    /// admission acknowledgement and first model dispatch. Host configuration
    /// is process-local; a restoring host enables its own policy again.
    pub async fn enable_durable_turn_admission(&self) -> AgentResult<()> {
        self.call(|reply| RuntimeCommand::EnableDurableTurnAdmission { reply })
            .await
    }

    /// Enable durable autonomous debits for a host with exclusive workspace
    /// and Core journal ownership and a durable event journal. Call after
    /// configuring policy and before restoring or creating a task.
    pub async fn enable_durable_autonomous_budget(&self) -> AgentResult<()> {
        self.call(|reply| RuntimeCommand::EnableDurableAutonomousBudget {
            resume_with_unknown_usage: None,
            resume_with_model_change: None,
            reply,
        })
        .await
    }

    /// Local operator authorization to recover the spent decision budget of
    /// one active Task whose latest dispatch is accounted. Older unknown
    /// usage stays recorded. Host cumulative-usage limits require ordinary
    /// accounting recovery instead.
    pub async fn enable_durable_autonomous_budget_with_unknown_usage(
        &self,
        task_id: TaskId,
    ) -> AgentResult<()> {
        self.call(|reply| RuntimeCommand::EnableDurableAutonomousBudget {
            resume_with_unknown_usage: Some(task_id),
            resume_with_model_change: None,
            reply,
        })
        .await
    }

    /// Operator-authorized model change for one active Task with a
    /// checkpoint-matched, settled decision-and-time budget.
    pub async fn enable_durable_autonomous_budget_with_model_change(
        &self,
        task_id: TaskId,
    ) -> AgentResult<()> {
        self.call(|reply| RuntimeCommand::EnableDurableAutonomousBudget {
            resume_with_unknown_usage: None,
            resume_with_model_change: Some(task_id),
            reply,
        })
        .await
    }

    pub async fn enable_autonomous_execution(
        &self,
        policy: crate::AutonomousExecutionPolicy,
    ) -> AgentResult<()> {
        self.call(|reply| RuntimeCommand::EnableAutonomousExecution { policy, reply })
            .await
    }

    /// Keep an explicitly configured run open until Core accepts verified Task
    /// completion, or an existing budget/user/blocker boundary stops it. Configure
    /// before creating/restoring tasks. Task policy/criteria remain host-owned;
    /// this target cannot override OperatorClosureOnly or grant effects.
    pub async fn enable_autonomous_execution_until_verified_completion(
        &self,
        policy: crate::AutonomousExecutionPolicy,
    ) -> AgentResult<()> {
        self.call(|reply| RuntimeCommand::EnableAutonomousVerifiedCompletion { policy, reply })
            .await
    }

    /// Install host-owned defaults for newly created `StartWork` tasks (such as
    /// `EvidenceRequired` policy, operator acceptance criteria, required tools,
    /// and project baseline capture). Must be set before creating or restoring
    /// tasks; restored or pre-existing tasks keep their own anchor unchanged.
    pub async fn configure_work_task_defaults(
        &self,
        defaults: WorkTaskDefaults,
    ) -> AgentResult<()> {
        self.call(|reply| RuntimeCommand::ConfigureWorkTaskDefaults { defaults, reply })
            .await
    }

    /// Run one user turn. Returns once the turn is accepted (it runs in the
    /// background); errors when the runtime is busy with another turn.
    pub async fn user_message(&self, content: String) -> AgentResult<()> {
        self.call(|reply| RuntimeCommand::UserMessage { content, reply })
            .await
    }

    pub async fn user_directions(&self) -> AgentResult<Option<crate::TaskUserDirections>> {
        self.call(|reply| RuntimeCommand::TaskUserDirections { reply })
            .await
    }

    /// Inspect the eligible reply identities retained for one open task.
    pub async fn guide_results(
        &self,
        task_id: TaskId,
    ) -> AgentResult<Vec<agent_contracts::GuideResultView>> {
        self.call(|reply| RuntimeCommand::GuideResults { task_id, reply })
            .await
    }

    /// Report an observed result for an exact past reply. This changes
    /// only the owner task's learning sample and returns its new revision.
    pub async fn report_guide_result(
        &self,
        task_id: TaskId,
        turn_id: agent_contracts::TurnId,
        expected_revision: u64,
        result: agent_contracts::ReplyResult,
    ) -> AgentResult<u64> {
        self.report_guide_result_with_reason(task_id, turn_id, expected_revision, result, None)
            .await
    }

    /// Like report_guide_result, with a typed observation by the operator.
    /// A model cannot send either command through a tool.
    pub async fn report_guide_result_with_reason(
        &self,
        task_id: TaskId,
        turn_id: agent_contracts::TurnId,
        expected_revision: u64,
        result: agent_contracts::ReplyResult,
        reason: Option<agent_contracts::GuideFeedbackReason>,
    ) -> AgentResult<u64> {
        self.call(|reply| RuntimeCommand::ReportGuideResult {
            task_id,
            turn_id,
            expected_revision,
            result,
            reason,
            reply,
        })
        .await
    }
    /// Explicit replacement, approved by Core before ordinary turn admission.
    pub async fn replace_user_directions(
        &self,
        task_id: TaskId,
        base_revision: u64,
        content: String,
    ) -> AgentResult<()> {
        self.call(|reply| RuntimeCommand::ReplaceUserDirections {
            task_id,
            base_revision,
            content,
            reply,
        })
        .await
    }
    /// Retire exact prior sources; current input is replaced via the method above.
    pub async fn forget_user_directions(
        &self,
        task_id: TaskId,
        base_revision: u64,
        input_ids: Vec<agent_contracts::RuntimeInputId>,
    ) -> AgentResult<u64> {
        self.call(|reply| RuntimeCommand::ForgetUserDirections {
            task_id,
            base_revision,
            input_ids,
            reply,
        })
        .await
    }

    pub async fn set_focus(&self, goal: String) -> AgentResult<()> {
        self.call(|reply| RuntimeCommand::SetFocus { goal, reply })
            .await
    }

    /// Atomic long-task submission (P1). Returns a stable acceptance
    /// receipt. Idempotent for the same `client_request_id` + goal; rejects
    /// the same id with different content instead of re-executing.
    pub async fn start_work(
        &self,
        goal: String,
        client_request_id: String,
    ) -> AgentResult<WorkSubmission> {
        self.call(|reply| RuntimeCommand::StartWork {
            goal,
            client_request_id,
            reply,
        })
        .await
    }

    /// F5: apply an in-task correction to the task the runtime is already on.
    /// This is the steering half of the submit/steer split: it never creates a
    /// task and never re-focuses, so a correction can never silently become a
    /// new piece of work. `expected_task_id` is compared inside the actor.
    pub async fn input_receipts(
        &self,
        task: TaskId,
    ) -> AgentResult<agent_platform_protocol::TaskInputsResponse> {
        self.call(|reply| RuntimeCommand::InputReceipts { task, reply })
            .await
    }

    pub async fn work_input(
        &self,
        request: agent_platform_protocol::WorkInputRequest,
    ) -> AgentResult<agent_platform_protocol::WorkInputReceipt> {
        self.call(|reply| RuntimeCommand::WorkInput { request, reply })
            .await
    }

    pub async fn steer_active_task(
        &self,
        instruction: String,
        expected_task_id: Option<TaskId>,
    ) -> AgentResult<SteeringOutcome> {
        self.call(|reply| RuntimeCommand::SteerActiveTask {
            instruction,
            expected_task_id,
            reply,
        })
        .await
    }

    /// Activate an existing task, resuming its scopes in the context engine.
    pub async fn activate_task(&self, task_id: TaskId) -> AgentResult<()> {
        self.activate_task_reporting(task_id).await.map(|_| ())
    }

    /// F5: the same activation, with the receipt a multi-entry client needs
    /// (which task is now active, what it displaced, whether anything moved).
    pub async fn activate_task_reporting(&self, task_id: TaskId) -> AgentResult<TaskActivation> {
        self.call(|reply| RuntimeCommand::ActivateTask { task_id, reply })
            .await
    }

    /// Suspend the active task without completing it.
    pub async fn suspend_task(&self) -> AgentResult<()> {
        self.suspend_task_expecting(None).await.map(|_| ())
    }

    /// F5: suspend exactly the task the caller observed. A named
    /// `expected_task_id` that is not the live active task suspends nothing.
    pub async fn suspend_task_expecting(
        &self,
        expected_task_id: Option<TaskId>,
    ) -> AgentResult<SuspendOutcome> {
        self.call(|reply| RuntimeCommand::SuspendTask {
            expected_task_id,
            reply,
        })
        .await
    }

    /// Snapshot of the tasks the runtime knows.
    pub async fn list_tasks(&self) -> AgentResult<Vec<TaskInfo>> {
        self.call(|reply| RuntimeCommand::ListTasks { reply }).await
    }

    /// Bounded read-only view of the active task's anchor: the checklist
    /// (`plan_progress`), open loops and next action the model maintains
    /// through `task.manage`. `None` when no task is active. Reading does
    /// not write state and does not create a checkpoint.
    pub async fn task_plan_view(&self) -> AgentResult<Option<agent_contracts::TaskAnchorView>> {
        self.call(|reply| RuntimeCommand::TaskPlanView { reply })
            .await
    }

    /// Replace a task's bounded tool-demand set through whole-set CAS and
    /// return the resulting revision. An equivalent set is idempotent and
    /// returns the existing revision.
    pub async fn replace_task_tool_requirements(
        &self,
        task_id: TaskId,
        base_revision: u64,
        entries: Vec<ToolSurfaceRequirement>,
    ) -> AgentResult<u64> {
        self.call(|reply| RuntimeCommand::ReplaceTaskToolRequirements {
            task_id,
            base_revision,
            entries,
            reply,
        })
        .await
    }

    /// Replace a task's whole anchor through whole-set CAS and return the
    /// resulting revision. An equivalent anchor is idempotent and returns
    /// the existing revision.
    pub async fn update_task_anchor(
        &self,
        task_id: TaskId,
        base_revision: u64,
        anchor: TaskAnchor,
    ) -> AgentResult<u64> {
        self.call(|reply| RuntimeCommand::UpdateTaskAnchor {
            task_id,
            base_revision,
            anchor,
            reply,
        })
        .await
    }

    /// Apply a bounded, field-level patch to a task's anchor through CAS
    /// and return the resulting revision. Evolution fields apply
    /// autonomously; goal/constraint fields first clear the approval gate
    /// (a denied boundary patch errors without touching the anchor). An
    /// equivalent patch is idempotent and returns the existing revision.
    pub async fn patch_task_anchor(
        &self,
        task_id: TaskId,
        base_revision: u64,
        patch: AnchorPatch,
    ) -> AgentResult<u64> {
        self.call(|reply| RuntimeCommand::PatchTaskAnchor {
            task_id,
            base_revision,
            patch,
            reply,
        })
        .await
    }

    /// Opt into bounded fresh decisions after retryable model transport
    /// failures. Configure before tasks; unknown costs are never refunded.
    /// This does not replay the rejected response or any tool effect.
    pub async fn configure_autonomous_transport_recovery(&self, limit: u8) -> AgentResult<()> {
        self.call(|reply| RuntimeCommand::ConfigureAutonomousTransportRecovery { limit, reply })
            .await
    }

    /// Host-only policy, fixed before tasks. Only a later current proof of
    /// every declared goal criterion may retain unlinked, known-exited probe
    /// failures as history. Pending/unknown work and obligations still block.
    pub async fn configure_settled_probe_completion(&self, enabled: bool) -> AgentResult<()> {
        self.call(|reply| RuntimeCommand::ConfigureSettledProbeCompletion { enabled, reply })
            .await
    }

    pub async fn pin(&self, content: String) -> AgentResult<()> {
        self.call(|reply| RuntimeCommand::Pin { content, reply })
            .await
    }

    pub async fn complete_current_task(&self, summary: String) -> AgentResult<()> {
        self.call(|reply| RuntimeCommand::CompleteTask { summary, reply })
            .await
    }

    /// Capture the actor-owned checkpoint plane for `RuntimeInstance`.
    /// Kept crate-private because this value deliberately omits host-owned
    /// capability state and must never be persisted as a complete runtime
    /// checkpoint by an external caller.
    pub(crate) async fn checkpoint(&self) -> AgentResult<RuntimeCheckpoint> {
        self.call(|reply| RuntimeCommand::Checkpoint {
            for_persistence: false,
            reply,
        })
        .await
    }

    pub(crate) async fn checkpoint_for_persistence(&self) -> AgentResult<RuntimeCheckpoint> {
        self.call(|reply| RuntimeCommand::Checkpoint {
            for_persistence: true,
            reply,
        })
        .await
    }

    /// Continue the active task's stored current directive in a fresh
    /// turn. Public: stop/restore twins are a host-driven flow. Returns the
    /// task the directive continues under.
    pub async fn continue_active_task(&self) -> AgentResult<TaskId> {
        match self.continue_active_task_expecting(None).await? {
            ContinueOutcome::Continued { task_id, .. } => Ok(task_id),
            // Unreachable without an expectation: the actor only refuses when
            // the caller named a task. Reported instead of unwrapped so a
            // future change cannot turn into a silent success.
            ContinueOutcome::ExpectedTaskMismatch { .. } => Err(AgentError::Internal(
                "continuation reported an identity mismatch for an unconditional request".into(),
            )),
        }
    }

    /// F5: continue exactly the task the caller observed. A mismatch starts no
    /// turn and names the live active task, so a multi-entry client re-targets
    /// instead of continuing someone else's work.
    pub async fn continue_active_task_expecting(
        &self,
        expected_task_id: Option<TaskId>,
    ) -> AgentResult<ContinueOutcome> {
        self.call(|reply| RuntimeCommand::ContinueActiveTask {
            expected_task_id,
            reply,
        })
        .await
    }

    /// One consistent typed status snapshot (P2). Read-only; the actor
    /// assembles focus, per-task revisions and the durable event watermark
    /// in one serialized step, so a concurrent focus change can never tear
    /// it.
    pub async fn status_snapshot(&self) -> AgentResult<RuntimeStatusSnapshot> {
        self.call(|reply| RuntimeCommand::StatusSnapshot { reply })
            .await
    }

    pub async fn status_snapshot_with_turn_result(&self) -> AgentResult<RuntimeStatusSnapshot> {
        self.call(|reply| RuntimeCommand::StatusSnapshotWithTurnResult { reply })
            .await
    }

    /// First half of `RuntimeInstance::restore`. Kept crate-private so a
    /// caller cannot prepare actor state and forget to finalize it.
    pub(crate) async fn prepare_restore(&self, checkpoint: RuntimeCheckpoint) -> AgentResult<u64> {
        self.call(|reply| RuntimeCommand::PrepareRestore { checkpoint, reply })
            .await
    }

    /// Second half of `RuntimeInstance::restore`: durably commit the
    /// prepared state after the host capability plane has been applied.
    pub(crate) async fn finalize_restore(
        &self,
        restore_id: u64,
        capabilities_applied: bool,
    ) -> AgentResult<()> {
        self.call(|reply| RuntimeCommand::FinalizeRestore {
            restore_id,
            capabilities_applied,
            reply,
        })
        .await
    }

    pub async fn emit_diagnostics(&self) -> AgentResult<()> {
        self.call(|reply| RuntimeCommand::EmitDiagnostics { reply })
            .await
    }

    pub async fn inspect_context(&self, limit: usize) -> AgentResult<Vec<ContextItemSummary>> {
        self.call(|reply| RuntimeCommand::InspectContext { limit, reply })
            .await
    }

    /// Read-only full detail for one known task (B3): identity plus the
    /// anchor projection (plan/acceptance/open loops). Unknown tasks are a
    /// typed error; reading never mutates state.
    pub async fn task_detail(&self, task_id: TaskId) -> AgentResult<TaskDetailSnapshot> {
        self.call(|reply| RuntimeCommand::TaskDetail { task_id, reply })
            .await
    }

    pub async fn task_verification(
        &self,
        task_id: TaskId,
    ) -> AgentResult<agent_platform_protocol::WorkTaskVerificationResponse> {
        self.call(|reply| RuntimeCommand::TaskVerification { task_id, reply })
            .await
    }

    pub async fn task_verification_actions(
        &self,
        task_id: TaskId,
    ) -> AgentResult<agent_platform_protocol::WorkTaskVerificationActionsResponse> {
        self.call(|reply| RuntimeCommand::TaskVerificationActions { task_id, reply })
            .await
    }

    /// EXEC-8 (R2-09): read-only cold lookup of one completed task's
    /// outcome (hot window or durable journal). Zero model/tool side
    /// effects; the answer is typed evidence, never a guess.
    pub async fn task_completion(
        &self,
        task_id: TaskId,
    ) -> AgentResult<crate::work::TaskCompletionLookup> {
        self.call(|reply| RuntimeCommand::TaskCompletionLookup { task_id, reply })
            .await
    }

    /// PLATFORM-1 (F06): read-only exact-request receipt query. Answers about
    /// the caller's own `client_request_id` in THIS run's bounded,
    /// process-lifetime ledger. An id outside that evidence is `Unknown` —
    /// never "not executed" and never permission to resend. Reading never
    /// mutates state, never starts a turn and never writes a checkpoint.
    pub async fn query_work_submission(
        &self,
        client_request_id: String,
        payload_digest: Option<String>,
    ) -> AgentResult<WorkSubmissionQuery> {
        self.call(|reply| RuntimeCommand::QueryWorkSubmission {
            client_request_id,
            payload_digest,
            reply,
        })
        .await
    }

    /// Read Core's exact retained truth for one tool operation. The three
    /// results stay distinct: `ExpiredOrPossiblySeen` must never be treated
    /// as `NotFound` or permission to execute the operation again.
    ///
    /// This trusted in-process seam performs no external caller
    /// authorization. A Platform router must enforce run visibility before
    /// forwarding an operation id.
    pub async fn query_operation(
        &self,
        operation_id: OperationId,
    ) -> AgentResult<OperationQueryResult> {
        self.call(|reply| RuntimeCommand::QueryOperation {
            operation_id,
            reply,
        })
        .await
    }

    /// Cancel the current in-flight tool operation through the owning turn.
    /// The complete identity must match Runtime's active operation exactly;
    /// a newly won cancellation is returned only after Core records
    /// `CancelledBeforeCommit` and the distinct `TurnCancelled` durability
    /// barrier succeeds. If Core had already reached a terminal or
    /// `CommitStarted` state, `Ok` instead carries that pre-existing truth
    /// without relabelling it as a successful cancellation.
    ///
    /// This trusted in-process seam performs no external authorization. A
    /// Platform router must verify run visibility and control permission,
    /// query by the envelope's work identity, and canonicalize the complete
    /// identity from Core's snapshot before calling it. Query can recover
    /// Core cancellation truth after a lost reply, but it does not prove the
    /// actor's distinct durable `TurnCancelled` acknowledgement; without a
    /// persisted actor ACK marker, cancellation must not be reported as a
    /// retry success. This method is intentionally not a general historical-
    /// operation kill or blind-retry API.
    /// `CancelledBeforeCommit` only proves the Core-mediated commit did not
    /// start; it cannot undo mutations a non-transactional child process
    /// already performed before observing cancellation.
    pub async fn cancel_operation(
        &self,
        identity: ToolOperationIdentity,
    ) -> AgentResult<OperationQueryResult> {
        self.call(|reply| RuntimeCommand::CancelOperation { identity, reply })
            .await
    }

    /// Interrupt the in-flight turn. This lower-level path also interrupts
    /// finalization and may require recovery if a mandatory commit is cut.
    /// A started task-note audit defers interruption until its Core receipt.
    pub async fn cancel_turn(&self) -> AgentResult<TurnCancelAck> {
        match self
            .call(|reply| RuntimeCommand::CancelTurn {
                expected: None,
                interrupt_commit: true,
                reply,
            })
            .await?
        {
            CancelOutcome::Acknowledged(ack) => Ok(ack),
            // Unreachable without an expectation, for the same reason as
            // `continue_active_task`.
            CancelOutcome::ExpectedIdentityMismatch { .. }
            | CancelOutcome::CommitInProgress { .. } => Err(AgentError::Internal(
                "interrupt returned an unexpected refusal".into(),
            )),
        }
    }

    /// F5: cancel exactly the turn the caller observed. The expectation is
    /// compared against the live turn inside the actor — a mismatch cancels
    /// nothing and reports what is actually running, instead of the
    /// snapshot-then-unconditional-cancel race a client would otherwise run.
    /// A turn already in its final commit keeps ownership of that commit.
    pub async fn cancel_turn_expecting(
        &self,
        expected: Option<TurnIdentityExpectation>,
    ) -> AgentResult<CancelOutcome> {
        self.call(|reply| RuntimeCommand::CancelTurn {
            expected,
            interrupt_commit: false,
            reply,
        })
        .await
    }

    /// Stop the runtime: cancel any turn, stop the kernel (flush the journal,
    /// emit `RunCompleted`) and end the actor. The kernel stop result — and
    /// with it any flush failure — is returned instead of swallowed.
    pub async fn stop(&self) -> AgentResult<()> {
        self.call(|reply| RuntimeCommand::Stop { reply }).await
    }

    /// Send a command whose reply carries a `Result` and return the inner
    /// result (channel failures become `AgentError::Internal`).
    async fn call<T>(
        &self,
        make: impl FnOnce(Reply<AgentResult<T>>) -> RuntimeCommand,
    ) -> AgentResult<T> {
        let (tx, rx) = oneshot::channel();
        let sent = match (&self.observations, make(tx)) {
            (Some(lane), RuntimeCommand::StatusSnapshot { reply }) => {
                lane.send(RuntimeObservation::Status(reply)).await.is_ok()
            }
            (Some(lane), RuntimeCommand::StatusSnapshotWithTurnResult { reply }) => lane
                .send(RuntimeObservation::StatusWithTurnResult(reply))
                .await
                .is_ok(),
            (Some(lane), RuntimeCommand::InputReceipts { task, reply }) => lane
                .send(RuntimeObservation::Inputs { task, reply })
                .await
                .is_ok(),
            (
                Some(lane),
                RuntimeCommand::WorkInput {
                    request:
                        agent_platform_protocol::WorkInputRequest {
                            task_id: task,
                            input_id: id,
                            action: agent_platform_protocol::WorkInputAction::Query,
                        },
                    reply,
                },
            ) => lane
                .send(RuntimeObservation::Input { task, id, reply })
                .await
                .is_ok(),
            (_, command) => self.tx.send(command).await.is_ok(),
        };
        if !sent {
            return Err(AgentError::Internal("runtime actor stopped".into()));
        }
        rx.await
            .map_err(|_| AgentError::Internal("runtime actor dropped the reply".into()))?
    }
}
