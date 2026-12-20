//! Transport-independent Platform *work-control* routing (P1/P2).
//!
//! The run-scoped sibling of [`super::OperationControlRouter`]: submit /
//! continue / cancel / snapshot / subscribe / approval-respond, each routed
//! through the sole actor over [`RuntimeHandle`]. Session authorization is
//! installed by the trusted composition root; wire strings never mint or
//! widen a grant. Submission receipts come from the atomic `start_work`
//! command, and the typed snapshot is assembled in one serialized actor step.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent_contracts::{AgentError, AgentResult, RunId, RuntimeEventEnvelope, ToolRisk};
use agent_core::{ApprovalBroker, InteractiveApprovalGate};
use agent_platform_protocol::{
    ApprovalRespondOutcome, ApprovalRespondRequest, ApprovalRespondResponse, ApprovalRisk,
    ChangeSummary, DEFAULT_ARTIFACT_READ_BYTES, EffectStateDisposition, EnvelopeKind,
    FocusSnapshot, MAX_ARTIFACT_READ_BYTES, MAX_CHANGES_LIMIT, MAX_CONTEXT_ITEMS,
    MAX_SNAPSHOT_PENDING_APPROVALS, MAX_SNAPSHOT_TASKS, MessageId, NegotiatedContractProfile,
    PendingApprovalSnapshot, PlatformEnvelope, PlatformError, PlatformErrorClass, PlatformResponse,
    RetryDisposition, TaskSnapshotEntry, TaskSnapshotStatus, ValidationError, ValidationResult,
    WorkActivateRequest, WorkActivateResponse, WorkArtifactRequest, WorkArtifactResponse,
    WorkCancelRequest, WorkCancelResponse, WorkChangesRequest, WorkChangesResponse,
    WorkCheckpointRequest, WorkCheckpointResponse, WorkCompletionFact, WorkContextRequest,
    WorkContextResponse, WorkContinueDisposition, WorkContinueReadiness, WorkContinueReason,
    WorkContinueRequest, WorkContinueResponse, WorkRestoreRequest, WorkRestoreResponse,
    WorkRunConfig, WorkSnapshotRequest, WorkSnapshotResponse, WorkSteerDisposition,
    WorkSteerRejection, WorkSteerRequest, WorkSteerResponse, WorkStoreBackpressure,
    WorkSubmitDisposition, WorkSubmitRequest, WorkSubmitResponse, WorkSubmitResultDisposition,
    WorkSubmitResultRequest, WorkSubmitResultResponse, WorkSubscribeRequest, WorkSubscribeResponse,
    WorkSuspendDisposition, WorkSuspendRequest, WorkSuspendResponse, WorkTaskCompletionRequest,
    WorkTaskCompletionResponse, WorkTaskDetailRequest, WorkTaskDetailResponse, WorkTurnIdentity,
    validate_approval_respond_request, validate_approval_respond_response,
    validate_work_activate_request, validate_work_activate_response,
    validate_work_artifact_request, validate_work_artifact_response, validate_work_cancel_request,
    validate_work_cancel_response, validate_work_changes_request, validate_work_changes_response,
    validate_work_checkpoint_request, validate_work_checkpoint_response,
    validate_work_context_request, validate_work_context_response, validate_work_continue_request,
    validate_work_continue_response, validate_work_restore_request, validate_work_restore_response,
    validate_work_snapshot_request, validate_work_snapshot_response, validate_work_steer_request,
    validate_work_steer_response, validate_work_submit_request, validate_work_submit_response,
    validate_work_submit_result_request, validate_work_submit_result_response,
    validate_work_subscribe_request, validate_work_subscribe_response,
    validate_work_suspend_request, validate_work_suspend_response,
    validate_work_task_completion_request, validate_work_task_completion_response,
    validate_work_task_detail_request, validate_work_task_detail_response,
};
use tokio::sync::broadcast;

use base64::Engine;

use super::platform_error;
use crate::RuntimeHandle;

/// Bounded control deadline for run-scoped requests (they carry no work
/// deadline). Generous enough for a serialized actor queue, hard enough that
/// a stuck actor cannot hang a connection forever.
pub const WORK_CONTROL_TIMEOUT: Duration = Duration::from_secs(5);
/// Simultaneous installed work-control sessions.
pub const MAX_WORK_CONTROL_SESSIONS: usize = 64;
/// Session-id byte bound (same shape as the operation-control registry).
pub const MAX_WORK_SESSION_ID_BYTES: usize = 256;

fn closed_work_stream() -> broadcast::Receiver<RuntimeEventEnvelope> {
    let (_, receiver) = broadcast::channel(1);
    receiver
}

/// Permission being requested from trusted, connection-scoped policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkControlAction {
    Submit,
    Continue,
    Cancel,
    Snapshot,
    Subscribe,
    ApprovalRespond,
    /// F5: in-task steering/correction. A separate permission from `Submit`:
    /// a session may be allowed to correct running work without being allowed
    /// to start new work, and the two must never be confused for each other.
    Steer,
    /// F5: activate an existing task (focus switch through the actor).
    Activate,
    /// F5: suspend a task without completing it.
    Suspend,
    /// F5: capture one formal cross-plane checkpoint.
    Checkpoint,
    /// F5: restore one verified checkpoint artifact.
    Restore,
    /// B3 read-only: one task's full anchor card.
    ReadTaskDetail,
    /// B3 read-only: the workspace change journal.
    ReadChanges,
    /// B3 read-only: one run-scoped artifact's bounded body.
    ReadArtifact,
    /// B3 read-only: the context-engine item summary.
    ReadContext,
    /// PLATFORM-1 read-only: one exact submission's admission receipt.
    ReadSubmitResult,
}

/// Bounded facts supplied to the trusted authorizer. `authority_ref` is only
/// an opaque lookup key; possession of the string does not grant authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkControlAuthorizationRequest {
    pub action: WorkControlAction,
    pub run_id: RunId,
    pub authority_ref: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkControlAuthorization {
    Authorized,
    Denied,
}

/// Resolves an already-authenticated session/grant at the Platform boundary.
/// Implementations belong to trusted composition; wire peers cannot mint one.
pub trait WorkControlAuthorizer: Send + Sync {
    fn authorize(&self, request: &WorkControlAuthorizationRequest) -> WorkControlAuthorization;
}

/// One installed session's allowed work-control actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkControlGrant {
    pub allow_submit: bool,
    pub allow_continue: bool,
    pub allow_cancel: bool,
    pub allow_snapshot: bool,
    pub allow_subscribe: bool,
    pub allow_approval_respond: bool,
    /// F5 mutations: steering an in-flight task, moving the active task and
    /// driving the formal checkpoint plane. All operator-class.
    pub allow_steer: bool,
    pub allow_activate: bool,
    pub allow_suspend: bool,
    pub allow_checkpoint: bool,
    pub allow_restore: bool,
    /// B3: all four read-only routes are observation; every grant class that
    /// may see a snapshot may read these too.
    pub allow_read_task_detail: bool,
    pub allow_read_changes: bool,
    pub allow_read_artifact: bool,
    pub allow_read_context: bool,
    /// PLATFORM-1: the exact-request receipt query is observation too.
    pub allow_read_submit_result: bool,
}

impl WorkControlGrant {
    /// Observe-only: snapshot and subscribe, no mutation, no approval voice.
    /// The B3 read-only routes (task detail, journal, artifact, context) are
    /// observation too, so a read-only session gets them.
    pub const fn read_only() -> Self {
        Self {
            allow_submit: false,
            allow_continue: false,
            allow_cancel: false,
            allow_snapshot: true,
            allow_subscribe: true,
            allow_approval_respond: false,
            // Observation only: steering, focus moves and the checkpoint plane
            // are all mutations of run state.
            allow_steer: false,
            allow_activate: false,
            allow_suspend: false,
            allow_checkpoint: false,
            allow_restore: false,
            allow_read_task_detail: true,
            allow_read_changes: true,
            allow_read_artifact: true,
            allow_read_context: true,
            allow_read_submit_result: true,
        }
    }

    /// Full operator control over this run's work plane.
    pub const fn operator() -> Self {
        Self {
            allow_submit: true,
            allow_continue: true,
            allow_cancel: true,
            allow_snapshot: true,
            allow_subscribe: true,
            allow_approval_respond: true,
            allow_steer: true,
            allow_activate: true,
            allow_suspend: true,
            allow_checkpoint: true,
            allow_restore: true,
            allow_read_task_detail: true,
            allow_read_changes: true,
            allow_read_artifact: true,
            allow_read_context: true,
            allow_read_submit_result: true,
        }
    }

    fn allows(self, action: WorkControlAction) -> bool {
        match action {
            WorkControlAction::Submit => self.allow_submit,
            WorkControlAction::Continue => self.allow_continue,
            WorkControlAction::Cancel => self.allow_cancel,
            WorkControlAction::Snapshot => self.allow_snapshot,
            WorkControlAction::Subscribe => self.allow_subscribe,
            WorkControlAction::ApprovalRespond => self.allow_approval_respond,
            WorkControlAction::Steer => self.allow_steer,
            WorkControlAction::Activate => self.allow_activate,
            WorkControlAction::Suspend => self.allow_suspend,
            WorkControlAction::Checkpoint => self.allow_checkpoint,
            WorkControlAction::Restore => self.allow_restore,
            WorkControlAction::ReadTaskDetail => self.allow_read_task_detail,
            WorkControlAction::ReadChanges => self.allow_read_changes,
            WorkControlAction::ReadArtifact => self.allow_read_artifact,
            WorkControlAction::ReadContext => self.allow_read_context,
            WorkControlAction::ReadSubmitResult => self.allow_read_submit_result,
        }
    }
}

/// Trusted session table, mirroring the operation-control registry. Peers
/// cannot insert records; revocation takes effect immediately.
pub struct WorkControlSessionRegistry {
    run_id: RunId,
    sessions: Mutex<std::collections::HashMap<String, WorkControlGrant>>,
}

impl WorkControlSessionRegistry {
    pub fn new(run_id: RunId) -> Arc<Self> {
        Arc::new(Self {
            run_id,
            sessions: Mutex::new(std::collections::HashMap::new()),
        })
    }

