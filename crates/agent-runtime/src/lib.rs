//! Agent runtime framework: an actor that owns the mutable runtime state
//! (`RuntimeHandle` -> `mpsc<RuntimeCommand>` -> `RuntimeActor`) and a module
//! host that composes typed capabilities with a uniform lifecycle.

mod actor;
pub mod budget;
mod capability;
pub mod checkpoint;
mod command;
pub mod crash;
mod directive;
mod directive_history;
mod execution;
pub mod frame;
pub mod status;
// 定向再导出：类型已随 `TaskRecord::resume` 公开，replay/审计需要直接
// 驱动同一投影以重建证据前沿；execution 模块本身保持私有。
pub use execution::{
    ExecutionState, FrontierObservation, NegativeExecutionFact, UnresolvedFailureOverflow,
    VerificationSourceLease, VerificationState,
};
mod autonomous_budget_store;
pub mod autonomy;
pub mod host;
mod instance;
pub mod modules;
mod opportunity;
mod output;
mod platform;
mod plugin;
mod policy;
mod prompt;
pub mod research;
mod services;
mod sink;
mod surface;
pub mod task;
mod turn_result;
mod verification;
pub mod work;
mod workspace_changes;
pub use autonomy::{
    AutonomousExecutionPolicy, AutonomousRecoveryPhase, AutonomousRecoveryView,
    DEFAULT_AUTONOMOUS_TRANSPORT_RECOVERIES, MAX_AUTONOMOUS_TRANSPORT_RECOVERIES,
};
pub use workspace_changes::WorkspaceBaseline;

pub use actor::spawn_runtime;
pub use budget::{
    DEFAULT_OUTPUT_RESERVE, ModelBudget, approx_layer_tokens, engine_pack_window,
    provider_send_window,
};
pub use capability::{
    CapabilityAwareDispatcher, CapabilityCatalogEntry, CapabilityRegistry, CapabilityRunState,
};
pub use checkpoint::{
    CapabilitySnapshot, CheckpointStore, ListedCheckpoint, MAX_CHECKPOINT_ARTIFACT_BYTES,
    RUNTIME_CHECKPOINT_VERSION, RunMetadata, RuntimeCheckpoint, TaskManagerSnapshot,
    TaskRecordSnapshot, decode_checkpoint_bytes, decode_checkpoint_file,
};
pub use command::{RuntimeHandle, WorkTaskDefaults};
pub use directive::{CommittedDirectiveReply, TaskDirective};
pub use directive_history::{TaskDirectiveHistory, TaskUserDirections};
pub use host::{
    APPROVAL_POLICY, ARTIFACT_STORE, CONTEXT_SERVICE, CapabilityId, EVENT_STORE, MODEL_PROVIDER,
    Module, ModuleHost, ServiceRegistry, TOOL_PROVIDER,
};
pub use instance::{RuntimeCheckpointPlane, RuntimeInstance};
pub use modules::{
    ApprovalModule, ArtifactModule, ContextModule, EventModule, ModelModule, ToolModule,
};
pub use platform::{
    AuthenticatedOperationControlAdapter, BoundSessionAuthorizer, BoundWorkSessionAuthorizer,
    HostRunConfig, MAX_OPERATION_CONTROL_ENVELOPE_BYTES, MAX_OPERATION_CONTROL_SESSIONS,
    MAX_WORK_CONTROL_SESSIONS, OperationAcceptedSubscription, OperationControlAction,
    OperationControlAuthorization, OperationControlAuthorizationRequest,
    OperationControlAuthorizer, OperationControlGrant, OperationControlRouter,
    OperationControlSessionRegistry, WorkControlAction, WorkControlAuthorization,
    WorkControlAuthorizationRequest, WorkControlAuthorizer, WorkControlGrant, WorkControlRouter,
    WorkControlSessionRegistry, read_work_artifact_page,
};
pub use plugin::{
    HookRef, HookView, MAX_SKILL_BODY_BYTES, PLUGIN_TEST_OUTPUT_TAIL_CHARS, PLUGIN_TEST_TIMEOUT,
    PluginPackageView, PluginRegistry, PluginTestReport, PluginTestResult, SkillBody, SkillView,
};
pub use prompt::{
    PromptAssembler, SettlementProjectionPreflight, compare_settlement_projection,
    focus_frame_tokens, focus_frame_tokens_with_input, settlement_projection_preflight,
};
pub use services::{
    AuthorityRecoveryServices, ContextPressurePolicy, DecisionReview, RejectedNoteHistory,
    RuntimeServices,
};
pub use task::{
    AcceptanceCoverage, AcceptanceCriterion, AnchorPatch, ContextRootClaim, RootClaimRole,
    RootClaimStrength, TaskAnchor, TaskCompletionPolicy, TaskInfo, TaskManager, TaskRecord,
    TaskStatus, TaskToolRequirementSet, anchor_root_claims, task_anchor_view,
};
pub use verification::{ProofVerifier, ProofVerifierOutcome, ProofVerifierRequest};
pub use work::{
    CancelOutcome, ContinueOutcome, ContinueReadiness, ContinueReason, RuntimeStatusSnapshot,
    SteeringDisposition, SteeringOutcome, SteeringRejection, SuspendOutcome, TaskActivation,
    TurnIdentityExpectation, WorkSubmission, WorkSubmissionDisposition, WorkSubmissionQuery,
};