    pub fn run_id(&self) -> RunId {
        self.run_id
    }

    pub fn install(&self, grant: WorkControlGrant) -> AgentResult<String> {
        let mut sessions = self.sessions.lock().expect("session registry poisoned");
        if sessions.len() >= MAX_WORK_CONTROL_SESSIONS {
            return Err(AgentError::InvalidRequest(format!(
                "work-control session registry is limited to {MAX_WORK_CONTROL_SESSIONS} live grants"
            )));
        }
        let session_id = agent_contracts::OperationId::new().to_string();
        sessions.insert(session_id.clone(), grant);
        Ok(session_id)
    }

    pub fn revoke(&self, session_id: &str) -> AgentResult<()> {
        let mut sessions = self.sessions.lock().expect("session registry poisoned");
        if sessions.remove(session_id).is_none() {
            return Err(AgentError::InvalidRequest(
                "work-control session is not installed".into(),
            ));
        }
        Ok(())
    }

    /// How many session grants are installed right now. Supervision/test
    /// observation of the table, not an authority surface: a long-lived host
    /// must return to its baseline once connections disconnect, and this is
    /// the fact that proves it.
    pub fn live_sessions(&self) -> usize {
        self.sessions
            .lock()
            .expect("session registry poisoned")
            .len()
    }

    pub fn bind(self: &Arc<Self>, session_id: &str) -> AgentResult<BoundWorkSessionAuthorizer> {
        if session_id.is_empty() || session_id.len() > MAX_WORK_SESSION_ID_BYTES {
            return Err(AgentError::InvalidRequest(
                "work-control session id is out of bounds".into(),
            ));
        }
        {
            let sessions = self.sessions.lock().expect("session registry poisoned");
            if !sessions.contains_key(session_id) {
                return Err(AgentError::InvalidRequest(
                    "work-control session is not installed".into(),
                ));
            }
        }
        Ok(BoundWorkSessionAuthorizer {
            run_id: self.run_id,
            session_id: session_id.to_owned(),
            registry: Arc::clone(self),
        })
    }
}

/// One connection's authorizer: looks up the installed session only; the
/// wire `authority_ref` is ignored.
pub struct BoundWorkSessionAuthorizer {
    run_id: RunId,
    session_id: String,
    registry: Arc<WorkControlSessionRegistry>,
}

impl BoundWorkSessionAuthorizer {
    pub fn session_id(&self) -> &str {
        &self.session_id
    }
}

impl WorkControlAuthorizer for BoundWorkSessionAuthorizer {
    fn authorize(&self, request: &WorkControlAuthorizationRequest) -> WorkControlAuthorization {
        if request.run_id != self.run_id {
            return WorkControlAuthorization::Denied;
        }
        let sessions = self
            .registry
            .sessions
            .lock()
            .expect("session registry poisoned");
        match sessions.get(&self.session_id) {
            Some(grant) if grant.allows(request.action) => WorkControlAuthorization::Authorized,
            _ => WorkControlAuthorization::Denied,
        }
    }
}

/// Authorized, transport-independent work-control router: a facade over the
/// actor command channel plus the approval plane, not a scheduler or a
/// second authority. Named Pipe, UDS or in-process adapters can all reuse it.
pub struct WorkControlRouter {
    profile: NegotiatedContractProfile,
    runtime: RuntimeHandle,
    broker: Arc<ApprovalBroker>,
    gate: Arc<InteractiveApprovalGate>,
    authorizer: Arc<dyn WorkControlAuthorizer>,
    /// The workspace the run is bound to. B3 read-only routes (change
    /// journal, artifact bytes) read from it; everything stays read-only —
    /// no mutation entry is ever opened through the router.
    workspace: Arc<agent_workspace::Workspace>,
    /// F5: the formal cross-plane checkpoint seam plus the store the artifacts
    /// live in. `None` means this host does not offer save/restore, and the
    /// routes say so instead of writing a partial actor-only dump.
    checkpoints: Option<(Arc<crate::RuntimeCheckpointPlane>, crate::CheckpointStore)>,
    /// F5: the host-owned half of the effective run configuration (policy,
    /// maintenance budget, provider identity). The kernel-owned half (the
    /// finite model-round budget) is read from the status snapshot, so the
    /// reported budget is the one actually enforced. `None` means this host
    /// does not report configuration.
    run_config: Option<HostRunConfig>,
}

/// F5: the run-configuration facts only the composition root knows. The
/// snapshot pairs them with the kernel's own effective round budget so a
/// non-GUI client can read one validated answer instead of re-deriving the
/// host's CLI and environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostRunConfig {
    /// `append` | `rolling` | `dynamic` | `service`.
    pub context_policy: String,
    /// Whether the operator set the model-round budget explicitly, rather than
    /// inheriting the kernel default.
    pub max_model_rounds_from_cli: bool,
    pub maintenance_max_calls_per_maintain: u32,
    /// `None` is reported as unbounded, never as a large number.
    pub maintenance_max_tokens_per_maintain: Option<u64>,
    pub maintenance_timeout_secs: Option<u64>,
    pub provider_profile_digest: Option<String>,
    pub prompt_cache_mode: Option<String>,
    /// The model identity in force, when the composition root can name it.
    /// `None` for mock/demo runs; never derived from the provider digest.
    pub model_id: Option<String>,
    /// The declared context window of that model (tokens), when the provider
    /// profile states one. `None` is reported as unreported, never guessed.
    pub model_context_window: Option<u64>,
    pub read_only: bool,
}

type ResponseValidator<RequestPayload, ResponsePayload> = fn(
    &NegotiatedContractProfile,
    &PlatformEnvelope<RequestPayload>,
    &PlatformEnvelope<PlatformResponse<ResponsePayload>>,
) -> ValidationResult<()>;

impl WorkControlRouter {
    pub fn new(
        profile: NegotiatedContractProfile,
        runtime: RuntimeHandle,
        broker: Arc<ApprovalBroker>,
        gate: Arc<InteractiveApprovalGate>,
        authorizer: Arc<dyn WorkControlAuthorizer>,
        workspace: Arc<agent_workspace::Workspace>,
    ) -> AgentResult<Self> {
        profile
            .validate()
            .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
        Ok(Self {
            profile,
            runtime,
            broker,
            gate,
            authorizer,
            workspace,
            checkpoints: None,
            run_config: None,
        })
    }

    /// F5: offer the formal checkpoint routes. The plane comes from
    /// `RuntimeInstance::checkpoint_plane`, so save/restore over the wire runs
    /// the same cross-plane transaction as every other entry point; the store
    /// is the run's own checkpoint directory, and artifact names never leave it.
    pub fn with_checkpoint_plane(
        mut self,
        plane: Arc<crate::RuntimeCheckpointPlane>,
        store_dir: std::path::PathBuf,
    ) -> Self {
        self.checkpoints = Some((plane, crate::CheckpointStore::new(store_dir)));
        self
    }

    /// F5: report the effective run configuration on every snapshot.
    pub fn with_run_config(mut self, config: HostRunConfig) -> Self {
        self.run_config = Some(config);
        self
    }

    /// The live event stream, for subscribers. The receiver sees events from
    /// this point on; lag is reported by the channel as an explicit error,
    /// never silently skipped.
    pub fn subscribe_events(&self) -> broadcast::Receiver<RuntimeEventEnvelope> {
        self.runtime.subscribe()
    }

    /// Atomic long-task submission (P1): one actor command for focus,
    /// checklist attach and the first input; the receipt carries the focused
    /// task. A repeated id with identical content returns `AlreadyAccepted`
    /// without re-execution.
    pub async fn submit(
        &self,
        request: PlatformEnvelope<WorkSubmitRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkSubmitResponse>>> {
        self.submit_inner(request, false).await
    }

    pub async fn submit_with_turn(
        &self,
        request: PlatformEnvelope<WorkSubmitRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkSubmitResponse>>> {
        self.submit_inner(request, true).await
    }

    async fn submit_inner(
        &self,
        request: PlatformEnvelope<WorkSubmitRequest>,
        include_turn: bool,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkSubmitResponse>>> {
        validate_work_submit_request(&self.profile, &request)
            .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
        let started = Instant::now();
        if !self.is_authorized(WorkControlAction::Submit, &request) {
            return self.submit_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: forbidden_error(),
                },
            );
        }
        let submission = self
            .bounded(started, || {
                self.runtime.start_work(
                    request.payload.goal.clone(),
                    request.payload.client_request_id.clone(),
                )
            })
            .await;
        match submission {
            Ok(submission) => {
                let disposition = match submission.disposition {
                    crate::WorkSubmissionDisposition::Accepted => WorkSubmitDisposition::Accepted,
                    crate::WorkSubmissionDisposition::AlreadyAccepted => {
                        WorkSubmitDisposition::AlreadyAccepted
                    }
                };
                let value = WorkSubmitResponse {
                    disposition,
                    task_id: submission.task_id,
                    turn_id: include_turn.then_some(submission.turn_id),
                };
                self.submit_response(&request, started, PlatformResponse::Success { value })
            }
            Err(error) => self.submit_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: work_runtime_error(error),
                },
            ),
        }
    }

    /// Continue the active task's stored directive. The response carries the
    /// task the directive continues under, read atomically with the turn
    /// start so no second client can switch focus in between.
    pub async fn continue_work(
        &self,
        request: PlatformEnvelope<WorkContinueRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkContinueResponse>>> {
        self.continue_work_inner(request, false).await
    }

    pub async fn continue_work_with_turn(
        &self,
        request: PlatformEnvelope<WorkContinueRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkContinueResponse>>> {
        self.continue_work_inner(request, true).await
    }

    async fn continue_work_inner(
        &self,
        request: PlatformEnvelope<WorkContinueRequest>,
        include_turn: bool,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkContinueResponse>>> {
        validate_work_continue_request(&self.profile, &request)
            .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
        let started = Instant::now();
        if !self.is_authorized(WorkControlAction::Continue, &request) {
            return self.continue_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: forbidden_error(),
                },
            );
        }
        // F5: the caller's expectation travels INTO the actor. A router-side
        // "read the snapshot, then continue unconditionally" would reintroduce
        // exactly the race this route is supposed to close.
        let expected_task_id = request.payload.expected_task_id;
        let continued = self
            .bounded(started, || {
                self.runtime
                    .continue_active_task_expecting(expected_task_id)
            })
            .await;
        match continued {
            Ok(crate::ContinueOutcome::Continued { task_id, turn_id }) => self.continue_response(
                &request,
                started,
                PlatformResponse::Success {
                    value: WorkContinueResponse {
                        task_id: Some(task_id),
                        disposition: WorkContinueDisposition::Continued,
                        active_task_id: None,
                        turn_id: include_turn.then_some(turn_id),
                    },
                },
            ),
            Ok(crate::ContinueOutcome::ExpectedTaskMismatch { active_task_id }) => self
                .continue_response(
                    &request,
                    started,
                    PlatformResponse::Success {
                        value: WorkContinueResponse {
                            task_id: None,
                            disposition: WorkContinueDisposition::ExpectedTaskMismatch,
                            active_task_id,
                            turn_id: None,
                        },
                    },
                ),
            Err(error) => self.continue_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: work_runtime_error(error),
                },
            ),
        }
    }

    /// Cancel the current in-flight turn. The acknowledgement is Core's
    /// exact truth (`Cancelled` proves the durable barrier); `NoActiveTurn`
    /// is a fact, not an error.
    pub async fn cancel(
        &self,
        request: PlatformEnvelope<WorkCancelRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkCancelResponse>>> {
        validate_work_cancel_request(&self.profile, &request)
            .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
        let started = Instant::now();
        if !self.is_authorized(WorkControlAction::Cancel, &request) {
            return self.cancel_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: forbidden_error(),
                },
            );
        }
        // F5: an expectation is compared inside the actor, in the same
        // serialized step that would cancel the turn.
        let expected = crate::TurnIdentityExpectation {
            task_id: request.payload.expected_task_id,
            turn_id: request.payload.expected_turn_id,
        };
        let expected = (!expected.is_empty()).then_some(expected);
        let ack = self
            .bounded(started, || self.runtime.cancel_turn_expecting(expected))
            .await;
        match ack {
            Ok(crate::CancelOutcome::Acknowledged(ack)) => self.cancel_response(
                &request,
                started,
                PlatformResponse::Success {
                    value: WorkCancelResponse {
                        ack,
                        identity_mismatch: None,
                    },
                },
            ),
            Ok(crate::CancelOutcome::ExpectedIdentityMismatch {
                active_task_id,
                active_turn_id,
            }) => self.cancel_response(
                &request,
                started,
                PlatformResponse::Success {
                    value: WorkCancelResponse {
                        // Nothing was cancelled by this call, so the ack must
                        // not claim a barrier: the mismatch is the whole answer.
                        ack: agent_contracts::TurnCancelAck::NoActiveTurn,
                        identity_mismatch: Some(WorkTurnIdentity {
                            task_id: active_task_id,
                            turn_id: active_turn_id,
                        }),
                    },
                },
            ),
            Ok(crate::CancelOutcome::CommitInProgress { .. }) => self.cancel_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: platform_error(
                        PlatformErrorClass::Domain,
                        "work.turn_commit_in_progress",
                        "The turn is committing its final state. Cancellation was declined.",
                        RetryDisposition::Never,
                        EffectStateDisposition::NotApplied,
                    ),
                },
            ),
            Err(error) => self.cancel_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: work_runtime_error(error),
                },
            ),
        }
    }

    /// F5: in-task steering — apply a correction to work already running.
    /// Never creates a task (that is `submit`) and never re-focuses: the
    /// receipt says applied, queued, or refused with the live identity.
    pub async fn task_inputs(
        &self,
        request: PlatformEnvelope<agent_platform_protocol::TaskInputsRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<agent_platform_protocol::TaskInputsResponse>>>
    {
        use agent_platform_protocol::{
            validate_task_inputs_request, validate_task_inputs_response,
        };
        validate_task_inputs_request(&self.profile, &request)
            .map_err(|e| AgentError::InvalidRequest(e.to_string()))?;
        let started = Instant::now();
        let result = if self.is_authorized(WorkControlAction::Snapshot, &request) {
            match self
                .bounded(started, || {
                    self.runtime.input_receipts(request.payload.task_id)
                })
                .await
            {
                Ok(value) => PlatformResponse::Success { value },
                Err(e) => PlatformResponse::Error {
                    error: work_runtime_error(e),
                },
            }
        } else {
            PlatformResponse::Error {
                error: forbidden_error(),
            }
        };
        self.finish(&request, started, result, validate_task_inputs_response)
    }

    pub async fn work_input(
        &self,
        request: PlatformEnvelope<agent_platform_protocol::WorkInputRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<agent_platform_protocol::WorkInputReceipt>>>
    {
        use agent_platform_protocol::{
            WorkInputAction, validate_work_input_request, validate_work_input_response,
        };
        validate_work_input_request(&self.profile, &request)
            .map_err(|e| AgentError::InvalidRequest(e.to_string()))?;
        let started = Instant::now();
        let authorized = match request.payload.action {
            WorkInputAction::Query => self.is_authorized(WorkControlAction::Snapshot, &request),
            WorkInputAction::Pause => self.is_authorized(WorkControlAction::Cancel, &request),
            WorkInputAction::Resume => self.is_authorized(WorkControlAction::Continue, &request),
            WorkInputAction::Deliver {
                interrupt: true, ..
            } => {
                self.is_authorized(WorkControlAction::Steer, &request)
                    && self.is_authorized(WorkControlAction::Cancel, &request)
            }
            _ => self.is_authorized(WorkControlAction::Steer, &request),
        };
        let result = if authorized {
            match self
                .bounded(started, || self.runtime.work_input(request.payload.clone()))
                .await
            {
                Ok(value) => PlatformResponse::Success { value },
                Err(e) => PlatformResponse::Error {
                    error: work_runtime_error(e),
                },
            }
        } else {
            PlatformResponse::Error {
                error: forbidden_error(),
            }
        };
        self.finish(&request, started, result, validate_work_input_response)
    }

    pub async fn steer(
        &self,
        request: PlatformEnvelope<WorkSteerRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkSteerResponse>>> {
        validate_work_steer_request(&self.profile, &request)
            .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
        let started = Instant::now();
        if !self.is_authorized(WorkControlAction::Steer, &request) {
            return self.steer_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: forbidden_error(),
                },
            );
        }
        let instruction = request.payload.instruction.clone();
        let expected_task_id = request.payload.expected_task_id;
        let steered = self
            .bounded(started, || {
                self.runtime
                    .steer_active_task(instruction, expected_task_id)
            })
            .await;
        match steered {
            Ok(crate::SteeringOutcome::Accepted {
                disposition,
                task_id,
            }) => {
                let value = WorkSteerResponse {
                    disposition: match disposition {
                        crate::SteeringDisposition::Applied => WorkSteerDisposition::Applied,
                        crate::SteeringDisposition::Queued => WorkSteerDisposition::Queued,
                    },
                    task_id: Some(task_id),
                    rejection: None,
                    active_task_id: None,
                };
                self.steer_response(&request, started, PlatformResponse::Success { value })
            }
            Ok(crate::SteeringOutcome::Rejected {
                rejection,
                active_task_id,
            }) => {
                let value = WorkSteerResponse {
                    disposition: WorkSteerDisposition::Rejected,
                    task_id: None,
                    rejection: Some(match rejection {
                        crate::SteeringRejection::ExpectedTaskMismatch => {
                            WorkSteerRejection::ExpectedTaskMismatch
                        }
                        crate::SteeringRejection::NoActiveTask => WorkSteerRejection::NoActiveTask,
                        crate::SteeringRejection::QueueFull => WorkSteerRejection::QueueFull,
                    }),
                    active_task_id,
                };
                self.steer_response(&request, started, PlatformResponse::Success { value })
            }
            Err(error) => self.steer_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: work_runtime_error(error),
                },
            ),
        }
    }

    /// F5: activate an existing task through the one RuntimeActor. There is no
    /// second task table: an unknown or completed task is a typed rejection.
    pub async fn activate(
        &self,
        request: PlatformEnvelope<WorkActivateRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkActivateResponse>>> {
        validate_work_activate_request(&self.profile, &request)
            .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
        let started = Instant::now();
        if !self.is_authorized(WorkControlAction::Activate, &request) {
            return self.activate_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: forbidden_error(),
                },
            );
        }
        let task_id = request.payload.task_id;
        let activated = self
            .bounded(started, || self.runtime.activate_task_reporting(task_id))
            .await;
        match activated {
            Ok(activation) => {
                let value = WorkActivateResponse {
                    task_id: activation.task_id,
                    previously_active: activation.previously_active,
                    already_active: activation.already_active,
                };
                self.activate_response(&request, started, PlatformResponse::Success { value })
            }
            Err(error) => self.activate_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: work_runtime_error(error),
                },
            ),
        }
    }

    /// F5: suspend a task without completing it. Suspension is not completion,
    /// and the response never implies one.
    pub async fn suspend(
        &self,
        request: PlatformEnvelope<WorkSuspendRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkSuspendResponse>>> {
        validate_work_suspend_request(&self.profile, &request)
            .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
        let started = Instant::now();
        if !self.is_authorized(WorkControlAction::Suspend, &request) {
            return self.suspend_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: forbidden_error(),
                },
            );
        }
        let expected_task_id = request.payload.expected_task_id;
        let suspended = self
            .bounded(started, || {
                self.runtime.suspend_task_expecting(expected_task_id)
            })
            .await;
        match suspended {
            Ok(outcome) => {
                let value = match outcome {
                    crate::SuspendOutcome::Suspended { task_id } => WorkSuspendResponse {
                        disposition: WorkSuspendDisposition::Suspended,
                        task_id: Some(task_id),
                        active_task_id: None,
                    },
                    crate::SuspendOutcome::NoActiveTask => WorkSuspendResponse {
                        disposition: WorkSuspendDisposition::NoActiveTask,
                        task_id: None,
                        active_task_id: None,
                    },
                    crate::SuspendOutcome::ExpectedTaskMismatch { active_task_id } => {
                        WorkSuspendResponse {
                            disposition: WorkSuspendDisposition::ExpectedTaskMismatch,
                            task_id: None,
                            active_task_id,
                        }
                    }
                };
                self.suspend_response(&request, started, PlatformResponse::Success { value })
            }
            Err(error) => self.suspend_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: work_runtime_error(error),
                },
            ),
        }
    }

    /// F5: capture one FORMAL checkpoint. The artifact spans the actor,
    /// context and host capability planes and lands in the run's own store
    /// through the same atomic envelope writer every other entry point uses.
    /// A host without the plane refuses instead of writing a partial dump.
    pub async fn checkpoint(
        &self,
        request: PlatformEnvelope<WorkCheckpointRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkCheckpointResponse>>> {
        validate_work_checkpoint_request(&self.profile, &request)
            .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
        let started = Instant::now();
        if !self.is_authorized(WorkControlAction::Checkpoint, &request) {
            return self.checkpoint_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: forbidden_error(),
                },
            );
        }
        let Some((plane, store)) = &self.checkpoints else {
            return self.checkpoint_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: checkpoint_plane_unavailable(),
                },
            );
        };
        // The capture itself is bounded by the request deadline; the store
        // write is a durable side effect and must not be abandoned midway, so
        // it runs after the capture with its own failure reported honestly.
        let captured = self
            .bounded(started, || plane.capture_for_persistence())
            .await;
        let checkpoint = match captured {
            Ok(checkpoint) => checkpoint,
            Err(error) => {
                return self.checkpoint_response(
                    &request,
                    started,
                    PlatformResponse::Error {
                        error: work_runtime_error(error),
                    },
                );
            }
        };
        let version = checkpoint.version;
        let run_id = checkpoint.run_metadata.run_id;
        let tasks = u32::try_from(checkpoint.tasks.tasks.len()).unwrap_or(u32::MAX);
        let bytes = match serde_json::to_vec(&checkpoint) {
            Ok(bytes) => bytes,
            Err(error) => {
                return self.checkpoint_response(
                    &request,
                    started,
                    PlatformResponse::Error {
                        error: work_runtime_error(AgentError::Internal(format!(
                            "checkpoint serialization failed: {error}"
                        ))),
                    },
                );
            }
        };
        match store.write_atomic(&bytes).await {
            Ok(stored) => {
                let value = WorkCheckpointResponse {
                    artifact: stored.artifact,
                    payload_bytes: bytes.len() as u64,
                    checkpoint_version: version,
                    run_id,
                    tasks,
                };
                self.checkpoint_response(&request, started, PlatformResponse::Success { value })
            }
            Err(error) => self.checkpoint_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: work_runtime_error(error),
                },
            ),
        }
    }

    /// F5: restore one checkpoint through the full cross-plane transaction.
    /// The artifact is resolved inside the run's store (never an arbitrary
    /// path), its envelope is verified before any state is touched, and a
    /// refused artifact fails closed rather than half-restoring.
    pub async fn restore(
        &self,
        request: PlatformEnvelope<WorkRestoreRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkRestoreResponse>>> {
        validate_work_restore_request(&self.profile, &request)
            .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
        let started = Instant::now();
        if !self.is_authorized(WorkControlAction::Restore, &request) {
            return self.restore_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: forbidden_error(),
                },
            );
        }
        let Some((plane, store)) = &self.checkpoints else {
            return self.restore_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: checkpoint_plane_unavailable(),
                },
            );
        };
        let resolved = match &request.payload.artifact {
            Some(artifact) => resolve_named_checkpoint(store, artifact).await,
            None => resolve_latest_verified_in_store(store).await,
        };
        let (artifact, checkpoint) = match resolved {
            Ok(resolved) => resolved,
            Err(error) => {
                return self.restore_response(
                    &request,
                    started,
                    PlatformResponse::Error {
                        error: work_runtime_error(error),
                    },
                );
            }
        };
        let version = checkpoint.version;
        let restored_run_id = checkpoint.run_metadata.run_id;
        // The restore transaction owns its own internal bounds (prepare,
        // capability apply, durable commit). Wrapping it in the router's short
        // request deadline could abandon it mid-transaction, so it is awaited
        // to completion and the connection's own framing bounds the wait.
        match plane.restore(checkpoint).await {
            Ok(()) => {
                // EXEC-6: a successful restore may still leave earlier evidence
                // unreadable. That degradation is reported, never hidden behind
                // the success.
                let evidence_report = self.runtime.status_snapshot().await.ok();
                let evidence_omitted_runs = if self
                    .profile
                    .active_features
                    .contains(agent_platform_protocol::FEATURE_RESTORE_EVIDENCE_COVERAGE)
                {
                    evidence_report
                        .as_ref()
                        .map(|status| status.restore_evidence_omitted_runs)
                } else {
                    None
                };
                let evidence_degraded = evidence_report
                    .map(|status| status.restore_evidence_degraded)
                    .unwrap_or_default();
                let value = WorkRestoreResponse {
                    artifact,
                    checkpoint_version: version,
                    restored_run_id,
                    evidence_degraded,
                    evidence_omitted_runs,
                };
                self.restore_response(&request, started, PlatformResponse::Success { value })
            }
            Err(error) => self.restore_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: work_runtime_error(error),
                },
            ),
        }
    }

    /// Actor-consistent task/focus snapshot, followed by the Core approval
    /// plane's current pending set. Approval responses recheck that set at
    /// delivery. Both reads share one bounded request deadline.
    pub async fn snapshot(
        &self,
        request: PlatformEnvelope<WorkSnapshotRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkSnapshotResponse>>> {
        self.snapshot_inner(request, false).await
    }

    pub async fn snapshot_with_active_turn(
        &self,
        request: PlatformEnvelope<WorkSnapshotRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkSnapshotResponse>>> {
        self.snapshot_inner(request, true).await
    }

    async fn snapshot_inner(
        &self,
        request: PlatformEnvelope<WorkSnapshotRequest>,
        include_active_turn: bool,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkSnapshotResponse>>> {
        validate_work_snapshot_request(&self.profile, &request)
            .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
        let started = Instant::now();
        if !self.is_authorized(WorkControlAction::Snapshot, &request) {
            return self.snapshot_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: forbidden_error(),
                },
            );
        }
        let status = self
            .bounded(started, || async {
                if request.route.operation == "snapshot_with_turn_result" {
                    self.runtime.status_snapshot_with_turn_result().await
                } else {
                    self.runtime.status_snapshot().await
                }
            })
            .await;
        let status = match status {
            Ok(status) => status,
            Err(error) => {
                return self.snapshot_response(
                    &request,
                    started,
                    PlatformResponse::Error {
                        error: work_runtime_error(error),
                    },
                );
            }
        };
        let tasks: Vec<TaskSnapshotEntry> = status
            .tasks
            .iter()
            .filter(|task| !matches!(task.status, crate::TaskStatus::Completed))
            .take(MAX_SNAPSHOT_TASKS)
            .map(|task| TaskSnapshotEntry {
                task_id: task.id,
                goal: task.goal.clone(),
                status: match task.status {
                    crate::TaskStatus::Active => TaskSnapshotStatus::Active,
                    crate::TaskStatus::Suspended => TaskSnapshotStatus::Suspended,
                    crate::TaskStatus::Completed => TaskSnapshotStatus::Completed,
                },
                anchor_revision: task.anchor_revision,
                tool_requirement_revision: task.tool_requirement_revision,
                tool_requirement_count: u32::try_from(task.tool_requirement_count)
                    .unwrap_or(u32::MAX),
            })
            .collect();
        let focus = status.focus_task_id.map(|task_id| FocusSnapshot {
            task_id,
            goal: status.focus_goal.clone(),
            anchor_revision: status.focus_anchor_revision,
        });
        let pending = match self
            .bounded(started, || async { Ok(self.broker.pending().await) })
            .await
        {
            Ok(pending) => pending,
            Err(error) => {
                return self.snapshot_response(
                    &request,
                    started,
                    PlatformResponse::Error {
                        error: work_runtime_error(error),
                    },
                );
            }
        };
        let pending_approvals: Vec<PendingApprovalSnapshot> = pending
            .into_iter()
            .take(MAX_SNAPSHOT_PENDING_APPROVALS)
            .map(|pending| PendingApprovalSnapshot {
                request_id: pending.request_id,
                call_name: pending.call.name.clone(),
                risk: approval_risk(pending.spec.risk),
                target_summary: if pending.spec.risk == ToolRisk::ExternalRequest {
                    outbound_target_summary(&pending.call.arguments)
                } else {
                    approval_target_summary(&pending.call.arguments)
                },
            })
            .collect();
        let value = WorkSnapshotResponse {
            run_started: status.serving,
            run_completed: false,
            watermark: status.watermark,
            // PLATFORM-3: the snapshot names the run and workspace that
            // produced it. The root is shown in the host's canonical form
            // when the path resolves (the same rule the endpoint suffix
            // hashes), so a client on a shared default endpoint can verify
            // which workspace — and which run — is actually answering.
            run_id: status.run_id,
            workspace_root: canonical_workspace_display(&self.workspace),
            focus,
            tasks,
            pending_approvals,
            // Stream gaps are reported by the subscribe handshake or the
            // broadcast channel's explicit lag error.
            resync_required: false,
            // EXEC-6 (R2-02): the typed status snapshot re-serves the last
            // restore's evidence degradation so clients can re-obtain it.
            restore_evidence_degraded: status.restore_evidence_degraded.clone(),
            restore_evidence_omitted_runs: self
                .profile
                .active_features
                .contains(agent_platform_protocol::FEATURE_RESTORE_EVIDENCE_COVERAGE)
                .then_some(status.restore_evidence_omitted_runs),
            // F5: the configuration in force pairs the host's own choices with
            // the round budget the kernel is actually enforcing.
            effective_config: self.run_config.as_ref().map(|config| WorkRunConfig {
                context_policy: config.context_policy.clone(),
                max_model_rounds: u32::try_from(status.max_model_rounds).unwrap_or(u32::MAX),
                max_model_rounds_source: if config.max_model_rounds_from_cli {
                    "cli".to_owned()
                } else {
                    "kernel_default".to_owned()
                },
                maintenance_max_calls_per_maintain: config.maintenance_max_calls_per_maintain,
                maintenance_max_tokens_per_maintain: config.maintenance_max_tokens_per_maintain,
                maintenance_timeout_secs: config.maintenance_timeout_secs,
                provider_profile_digest: config.provider_profile_digest.clone(),
                prompt_cache_mode: config.prompt_cache_mode.clone(),
                model_id: config.model_id.clone(),
                model_context_window: config.model_context_window,
                read_only: config.read_only,
            }),
            // F5 (CTX-8 接线): the store-outage fact, re-served until a clean
            // pass lifts it.
            store_backpressure: status.store_backpressure.as_ref().map(|backpressure| {
                WorkStoreBackpressure {
                    active: backpressure.active,
                    externalize_deferred: backpressure.externalize_deferred,
                    store_io_failures: backpressure.store_io_failures,
                }
            }),
            // F5: why a continuation would or would not start a turn.
            continue_readiness: Some(WorkContinueReadiness {
                can_continue: status.continue_readiness.can_continue,
                reason: match status.continue_readiness.reason {
                    crate::ContinueReason::Ready => WorkContinueReason::Ready,
                    crate::ContinueReason::NoActiveTask => WorkContinueReason::NoActiveTask,
                    crate::ContinueReason::TurnRunning => WorkContinueReason::TurnRunning,
                    crate::ContinueReason::RecoveryRequired => WorkContinueReason::RecoveryRequired,
                    crate::ContinueReason::CleanupInFlight => WorkContinueReason::CleanupInFlight,
                    crate::ContinueReason::NoRetainedDirective => {
                        WorkContinueReason::NoRetainedDirective
                    }
                    crate::ContinueReason::DirectiveMayBeTruncated => {
                        WorkContinueReason::DirectiveMayBeTruncated
                    }
                },
            }),
            last_turn_result: status.last_turn_result,
            active_turn_id: include_active_turn
                .then_some(status.active_turn_id)
                .flatten(),
        };
        self.snapshot_response(&request, started, PlatformResponse::Success { value })
    }

    /// Subscribe handshake: returns the watermark the live stream starts
    /// from plus the receiver. This router has no event replay: any cursor
    /// differing from the serialized watermark requires a fresh snapshot.
    /// Register before the barrier so events after its watermark cannot fall
    /// between the snapshot and receiver creation. Consumers discard queued
    /// events at or below the snapshot/handshake watermark.
    pub async fn subscribe(
        &self,
        request: PlatformEnvelope<WorkSubscribeRequest>,
    ) -> AgentResult<(
        PlatformEnvelope<PlatformResponse<WorkSubscribeResponse>>,
        broadcast::Receiver<RuntimeEventEnvelope>,
    )> {
        validate_work_subscribe_request(&self.profile, &request)
            .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
        let started = Instant::now();
        if !self.is_authorized(WorkControlAction::Subscribe, &request) {
            let response = self.subscribe_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: forbidden_error(),
                },
            )?;
            return Ok((response, closed_work_stream()));
        }
        let stream = self.subscribe_events();
        let status = match self
            .bounded(started, || self.runtime.status_snapshot())
            .await
        {
            Ok(status) => status,
            Err(error) => {
                let response = self.subscribe_response(
                    &request,
                    started,
                    PlatformResponse::Error {
                        error: work_runtime_error(error),
                    },
                )?;
                return Ok((response, closed_work_stream()));
            }
        };
        let watermark = status.watermark;
        let resync_required = request
            .payload
            .replay_after_seq
            .is_some_and(|cursor| cursor != watermark);
        let response = self.subscribe_response(
            &request,
            started,
            PlatformResponse::Success {
                value: WorkSubscribeResponse {
                    watermark,
                    resync_required,
                },
            },
        )?;
        Ok((response, stream))
    }

    /// Respond to one pending approval. The decision rides the installed
    /// session; a late or duplicate response returns `NoLongerPending` — the
    /// current fact, not a failure and not a second delivery.
    pub async fn respond(
        &self,
        request: PlatformEnvelope<ApprovalRespondRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<ApprovalRespondResponse>>> {
        validate_approval_respond_request(&self.profile, &request)
            .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
        let started = Instant::now();
        if !self.is_authorized(WorkControlAction::ApprovalRespond, &request) {
            return self.respond_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: forbidden_error(),
                },
            );
        }
        let delivered = match self
            .bounded(started, || {
                let gate = Arc::clone(&self.gate);
                let request_id = request.payload.request_id.clone();
                let decision = request.payload.decision;
                async move {
                    let outcome = gate.respond(&request_id, decision).await;
                    Ok::<_, AgentError>(outcome)
                }
            })
            .await
        {
            Ok(delivered) => delivered,
            Err(error) => {
                return self.respond_response(
                    &request,
                    started,
                    PlatformResponse::Error {
                        error: work_runtime_error(error),
                    },
                );
            }
        };
        let outcome = if delivered {
            ApprovalRespondOutcome::Delivered
        } else {
            ApprovalRespondOutcome::NoLongerPending
        };
        self.respond_response(
            &request,
            started,
            PlatformResponse::Success {
                value: ApprovalRespondResponse { outcome },
            },
        )
    }

    /// B3 read-only: one task's full anchor card. Never starts a model round
    /// and never mutates state; unknown tasks are a typed rejection.
    pub async fn task_detail(
        &self,
        request: PlatformEnvelope<WorkTaskDetailRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkTaskDetailResponse>>> {
        validate_work_task_detail_request(&self.profile, &request)
            .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
        let started = Instant::now();
        if !self.is_authorized(WorkControlAction::ReadTaskDetail, &request) {
            return self.task_detail_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: forbidden_error(),
                },
            );
        }
        let detail = self
            .bounded(started, || {
                self.runtime.task_detail(request.payload.task_id)
            })
            .await;
        match detail {
            Ok(detail) => {
                let value = WorkTaskDetailResponse {
                    task_id: detail.task.id,
                    goal: detail.task.goal.clone(),
                    status: task_snapshot_status(detail.task.status),
                    anchor_revision: detail.task.anchor_revision,
                    anchor: detail.anchor,
                };
                self.task_detail_response(&request, started, PlatformResponse::Success { value })
            }
            Err(error) => self.task_detail_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: work_runtime_error(error),
                },
            ),
        }
    }

    /// Read the selected task's bounded verification receipts.
    pub async fn task_verification(
        &self,
        request: PlatformEnvelope<WorkTaskDetailRequest>,
    ) -> AgentResult<
        PlatformEnvelope<PlatformResponse<agent_platform_protocol::WorkTaskVerificationResponse>>,
    > {
        use agent_platform_protocol::{
            validate_work_task_verification_request, validate_work_task_verification_response,
        };
        validate_work_task_verification_request(&self.profile, &request)
            .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
        let started = Instant::now();
        let payload = if self.is_authorized(WorkControlAction::ReadTaskDetail, &request) {
            match self
                .bounded(started, || {
                    self.runtime.task_verification(request.payload.task_id)
                })
                .await
            {
                Ok(mut value) => {
                    if request.route.operation == agent_platform_protocol::WORK_TASK_VERIFICATION {
                        value.criteria = None;
                    }
                    PlatformResponse::Success { value }
                }
                Err(error) => PlatformResponse::Error {
                    error: work_runtime_error(error),
                },
            }
        } else {
            PlatformResponse::Error {
                error: forbidden_error(),
            }
        };
        self.finish(
            &request,
            started,
            payload,
            validate_work_task_verification_response,
        )
    }

    /// Read task-bound process and refusal facts from the durable journal.
    pub async fn task_verification_actions(
        &self,
        request: PlatformEnvelope<WorkTaskDetailRequest>,
    ) -> AgentResult<
        PlatformEnvelope<
            PlatformResponse<agent_platform_protocol::WorkTaskVerificationActionsResponse>,
        >,
    > {
        use agent_platform_protocol::{
            validate_work_task_verification_actions_request,
            validate_work_task_verification_actions_response,
        };
        validate_work_task_verification_actions_request(&self.profile, &request)
            .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
        let started = Instant::now();
        let payload = if self.is_authorized(WorkControlAction::ReadTaskDetail, &request) {
            match self
                .bounded(started, || {
                    self.runtime
                        .task_verification_actions(request.payload.task_id)
                })
                .await
            {
                Ok(value) => PlatformResponse::Success { value },
                Err(error) => PlatformResponse::Error {
                    error: work_runtime_error(error),
                },
            }
        } else {
            PlatformResponse::Error {
                error: forbidden_error(),
            }
        };
        self.finish(
            &request,
            started,
            payload,
            validate_work_task_verification_actions_response,
        )
    }

    /// Read one completed task's outcome from the hot window or durable journal.
    pub async fn task_completion(
        &self,
        request: PlatformEnvelope<WorkTaskCompletionRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkTaskCompletionResponse>>> {
        validate_work_task_completion_request(&self.profile, &request)
            .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
        let started = Instant::now();
        if !self.is_authorized(WorkControlAction::ReadTaskDetail, &request) {
            return self.task_completion_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: forbidden_error(),
                },
            );
        }
        let lookup = self
            .bounded(started, || {
                self.runtime.task_completion(request.payload.task_id)
            })
            .await;
        let fact = match lookup {
            Ok(fact) => fact,
            Err(error) => {
                return self.task_completion_response(
                    &request,
                    started,
                    PlatformResponse::Error {
                        error: work_runtime_error(error),
                    },
                );
            }
        };
        let value = WorkTaskCompletionResponse {
            task_id: request.payload.task_id,
            fact: match fact {
                crate::work::TaskCompletionLookup::Hot => WorkCompletionFact::Hot,
                crate::work::TaskCompletionLookup::Retired {
                    summary,
                    anchor_revision,
                    artifacts,
                    final_output_digest,
                } => WorkCompletionFact::Retired {
                    summary,
                    anchor_revision,
                    artifacts,
                    final_output_digest,
                },
                crate::work::TaskCompletionLookup::BeyondJournalWindow => {
                    WorkCompletionFact::BeyondJournalWindow
                }
                crate::work::TaskCompletionLookup::Unknown => WorkCompletionFact::Unknown,
            },
        };
        self.task_completion_response(&request, started, PlatformResponse::Success { value })
    }

    /// PLATFORM-1 (F06) read-only: what THIS run's ledger can prove about one
    /// exact `client_request_id`. The query never matches on goal text and
    /// never claims non-execution: an id outside the bounded evidence is
    /// `Unknown`, and a recorded id with a different payload is
    /// `KnownRejected`. The response echoes the run it answered from so a
    /// client that reconnected elsewhere cannot misapply a stale answer.
    pub async fn submit_result(
        &self,
        request: PlatformEnvelope<WorkSubmitResultRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkSubmitResultResponse>>> {
        validate_work_submit_result_request(&self.profile, &request)
            .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
        let started = Instant::now();
        if !self.is_authorized(WorkControlAction::ReadSubmitResult, &request) {
            return self.submit_result_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: forbidden_error(),
                },
            );
        }
        let run_id = self.runtime.run_id();
        let client_request_id = request.payload.client_request_id.clone();
        let asked_digest = request.payload.payload_digest.clone();
        let queried = self
            .bounded(started, || {
                self.runtime
                    .query_work_submission(client_request_id.clone(), asked_digest.clone())
            })
            .await;
        match queried {
            Ok(query) => {
                let (disposition, task_id, accepted_payload_digest) = match query {
                    crate::WorkSubmissionQuery::Recorded {
                        task_id,
                        payload_digest,
                        matches,
                    } => match matches {
                        // The caller named the same payload: this exact
                        // request is admitted.
                        Some(true) | None => {
                            (WorkSubmitResultDisposition::Accepted, Some(task_id), None)
                        }
                        // The caller named a different payload: the id is held
                        // by another submission and this one was never
                        // admitted. Terminal for this id.
                        Some(false) => (
                            WorkSubmitResultDisposition::KnownRejected,
                            Some(task_id),
                            Some(payload_digest),
                        ),
                    },
                    crate::WorkSubmissionQuery::Unknown => {
                        (WorkSubmitResultDisposition::Unknown, None, None)
                    }
                };
                let value = WorkSubmitResultResponse {
                    run_id,
                    client_request_id: request.payload.client_request_id.clone(),
                    disposition,
                    task_id,
                    accepted_payload_digest,
                };
                self.submit_result_response(&request, started, PlatformResponse::Success { value })
            }
            Err(error) => self.submit_result_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: work_runtime_error(error),
                },
            ),
        }
    }

    /// B3 read-only: the workspace change journal, newest first, bounded and
    /// cursor-filtered. Reads the trusted journal; no mutation entry is ever
    /// opened through this router.
    pub async fn changes(
        &self,
        request: PlatformEnvelope<WorkChangesRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkChangesResponse>>> {
        validate_work_changes_request(&self.profile, &request)
            .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
        let started = Instant::now();
        if !self.is_authorized(WorkControlAction::ReadChanges, &request) {
            return self.changes_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: forbidden_error(),
                },
            );
        }
        let limit = request.payload.limit.unwrap_or(MAX_CHANGES_LIMIT);
        let records = self
            .bounded(started, || {
                let workspace = Arc::clone(&self.workspace);
                let after_tx = request.payload.after_tx.clone();
                async move { workspace.read_changes(limit, after_tx.as_deref()).await }
            })
            .await;
        match records {
            Ok(records) => {
                let run_id = self.runtime.run_id();
                let workspace = Arc::clone(&self.workspace);
                let mut changes = Vec::with_capacity(records.len());
                for record in records {
                    changes.push(change_summary_with_artifact(&workspace, run_id, record).await);
                }
                let value = WorkChangesResponse { changes };
                self.changes_response(&request, started, PlatformResponse::Success { value })
            }
            Err(error) => self.changes_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: work_runtime_error(error),
                },
            ),
        }
    }

    /// B3 read-only, extended by PLATFORM-2 (F08) with bounded paging. The
    /// workspace verifies the run binding and (for sealed references) the
    /// content digest before the router reads anything; the window never
    /// exceeds the requested budget and starts at the requested byte offset.
    /// The sealed artifact is immutable, so every page re-verifies the same
    /// identity and paging cannot quietly switch versions; `truncated` plus
    /// `next_offset` are the honest continuation facts.
    pub async fn artifact(
        &self,
        request: PlatformEnvelope<WorkArtifactRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkArtifactResponse>>> {
        validate_work_artifact_request(&self.profile, &request)
            .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
        let started = Instant::now();
        if !self.is_authorized(WorkControlAction::ReadArtifact, &request) {
            return self.artifact_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: forbidden_error(),
                },
            );
        }
        let read = self
            .bounded(started, || {
                read_work_artifact_page(&self.workspace, self.runtime.run_id(), &request.payload)
            })
            .await;
        match read {
            Ok(value) => {
                self.artifact_response(&request, started, PlatformResponse::Success { value })
            }
            Err(error) => self.artifact_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: work_runtime_error(error),
                },
            ),
        }
    }

    /// B3 read-only: the context engine's bounded item summary. Never starts
    /// a model round and never mutates the engine.
    pub async fn context(
        &self,
        request: PlatformEnvelope<WorkContextRequest>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkContextResponse>>> {
        validate_work_context_request(&self.profile, &request)
            .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
        let started = Instant::now();
        if !self.is_authorized(WorkControlAction::ReadContext, &request) {
            return self.context_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: forbidden_error(),
                },
            );
        }
        let limit = request
            .payload
            .limit
            .map(|limit| limit as usize)
            .unwrap_or(MAX_CONTEXT_ITEMS)
            .min(MAX_CONTEXT_ITEMS);
        let items = self
            .bounded(started, || self.runtime.inspect_context(limit))
            .await;
        match items {
            Ok(items) => {
                let value = WorkContextResponse { items };
                self.context_response(&request, started, PlatformResponse::Success { value })
            }
            Err(error) => self.context_response(
                &request,
                started,
                PlatformResponse::Error {
                    error: work_runtime_error(error),
                },
            ),
        }
    }

    async fn bounded<T, F>(&self, started: Instant, call: impl FnOnce() -> F) -> AgentResult<T>
    where
        F: Future<Output = AgentResult<T>>,
    {
        let remaining = WORK_CONTROL_TIMEOUT.saturating_sub(started.elapsed());
        match tokio::time::timeout(remaining, call()).await {
            Ok(result) => result,
            Err(_) => Err(AgentError::Transport {
                retryable: false,
                message: "work-control request exceeded its bounded deadline".into(),
            }),
        }
    }

    fn is_authorized<P>(&self, action: WorkControlAction, request: &PlatformEnvelope<P>) -> bool {
        self.authorizer.authorize(&WorkControlAuthorizationRequest {
            action,
            run_id: self.runtime.run_id(),
            authority_ref: request
                .work
                .as_ref()
                .and_then(|work| work.authority_ref.clone()),
        }) == WorkControlAuthorization::Authorized
    }

    fn submit_response(
        &self,
        request: &PlatformEnvelope<WorkSubmitRequest>,
        started: Instant,
        payload: PlatformResponse<WorkSubmitResponse>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkSubmitResponse>>> {
        self.finish(request, started, payload, validate_work_submit_response)
    }

    fn continue_response(
        &self,
        request: &PlatformEnvelope<WorkContinueRequest>,
        started: Instant,
        payload: PlatformResponse<WorkContinueResponse>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkContinueResponse>>> {
        self.finish(request, started, payload, validate_work_continue_response)
    }

    fn cancel_response(
        &self,
        request: &PlatformEnvelope<WorkCancelRequest>,
        started: Instant,
        payload: PlatformResponse<WorkCancelResponse>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkCancelResponse>>> {
        self.finish(request, started, payload, validate_work_cancel_response)
    }

    fn steer_response(
        &self,
        request: &PlatformEnvelope<WorkSteerRequest>,
        started: Instant,
        payload: PlatformResponse<WorkSteerResponse>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkSteerResponse>>> {
        self.finish(request, started, payload, validate_work_steer_response)
    }

    fn activate_response(
        &self,
        request: &PlatformEnvelope<WorkActivateRequest>,
        started: Instant,
        payload: PlatformResponse<WorkActivateResponse>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkActivateResponse>>> {
        self.finish(request, started, payload, validate_work_activate_response)
    }

    fn suspend_response(
        &self,
        request: &PlatformEnvelope<WorkSuspendRequest>,
        started: Instant,
        payload: PlatformResponse<WorkSuspendResponse>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkSuspendResponse>>> {
        self.finish(request, started, payload, validate_work_suspend_response)
    }

    fn checkpoint_response(
        &self,
        request: &PlatformEnvelope<WorkCheckpointRequest>,
        started: Instant,
        payload: PlatformResponse<WorkCheckpointResponse>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkCheckpointResponse>>> {
        self.finish(request, started, payload, validate_work_checkpoint_response)
    }

    fn restore_response(
        &self,
        request: &PlatformEnvelope<WorkRestoreRequest>,
        started: Instant,
        payload: PlatformResponse<WorkRestoreResponse>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkRestoreResponse>>> {
        self.finish(request, started, payload, validate_work_restore_response)
    }

    fn snapshot_response(
        &self,
        request: &PlatformEnvelope<WorkSnapshotRequest>,
        started: Instant,
        payload: PlatformResponse<WorkSnapshotResponse>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkSnapshotResponse>>> {
        self.finish(request, started, payload, validate_work_snapshot_response)
    }

    fn subscribe_response(
        &self,
        request: &PlatformEnvelope<WorkSubscribeRequest>,
        started: Instant,
        payload: PlatformResponse<WorkSubscribeResponse>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkSubscribeResponse>>> {
        self.finish(request, started, payload, validate_work_subscribe_response)
    }

    fn respond_response(
        &self,
        request: &PlatformEnvelope<ApprovalRespondRequest>,
        started: Instant,
        payload: PlatformResponse<ApprovalRespondResponse>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<ApprovalRespondResponse>>> {
        self.finish(
            request,
            started,
            payload,
            validate_approval_respond_response,
        )
    }

    fn task_detail_response(
        &self,
        request: &PlatformEnvelope<WorkTaskDetailRequest>,
        started: Instant,
        payload: PlatformResponse<WorkTaskDetailResponse>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkTaskDetailResponse>>> {
        self.finish(
            request,
            started,
            payload,
            validate_work_task_detail_response,
        )
    }

    fn task_completion_response(
        &self,
        request: &PlatformEnvelope<WorkTaskCompletionRequest>,
        started: Instant,
        payload: PlatformResponse<WorkTaskCompletionResponse>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkTaskCompletionResponse>>> {
        self.finish(
            request,
            started,
            payload,
            validate_work_task_completion_response,
        )
    }

    fn submit_result_response(
        &self,
        request: &PlatformEnvelope<WorkSubmitResultRequest>,
        started: Instant,
        payload: PlatformResponse<WorkSubmitResultResponse>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkSubmitResultResponse>>> {
        self.finish(
            request,
            started,
            payload,
            validate_work_submit_result_response,
        )
    }

    fn changes_response(
        &self,
        request: &PlatformEnvelope<WorkChangesRequest>,
        started: Instant,
        payload: PlatformResponse<WorkChangesResponse>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkChangesResponse>>> {
        self.finish(request, started, payload, validate_work_changes_response)
    }

    fn artifact_response(
        &self,
        request: &PlatformEnvelope<WorkArtifactRequest>,
        started: Instant,
        payload: PlatformResponse<WorkArtifactResponse>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkArtifactResponse>>> {
        self.finish(request, started, payload, validate_work_artifact_response)
    }

    fn context_response(
        &self,
        request: &PlatformEnvelope<WorkContextRequest>,
        started: Instant,
        payload: PlatformResponse<WorkContextResponse>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<WorkContextResponse>>> {
        self.finish(request, started, payload, validate_work_context_response)
    }

    fn finish<RequestPayload, ResponsePayload>(
        &self,
        request: &PlatformEnvelope<RequestPayload>,
        _started: Instant,
        payload: PlatformResponse<ResponsePayload>,
        validate: ResponseValidator<RequestPayload, ResponsePayload>,
    ) -> AgentResult<PlatformEnvelope<PlatformResponse<ResponsePayload>>> {
        let response = run_scoped_response_envelope(request, payload);
        validate(&self.profile, request, &response)
            .map_err(|error: ValidationError| AgentError::Internal(error.to_string()))?;
        Ok(response)
    }
}

/// F5: a host that was composed without the cross-plane checkpoint seam says
/// so. The alternative — writing the actor-only dump — would put a partial
/// artifact on disk under the name of a complete checkpoint.
fn checkpoint_plane_unavailable() -> PlatformError {
    platform_error(
        PlatformErrorClass::Domain,
        "work.checkpoint_unavailable",
        "this host serves no checkpoint plane; an actor-only dump is not a checkpoint",
        RetryDisposition::Never,
        EffectStateDisposition::NotApplied,
    )
}

/// F5: resolve one named store artifact. The name was already refused if it
/// looked like a path; the store re-checks it and verifies the envelope
/// (checksum, bounds) before anything is decoded into runtime state.
async fn resolve_named_checkpoint(
    store: &crate::CheckpointStore,
    artifact: &str,
) -> AgentResult<(String, crate::checkpoint::RuntimeCheckpoint)> {
    let payload = store.load_verified(artifact).await?;
    let checkpoint = crate::decode_checkpoint_bytes(&payload)?;
    Ok((artifact.to_owned(), checkpoint))
}

/// F5: the newest artifact that FULLY verifies, skipping invalid candidates
/// visibly instead of restoring a guess. An empty store fails closed.
async fn resolve_latest_verified_in_store(
    store: &crate::CheckpointStore,
) -> AgentResult<(String, crate::checkpoint::RuntimeCheckpoint)> {
    let rows = store
        .list(crate::checkpoint::MAX_CHECKPOINT_LIST_ROWS)
        .await?;
    if rows.is_empty() {
        return Err(AgentError::InvalidRequest(
            "no verifiable checkpoint exists in this run's store; capture one first".into(),
        ));
    }
    let mut skipped = 0usize;
    for row in &rows {
        match resolve_named_checkpoint(store, &row.artifact).await {
            Ok(resolved) => return Ok(resolved),
            Err(_) => skipped += 1,
        }
    }
    Err(AgentError::InvalidRequest(format!(
        "all {skipped} checkpoint(s) in this run's store failed verification; refusing to restore"
    )))
}

/// F12: the gate's own declared risk, mirrored into the protocol's tag.
fn approval_risk(risk: ToolRisk) -> ApprovalRisk {
    match risk {
        ToolRisk::ReadOnly => ApprovalRisk::ReadOnly,
        ToolRisk::WorkspaceWrite => ApprovalRisk::WorkspaceWrite,
        ToolRisk::ProcessExecution => ApprovalRisk::ProcessExecution,
        ToolRisk::ExternalRequest => ApprovalRisk::ExternalRequest,
    }
}

/// Shared bounded reader for trusted local entry points. IPC callers must
/// authorize the operation before this function; Workspace still verifies
/// the reference, content and current run's admitted lineage on each page.
pub async fn read_work_artifact_page(
    workspace: &agent_workspace::Workspace,
    run_id: RunId,
    request: &WorkArtifactRequest,
) -> AgentResult<WorkArtifactResponse> {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    request
        .validate()
        .map_err(|error| AgentError::InvalidRequest(error.to_string()))?;
    let max = u64::from(
        request
            .max_bytes
            .unwrap_or(DEFAULT_ARTIFACT_READ_BYTES)
            .min(MAX_ARTIFACT_READ_BYTES),
    );
    let offset = request.offset.unwrap_or(0);
    let (reference, file) = workspace
        .open_artifact_for_run(&request.reference, run_id)
        .await?;
    let size = file
        .metadata()
        .map_err(|error| AgentError::Io(format!("stat artifact: {error}")))?
        .len();
    if offset > size {
        return Err(AgentError::InvalidRequest(format!(
            "artifact offset {offset} is beyond the artifact of {size} bytes"
        )));
    }
    let mut body = vec![0; (size - offset).min(max) as usize];
    let mut file = file.into_tokio();
    if offset > 0 {
        file.seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(|error| AgentError::Io(format!("seek artifact: {error}")))?;
    }
    file.read_exact(&mut body)
        .await
        .map_err(|error| AgentError::Io(format!("read artifact: {error}")))?;
    let end = offset + body.len() as u64;
    Ok(WorkArtifactResponse {
        reference,
        size_bytes: size,
        offset,
        truncated: end < size,
        next_offset: (end < size).then_some(end),
        content_base64: base64::engine::general_purpose::STANDARD.encode(body),
    })
}

/// PLATFORM-3: the workspace root as the snapshot reports it — the host's
/// canonical form when the path resolves, the given form otherwise (the same
/// fallback the endpoint-suffix rule uses). The Windows verbatim prefix that
/// `canonicalize` emits (`\\?\C:\…`) is stripped for the display form: it is
/// a representation artifact, not part of the workspace name a client would
/// resolve on its side.
fn canonical_workspace_display(workspace: &agent_workspace::Workspace) -> String {
    let root = workspace.root();
    let canonical = std::fs::canonicalize(root)
        .unwrap_or_else(|_| root.to_path_buf())
        .to_string_lossy()
        .into_owned();
    match canonical.strip_prefix(r"\\?\UNC\") {
        Some(unc) => format!(r"\\{unc}"),
        None => canonical
            .strip_prefix(r"\\?\")
            .map(str::to_owned)
            .unwrap_or(canonical),
    }
}

/// Runtime task lifecycle → protocol tag (shared by snapshot and the B3
/// task-detail route).
fn task_snapshot_status(status: crate::task::TaskStatus) -> TaskSnapshotStatus {
    match status {
        crate::task::TaskStatus::Active => TaskSnapshotStatus::Active,
        crate::task::TaskStatus::Suspended => TaskSnapshotStatus::Suspended,
        crate::task::TaskStatus::Completed => TaskSnapshotStatus::Completed,
    }
}

/// Mirror one journal record onto the wire (B3). A captured `old_content`
/// still never travels inline: PLATFORM-2 spills it once into the run's
/// sealed artifact store (content-addressed, so identical captures dedupe)
/// and hands back a *reference* the paged `work.artifact` route can read.
/// A spill failure degrades to `None` — the row stays reviewable through
/// its hashes; a missing locator must not fail the whole journal read.
async fn change_summary_with_artifact(
    workspace: &agent_workspace::Workspace,
    run_id: RunId,
    record: agent_workspace::ChangeRecord,
) -> ChangeSummary {
    match record {
        agent_workspace::ChangeRecord::MutationPrepared {
            tx_id,
            timestamp_ms,
            tool,
            path,
            action,
            bytes_before,
            bytes_after,
            before_hash,
            after_hash,
            old_content,
        } => {
            let old_content_artifact = match old_content.filter(|body| !body.is_empty()) {
                Some(body) => workspace
                    .write_artifact(run_id, "changes", "txt", body.as_bytes())
                    .await
                    .ok(),
                None => None,
            };
            ChangeSummary::MutationPrepared {
                tx_id,
                timestamp_ms,
                tool,
                path,
                action,
                bytes_before,
                bytes_after,
                before_hash,
                after_hash,
                old_content_artifact,
            }
        }
        agent_workspace::ChangeRecord::MutationCommitted {
            tx_id,
            timestamp_ms,
        } => ChangeSummary::MutationCommitted {
            tx_id,
            timestamp_ms,
        },
        agent_workspace::ChangeRecord::MutationRolledBack {
            tx_id,
            timestamp_ms,
            reason,
        } => ChangeSummary::MutationRolledBack {
            tx_id,
            timestamp_ms,
            reason,
        },
        agent_workspace::ChangeRecord::DirectoryPrepared {
            tx_id,
            timestamp_ms,
            tool,
            path,
        } => ChangeSummary::DirectoryPrepared {
            tx_id,
            timestamp_ms,
            tool,
            path,
        },
        agent_workspace::ChangeRecord::DirectoryCommitted {
            tx_id,
            timestamp_ms,
            entry_identity,
        } => ChangeSummary::DirectoryCommitted {
            tx_id,
            timestamp_ms,
            entry_identity,
        },
        agent_workspace::ChangeRecord::DirectoryRolledBack {
            tx_id,
            timestamp_ms,
            reason,
        } => ChangeSummary::DirectoryRolledBack {
            tx_id,
            timestamp_ms,
            reason,
        },
    }
}

/// F12: a bounded operator-facing summary of what one pending approval
/// targets (workspace path or argv/command). This is a DISPLAY projection of
/// the call's own structured arguments, read from the same well-known keys
/// the host policy table binds; it is never parsed from tool prose, never an
/// authority surface, and the approval gate's own intent matching stays the
/// sole authority. `None` when the arguments carry none of the keys — the
/// UI then shows "unavailable" instead of guessing.
fn approval_target_summary(arguments: &serde_json::Value) -> Option<String> {
    let mut paths: Vec<&str> = Vec::new();
    if let Some(path) = string_argument(arguments, "path") {
        paths.push(path);
    }
    if let Some(files) = arguments.get("files").and_then(serde_json::Value::as_array) {
        for file in files {
            if let Some(path) = file.get("path").and_then(serde_json::Value::as_str) {
                let path = path.trim();
                if !path.is_empty() {
                    paths.push(path);
                }
            }
        }
    }
    if !paths.is_empty() {
        return bounded_display_summary(join_bounded(&paths, " → "));
    }
    if let Some(command) = string_argument(arguments, "command") {
        return bounded_display_summary(command.to_owned());
    }
    if let Some(argv) = arguments.get("argv").and_then(serde_json::Value::as_array) {
        let tokens: Vec<&str> = argv
            .iter()
            .filter_map(serde_json::Value::as_str)
            .filter(|token| !token.trim().is_empty())
            .collect();
        if !tokens.is_empty() {
            return bounded_display_summary(join_bounded(&tokens, " "));
        }
    }
    None
}

fn outbound_target_summary(arguments: &serde_json::Value) -> Option<String> {
    let fields: Vec<_> = ["path", "url", "query", "prompt"]
        .into_iter()
        .filter_map(|key| string_argument(arguments, key).map(|value| format!("{key}: {value}")))
        .collect();
    bounded_display_summary(fields.join(" | "))
}

fn string_argument<'a>(arguments: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    arguments
        .get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// At most three entries survive; the rest stay counted, not hidden.
fn join_bounded(entries: &[&str], separator: &str) -> String {
    const MAX_ENTRIES: usize = 3;
    match entries.len() {
        0 => String::new(),
        1..=MAX_ENTRIES => entries.join(separator),
        _ => format!(
            "{}{separator}+{} more",
            entries[..MAX_ENTRIES].join(separator),
            entries.len() - MAX_ENTRIES
        ),
    }
}

/// Sanitize, bound, and only then expose: control characters become spaces
/// (a display line, not a transcript), the char bound holds with an honest
/// truncation marker inside it, and an empty result means "not available"
/// instead of an empty claim.
fn bounded_display_summary(summary: String) -> Option<String> {
    let max = agent_platform_protocol::MAX_SNAPSHOT_APPROVAL_TARGET_CHARS;
    let mut bounded = summary.trim().to_owned();
    if bounded.chars().any(char::is_control) {
        bounded = bounded
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
    }
    if bounded.chars().count() > max {
        bounded = bounded.chars().take(max - 1).collect();
        bounded.push('…');
    }
    let bounded = bounded.trim().to_owned();
    if bounded.is_empty() {
        return None;
    }
    Some(bounded)
}

fn run_scoped_response_envelope<RequestPayload, ResponsePayload>(
    request: &PlatformEnvelope<RequestPayload>,
    payload: PlatformResponse<ResponsePayload>,
) -> PlatformEnvelope<PlatformResponse<ResponsePayload>> {
    // Deadline bookkeeping lives in the transport for run-scoped routes;
    // keeping the envelope work-free is part of the contract.
    PlatformEnvelope {
        protocol: request.protocol.clone(),
        message_id: MessageId::new(),
        request_id: request.request_id,
        kind: EnvelopeKind::Response,
        route: request.route.clone(),
        work: None,
        causality: agent_platform_protocol::Causality::caused_by(
            request.causality.correlation_id,
            request.message_id,
        ),
        payload,
    }
}

fn forbidden_error() -> PlatformError {
    platform_error(
        PlatformErrorClass::Domain,
        "work.forbidden",
        "work control is not permitted under the installed Platform session",
        RetryDisposition::Never,
        EffectStateDisposition::NotApplicable,
    )
}

fn work_runtime_error(error: AgentError) -> PlatformError {
    match error {
        AgentError::RecoveryRequired(_) => platform_error(
            PlatformErrorClass::Domain,
            "work.recovery_required",
            "Core or Runtime authority is recovery-fenced; query the snapshot before retry",
            RetryDisposition::QueryBeforeRetry,
            EffectStateDisposition::OutcomeUnknown,
        ),
        AgentError::InvalidRequest(message) => platform_error(
            PlatformErrorClass::Domain,
            "work.rejected",
            &message,
            RetryDisposition::Never,
            EffectStateDisposition::NotApplied,
        ),
        AgentError::Transport { message, .. } => platform_error(
            PlatformErrorClass::Domain,
            "work.deadline_exceeded",
            &message,
            RetryDisposition::QueryBeforeRetry,
            EffectStateDisposition::OutcomeUnknown,
        ),
        error => platform_error(
            PlatformErrorClass::Domain,
            "work.control_unavailable",
            &error.to_string(),
            RetryDisposition::Never,
            EffectStateDisposition::NotApplicable,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WorkSubmissionDisposition;
    use agent_platform_protocol::Route;

    #[test]
    fn runtime_error_cases_cover_receipt_semantics() {
        // A rejected submit (conflict or busy) must never look retryable.
        let rejected = work_runtime_error(AgentError::InvalidRequest(
            "client request id was already admitted for a different goal".into(),
        ));
        assert_eq!(rejected.code, "work.rejected");
        assert!(!matches!(rejected.retry, RetryDisposition::SameOperation));
        let recovered = work_runtime_error(AgentError::RecoveryRequired("fenced".into()));
        assert_eq!(recovered.code, "work.recovery_required");
        let _ = WorkSubmissionDisposition::Accepted;
        let _ = Route::work_submit();
    }

    #[test]
    fn session_registry_count_reflects_install_and_revoke() {
        let registry = WorkControlSessionRegistry::new(RunId::new());
        assert_eq!(registry.live_sessions(), 0);
        let first = registry.install(WorkControlGrant::operator()).unwrap();
        let second = registry.install(WorkControlGrant::read_only()).unwrap();
        assert_eq!(registry.live_sessions(), 2);
        assert!(registry.revoke(&first).is_ok());
        assert_eq!(registry.live_sessions(), 1);
        assert!(registry.revoke(&second).is_ok());
        assert_eq!(registry.live_sessions(), 0);
    }

    /// F12: the target summary is a bounded display projection of the call's
    /// own structured arguments, in the gate's key vocabulary — never parsed
    /// from prose, never authority.
    #[test]
    fn approval_target_summary_projects_the_well_known_argument_keys() {
        // Workspace write: the path argument.
        assert_eq!(
            approval_target_summary(&serde_json::json!({
                "path": "docs/plan.md",
                "content": "…"
            }))
            .as_deref(),
            Some("docs/plan.md")
        );

        // Multi-file patch: every target stays visible, bounded to three
        // entries plus an honest "+n more".
        assert_eq!(
            approval_target_summary(&serde_json::json!({
                "files": [
                    {"path": "a.rs", "hunks": []},
                    {"path": "b.rs", "hunks": []},
                    {"path": "c.rs", "hunks": []},
                    {"path": "d.rs", "hunks": []}
                ]
            }))
            .as_deref(),
            Some("a.rs → b.rs → c.rs → +1 more")
        );

        // Shell command.
        assert_eq!(
            approval_target_summary(&serde_json::json!({
                "command": "cargo test --workspace",
                "dialect": "sh"
            }))
            .as_deref(),
            Some("cargo test --workspace")
        );

        // Process argv.
        assert_eq!(
            approval_target_summary(&serde_json::json!({
                "argv": ["cargo", "build", "--release"]
            }))
            .as_deref(),
            Some("cargo build --release")
        );

        // None of the well-known keys: honestly unavailable, not guessed.
        assert_eq!(
            approval_target_summary(&serde_json::json!({
                "question": "what should I run?"
            })),
            None
        );
        assert_eq!(approval_target_summary(&serde_json::json!({})), None);
    }

    #[test]
    fn approval_target_summary_is_sanitized_and_bounded() {
        // Control characters never reach the wire as controls.
        assert_eq!(
            approval_target_summary(&serde_json::json!({
                "path": "bad\u{1}path"
            }))
            .as_deref(),
            Some("bad path")
        );

        // An overlong target stays inside the protocol bound (the truncation
        // marker included) and still validates as snapshot text.
        let long_path =
            "d".repeat(agent_platform_protocol::MAX_SNAPSHOT_APPROVAL_TARGET_CHARS + 64);
        let summary = approval_target_summary(&serde_json::json!({ "path": long_path }))
            .expect("overlong path still produces a bounded summary");
        assert!(
            summary.chars().count() <= agent_platform_protocol::MAX_SNAPSHOT_APPROVAL_TARGET_CHARS
        );
        assert!(summary.ends_with('…'));
    }

    #[test]
    fn approval_risk_mirrors_the_gate_declaration() {
        assert_eq!(approval_risk(ToolRisk::ReadOnly), ApprovalRisk::ReadOnly);
        assert_eq!(
            approval_risk(ToolRisk::WorkspaceWrite),
            ApprovalRisk::WorkspaceWrite
        );
        assert_eq!(
            approval_risk(ToolRisk::ProcessExecution),
            ApprovalRisk::ProcessExecution
        );
    }
}
