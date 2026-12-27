use super::*;

use crate::execution::CompletionRepairRecord;
use crate::task::{
    COMPLETION_REPAIR_NO_PROGRESS_STEPS, COMPLETION_REPAIR_TERMINAL_REFUSALS,
    COMPLETION_REPAIR_VIEW_CHARS, MAX_COMPLETION_REPAIR_REFUSALS, MAX_COMPLETION_REPAIR_STEPS,
};

fn interpretation_basis(
    frame: &TurnFrame,
    proposal: &str,
) -> Option<crate::execution::InterpretationBasis> {
    let mut windows = Vec::new();
    if proposal.trim().is_empty() {
        return None;
    }
    for step in frame.steps.iter().rev() {
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            ..
        } = step
        else {
            continue;
        };
        if output.tool_name != "fs.read" || !output.ok || output.native_execution_facts().is_none()
        {
            continue;
        }
        let [touch] = facts.resource_touches() else {
            continue;
        };
        if !agent_contracts::path_exactly_in_directive(proposal, &touch.path)
            && !agent_contracts::path_exactly_in_directive(&frame.user_message, &touch.path)
        {
            continue;
        }
        let Some(window) =
            agent_contracts::file_read_window_from_output(output, touch).filter(|window| {
                window.complete
                    && window
                        .revision
                        .as_deref()
                        .is_some_and(|revision| revision.parse::<ContentDigest>().is_ok())
            })
        else {
            continue;
        };
        if !windows.contains(&window) {
            windows.push(window);
            if windows.len() == crate::execution::MAX_INTERPRETATION_WINDOWS {
                break;
            }
        }
    }
    (!windows.is_empty()).then(|| crate::execution::InterpretationBasis {
        proposal_digest: ContentDigest::sha256_bytes(proposal.as_bytes()),
        windows,
    })
}

/// Everything the sync plan phase of a completion proof refresh decided,
/// owned so the host verifier can run outside the actor loop and the apply
/// phase can re-fence against exactly this basis.
pub(super) struct ProofRefreshPlan {
    request: crate::verification::ProofVerifierRequest,
    verification_revision: u64,
    directive_revision: u64,
    workspace_revision: u64,
    attribution: RuntimeExecutionAttribution,
    argument_digest: String,
    call: ToolCall,
    recipe_id: String,
}

/// One deferred completion: the parked proposal plus the refreshed-proof
/// plan, delivered back to the actor loop when the host verifier finishes.
pub(crate) struct DeferredProofRefresh {
    plan: ProofRefreshPlan,
    proposal: CompletionProposal,
    turn_id: TurnId,
    generation: u64,
    outcome: AgentResult<crate::verification::ProofVerifierOutcome>,
}

/// Watchdog handle for one in-flight deferred proof refresh. Turn
/// cancellation and shutdown arm the token first — the runner's bounded
/// loop then kills and reaps the verification process tree. The handle is
/// retained across cleanup timeouts until completion is observed.
pub(super) struct PendingProofRefresh {
    pub(super) task: tokio::task::JoinHandle<()>,
    pub(super) cancel: agent_contracts::CancellationToken,
    turn_id: TurnId,
    generation: u64,
}

impl RuntimeActor {
    /// Commit the turn start: user message into the long-term context, then
    /// spawn the first model operation.
    pub(super) async fn start_turn(
        &mut self,
        content: String,
        reply: Reply<AgentResult<()>>,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        self.start_turn_with_history(content, reply, op_tx, false)
            .await;
    }

    pub(super) async fn start_turn_with_history(
        &mut self,
        content: String,
        reply: Reply<AgentResult<()>>,
        op_tx: &mpsc::Sender<OperationCompletion>,
        replace_history: bool,
    ) {
        if replace_history && content.trim().is_empty() {
            let _ = reply.send(Err(AgentError::InvalidRequest(
                "replacement user directions must not be empty".into(),
            )));
            return;
        }
        if let Err(error) = self.ensure_serving() {
            let _ = reply.send(Err(error));
            return;
        }
        if let Err(error) = self.services.validate_task_workspace() {
            let error = self.context_transition_failed(error);
            let _ = reply.send(Err(error));
            return;
        }
        if self.state.recovery_required {
            let _ = reply.send(Err(AgentError::RecoveryRequired(
                "runtime recovery is required before normal mutation may continue".into(),
            )));
            return;
        }
        if let Err(error) = self.ensure_proof_cleanup_complete() {
            let _ = reply.send(Err(error));
            return;
        }
        if let Some(operation_id) = self.state.pending_tool_cleanup {
            let error = AgentError::InvalidRequest(format!(
                "agent is finishing explicit cleanup for cancelled tool operation {operation_id}"
            ));
            let _ = self.record_rejected_user_dialogue(&content).await;
            let _ = reply.send(Err(error));
            return;
        }
        if content.trim().is_empty() {
            let _ = reply.send(Ok(()));
            return;
        }
        if content.len() > USER_INPUT_MAX_BYTES {
            let _ = reply.send(Err(AgentError::InvalidRequest(format!(
                "user input is {} bytes, above the {USER_INPUT_MAX_BYTES} byte cap",
                content.len()
            ))));
            return;
        }
        if self.state.turn.is_none() && self.steering_pending() {
            let _ = reply.send(Err(AgentError::InvalidRequest(
                "pending task inputs must be resumed first".into(),
            )));
            return;
        }
        if replace_history {
            let admitted = match self.ensure_idle() {
                Err(error)=>Err(error),
                Ok(())=>self.authorize_user_direction_edit(serde_json::json!({
                    "operation":"replace","task_id":self.state.task_id,
                    "bytes":content.len(),"digest":agent_contracts::ContentDigest::sha256_bytes(content.as_bytes()).to_string(),
                    "preview":agent_contracts::bounded_preview(&content,agent_contracts::USER_INPUT_PREVIEW_CHARS)
                })).await,
            };
            if let Err(error) = admitted {
                let _ = reply.send(Err(error));
                return;
            }
        }
        if self.state.turn.is_some() {
            let _ = reply.send(self.queue_user_dialogue(content).await);
            return;
        }
        // An idle source edit can still own the commit lane. Preserve the
        // running-turn queue above, but admit no new Context transaction
        // while that edit's checkpoint is settling.
        if let Err(error) = self.ensure_idle() {
            let _ = self.record_rejected_user_dialogue(&content).await;
            let _ = reply.send(Err(error));
            return;
        }

        let input_id = RuntimeInputId::new();
        let input = RuntimeInputEnvelope::user_dialogue(
            content.clone(),
            Some(input_id),
            self.state.task_id,
            None,
            None,
            None,
        );
        match self
            .begin_applied_turn_with_history(content, input, op_tx, replace_history)
            .await
        {
            Ok(()) => self.set_turn_start_reply(maintenance::TurnStartReply::Message(reply)),
            Err(error) => {
                let _ = reply.send(Err(error));
            }
        }
    }

    /// F5: in-task steering/correction — the other half of the submit/steer
    /// split. A submission may create or re-focus a task; a correction must
    /// land on the task the runtime is ALREADY on, or be refused with the live
    /// identity attached. Steering therefore never calls `apply_focus`, never
    /// mints a task, and never attaches a checklist surface.
    ///
    /// The receipt distinguishes the three real outcomes: `Applied` (a fresh
    /// turn carries the correction), `Queued` (the running turn's single
    /// correction slot took it) and `Rejected` (identity mismatch, no active
    /// task, or the slot is already taken). A rejection is a fact about the
    /// runtime, not an instruction to resend under a different target.
    pub(super) async fn steer_active_task(
        &mut self,
        instruction: String,
        expected_task_id: Option<TaskId>,
        reply: Reply<AgentResult<crate::work::SteeringOutcome>>,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        use crate::work::{SteeringDisposition, SteeringOutcome, SteeringRejection};

        if let Err(error) = self.ensure_serving() {
            let _ = reply.send(Err(error));
            return;
        }
        if self.state.recovery_required {
            let _ = reply.send(Err(AgentError::RecoveryRequired(
                "runtime recovery is required before normal mutation may continue".into(),
            )));
            return;
        }
        if let Err(error) = self.ensure_proof_cleanup_complete() {
            let _ = reply.send(Err(error));
            return;
        }
        if let Some(operation_id) = self.state.pending_tool_cleanup {
            let _ = self.record_rejected_user_dialogue(&instruction).await;
            let _ = reply.send(Err(AgentError::InvalidRequest(format!(
                "agent is finishing explicit cleanup for cancelled tool operation {operation_id}"
            ))));
            return;
        }
        if instruction.trim().is_empty() {
            let _ = reply.send(Err(AgentError::InvalidRequest(
                "a steering instruction must not be empty".into(),
            )));
            return;
        }
        if instruction.len() > USER_INPUT_MAX_BYTES {
            let _ = reply.send(Err(AgentError::InvalidRequest(format!(
                "steering instruction is {} bytes, above the {USER_INPUT_MAX_BYTES} byte cap",
                instruction.len()
            ))));
            return;
        }

        // The target is resolved here, inside the serialized command: no
        // client can act on a snapshot that has since changed.
        let active = self.state.tasks.active();
        let Some(task_id) = active else {
            let _ = reply.send(Ok(SteeringOutcome::Rejected {
                rejection: SteeringRejection::NoActiveTask,
                active_task_id: None,
            }));
            return;
        };
        if let Some(expected) = expected_task_id
            && expected != task_id
        {
            let _ = reply.send(Ok(SteeringOutcome::Rejected {
                rejection: SteeringRejection::ExpectedTaskMismatch,
                active_task_id: active,
            }));
            return;
        }

        if self.state.turn.is_some() || self.steering_pending() || self.state.inbox.paused(task_id)
        {
            // The correction rides the running turn's single input slot. A
            // full slot is a typed refusal, not a silent overwrite.
            if self.state.pending_user_input.is_some() || self.steering_pending() {
                let _ = self.record_rejected_user_dialogue(&instruction).await;
                let _ = reply.send(Ok(SteeringOutcome::Rejected {
                    rejection: SteeringRejection::QueueFull,
                    active_task_id: active,
                }));
                return;
            }
            let result = Box::pin(self.control_input(
                agent_platform_protocol::WorkInputRequest {
                    task_id,
                    input_id: RuntimeInputId::new(),
                    action: agent_platform_protocol::WorkInputAction::Deliver {
                        instruction,
                        interrupt: false,
                        expected_revision: None,
                        expected_turn: None,
                    },
                },
                op_tx,
            ))
            .await;
            let _ = reply.send(result.map(|_| SteeringOutcome::Accepted {
                disposition: SteeringDisposition::Queued,
                task_id,
            }));
            return;
        }

        if let Err(error) = self.ensure_idle() {
            let _ = self.record_rejected_user_dialogue(&instruction).await;
            let _ = reply.send(Err(error));
            return;
        }
        let input_id = RuntimeInputId::new();
        let input = RuntimeInputEnvelope::user_dialogue(
            instruction.clone(),
            Some(input_id),
            Some(task_id),
            None,
            None,
            None,
        );
        match self.begin_applied_turn(instruction, input, op_tx).await {
            Ok(()) => self.set_turn_start_reply(maintenance::TurnStartReply::Steer(
                reply,
                SteeringOutcome::Accepted {
                    disposition: SteeringDisposition::Applied,
                    task_id,
                },
            )),
            Err(error) => {
                let _ = reply.send(Err(error));
            }
        }
    }

    /// F5: the read-only projection of `continue_active_task_turn`'s own
    /// preconditions. Same order, same rules — a client learns why a
    /// continuation is unavailable instead of discovering it by attempting one.
    pub(super) fn continue_readiness(&self) -> crate::work::ContinueReadiness {
        use crate::work::{ContinueReadiness, ContinueReason};

        let reason = if self.state.recovery_required
            || self.durable_autonomous_budget_needs_recovery()
        {
            ContinueReason::RecoveryRequired
        } else if self.proof_cleanup_pending() || self.state.pending_tool_cleanup.is_some() {
            ContinueReason::CleanupInFlight
        } else if self.state.turn.as_ref().is_some_and(|turn| {
            turn.op
                .as_ref()
                .is_some_and(|operation| operation.kind == OpKind::Model)
        }) {
            // A background checkpoint prepare may still be retained until
            // the next barrier. It must not hide a live model operation.
            ContinueReason::TurnRunning
        } else if self
            .state
            .checkpoint_prepare
            .as_ref()
            .is_some_and(|pending| !pending.handle.is_finished())
            || self
                .state
                .gc_work
                .as_ref()
                .is_some_and(|pending| pending.is_commit_in_flight())
            || self.state.pending_failed_turn_checkpoint.is_some()
        {
            ContinueReason::CleanupInFlight
        } else if self.state.turn.is_some() {
            ContinueReason::TurnRunning
        } else {
            match self
                .state
                .tasks
                .active()
                .and_then(|task_id| self.state.tasks.get(task_id))
            {
                None => ContinueReason::NoActiveTask,
                Some(task) if task.current_directive.is_some() || self.steering_ready() => {
                    ContinueReason::Ready
                }
                // Legacy record: complete below the old cap, indistinguishable
                // from a truncated prefix exactly at it.
                Some(task) if task.turn_intent.trim().is_empty() => {
                    ContinueReason::NoRetainedDirective
                }
                Some(task) if task.turn_intent.chars().count() >= MAX_TASK_ANCHOR_TEXT_CHARS => {
                    ContinueReason::DirectiveMayBeTruncated
                }
                Some(_) => ContinueReason::Ready,
            }
        };
        ContinueReadiness {
            can_continue: reason == ContinueReason::Ready,
            reason,
        }
    }

    /// Atomic long-task submission shared by every entry (P1, fixes the F07
    /// misdelivery race): task create/resume focus, the long-task checklist
    /// attach and the first user message share one actor-owned admission.
    /// The prepared turn keeps idle-only mutations fenced while maintenance
    /// runs, so another client's SetFocus/Submit cannot cross-deliver it.
    /// A repeated `client_request_id` with the
    /// same goal returns the original admission without a second execution;
    /// the same id with a different goal is rejected instead of being
    /// re-executed under a foreign identity.
    pub(super) async fn start_work(
        &mut self,
        goal: String,
        client_request_id: String,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) -> AgentResult<crate::work::WorkSubmission> {
        use crate::work::{WorkSubmission, WorkSubmissionDisposition};

        if goal.trim().is_empty() {
            return Err(AgentError::InvalidRequest(
                "work goal must not be empty".into(),
            ));
        }
        if goal.len() > USER_INPUT_MAX_BYTES {
            return Err(AgentError::InvalidRequest(format!(
                "work goal is {} bytes, above the {USER_INPUT_MAX_BYTES} byte cap",
                goal.len()
            )));
        }
        if client_request_id.is_empty()
            || client_request_id.len() > crate::work::MAX_CLIENT_REQUEST_ID_BYTES
        {
            return Err(AgentError::InvalidRequest(format!(
                "client request id must be 1..={} bytes",
                crate::work::MAX_CLIENT_REQUEST_ID_BYTES
            )));
        }
        // Idempotent-retry ledger: process-lifetime, bounded, oldest evicted.
        // Nothing here is durable and no cross-restart exactly-once exists;
        // an id that fell out of the window (or a restart) is simply unknown.
        // The payload digest — never the goal text — is the comparison key
        // (F06): the id, not the goal, is the submission identity.
        let payload_digest = crate::work::submission_payload_digest(&goal);
        if let Some(existing) = self
            .state
            .work_submissions
            .iter()
            .find(|record| record.client_request_id == client_request_id)
        {
            if existing.payload_digest == payload_digest {
                return Ok(WorkSubmission {
                    disposition: WorkSubmissionDisposition::AlreadyAccepted,
                    task_id: existing.task_id,
                    turn_id: existing.turn_id,
                    task_manage_notice: None,
                });
            }
            return Err(AgentError::InvalidRequest(
                "client request id was already admitted for a different payload; \
                 query the exact-request receipt or the task list instead of \
                 reusing the id"
                    .into(),
            ));
        }

        // Looking up an existing receipt is read-only and must work while
        // its original turn is still running. Only a new admission needs idle.
        self.ensure_idle()?;

        // Focus create/resume and the message application are one command.
        // If the message half fails after focus applied, no receipt is
        // recorded: the caller's retry with the same id re-runs safely
        // because `prepare_create` resumes the same-goal task.
        let (task_id, newly_created) = self.apply_focus_with_created(goal.clone()).await?;
        let operator_defaults = newly_created
            .then(|| self.state.work_task_defaults.clone())
            .flatten();

        if let Some(defaults) = &operator_defaults {
            if defaults.capture_project_baseline
                && let Some(workspace) = self.services.artifact_workspace().cloned()
                && let Err(error) = workspace.capture_project_baseline(task_id).await
            {
                tracing::warn!(
                    %task_id,
                    %error,
                    "project baseline capture unavailable for new task"
                );
            }
            if defaults.completion_policy.is_some() || !defaults.acceptance_criteria.is_empty() {
                let patch = AnchorPatch {
                    completion_policy: defaults.completion_policy,
                    acceptance_criteria: (!defaults.acceptance_criteria.is_empty())
                        .then(|| defaults.acceptance_criteria.clone()),
                    ..Default::default()
                };
                let (txn, revision, changed_fields, kind) =
                    self.state.tasks.prepare_patch_anchor(task_id, 0, &patch)?;
                if changed_fields.is_empty() {
                    self.state.tasks.commit(txn);
                } else {
                    self.bump_generation()?;
                    self.core
                        .emit_event(RuntimeEvent::TaskAnchorChanged {
                            task_id,
                            revision,
                            changed_fields,
                            patch_kind: kind,
                        })
                        .await?;
                    self.state.tasks.commit(txn);
                    self.accrue_checkpoint_debt(
                        crate::checkpoint::CheckpointDebtReason::TaskAnchorChanged,
                    );
                }
            }
        }

        // Merge operator-required tools (for newly created tasks) and the
        // planning preference into the actor-owned snapshot. The whole-set CAS
        // preserves every existing demand; operator-configured required tools
        // fail closed while the advisory task.manage preference degrades to a
        // notice if the set is already full.
        let mut task_manage_notice = None;
        if let Some(task) = self.state.tasks.get(task_id) {
            let revision = task.tool_requirements.revision;
            let mut entries = task.tool_requirements.entries.clone();
            let mut had_operator_required = false;
            if let Some(defaults) = &operator_defaults {
                for req in &defaults.required_tools {
                    if !entries
                        .iter()
                        .any(|existing| existing.tool_name == req.tool_name)
                    {
                        entries.push(req.clone());
                        had_operator_required = true;
                    }
                }
            }
            match crate::work::with_task_management_requirement(&entries) {
                Ok(Some(with_manage)) => {
                    if let Err(error) = self
                        .set_task_tool_requirements(task_id, revision, with_manage)
                        .await
                    {
                        if had_operator_required {
                            return Err(error);
                        }
                        task_manage_notice = Some(format!("task.manage not attached: {error}"));
                    }
                }
                Ok(None) => {
                    if had_operator_required {
                        self.set_task_tool_requirements(task_id, revision, entries)
                            .await?;
                    }
                }
                Err(error) => {
                    if had_operator_required {
                        self.set_task_tool_requirements(task_id, revision, entries)
                            .await?;
                    }
                    task_manage_notice = Some(format!("task.manage not attached: {error}"));
                }
            }
        }

        let input_id = RuntimeInputId::new();
        let input = RuntimeInputEnvelope::user_dialogue(
            goal.clone(),
            Some(input_id),
            self.state.task_id,
            None,
            None,
            None,
        );
        self.begin_applied_turn(goal.clone(), input, op_tx).await?;

        Ok(WorkSubmission {
            disposition: WorkSubmissionDisposition::Accepted,
            task_id,
            turn_id: self
                .state
                .turn
                .as_ref()
                .expect("prepared work turn")
                .turn_id,
            task_manage_notice,
        })
    }

    pub(super) async fn begin_applied_turn(
        &mut self,
        content: String,
        input: RuntimeInputEnvelope,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) -> AgentResult<()> {
        self.begin_applied_turn_with_history(content, input, op_tx, false)
            .await
    }

    async fn begin_applied_turn_with_history(
        &mut self,
        content: String,
        mut input: RuntimeInputEnvelope,
        op_tx: &mpsc::Sender<OperationCompletion>,
        replace_history: bool,
    ) -> AgentResult<()> {
        if self
            .state
            .tasks
            .active()
            .is_some_and(|t| self.state.inbox.paused(t))
        {
            return Err(AgentError::InvalidRequest("task input is paused".into()));
        }
        // A cold task without a reconciled budget cannot start directive
        // maintenance, which can itself consult a model.
        self.ensure_autonomous_budget_recovered()?;
        if let Err(error) = self.services.validate_task_workspace() {
            return Err(self.context_transition_failed(error));
        }
        // The typed input envelope is the sole authority for whether this is
        // a new instruction or a replay of the current directive. Keeping a
        // second boolean beside it lets callers accidentally advance the
        // directive identity during continuation.
        let continuation = input.kind == InputKind::TaskContinuation;
        if !continuation {
            self.seal_user_input(&mut input, &content).await?;
        }
        // Fence the new turn before an implicit focus or user-message write
        // becomes visible. If a later step fails, the unused epoch is safe;
        // an accepted turn can never run under an older Core authority.
        self.bump_generation()?;

        // The first message with no active task auto-creates one: a task is
        // the long-lived entity and the engine must never mint a TaskId, so
        // this is the single place an implicit task can be born. The focus
        // change lands before the message is ingested, exactly like an
        // explicit `/focus`. The full message stays legitimate dialogue,
        // but the task goal and the FocusChanged event are normalized to
        // the anchor bound before the record or event exists.
        if self.state.tasks.active().is_none() {
            let next_focus_revision = self.next_focus_revision()?;
            let goal = self
                .services
                .isolated_task_id()
                .and_then(|id| self.state.tasks.get(id))
                .filter(|task| task.status != crate::task::TaskStatus::Completed)
                .map(|task| task.goal.clone())
                .unwrap_or_else(|| bounded_text_chars(content.trim(), MAX_TASK_ANCHOR_TEXT_CHARS));
            let (txn, task_id) = self
                .state
                .tasks
                .prepare_create_in_workspace(&goal, self.services.isolated_task_id())?;
            match self.services.set_focus(task_id, goal.clone()).await {
                Err(error) => return Err(self.context_transition_failed(error)),
                Ok(report) => {
                    self.state.tasks.commit(txn);
                    self.state.task_id = Some(task_id);
                    self.state
                        .task_requirement_high_water
                        .entry(task_id)
                        .or_insert(0);
                    self.state.focus_revision = next_focus_revision;
                    self.publish_context_transition(
                        RuntimeEvent::FocusChanged { task_id, goal },
                        ContextMaintenanceTrigger::FocusChanged,
                        report,
                    )
                    .await?;
                }
            }
        }

        let turn_id = TurnId::new();
        // A continuation re-runs the stored directive: no new input body
        // is persisted and the directive is not re-ingested as dialogue.
        if !continuation && input.causal_parent.is_none() {
            input.causal_parent = self
                .state
                .task_id
                .and_then(|task| self.state.tasks.get(task))
                .and_then(|task| task.current_directive.as_ref())
                .and_then(|source| source.input.input_id);
        }
        input.turn_id = Some(turn_id);
        input.task_id = self.state.task_id;
        input.lifecycle = InputLifecycle::Applied;
        let applied = input.with_lifecycle(InputLifecycle::Applied);
        let mut directive = if continuation {
            None
        } else {
            Some(crate::TaskDirective::capture(
                self.state.task_id.expect("an applied turn has a task"),
                &content,
                applied.clone(),
            )?)
        };
        let task = self
            .state
            .tasks
            .get(self.state.task_id.expect("prepared task"))
            .expect("active task");
        // A complete, exact control-only dialogue still enters the transcript
        // and Context, but does not replace an existing authoritative source.
        // In this request that old current source is rendered after its prior
        // sources and before the raw control dialogue. Persistent bounds and
        // execution/management repair identities therefore stay unchanged.
        // Legacy tasks without a complete source and explicit replacements
        // retain ordinary new-instruction semantics.
        let plan = task.plan_user_direction(directive.as_ref(), replace_history)?;
        let control_dialogue = plan.control_dialogue;
        let retained_current = if control_dialogue {
            task.current_directive.clone()
        } else {
            None
        };
        if control_dialogue {
            // The operator's short dialogue remains an audited Dialogue,
            // but does not authorize resuming an unconfirmed source edit.
            // Share the typed-continuation barrier before Context prepare
            // or ingest, including runtimes with default admission policy.
            // The checkpoint gate owns a sizeable capture future. Keep it
            // off the actor command future's stack while retaining this lane.
            Box::pin(self.continuation_durability_gate()).await?;
            directive = None;
        }
        let directive_history = plan.history;
        if continuation {
            self.emit_user_input(applied.clone()).await?;
        }

        // A new turn has no active call from a previous turn: the
        // active-call policy only pins tools while the turn that issued
        // them still consumes their results.
        self.state.active_tool = None;
        self.state.discovery_budget.reset();
        // Completion may rely only on the frame prepared for this active
        // turn. A continuation therefore re-materializes just like a fresh
        // directive instead of inheriting a prior round's readiness claim.
        self.state.context_requirement_observation = None;
        let mut execution = self
            .state
            .task_id
            .and_then(|task_id| self.state.tasks.get(task_id))
            .map(|task| task.resume.clone())
            .unwrap_or_default();
        let initial_model_round = self.restore_live_autonomous_budget(&mut execution);
        let autonomous_deadline = execution.autonomous_budget.as_ref().map(|budget| {
            let now = crate::autonomy::now_ms();
            let remaining_ms = if now < budget.observed_at_ms {
                0
            } else {
                budget.deadline_ms.saturating_sub(now)
            };
            tokio::time::Instant::now() + Duration::from_millis(remaining_ms)
        });
        let evidence_review = super::evidence_review::EvidenceReview::for_turn(
            &execution,
            self.services.delivery_receipts,
        );
        self.state.turn = Some(ActiveTurn {
            initial_handoff: self.services.handoff_reserve
                && self.state.autonomous_policy.is_some()
                && !self.state.autonomous_require_verified_completion
                && initial_model_round == 0
                && !continuation,
            background_roll_seen: false,
            autonomous_deadline,
            autonomous_report: None,
            autonomous_review_pending: false,
            autonomous_read_review: None,
            autonomous_continue_cursor: None,
            autonomous_negative_cursor: None,
            pressure_gc_passes: 0,
            last_pressure_gc_round: 0,
            turn_id,
            turn_frame: TurnFrame::new(content),
            prior_user_directives: Vec::new(),
            nonempty_reply_emitted: false,
            context_ingested_steps: 0,
            model_round: initial_model_round,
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
            execution,
            edit_attempts: Vec::new(),
            launch_failures: Vec::new(),
            protocol_bodies: crate::execution::body_cache::ProtocolBodyCache::default(),
            project_recall: Default::default(),
            revalidate_entry: true,
            workspace_observation: None,
            round_snapshot: None,
            pending_completion: None,
            opportunity_lease: None,
            recovery_surface_request: None,
            applied_input: Some(applied),
            input_consumed: false,
            structurally_empty_retries: 0,
            pending_scope_closes: VecDeque::new(),
            evidence_review,
            research: Default::default(),
        });
        self.spawn_maintenance(
            maintenance::MaintenanceContinuation::UserInput(Box::new(
                maintenance::PendingTurnStart {
                    durable_edit: replace_history && self.checkpoint_store().is_some(),
                    continuation,
                    directive,
                    retained_current,
                    directive_history,
                    resolved_prior: Arc::new(std::sync::Mutex::new(None)),
                    reply: None,
                },
            )),
            op_tx,
        );
        Ok(())
    }

    /// Start a fresh active turn for the active task from its stored
    /// current directive and resume state: continuing one long user
    /// directive after a stop/restore, not a new instruction. No new
    /// dialogue identity is minted and the directive is not re-ingested.
    pub(super) async fn continue_active_task_turn(
        &mut self,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) -> AgentResult<TaskId> {
        self.ensure_proof_cleanup_complete()?;
        if self.state.recovery_required {
            return Err(AgentError::RecoveryRequired(
                "runtime recovery is required before normal mutation may continue".into(),
            ));
        }
        if self.state.pending_tool_cleanup.is_some() {
            return Err(AgentError::InvalidRequest(
                "agent is finishing explicit cleanup for a cancelled tool operation".into(),
            ));
        }
        if self.state.turn.is_some() {
            return Err(AgentError::InvalidRequest(
                "a turn is already running; continuation requires an idle runtime".into(),
            ));
        }
        let Some(task_id) = self.state.tasks.active() else {
            return Err(AgentError::InvalidRequest(
                "no active task to continue".into(),
            ));
        };
        self.ensure_autonomous_budget_recovered()?;
        // Resolve the directive only after the persisted task state is
        // acknowledged. A body reference is not permission to resume.
        self.continuation_durability_gate().await?;
        self.resume_input_delivery(task_id).await?;
        if self.begin_pending_steer(op_tx).await? {
            return Ok(task_id);
        }
        let task = self
            .state
            .tasks
            .get(task_id)
            .expect("the active task exists");
        let (directive, input) = if let Some(retained) = &task.current_directive {
            let body = retained
                .resolve(task_id, self.services.artifact_workspace())
                .await?;
            let input = retained.continuation(task_id, &body);
            (body, input)
        } else {
            // Legacy records below the old cap are complete. At the cap a
            // complete instruction and a truncated one are indistinguishable;
            // refuse rather than silently execute the stored prefix.
            if task.turn_intent.chars().count() >= MAX_TASK_ANCHOR_TEXT_CHARS {
                return Err(AgentError::InvalidRequest("the legacy task directive may be truncated; resend the complete instruction before continuing".into()));
            }
            let body = task.turn_intent.clone();
            let input = RuntimeInputEnvelope::task_continuation(task_id, body.clone());
            (body, input)
        };
        if directive.trim().is_empty() {
            return Err(AgentError::InvalidRequest(
                "the active task has no recorded current directive to continue".into(),
            ));
        }
        self.begin_applied_turn(directive, input, op_tx).await?;
        Ok(task_id)
    }

    /// Spawn the next operation the turn state says should run: a pending
    /// tool call, or the next model round. No-op while one is in flight.
    pub(super) fn advance_turn<'a>(
        &'a mut self,
        op_tx: &'a mpsc::Sender<OperationCompletion>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        // Both tool settlement and final review can advance the round.
        // Keep the next decision's preparation out of their frames.
        Box::pin(self.advance_turn_inner(op_tx))
    }

    async fn advance_turn_inner(&mut self, op_tx: &mpsc::Sender<OperationCompletion>) {
        if self.state.stopping || Box::pin(self.expire_active_execution()).await {
            return;
        }
        if self.state.turn.as_ref().is_some_and(|t| t.op.is_none())
            && self.yield_to_steering(0, op_tx).await
        {
            return;
        }
        self.queue_reply_refreshes();
        enum Action {
            Model,
            Tool(ToolCall),
        }
        let action = {
            let Some(turn) = self.state.turn.as_mut() else {
                return;
            };
            if turn.op.is_some() {
                return;
            }
            if let Some(call) = turn.pending_tools.pop_front() {
                Some(Action::Tool(call))
            } else {
                Some(Action::Model)
            }
        };
        let Some(action) = action else {
            return;
        };
        let next = match action {
            Action::Model => tools::ToolDispatchNext::Model,
            Action::Tool(call) => self.spawn_tool_operation(call, op_tx).await,
        };
        if next == tools::ToolDispatchNext::Model {
            // Drop the tool-dispatch future before entering another model
            // decision on the actor's current polling stack.
            self.spawn_next_model_or_end(op_tx).await;
        }
    }

    /// Return the accepted completion summary only at the terminal edge of
    /// a fully successful tool batch. A failed sibling or a verification
    /// invalidation deliberately routes through another model decision so
    /// the model can inspect and recover instead of having its earlier
    /// proposal blindly committed.
    pub(super) fn terminal_completion_summary(&self) -> Option<String> {
        let turn = self.state.turn.as_ref()?;
        let batch = turn.action_batch.as_ref()?;
        if batch.terminal != batch.requested
            || batch.failed != 0
            || !self
                .completion_readiness(CompletionIntent::ModelProposal, Some(&turn.execution))
                .allows_completion()
        {
            return None;
        }
        turn.pending_completion
            .as_ref()
            .map(|proposal| proposal.summary.clone())
    }

    /// Finish a model-selected `task.complete` without manufacturing a
    /// confirmation round. The action ledger is durable before the normal
    /// turn/completion transaction begins.
    pub(super) fn finalize_terminal_completion<'a>(
        &'a mut self,
        summary: String,
        op_tx: &'a mpsc::Sender<OperationCompletion>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        // Return a boxed future at the function boundary. `finalize_turn`
        // contains the entire durability transaction; keeping its concrete
        // future out of the hot operation-completion state machine avoids a
        // multi-megabyte polling stack on Windows.
        Box::pin(async move {
            if self.settle_terminal_tool_batch().await {
                self.finalize_turn(summary, op_tx).await;
            }
        })
    }

    async fn settle_terminal_tool_batch(&mut self) -> bool {
        let audit = self.settle_action_batch().await;
        // Both terminal tool paths consume their last batch without another
        // model preparation. Close its scopes just as ordinary preparation does.
        if let Err(error) = self.close_tool_frames().await {
            let _ = self
                .core
                .emit_event(RuntimeEvent::Error {
                    message: crate::output::bound_error_message(error.to_string()),
                })
                .await;
        }
        if let Err(error) = audit {
            self.require_effect_recovery(format!(
                "action-batch audit failed before terminal completion: {error}"
            ))
            .await;
            self.settle_failed_turn(RuntimeFailureClass::Runtime, false)
                .await;
            return false;
        }
        true
    }

    pub(super) async fn spawn_next_model_or_end(
        &mut self,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        // A deferred proof refresh owns the turn edge: the parked proposal
        // resumes over the proof channel, and the turn finalizes from that
        // resume instead of racing it with a new model round.
        if self.state.pending_proof_refresh.is_some() {
            return;
        }
        // The model has already paid for and authored this answer. Apply the
        // ordinary final disposition and commit gates before considering the
        // admission or reservation of another provider decision.
        if let Some(answer) = self
            .take_disposition_answer()
            .or_else(|| self.take_guide_reply())
        {
            if self.settle_terminal_tool_batch().await
                && !self.review_autonomous_final(&answer, None, op_tx).await
            {
                Box::pin(self.finalize_turn(answer, op_tx)).await;
            }
            return;
        }
        // A model request consumes only a fully terminalized tool batch.
        // Settle the body-free ledger first; the round-budget refusal path
        // must report the batch too rather than dropping its accounting.
        let batch_progress = self.autonomous_batch_progress();
        if let Err(error) = self.settle_action_batch().await {
            self.require_effect_recovery(format!(
                "action-batch audit failed before the next model decision: {error}"
            ))
            .await;
            self.settle_aborted_turn().await;
            return;
        }
        let over_budget = self.state.turn.as_ref().is_some_and(|turn| {
            turn.op.is_none() && turn.model_round >= self.decision_round_limit()
        });
        if self.autonomous_enabled() && self.stop_autonomous_admission_if_needed(false).await {
            return;
        }
        if let Some(batch) = batch_progress
            && self.review_autonomous_batch(batch, op_tx).await
        {
            return;
        }
        if over_budget {
            // EXEC-7: a collect deferred to this funnel runs inline here —
            // the turn is stopping, and the model asked for it "now".
            let deferred = self
                .state
                .turn
                .as_ref()
                .is_some_and(|turn| turn.deferred_context_collect);
            if deferred {
                if let Some(turn) = self.state.turn.as_mut() {
                    turn.deferred_context_collect = false;
                }
                let report = self.services.context_engine().gc().await;
                self.finish_explicit_collect(report).await;
            }
            let message = format!(
                "tool round budget exhausted after {} rounds",
                self.decision_round_limit()
            );
            let _ = self
                .core
                .emit_event(RuntimeEvent::Warning {
                    message: message.clone(),
                })
                .await;
            let _ = self
                .core
                .emit_event(RuntimeEvent::Failure {
                    class: RuntimeFailureClass::RoundBudget,
                    retryable: false,
                    message: message.clone(),
                })
                .await;
            // Deliberate refusal (round budget), not a fault: settle the
            // applied input and drop the turn without fencing. The stop is
            // a RECOVERABLE stop, so first drain any in-flight safe-point
            // write and then land the debt this turn accrued as one more
            // durable safe point BEFORE the turn is dropped — otherwise a
            // debt accrued while a write was in flight stays uncaptured
            // forever and continuation stays fenced with nothing left to
            // clear it. A failed safe-point write is a real durability
            // failure: fence the runtime instead of pretending the stop is
            // recoverable.
            if let Err(error) = self.await_pending_checkpoint().await {
                self.require_effect_recovery(format!(
                    "safe-point write failed at the round-budget stop: {error}"
                ))
                .await;
            }
            // A deliberate yield owes a resumable snapshot even when the
            // final round was read-only: the active task and its stored
            // directive live only in the runtime planes, so without a
            // snapshot --restore=latest finds nothing and the task cannot
            // be continued across processes.
            if self.state.tasks.active().is_some() {
                self.accrue_checkpoint_debt(
                    crate::checkpoint::CheckpointDebtReason::BudgetStopYield,
                );
            }
            self.safe_point_resume_commit().await;
            // EXEC-7: the safe point's maintenance runs as a spawned prepare;
            // the budget stop owes a DURABLE resumable snapshot before
            // control returns, so barrier here (this waits on the store
            // write, not on the engine).
            let _ = self.await_pending_checkpoint().await;
            self.settle_failed_turn(RuntimeFailureClass::RoundBudget, false)
                .await;
            return;
        }
        self.spawn_model_operation(op_tx).await;
    }
    /// Execute a runtime directive a tool attached to its output. Runs at
    /// operation-commit time — after any staged effect, before the result
    /// enters the turn frame — so a "manual collect now" is actually now,
    /// and a hint/lease/tag lands before the next model round, not at turn
    /// end. Only trusted tools and `runtime:context-control` capabilities
    /// can produce directives (the dispatcher enforces that); here they are
    /// simply routed to the engine.
    pub(super) async fn execute_directive(&mut self, directive: RuntimeDirective) {
        match directive {
            RuntimeDirective::Context(agent_contracts::ContextAction::Collect) => {
                // GC 前把当前活跃任务的 anchor 根声明投影给引擎：声明指向
                // 的条目在本次 pass 中受保护/召回，store 声明保护留存。
                // 投影由 GC worker 事务化推送；失败时跳过本次 collect。
                // 空投影跳过（collect 本身不是 ingest directive）。
                // EXEC-7 (R2-08): the pass runs as a spawned boundary
                // operation. The eviction is deferred to the next model
                // round funnel — `spawn_model_operation` exchanges this flag
                // for the pass, so it still lands before the next model
                // decision, without blocking the actor's command branch. A
                // turn that ends without another round (budget stop) runs
                // the pass inline there.
                if let Some(turn) = self.state.turn.as_mut() {
                    turn.deferred_context_collect = true;
                } else {
                    self.begin_explicit_collect().await;
                }
            }
            RuntimeDirective::Context(other) => {
                if let Err(error) = self
                    .services
                    .context_ingest(ContextIngress::ContextDirective { action: other })
                    .await
                {
                    // A quota refused the directive (keep_alive / lease
                    // caps): the model believes it was granted, so surface
                    // the refusal.
                    let _ = self
                        .core
                        .emit_warning(format!("context directive refused: {error}"))
                        .await;
                }
            }
            RuntimeDirective::CompleteTask(proposal) => {
                // Safety net only: the operation-commit path applies
                // completion proposals itself so the acceptance decision is
                // reflected in the model-visible ToolOutput. Applying here
                // would recreate the old optimistic-success split brain.
                let _ = self
                    .core
                    .emit_warning(
                        "completion proposal refused: no model-visible result to attach".into(),
                    )
                    .await;
                drop(proposal);
            }
            RuntimeDirective::UpdateTaskProgress(proposal) => {
                // Safety net only: the operation-commit path applies
                // progress proposals itself so the CAS outcome reaches the
                // model. A proposal here would be applied without that
                // feedback loop, so refuse instead of half-applying.
                let _ = self
                    .core
                    .emit_warning(
                        "task.manage proposal refused: no model-visible result to attach".into(),
                    )
                    .await;
                drop(proposal);
            }
            RuntimeDirective::AdjustReadView | RuntimeDirective::TaskNotes(_) => {
                let _ = self
                    .core
                    .emit_warning(
                        "task note or read view requires its committed tool result".into(),
                    )
                    .await;
            }
            RuntimeDirective::RequestResearch(_)
            | RuntimeDirective::ReviewFile(_)
            | RuntimeDirective::CounterexampleReview(_) => {
                let _ = self
                    .core
                    .emit_warning("independent investigation requires an admitted request".into())
                    .await;
            }
            RuntimeDirective::ProjectMemory(_) => {
                let _ = self
                    .core
                    .emit_warning(
                        "project memory request requires its committed tool result".into(),
                    )
                    .await;
            }
            RuntimeDirective::ReportExecutionDisposition { .. } => {
                let _ = self
                    .core
                    .emit_warning(
                        "execution disposition refused: no model-visible committed tool result"
                            .into(),
                    )
                    .await;
            }
        }
    }

    /// Runtime-owned proof-refresh transaction for the completion gate.
    /// When the only applicable blockers are proof-shaped
    /// (`VerificationNotCurrent` / `AcceptanceUncovered`), an explicit
    /// completion intent may run the host-declared exact verifier once
    /// under a pre/post world fence: the PASS is recorded through the same
    /// trusted observation lane as a `verify.run` result and receipts are
    /// minted against the same basis. The transaction never bypasses open
    /// loops, effect debt, recovery or approval — any such blocker makes
    /// it ineligible — and every failure keeps the ordinary refusal.
    fn plan_proof_refresh(&mut self) -> Option<ProofRefreshPlan> {
        if !self.services.project_proof_refresh() {
            return None;
        }

        let turn = self.state.turn.as_ref()?;
        let readiness = self.completion_proposal_readiness(Some(&turn.execution));
        if readiness.allows_completion() || !proof_is_sole_blocker(&readiness) {
            return None;
        }
        let (_, _, recipe_id) = self.runtime_completion_proof_route(&readiness)?;
        let basis = readiness.verification_basis?;
        let call = ToolCall {
            id: format!("proof-refresh-{}", now_ms()),
            name: "verify.run".into(),
            arguments: serde_json::json!({ "recipe_id": recipe_id.clone() }),
        };
        let attribution = self.runtime_execution_attribution(&call);
        attribution.exact_verification_identity()?;
        let argument_digest = ArgumentDigest::from_json(&call.arguments).to_string();
        if turn
            .execution
            .current_exact_verification_failure(
                &call.name,
                &argument_digest,
                basis.verification_revision,
                &attribution,
            )
            .is_some()
        {
            // The exact recipe already failed on this directive/world/host
            // identity. Re-running it cannot add evidence; a changed basis or
            // recipe identity naturally invalidates this negative lease.
            return None;
        }
        let request = crate::verification::ProofVerifierRequest {
            run_id: self.core.run_id(),
            task_id: basis.task_id,
            recipe_id: recipe_id.clone(),
            verification_revision: basis.verification_revision,
            directive_revision: basis.directive_revision,
            workspace_revision: basis.workspace_revision,
            // Armed when the owning turn is cancelled so the runner's
            // bounded loop kills and reaps the verification process tree.
            cancel: agent_contracts::CancellationToken::new(),
        };
        Some(ProofRefreshPlan {
            request,
            verification_revision: basis.verification_revision,
            directive_revision: basis.directive_revision,
            workspace_revision: basis.workspace_revision,
            attribution,
            argument_digest,
            call,
            recipe_id,
        })
    }

    /// Launch a deferred proof refresh: run the host verifier outside the
    /// actor loop, park the completion proposal, and rewrite the
    /// `task.complete` result the model sees this round. Returns `false`
    /// when there is nothing to defer (no plan or no verifier); the caller
    /// then finishes the proposal inline.
    pub(super) async fn begin_deferred_proof_refresh(
        &mut self,
        output: &mut ToolOutput,
        proposal: &mut Option<CompletionProposal>,
        proof_tx: &tokio::sync::mpsc::Sender<DeferredProofRefresh>,
    ) -> bool {
        // Verification always runs outside the actor, including hosts with
        // the legacy defer_proof_refresh=false setting. Control commands
        // must remain serviceable while an arbitrary host verifier runs.
        let Some(plan) = self.plan_proof_refresh() else {
            return false;
        };
        let Some(verifier) = self.services.proof_verifier().cloned() else {
            return false;
        };
        let Some(turn) = self.state.turn.as_ref() else {
            return false;
        };
        let turn_id = turn.turn_id;
        let generation = self.state.generation;
        let recipe_id = plan.recipe_id.clone();
        let mut proposal_owned = proposal.take();
        let proof_tx = proof_tx.clone();
        let request = plan.request.clone();
        let proof_cancel = request.cancel.clone();
        let deadline = self.active_execution_deadline();
        let deadline_cancel = proof_cancel.clone();
        let task = tokio::spawn(async move {
            let verify = std::panic::AssertUnwindSafe(verifier.verify_exact(request));
            let outcome = {
                use futures_util::FutureExt as _;
                let verify = verify.catch_unwind();
                tokio::pin!(verify);
                tokio::select! {
                    outcome = &mut verify => outcome,
                    _ = autonomy::wait_execution_deadline(deadline) => {
                        deadline_cancel.cancel();
                        verify.await
                    }
                }
            };
            let outcome = match outcome {
                Ok(outcome) => outcome,
                Err(_) => Err(AgentError::Internal("proof verifier panicked".to_string())),
            };
            let proposal = proposal_owned
                .take()
                .unwrap_or_else(|| unreachable!("begin_deferred_proof_refresh parked no proposal"));
            let _ = proof_tx
                .send(DeferredProofRefresh {
                    plan,
                    proposal,
                    turn_id,
                    generation,
                    outcome,
                })
                .await;
        });
        self.state.pending_proof_refresh = Some(PendingProofRefresh {
            task,
            cancel: proof_cancel,
            turn_id,
            generation,
        });
        // Keep the model's round moving: the runtime now owns this
        // completion intent and reports the authoritative outcome through
        // its own observation and events.
        output.ok = true;
        output.summary =
            "task completion deferred: trusted proof refresh is running in the background".into();
        output.model_content = "task completion deferred: the runtime is refreshing the trusted proof and will finish this completion".into();
        output.metadata = serde_json::json!({
            "refused": "deferred_proof_refresh",
            "recipe_id": recipe_id,
        });
        true
    }

    /// Apply a finished proof refresh against its recorded basis. The same
    /// fence as the historical inline path: a moved world forgets the run
    /// instead of trusting a stale check.
    pub(super) async fn apply_proof_refresh_outcome(
        &mut self,
        plan: ProofRefreshPlan,
        outcome: AgentResult<crate::verification::ProofVerifierOutcome>,
    ) {
        // Fence post: the same world must still hold. A moved world forgets
        // the run instead of trusting a stale check.
        let Some(turn) = self.state.turn.as_ref() else {
            return;
        };
        if turn.execution.verification.spec_revision != plan.verification_revision
            || turn.execution.directive_revision != plan.directive_revision
            || turn.execution.workspace_revision != plan.workspace_revision
        {
            return;
        }
        let (reported_ok, mut summary, reported_identity) = match outcome {
            Ok(outcome) => (outcome.ok, outcome.summary, outcome.verification_identity),
            Err(error) => (
                false,
                format!("host proof refresh failed: {error}"),
                String::new(),
            ),
        };
        // The host executor and dispatcher attribution must agree. A failed,
        // errored or identity-mismatched attempt is still recorded as a typed
        // current-basis negative lease, so another task.complete cannot launch
        // the same expensive verifier again without a semantic change.
        let identity_matches = reported_ok
            && !reported_identity.is_empty()
            && plan.attribution.exact_verification_identity() == Some(reported_identity.as_str());
        if reported_ok && !identity_matches {
            summary = "host proof refresh identity did not match dispatcher attribution".into();
        }
        let mut output = ToolOutput {
            call_id: plan.call.id,
            tool_name: plan.call.name,
            ok: identity_matches,
            summary: bounded_preview(&summary, agent_contracts::MAX_TOOL_SUMMARY_CHARS),
            model_content: String::new(),
            artifact_ref: None,
            metadata: serde_json::json!({
                "verification": true,
                "proof_refresh": true,
                "recipe_id": plan.recipe_id,
            }),
        };
        output.set_native_execution_facts(
            agent_contracts::ToolExecutionFacts::empty()
                .with_verification(true)
                // Coverage-domain exact recipes are validated source-read-
                // only by the host table. Mirror normal verify.run semantics
                // instead of inventing an unknown workspace mutation.
                .with_mutation_bound(false),
        );
        let facts = self.services.tools().execution_facts(&output);
        let observation = self.observe_persistable_tool(
            &output,
            ToolResultDisposition::PersistObservation,
            &plan.argument_digest,
            &facts,
            Some(&plan.attribution),
        );
        if let Some(observation) = observation {
            let _ = self.report_frontier(Some(observation)).await;
        }
        self.accrue_checkpoint_debt(crate::checkpoint::CheckpointDebtReason::VerificationChanged);
    }

    /// A deferred proof refresh finished. Resume only if the same turn is
    /// still live under the same generation; apply the outcome against the
    /// recorded basis; then finish the parked completion through the same
    /// acceptance/refusal path an inline proposal takes. A refusal is
    /// surfaced as a bounded warning the model can read next round — the
    /// refreshed verification itself is already in context.
    pub(super) fn on_proof_refresh_completed<'a>(
        &'a mut self,
        resumed: DeferredProofRefresh,
        op_tx: &'a mpsc::Sender<OperationCompletion>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        // Same reason as `finalize_terminal_completion`: the resume chain
        // (apply, gate, terminal transaction, advance) is far too large a
        // future to poll inline on Windows' small thread stacks.
        Box::pin(self.on_proof_refresh_completed_inner(resumed, op_tx))
    }

    async fn on_proof_refresh_completed_inner(
        &mut self,
        resumed: DeferredProofRefresh,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        let live = self
            .state
            .turn
            .as_ref()
            .is_some_and(|turn| turn.turn_id == resumed.turn_id)
            && self.state.generation == resumed.generation;
        if !self
            .state
            .pending_proof_refresh
            .as_ref()
            .is_some_and(|pending| {
                pending.turn_id == resumed.turn_id && pending.generation == resumed.generation
            })
        {
            return;
        }
        let cancelled = self.proof_cleanup_pending();
        self.state.pending_proof_refresh = None;
        if !live || cancelled {
            // Cancellation invalidates both the parked proposal and proof.
            // Observing this completion settles cleanup, never verification.
            let _ = self
                .core
                .emit_event(RuntimeEvent::Warning {
                    message: crate::output::bound_error_message(
                        "deferred completion dropped: its turn was cancelled or changed; no refreshed proof was accepted".to_string(),
                    ),
                })
                .await;
            return;
        }
        let DeferredProofRefresh {
            plan,
            proposal,
            outcome,
            ..
        } = resumed;
        self.apply_proof_refresh_outcome(plan, outcome).await;
        let mut scratch = ToolOutput {
            call_id: format!("deferred-complete-{}", now_ms()),
            tool_name: "task.complete".into(),
            ok: false,
            summary: String::new(),
            model_content: String::new(),
            artifact_ref: None,
            metadata: serde_json::json!({ "deferred_completion": true }),
        };
        self.finalize_completion_proposal(&mut scratch, proposal)
            .await;
        // The held turn finalizes exactly like the inline tool tail: an
        // accepted completion takes the terminal transaction; a refusal
        // hands the decision back to a model round with the refreshed
        // verification already in context.
        if let Some(summary) = self.terminal_completion_summary() {
            self.finalize_terminal_completion(summary, op_tx).await;
        } else {
            if !scratch.ok {
                let _ = self
                    .core
                    .emit_event(RuntimeEvent::Warning {
                        message: crate::output::bound_error_message(format!(
                            "deferred completion refused after proof refresh: {}",
                            scratch.summary
                        )),
                    })
                    .await;
            }
            self.advance_turn(op_tx).await;
        }
    }

    /// Apply a structured completion proposal and replace the tool's
    /// optimistic submission text with Runtime's authoritative gate result.
    /// A refusal is a normal, bounded tool failure visible to the next model
    /// decision; it never installs `pending_completion`. When proof is the
    /// sole blocker, the host verifier is launched outside the actor loop
    /// and the proposal is resumed when it finishes.
    pub(super) async fn apply_completion_proposal(
        &mut self,
        output: &mut ToolOutput,
        proposal: CompletionProposal,
        proof_tx: &tokio::sync::mpsc::Sender<DeferredProofRefresh>,
    ) {
        let mut parked = Some(proposal);
        if self
            .begin_deferred_proof_refresh(output, &mut parked, proof_tx)
            .await
        {
            return;
        }
        let proposal = parked.take().unwrap_or_else(|| {
            unreachable!(
                "begin_deferred_proof_refresh returned false without consuming the proposal"
            )
        });
        self.finalize_completion_proposal(output, proposal).await;
    }

    /// Acceptance and refusal bookkeeping for one completion proposal,
    /// writing Runtime's authoritative gate result into `output`. Shared by
    /// the inline path and the deferred proof-refresh resume.
    async fn finalize_completion_proposal(
        &mut self,
        output: &mut ToolOutput,
        proposal: CompletionProposal,
    ) {
        if let Err(error) = self.accept_completion_proposal(proposal) {
            let readiness = self
                .state
                .turn
                .as_ref()
                .map(|turn| self.completion_proposal_readiness(Some(&turn.execution)));
            let gate_refusal = readiness
                .as_ref()
                .is_some_and(|readiness| !readiness.allows_completion());
            let refusal_class = if gate_refusal {
                "completion_gate"
            } else {
                "proposal_validation"
            };
            let blockers = readiness
                .as_ref()
                .filter(|readiness| !readiness.allows_completion())
                .map(CompletionReadiness::applicable_blockers)
                .unwrap_or_default();
            // Completion liveness is tracked by semantic episode, not by the
            // volatile CAS/world basis. A model cannot make a repeated repair
            // look new by editing progress text, re-running evidence, or
            // moving the workspace revision. Only a strictly lower typed
            // completion potential resets the no-progress counter.
            let repair_update = readiness
                .as_ref()
                .filter(|readiness| !readiness.allows_completion())
                .map(|readiness| {
                    let potential = readiness.repair_potential();
                    let blocker_fingerprint = readiness.blocker_fingerprint();
                    let previous = self
                        .state
                        .turn
                        .as_ref()
                        .and_then(|turn| turn.execution.completion_repair.as_ref())
                        .filter(|record| record.matches_episode(readiness));
                    let refusal_count = previous
                        .map(|record| record.refusal_count.saturating_add(1))
                        .unwrap_or(1)
                        .min(MAX_COMPLETION_REPAIR_REFUSALS);
                    let improved = previous
                        .and_then(|record| record.best_potential)
                        .is_none_or(|best| potential < best);
                    let best_potential = previous
                        .and_then(|record| record.best_potential)
                        .map_or(potential, |best| best.min(potential));
                    let no_progress_steps = if improved {
                        1
                    } else {
                        previous
                            .map(|record| record.no_progress_steps.saturating_add(1))
                            .unwrap_or(1)
                    }
                    .min(MAX_COMPLETION_REPAIR_STEPS);
                    let same_blocker_refusals = if previous
                        .is_some_and(|record| record.blocker_fingerprint == blocker_fingerprint)
                    {
                        previous
                            .map(|record| record.same_blocker_refusals.saturating_add(1))
                            .unwrap_or(1)
                    } else {
                        1
                    }
                    .min(MAX_COMPLETION_REPAIR_REFUSALS);
                    let terminal = previous
                        .is_some_and(|record| record.terminal_applies(readiness))
                        || same_blocker_refusals >= COMPLETION_REPAIR_TERMINAL_REFUSALS
                        || no_progress_steps >= COMPLETION_REPAIR_NO_PROGRESS_STEPS;
                    let repair = self.completion_repair_plan(
                        readiness,
                        refusal_count,
                        no_progress_steps,
                        terminal,
                        self.state
                            .turn
                            .as_ref()
                            .and_then(|turn| turn.tool_surface.as_ref())
                            .is_some_and(|surface| {
                                surface.specs.iter().any(|spec| spec.name == "verify.run")
                            }),
                    );
                    (
                        repair,
                        blocker_fingerprint,
                        refusal_count,
                        same_blocker_refusals,
                        no_progress_steps,
                        best_potential,
                        terminal,
                    )
                });
            let repair = repair_update.as_ref().map(|update| &update.0);
            // A gate refusal is durable: it must survive a checkpointed
            // safe point and a restart so the next decision resumes the same
            // basis-stamped stage instead of re-deriving it from scratch.
            if refusal_class == "completion_gate"
                && let Some((
                    (plan, text),
                    blocker_fingerprint,
                    refusal_count,
                    same_blocker_refusals,
                    no_progress_steps,
                    best_potential,
                    terminal,
                )) = repair_update.as_ref()
            {
                let basis = readiness
                    .as_ref()
                    .and_then(|readiness| readiness.verification_basis);
                let anchor_revision = readiness
                    .as_ref()
                    .and_then(|readiness| readiness.task_state_basis)
                    .map(|basis| basis.anchor_revision);
                if let Some(turn) = self.state.turn.as_mut() {
                    turn.execution.completion_repair = Some(CompletionRepairRecord {
                        basis_anchor_revision: anchor_revision,
                        basis_verification_revision: basis.map(|basis| basis.verification_revision),
                        basis_directive_revision: basis.map(|basis| basis.directive_revision),
                        basis_workspace_revision: basis.map(|basis| basis.workspace_revision),
                        plan: plan.clone(),
                        text: bounded_preview(text, COMPLETION_REPAIR_VIEW_CHARS),
                        refused_at_ms: now_ms(),
                        refusal_count: *refusal_count,
                        blocker_fingerprint: blocker_fingerprint.clone(),
                        same_blocker_refusals: *same_blocker_refusals,
                        no_progress_steps: *no_progress_steps,
                        best_potential: Some(*best_potential),
                        terminal: *terminal,
                    });
                    self.accrue_checkpoint_debt(
                        crate::checkpoint::CheckpointDebtReason::CompletionRepairChanged,
                    );
                }
            }
            let reason = bounded_preview(
                &error.to_string(),
                agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS,
            );
            output.ok = false;
            output.summary = bounded_preview(
                &format!("task.complete refused: {reason}"),
                agent_contracts::MAX_TOOL_SUMMARY_CHARS,
            );
            output.model_content = bounded_preview(
                &format!(
                    "task.complete was not accepted by Runtime ({refusal_class}): {reason}. Runtime re-derives the current completion_repair/v2 stage in TASK PROGRESS."
                ),
                agent_contracts::MAX_TOOL_MODEL_CONTENT_CHARS,
            );
            output.metadata = serde_json::json!({
                "accepted": false,
                "refused": refusal_class,
                "blockers": blockers,
                "repair_plan": repair.map(|(plan, _)| plan),
                "repair_episode": repair_update.as_ref().map(|update| serde_json::json!({
                    "refusals": update.2,
                    "same_blocker_refusals": update.3,
                    "no_progress_steps": update.4,
                    "terminal": update.6,
                })),
            });
            let _ = self
                .core
                .emit_warning(format!("completion proposal refused: {reason}"))
                .await;
            return;
        }

        // Acceptance means only that Runtime admitted a terminal proposal;
        // the actual task/context commit occurs after the turn barrier.
        // Clear an older failure in the turn-local resume projection so a
        // fresh attempt does not carry stale diagnostics if it commits, and
        // drop the durable refusal repair stage it replaces.
        if let Some(turn) = self.state.turn.as_mut() {
            turn.execution.clear_completion_commit_failure();
            if turn.execution.completion_repair.take().is_some() {
                self.accrue_checkpoint_debt(
                    crate::checkpoint::CheckpointDebtReason::CompletionRepairChanged,
                );
            }
        }
        output.ok = true;
        output.summary = "task completion accepted; terminal commit pending".into();
        output.model_content =
            "Runtime accepted the proposal. Task closure remains pending_terminal_commit until the current turn crosses its durability barrier."
                .into();
        output.metadata = serde_json::json!({
            "accepted": true,
            "completion_state": "pending_terminal_commit",
        });

        if self.services.project_completion_opportunity()
            && let Some(task_id) = self.state.tasks.active()
        {
            // LONG-TASK advisory: the model answered an offered (or
            // explicitly directed) closure surface; account the call before
            // the commit.
            let key = self
                .state
                .turn
                .as_ref()
                .and_then(|turn| turn.opportunity_lease.clone())
                .unwrap_or_default();
            let _ = self
                .core
                .emit_event(RuntimeEvent::CompletionOpportunity {
                    disposition: CompletionOpportunityDisposition::Called,
                    task_id,
                    key,
                    anchor_revision: self.current_anchor_revision_value(),
                    reason: "task.complete proposal accepted for commit".into(),
                })
                .await;
        }
    }

    /// Validate and accept a structured completion proposal from
    /// `task.complete`. It is stored on the turn and committed at the
    /// turn's safe point; a later proposal replaces an earlier one. The
    /// operation-commit caller owns the model-facing acceptance result.
    pub(super) fn accept_completion_proposal(
        &mut self,
        proposal: CompletionProposal,
    ) -> AgentResult<()> {
        let Some(turn) = self.state.turn.as_ref() else {
            return Err(AgentError::InvalidRequest(
                "no active turn to complete".into(),
            ));
        };
        let readiness = self.completion_proposal_readiness(Some(&turn.execution));
        if !readiness.allows_completion() {
            return Err(readiness.refusal());
        }
        validate_completion_proposal(
            &proposal,
            self.services.artifact_workspace(),
            self.core.run_id(),
        )?;
        let Some(turn) = self.state.turn.as_mut() else {
            return Err(AgentError::InvalidRequest(
                "no active turn to complete".into(),
            ));
        };
        turn.pending_completion = Some(proposal);
        // A fresh proposal gets a fresh gate refusal surface.
        self.state.completion_refusal_surfaced_for = None;
        Ok(())
    }

    /// Apply a `task.manage` progress proposal through the trusted anchor
    /// compare-and-swap. The authoritative outcome replaces the tool's
    /// optimistic submission text: success reports the resulting revision,
    /// a refusal reports the typed reason and leaves task state untouched,
    /// so a stale revision is correctable and retryable in the next round.
    /// The proposal structurally carries only autonomous fields; goal and
    /// constraint changes stay on the boundary/approval path.
    pub(super) async fn apply_task_progress_proposal(
        &mut self,
        output: &mut ToolOutput,
        proposal: TaskProgressProposal,
        before_final_answer: bool,
        admitted: Option<&ToolOperationIdentity>,
    ) {
        let Some(task_id) = self.state.tasks.active() else {
            output.ok = false;
            output.summary = "task.manage refused: no active task".into();
            output.metadata = serde_json::json!({ "refused": "no_active_task" });
            return;
        };
        let patch = AnchorPatch {
            current_interpretation: proposal.current_interpretation.clone(),
            plan_progress: proposal.plan_progress.clone(),
            open_loops: proposal.open_loops.clone(),
            next_action: proposal.next_action.clone(),
            validation_checks: proposal.validation_checks.clone(),
            ..AnchorPatch::default()
        };
        let role_repair_key =
            agent_contracts::task_progress_argument_identity(&serde_json::json!({
                "current_interpretation":proposal.current_interpretation,
                "plan_progress":proposal.plan_progress,
                "open_loops":proposal.open_loops,
                "next_action":proposal.next_action,
                "resume_notes":proposal.resume_notes,
                "validation_checks":proposal.validation_checks,
            }));
        let evidence_capacity = proposal
            .validation_checks
            .as_ref()
            .map_or(Ok(()), |checks| {
                self.state
                    .turn
                    .as_ref()
                    .map(|turn| &turn.execution)
                    .unwrap_or(&self.state.tasks.get(task_id).expect("active task").resume)
                    .validate_validation_check_update(checks)
                    .map_err(AgentError::InvalidRequest)
            });
        let prepared = evidence_capacity.and_then(|()| {
            self.validate_resume_selection(output, &proposal, admitted)?;
            self.state.tasks.prepare_progress_anchor(
                task_id,
                proposal.base_anchor_revision,
                &patch,
                proposal.resume_notes.as_deref(),
            )
        });
        let (txn, revision, changed_fields, kind) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                // A stale base revision (or an immutable completed task)
                // changes nothing: the typed reason carries the current
                // revision so the model can re-read and retry.
                output.ok = false;
                output.summary = bounded_preview(
                    &format!("task.manage refused: {error}"),
                    agent_contracts::MAX_TOOL_SUMMARY_CHARS,
                );
                output.metadata = serde_json::json!({ "refused": "anchor_cas" });
                let _ = self
                    .core
                    .emit_event(RuntimeEvent::TaskProgressUpdated {
                        task_id,
                        accepted: false,
                        anchor_revision: 0,
                        changed_fields: Vec::new(),
                        reason: bounded_preview(
                            &error.to_string(),
                            agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS,
                        ),
                    })
                    .await;
                return;
            }
        };
        let changed = !changed_fields.is_empty();
        if changed && let Err(error) = self.bump_generation() {
            output.ok = false;
            output.summary = format!("task.manage refused: {error}");
            output.metadata = serde_json::json!({ "refused": "generation" });
            let _ = self
                .core
                .emit_event(RuntimeEvent::Error {
                    message: error.to_string(),
                })
                .await;
            return;
        }
        debug_assert!(matches!(kind, AnchorPatchKind::Autonomous));
        let mut events = Vec::with_capacity(2);
        if changed {
            events.push(RuntimeEvent::TaskAnchorChanged {
                task_id,
                revision,
                changed_fields: changed_fields.clone(),
                patch_kind: kind,
            });
        }
        events.push(RuntimeEvent::TaskProgressUpdated {
            task_id,
            accepted: true,
            anchor_revision: revision,
            changed_fields: changed_fields.clone(),
            reason: if changed {
                String::new()
            } else {
                "idempotent".into()
            },
        });
        if before_final_answer {
            // Publish the accompanying CAS only after its own audit barrier.
            // The later assistant/turn commit has a separate receipt.
            if let Err(error) = self.core.emit_events_durable(events).await {
                output.ok = false;
                output.summary = "closing progress could not be durably recorded".into();
                output.metadata = serde_json::json!({"refused":"progress_audit"});
                self.require_effect_recovery(format!("closing progress audit failed: {error}"))
                    .await;
                return;
            }
        } else {
            for event in events {
                if let Err(error) = self.core.emit_event(event).await {
                    let _ = self
                        .core
                        .emit_event(RuntimeEvent::Error {
                            message: error.to_string(),
                        })
                        .await;
                }
            }
        }
        self.state.tasks.commit(txn);
        let interpretation = if changed_fields
            .iter()
            .any(|field| field == "current_interpretation")
        {
            proposal.current_interpretation.as_deref()
        } else {
            None
        };
        // Install the observed CAS basis before a safe point can copy the
        // live execution state back into TaskManager.
        if let Some(turn) = self.state.turn.as_mut() {
            turn.execution.anchor_revision = revision;
            if let Some(proposal) = interpretation {
                turn.execution.interpretation_basis =
                    interpretation_basis(&turn.turn_frame, proposal);
            }
            turn.execution.decision_state.reported_plan_round = Some(turn.model_round as u64);
            turn.execution.decision_state.reported_plan_world =
                Some(turn.execution.workspace_revision);
            if proposal.next_action.is_some() {
                turn.execution.record_next_action_basis();
            }
            turn.execution
                .retire_progress_role_diagnostic(&role_repair_key);
        }
        if changed || proposal.next_action.is_some() {
            self.accrue_checkpoint_debt(crate::checkpoint::CheckpointDebtReason::TaskAnchorChanged);
        }
        if changed {
            output.summary = format!(
                "task progress recorded at anchor revision {revision}: {}",
                changed_fields.join(", ")
            );
            output.metadata =
                serde_json::json!({"anchor_revision":revision,"changed":changed_fields});
        } else {
            output.summary = format!("task progress already current at anchor revision {revision}");
            output.metadata = serde_json::json!({"anchor_revision":revision,"changed":0});
        }
        if let Some(notes) = proposal.resume_notes {
            output.metadata["resume_notes"] = serde_json::json!(notes);
        }
    }

    /// Build one bounded, state-derived repair stage for a refused completion
    /// intent. This is not a task planner: it never predicts future stages or
    /// invents a tool argument. The next completion proposal re-derives the
    /// stage from current authority and world state.
    pub(super) fn completion_repair_plan(
        &self,
        readiness: &CompletionReadiness,
        refusal_count: u32,
        no_progress_steps: u32,
        terminal: bool,
        proof_surface_available: bool,
    ) -> (serde_json::Value, String) {
        let blockers = readiness.applicable_blockers();
        let potential = readiness.repair_potential();
        let basis = serde_json::json!({
            "task_anchor_revision": readiness
                .task_state_basis
                .map(|basis| basis.anchor_revision),
            "verification_revision": readiness
                .verification_basis
                .map(|basis| basis.verification_revision),
            "directive_revision": readiness
                .verification_basis
                .map(|basis| basis.directive_revision),
            "workspace_revision": readiness
                .verification_basis
                .map(|basis| basis.workspace_revision),
        });
        let basis_text = format!(
            "basis anchor_rev={} verification_rev={} directive_rev={} world_rev={}",
            readiness
                .task_state_basis
                .map(|value| value.anchor_revision.to_string())
                .unwrap_or_else(|| "-".into()),
            readiness
                .verification_basis
                .map(|value| value.verification_revision.to_string())
                .unwrap_or_else(|| "-".into()),
            readiness
                .verification_basis
                .map(|value| value.directive_revision.to_string())
                .unwrap_or_else(|| "-".into()),
            readiness
                .verification_basis
                .map(|value| value.workspace_revision.to_string())
                .unwrap_or_else(|| "-".into()),
        );

        let operator_blockers: Vec<_> = blockers
            .iter()
            .copied()
            .filter(|blocker| blocker.requires_operator_repair())
            .collect();
        let progress_blocked = blockers.iter().any(|blocker| {
            matches!(
                blocker,
                CompletionBlocker::OpenLoops { .. } | CompletionBlocker::NextActionPending
            )
        });
        let execution_blocked = blockers.iter().any(|blocker| {
            matches!(
                blocker,
                CompletionBlocker::ExecutionObligations { .. }
                    | CompletionBlocker::FailedCommands { .. }
            )
        });
        let proof_blocked = blockers.iter().any(|blocker| {
            matches!(
                blocker,
                CompletionBlocker::VerificationNotCurrent
                    | CompletionBlocker::AcceptanceUncovered { .. }
            )
        });
        let task_manage_available = !progress_blocked
            || self
                .services
                .tool_catalog()
                .iter()
                .any(|entry| entry.name == "task.manage");
        let execution_details = self
            .state
            .turn
            .as_ref()
            .map(|turn| turn.execution.view())
            .map(|view| {
                view.failed_commands
                    .into_iter()
                    .chain(view.unresolved_blockers)
                    .take(4)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        let closure_only =
            readiness.repair_scope() == crate::task::CompletionRepairScope::DurableClosure;
        let (step, instruction) = if closure_only {
            (
                serde_json::json!({"kind":"operator_required","scope":"durable_task_closure",
                    "terminal":terminal,"terminal_surface":"business_tools","task_remains_active":true,
                    "blocked_tool":"task.complete","blockers":operator_blockers}),
                "operator_required/durable_task_closure: do not retry task.complete; closure needs operator/host authority. Continue authorized unfinished work and final consumer validation within existing budgets and safety/recovery fences. Use ordinary final when ready or unable to progress safely; report gaps. This is not task acceptance."
                    .into(),
            )
        } else if terminal {
            (
                serde_json::json!({
                    "kind": "repair_stalled",
                    "terminal": true,
                    "terminal_surface": "ordinary_final",
                    "task_remains_active": true,
                    "blockers": blockers,
                    "potential": potential,
                }),
                "repair_stalled/terminal: Runtime observed repeated repair actions or completion proposals without a strictly better blocker frontier. This repair episode is closed: do not call tools or task.complete again in this turn. Give an ordinary final answer that states the work completed and the exact remaining blockers. The durable task remains active; this does not claim successful completion."
                    .into(),
            )
        } else if !operator_blockers.is_empty() {
            let step = serde_json::json!({
                "kind": "operator_required",
                "blockers": operator_blockers,
            });
            (
                step,
                "operator_required: Runtime/authority state has no safe model-owned resolver; do not retry task.complete unchanged."
                    .into(),
            )
        } else if progress_blocked && !task_manage_available {
            let step = serde_json::json!({
                "kind": "operator_required",
                "reason": "task_progress_resolver_unavailable",
                "blockers": blockers,
            });
            (
                step,
                "operator_required: task progress blocks completion but task.manage is not present in the current host catalog."
                    .into(),
            )
        } else if progress_blocked {
            let anchor_revision = readiness
                .task_state_basis
                .map(|value| value.anchor_revision)
                .unwrap_or_default();
            let mut clears = Vec::new();
            if blockers
                .iter()
                .any(|blocker| matches!(blocker, CompletionBlocker::OpenLoops { .. }))
            {
                clears.push("open_loops");
            }
            if blockers
                .iter()
                .any(|blocker| matches!(blocker, CompletionBlocker::NextActionPending))
            {
                clears.push("next_action");
            }
            (
                serde_json::json!({
                    "kind": "task_progress",
                    "tool": "task.manage",
                    "base_anchor_revision": anchor_revision,
                    "clears": clears,
                    "postcondition": {"open_loops_remaining": 0},
                }),
                "task_progress: resolve the listed work, then call task.manage once with the current TASK PROGRESS anchor_rev and replace open_loops with only genuinely unresolved entries (use [] when none remain). Do not encode 'complete the task' as remaining work. Re-propose completion only after this postcondition is true."
                    .into(),
            )
        } else if execution_blocked {
            (
                serde_json::json!({
                    "kind": "execution_debt",
                    "source": "TASK PROGRESS",
                    "clears": ["execution_obligations", "failed_commands"],
                    "details": execution_details.clone(),
                    "postcondition": {
                        "execution_obligations_remaining": 0,
                        "failed_commands_remaining": 0,
                    },
                }),
                "execution_debt: resolve each exact task-rooted row named here/TASK PROGRESS with its matching operation or typed resolver. Runtime compares effective operation identity, so changing timeout/default spelling does not manufacture progress; unrelated successes do not clear debt. Re-propose completion only after both debt counts are zero."
                    .into(),
            )
        } else if proof_blocked {
            let criterion_details: Vec<_> = readiness
                .uncovered_criteria()
                .iter()
                .map(|criterion| {
                    serde_json::json!({
                        "criterion_index": criterion.criterion_index,
                        "coverage_domain": criterion.coverage_domain,
                        "criterion_text": criterion.criterion_text,
                    })
                })
                .collect();
            if let Some((criterion_index, domain, recipe_id)) = proof_surface_available
                .then(|| self.runtime_completion_proof_route(readiness))
                .flatten()
            {
                (
                    serde_json::json!({
                        "kind": "proof_refresh",
                        "tool": "verify.run",
                        "coverage_domain": domain,
                        "criterion_index": criterion_index,
                        "recipe_id": recipe_id,
                        "criterion_details": criterion_details,
                        "must_be_after_workspace_calls": true,
                        "postcondition": {
                            "verification_current": true,
                            "acceptance_uncovered": 0,
                        },
                    }),
                    format!(
                        "proof_refresh: after every edit/shell/process call, run verify.run with recipe_id={recipe_id}; do not run another workspace-changing command afterward; then re-propose completion."
                    ),
                )
            } else {
                let step = serde_json::json!({
                    "kind": "operator_required",
                    "reason": "no_current_exact_verification_route",
                    "blockers": blockers,
                    "criterion_details": criterion_details,
                });
                (
                    step,
                    "operator_required: Runtime cannot prove a current exact recipe_id for the uncovered verification domain; do not invent coverage_domain as a verify.run argument."
                        .into(),
                )
            }
        } else {
            (
                serde_json::json!({
                    "kind": "retry_completion",
                    "tool": "task.complete",
                    "postcondition": {"completion_blockers": 0},
                }),
                "retry_completion: no model-resolvable blocker remains; call task.complete once."
                    .into(),
            )
        };
        let plan = serde_json::json!({
            "schema": "completion-repair.v2",
            "scope":if closure_only {"durable_task_closure"} else {"turn"},
            "basis": basis,
            "episode": {
                "refusals": refusal_count,
                "no_progress_steps": no_progress_steps,
                "terminal": terminal,
            },
            "steps": [step],
        });
        let blocker_summary = bounded_preview(
            &blockers
                .iter()
                .copied()
                .map(CompletionBlocker::summary)
                .collect::<Vec<_>>()
                .join("; "),
            320,
        );
        let debt_summary = if execution_details.is_empty() {
            String::new()
        } else {
            format!(
                "\nExecution debt sample: {}",
                bounded_preview(&execution_details.join(" | "), 224)
            )
        };
        let text = format!(
            "completion_repair/v2 {basis_text} episode_refusals={refusal_count} no_progress_steps={no_progress_steps}\n1. {instruction}\nCurrent typed blockers: {blocker_summary}.{debt_summary}\nOnly a smaller typed blocker frontier resets this completion episode; changing revisions or rewriting progress text does not."
        );
        (plan, text)
    }

    /// Observe one post-refusal repair action after its authoritative result
    /// has been folded into task/execution state. Completion control/resolver
    /// loops are bounded separately from ordinary work. Reading, editing or
    /// running the task must not spend the completion-repair allowance merely
    /// because operator-owned completion authority remains unchanged.
    pub(super) fn observe_completion_repair_action(&mut self, output: &ToolOutput) {
        if output.tool_name == "task.complete"
            && output
                .metadata
                .get("refused")
                .and_then(|value| value.as_str())
                == Some("completion_gate")
        {
            // The refusal path already accounts for this proposal exactly
            // once, after re-deriving readiness.
            return;
        }
        let readiness = self.completion_readiness(CompletionIntent::ModelProposal, None);
        let previous = self
            .state
            .turn
            .as_ref()
            .and_then(|turn| turn.execution.completion_repair.as_ref())
            .cloned();
        let Some(previous) = previous else {
            return;
        };
        if !previous.matches_episode(&readiness) {
            if let Some(turn) = self.state.turn.as_mut() {
                turn.execution.completion_repair = None;
            }
            self.accrue_checkpoint_debt(
                crate::checkpoint::CheckpointDebtReason::CompletionRepairChanged,
            );
            return;
        }

        let potential = readiness.repair_potential();
        let improved = previous.best_potential.is_none_or(|best| potential < best);
        let best_potential = previous
            .best_potential
            .map_or(potential, |best| best.min(potential));
        let blocker_fingerprint = readiness.blocker_fingerprint();
        let same_blocker_refusals = if previous.blocker_fingerprint == blocker_fingerprint {
            previous.same_blocker_refusals
        } else {
            0
        };
        let no_progress_steps = if improved {
            0
        } else if output.tool_name == "task.manage"
            || previous.plan["steps"].as_array().is_some_and(|steps| {
                steps
                    .iter()
                    .any(|step| step["tool"].as_str() == Some(output.tool_name.as_str()))
            })
        {
            previous.no_progress_steps.saturating_add(1)
        } else {
            // Normal work remains subject to the turn/operation budgets.
            // A denied completion is not a new, six-action development cap.
            previous.no_progress_steps
        }
        .min(MAX_COMPLETION_REPAIR_STEPS);
        let terminal = !improved
            && (previous.terminal
                || same_blocker_refusals >= COMPLETION_REPAIR_TERMINAL_REFUSALS
                || no_progress_steps >= COMPLETION_REPAIR_NO_PROGRESS_STEPS);
        let proof_surface_available = self
            .state
            .turn
            .as_ref()
            .and_then(|turn| turn.tool_surface.as_ref())
            .is_some_and(|surface| surface.specs.iter().any(|spec| spec.name == "verify.run"));
        let (plan, text) = self.completion_repair_plan(
            &readiness,
            previous.refusal_count,
            no_progress_steps,
            terminal,
            proof_surface_available,
        );
        let basis = readiness.verification_basis;
        let anchor_revision = readiness
            .task_state_basis
            .map(|basis| basis.anchor_revision);
        if let Some(turn) = self.state.turn.as_mut() {
            turn.execution.completion_repair = Some(CompletionRepairRecord {
                basis_anchor_revision: anchor_revision,
                basis_verification_revision: basis.map(|basis| basis.verification_revision),
                basis_directive_revision: basis.map(|basis| basis.directive_revision),
                basis_workspace_revision: basis.map(|basis| basis.workspace_revision),
                plan,
                text: bounded_preview(&text, COMPLETION_REPAIR_VIEW_CHARS),
                refused_at_ms: previous.refused_at_ms,
                refusal_count: previous.refusal_count,
                blocker_fingerprint,
                same_blocker_refusals,
                no_progress_steps,
                best_potential: Some(best_potential),
                terminal,
            });
        }
        self.accrue_checkpoint_debt(
            crate::checkpoint::CheckpointDebtReason::CompletionRepairChanged,
        );
    }

    /// Host-owned proof refresh does not depend on whether `verify.run` is on
    /// the model's current schema surface. It still resolves only through the
    /// same current host declaration and is cross-checked against dispatcher
    /// attribution before a PASS can enter readiness.
    pub(super) fn runtime_completion_proof_route(
        &self,
        readiness: &CompletionReadiness,
    ) -> Option<(Option<u32>, String, String)> {
        self.completion_proof_route(readiness)
    }

    fn completion_proof_route(
        &self,
        readiness: &CompletionReadiness,
    ) -> Option<(Option<u32>, String, String)> {
        let task = self
            .state
            .task_id
            .and_then(|task_id| self.state.tasks.get(task_id))?;
        let turn = self.state.turn.as_ref()?;
        let basis = readiness.verification_basis?;

        for (index, criterion) in task.anchor.acceptance_criteria.iter().enumerate() {
            if crate::task::acceptance_criterion_fact(
                &turn.execution,
                task,
                &basis,
                index,
                criterion,
            )
            .is_some()
            {
                continue;
            }
            let declaration = agent_contracts::VerificationCoverageDeclaration {
                domain_id: criterion.coverage_domain.clone(),
                declaration_revision: criterion.domain_declaration_revision,
                source_digest: criterion.domain_source_digest.clone(),
            };
            if let Some(recipe_id) = self
                .services
                .proof_verifier()
                .and_then(|verifier| verifier.exact_recipe_for_domain(&declaration))
                && let Some(current) = self.current_host_recipe_provenance(&recipe_id)
                && current.coverage_domain.as_deref() == Some(criterion.coverage_domain.as_str())
                && current.domain_declaration_revision
                    == Some(criterion.domain_declaration_revision)
                && current.domain_source_digest == criterion.domain_source_digest
            {
                return Some((
                    Some(index.min(u32::MAX as usize) as u32),
                    criterion.coverage_domain.clone(),
                    current.recipe_id,
                ));
            }
            let route = turn.execution.verifications.iter().rev().find_map(|fact| {
                if fact.source_tool_name != "verify.run" {
                    return None;
                }
                let prior = fact.recipe_provenance.as_ref()?;
                if prior.coverage_domain.as_deref() != Some(criterion.coverage_domain.as_str())
                    || prior.domain_declaration_revision
                        != Some(criterion.domain_declaration_revision)
                    || prior.domain_source_digest != criterion.domain_source_digest
                {
                    return None;
                }
                self.current_host_recipe_provenance(&prior.recipe_id)
                    .filter(|current| {
                        current.coverage_domain.as_deref()
                            == Some(criterion.coverage_domain.as_str())
                            && current.domain_declaration_revision
                                == Some(criterion.domain_declaration_revision)
                            && current.domain_source_digest == criterion.domain_source_digest
                    })
                    .map(|current| {
                        (
                            Some(index.min(u32::MAX as usize) as u32),
                            criterion.coverage_domain.clone(),
                            current.recipe_id,
                        )
                    })
            });
            return route;
        }

        turn.execution.verifications.iter().rev().find_map(|fact| {
            if fact.source_tool_name != "verify.run" {
                return None;
            }
            let prior = fact.recipe_provenance.as_ref()?;
            self.current_host_recipe_provenance(&prior.recipe_id)
                .map(|current| {
                    (
                        None,
                        current.coverage_domain.unwrap_or_default(),
                        current.recipe_id,
                    )
                })
        })
    }

    fn current_host_recipe_provenance(
        &self,
        recipe_id: &str,
    ) -> Option<agent_contracts::VerificationRecipeProvenance> {
        let call = ToolCall {
            id: "completion-repair-route".into(),
            name: "verify.run".into(),
            arguments: serde_json::json!({"recipe_id": recipe_id}),
        };
        self.services
            .tool_execution_attribution(&call)
            .verification_recipe
    }

    /// Commit the active task's typed CompletionRecord — the
    /// shared commit transaction: prepare the record, run the engine's
    /// focus/context
    /// transition, commit the task flip, publish `TaskCompleted`, then one
    /// full GC pass so the completed task's records leave the resident
    /// heap (durable retention; a GC failure after the commit is surfaced,
    /// never allowed to undo the outcome). Shared by the `/done` command
    /// and the model's `task.complete` proposal.
    /// Some(reason) when a pending proposal exists but the acceptance gate
    /// refuses it: the decision returns to the model instead of committing.
    pub(super) fn completion_gate_refusal(&self) -> Option<String> {
        let turn = self.state.turn.as_ref()?;
        turn.pending_completion.as_ref()?;
        let readiness =
            self.completion_readiness(CompletionIntent::ModelProposal, Some(&turn.execution));
        (!readiness.allows_completion()).then(|| readiness.refusal().to_string())
    }

    /// Advisory completion-opportunity consult: one bounded check at a
    /// settled tool-batch safe point. Emits one bounded, body-free event
    /// per consult; an eligible key whose decision has not consumed it
    /// leases `task.complete` onto the next decision's surface and arms
    /// the bounded prompt statement. One unchanged key is offered at most
    /// once per basis (the last offered key persists in `ExecutionState`);
    /// a relevant mutation moves the world revision, so a later current
    /// verification derives a fresh key. Cancel/failure retract silently:
    /// the lease dies with the turn frame.
    pub(super) async fn settle_completion_opportunity(&mut self) {
        if !self.services.project_completion_opportunity() {
            return;
        }
        let Some(task_id) = self.state.tasks.active() else {
            return;
        };
        let pending = self
            .state
            .turn
            .as_ref()
            .is_some_and(|turn| turn.pending_completion.is_some());

        // Spend an outstanding lease whose decision ended without calling.
        // A pending proposal was already accounted as Called on acceptance.
        let spent = if pending {
            None
        } else {
            self.state
                .turn
                .as_mut()
                .and_then(|turn| turn.opportunity_lease.take())
        };
        if let Some(key) = spent {
            let _ = self
                .core
                .emit_event(RuntimeEvent::CompletionOpportunity {
                    disposition: CompletionOpportunityDisposition::Ignored,
                    task_id,
                    key,
                    anchor_revision: self.current_anchor_revision_value(),
                    reason: "leased decision ended without calling".into(),
                })
                .await;
        }

        let Some(turn) = self.state.turn.as_ref() else {
            return;
        };
        if turn.pending_completion.is_some() {
            // Called/Refused own this settle; derivation would only repeat
            // the pending-proposal blocker behind their own events.
            return;
        }
        // CompletionReadiness is the sole semantic/commit gate. The
        // opportunity helper below deliberately knows only about the extra
        // positive signal (durable work) and the once-per-basis key; it must
        // never grow a second, drifting copy of acceptance, task-progress or
        // required-context policy.
        let readiness =
            self.completion_readiness(CompletionIntent::ModelProposal, Some(&turn.execution));
        if !readiness.settled_candidate() {
            let anchor_revision = turn.execution.anchor_revision;
            let _ = self
                .core
                .emit_event(RuntimeEvent::CompletionOpportunity {
                    disposition: CompletionOpportunityDisposition::NotReady,
                    task_id,
                    key: String::new(),
                    anchor_revision,
                    reason: readiness.refusal().to_string(),
                })
                .await;
            return;
        }
        let anchor = &self
            .state
            .tasks
            .get(task_id)
            .expect("active id resolves")
            .anchor;
        let decision = crate::opportunity::derive_completion_opportunity(
            task_id,
            anchor,
            &turn.execution,
            false,
            self.state.recovery_required,
            self.state.pending_tool_cleanup.is_some(),
        );
        let anchor_revision = turn.execution.anchor_revision;
        match decision.ready {
            Some(key) => {
                let already_offered = turn.execution.last_offered_opportunity.as_deref()
                    == Some(key.key.as_str())
                    || turn.opportunity_lease.as_deref() == Some(key.key.as_str());
                if already_offered {
                    return;
                }
                let key_text = key.key.clone();
                if let Some(turn) = self.state.turn.as_mut() {
                    turn.execution.record_opportunity_offer(key_text.clone());
                    turn.opportunity_lease = Some(key_text.clone());
                }
                // The persisted key is durable resume state: once-per-basis
                // offer discipline has to survive recovery, so persisting
                // it owes a checkpoint like any other resume change.
                self.accrue_checkpoint_debt(
                    crate::checkpoint::CheckpointDebtReason::OpportunityOffered,
                );
                let _ = self
                    .core
                    .emit_event(RuntimeEvent::CompletionOpportunity {
                        disposition: CompletionOpportunityDisposition::Offered,
                        task_id,
                        key: key_text,
                        anchor_revision,
                        reason: "eligible".into(),
                    })
                    .await;
            }
            None => {
                let _ = self
                    .core
                    .emit_event(RuntimeEvent::CompletionOpportunity {
                        disposition: CompletionOpportunityDisposition::NotReady,
                        task_id,
                        key: String::new(),
                        anchor_revision,
                        reason: decision.reason,
                    })
                    .await;
            }
        }
    }

    fn current_anchor_revision_value(&self) -> u64 {
        self.state
            .tasks
            .active()
            .and_then(|task_id| self.state.tasks.get(task_id))
            .map(|task| task.anchor.revision)
            .unwrap_or_default()
    }

    /// Account a gate-refused proposal against the opportunity lifecycle
    /// and spend any outstanding lease: the decision returns to the model.
    pub(super) async fn refuse_completion_opportunity(&mut self, reason: String) {
        if !self.services.project_completion_opportunity() {
            return;
        }
        let Some(task_id) = self.state.tasks.active() else {
            return;
        };
        let key = self
            .state
            .turn
            .as_mut()
            .and_then(|turn| turn.opportunity_lease.take())
            .unwrap_or_default();
        let _ = self
            .core
            .emit_event(RuntimeEvent::CompletionOpportunity {
                disposition: CompletionOpportunityDisposition::Refused,
                task_id,
                key,
                anchor_revision: self.current_anchor_revision_value(),
                reason,
            })
            .await;
    }

    /// The store-missing typed error, shared with the safepoint module.
    pub(super) fn terminal_store_missing_error() -> AgentError {
        AgentError::InvalidRequest("no checkpoint store configured".into())
    }

    /// EXEC-7 (R2-08): a completion commit either settles within this call
    /// (including its failure paths — the reply channel comes back owned)
    /// or parks behind the spawned checkpoint maintenance, in which case the
    /// resume owns the reply and the rest of the transaction.
    pub(super) fn commit_completion<'a>(
        &'a mut self,
        intent: CompletionIntent,
        summary: String,
        artifacts: Vec<String>,
        next_focus_revision: u64,
        reply: Option<crate::actor::Reply<AgentResult<()>>>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = CompletionCommitOutcome> + Send + 'a>>
    {
        Box::pin(self.commit_terminal_transaction(
            intent,
            summary,
            artifacts,
            next_focus_revision,
            reply,
        ))
    }

    async fn commit_terminal_transaction(
        &mut self,
        intent: CompletionIntent,
        summary: String,
        artifacts: Vec<String>,
        next_focus_revision: u64,
        reply: Option<crate::actor::Reply<AgentResult<()>>>,
    ) -> CompletionCommitOutcome {
        let outcome = self
            .commit_terminal_transaction_inner(
                intent,
                summary,
                artifacts,
                next_focus_revision,
                reply,
            )
            .await;
        match outcome {
            Ok(outcome) => outcome,
            Err((error, reply)) => CompletionCommitOutcome::Settled(Err(error), reply),
        }
    }

    async fn commit_terminal_transaction_inner(
        &mut self,
        intent: CompletionIntent,
        summary: String,
        artifacts: Vec<String>,
        next_focus_revision: u64,
        reply: Option<crate::actor::Reply<AgentResult<()>>>,
    ) -> Result<CompletionCommitOutcome, (AgentError, Option<crate::actor::Reply<AgentResult<()>>>)>
    {
        // The acceptance gate runs again at the commit safe point: state
        // may have moved since the proposal was stored.
        let readiness = self.completion_readiness(intent, None);
        if !readiness.allows_completion() {
            return Err((readiness.refusal(), reply));
        }
        let active_task = match self.state.tasks.active() {
            Some(active_task) => active_task,
            None => {
                return Err((
                    AgentError::InvalidRequest("no active task to complete".into()),
                    reply,
                ));
            }
        };

        // Revalidate at the commit safe point: acceptance and commit are
        // separated by the rest of the turn, so a referenced file may have
        // disappeared or changed type in between. Raw runtime evidence has
        // priority, then proposal refs retain their declared order. Canonical
        // locators make alias deduplication deterministic, and the persisted
        // record can never exceed the contract cap after adding raw evidence.
        let workspace = self.services.artifact_workspace().cloned();
        let raw_evidence = self
            .state
            .last_assistant_artifact
            .as_ref()
            .filter(|evidence| evidence.task_id == active_task)
            .cloned();
        let mut merged_artifacts = Vec::with_capacity(MAX_COMPLETION_ARTIFACTS);
        let mut seen = HashSet::with_capacity(MAX_COMPLETION_ARTIFACTS);
        if let Some(evidence) = raw_evidence {
            let validated = match workspace.as_ref() {
                Some(workspace) => workspace
                    .open_artifact_for_run(&evidence.reference, self.core.run_id())
                    .await
                    .map(|(normalized, _file)| normalized),
                None => Err(AgentError::InvalidRequest(
                    "raw assistant evidence requires a trusted artifact workspace".into(),
                )),
            };
            match validated {
                Ok(reference) => {
                    seen.insert(reference.clone());
                    merged_artifacts.push(reference);
                }
                Err(error) => {
                    // This is runtime-owned best-effort evidence: losing it
                    // must be visible but must not make `/done` permanently
                    // uncallable. Model-proposed refs below remain strict.
                    self.state.last_assistant_artifact = None;
                    let _ = self
                        .core
                        .emit_warning(format!(
                            "raw assistant evidence from turn {} was unavailable at completion: {error}",
                            evidence.turn_id
                        ))
                        .await;
                }
            }
        }

        let mut dropped_for_cap = 0usize;
        for artifact in artifacts {
            let Some(workspace) = workspace.as_ref() else {
                return Err((
                    AgentError::InvalidRequest(
                        "completion artifacts require a trusted artifact workspace".into(),
                    ),
                    reply,
                ));
            };
            let (normalized, _file) = match workspace
                .open_artifact_for_run(&artifact, self.core.run_id())
                .await
            {
                Ok(opened) => opened,
                Err(error) => return Err((error, reply)),
            };
            if !seen.insert(normalized.clone()) {
                continue;
            }
            if merged_artifacts.len() < MAX_COMPLETION_ARTIFACTS {
                merged_artifacts.push(normalized);
            } else {
                dropped_for_cap = dropped_for_cap.saturating_add(1);
            }
        }
        if dropped_for_cap > 0 {
            let _ = self
                .core
                .emit_warning(format!(
                    "completion artifact cap kept raw evidence first and omitted {dropped_for_cap} proposal ref(s)"
                ))
                .await;
        }
        // The exact final-output body is the completion summary itself in
        // this prototype: retain its digest so the outcome stays
        // byte-for-byte verifiable, with a deterministic ref naming the
        // task's completion record.
        let final_output_digest = Some(crate::task::sha256_hex(summary.as_bytes()));
        let final_output_ref = self
            .state
            .tasks
            .active()
            .map(|task_id| format!("task:{task_id}:completion"));
        let (verification_status, verification_refs) = if let Some(refs) =
            readiness.acceptance_evidence.as_ref()
        {
            (
                crate::task::CompletionVerificationStatus::Current,
                refs.clone(),
            )
        } else {
            let state = if let Some(turn) = self.state.turn.as_ref() {
                Some(&turn.execution)
            } else {
                self.state.tasks.get(active_task).map(|task| &task.resume)
            };
            match state {
                Some(state) => {
                    crate::task::completion_evidence(state, readiness.verification_basis.as_ref())
                }
                None => (
                    crate::task::CompletionVerificationStatus::Unverified,
                    Vec::new(),
                ),
            }
        };
        let Some((txn, record)) =
            self.state
                .tasks
                .prepare_complete(crate::task::CompletionRecordDraft {
                    summary: summary.clone(),
                    final_output_ref,
                    final_output_digest,
                    artifacts: merged_artifacts,
                    verification_status,
                    verification_refs,
                    disposition: readiness
                        .disposition()
                        .expect("an allowed completion has a disposition"),
                    unmet_reasons: readiness.override_reasons(),
                })
        else {
            return Err((
                AgentError::InvalidRequest("no active task to complete".into()),
                reply,
            ));
        };
        let task_id = record.task_id;
        let anchor_revision = record.anchor_revision;
        let event_summary = record.summary.clone();

        // Fence old operations before either mutable plane moves; every
        // operation after this point either commits under the new generation
        // or is rejected as stale.
        let bumped = match self.bump_generation() {
            Ok(generation) => generation,
            Err(error) => return Err((error, reply)),
        };
        let _ = bumped;

        // PHASE P — prepare the post-completion context plane while retaining
        // its portable rollback snapshot, then freeze that exact context
        // together with the prospective terminal task plane. A failed
        // assembly/write restores context and leaves TaskManager active. Only
        // a failed restore makes the runtime unreconcilable.
        let prepared_context = match self
            .services
            .prepare_complete_current_task(task_id, summary)
            .await
        {
            Ok(prepared) => prepared,
            Err(error) => {
                let error = self.context_transition_failed(error);
                return Err((error, reply));
            }
        };
        // EXEC-7 (R2-08): the terminal freeze's checkpoint maintenance runs
        // as a spawned boundary operation. The prepared transaction parks
        // with everything the tail needs; new mutations are refused while
        // it is parked, so the transaction applies over exactly the task
        // table it was prepared against.
        let commit_input = TerminalCommitInput {
            intent,
            txn,
            task_id,
            anchor_revision,
            event_summary,
            prepared: prepared_context,
            next_focus_revision,
            artifacts: record.artifacts.clone(),
            final_output_digest: record.final_output_digest.clone(),
            reply,
        };
        match self.begin_terminal_freeze(commit_input, record).await {
            Ok(FreezeOutcome::NoStore(input)) => {
                let input = *input;
                let reply = input.reply;
                let result = self
                    .commit_task_completion_tail(
                        input.intent,
                        input.txn,
                        input.task_id,
                        input.anchor_revision,
                        input.event_summary,
                        input.prepared,
                        input.next_focus_revision,
                        input.artifacts,
                        input.final_output_digest,
                        None,
                    )
                    .await;
                if let Some(reply) = reply {
                    self.settle_operator_completion_reply(reply, result);
                }
                Ok(CompletionCommitOutcome::Settled(Ok(()), None))
            }
            // The maintenance completion owns the rest of the transaction,
            // including the reply.
            Ok(FreezeOutcome::Parked) => Ok(CompletionCommitOutcome::Parked),
            Err((error, input)) => {
                // The freeze never landed: roll the prepared context plane
                // back and settle the failure through the normal paths.
                let error = match self.services.rollback_task_completion(input.prepared).await {
                    Ok(()) => error,
                    Err(rollback_error) => self.context_transition_failed(rollback_error),
                };
                Err((error, input.reply))
            }
        }
    }

    /// EXEC-7 (R2-08): the freeze either discovers there is no checkpoint
    /// store (the tail runs inline with `sequence = None` — the same
    /// not-resumable-by-design warning fires there) or parks behind the
    /// spawned checkpoint maintenance. A pre-park failure hands the input
    /// back so the prepared context can roll back.
    async fn begin_terminal_freeze(
        &mut self,
        input: TerminalCommitInput,
        record: crate::task::CompletionRecord,
    ) -> Result<FreezeOutcome, (AgentError, TerminalCommitInput)> {
        let Some(_store) = self.checkpoint_store() else {
            return Ok(FreezeOutcome::NoStore(Box::new(input)));
        };
        if let Err(error) = self.await_pending_checkpoint().await {
            return Err((error, input));
        }
        let terminal_tasks = match crate::task::TaskManager::prospective_terminal_snapshot(
            &self.state.tasks,
            record,
        ) {
            Some(terminal_tasks) => terminal_tasks,
            None => {
                return Err((
                    AgentError::InvalidRequest(
                        "no active task to freeze into a terminal checkpoint".into(),
                    ),
                    input,
                ));
            }
        };
        // Allocate the terminal snapshot's identity before freezing planes.
        self.state.snapshot_sequence = self
            .state
            .snapshot_sequence
            .checked_add(1)
            .expect("snapshot sequence cannot overflow within any realistic run");
        let sequence = self.state.snapshot_sequence;
        let prior_required_sequence = self.state.required_sequence;
        self.state.required_sequence =
            Some(self.state.required_sequence.unwrap_or(0).max(sequence));
        // Completion resolves every obligation by definition: whatever
        // debt survived to this point is retired with the terminal freeze,
        // not deferred.
        let prior_debt = std::mem::take(&mut self.state.checkpoint_debt);
        let anchor = self.current_anchor_revision();
        let park = super::maintenance::TerminalFreezePark {
            intent: input.intent,
            txn: input.txn,
            task_id: input.task_id,
            anchor_revision: input.anchor_revision,
            event_summary: input.event_summary,
            prepared: input.prepared,
            next_focus_revision: input.next_focus_revision,
            artifacts: input.artifacts,
            final_output_digest: input.final_output_digest,
            terminal_focus_revision: input.next_focus_revision,
            terminal_tasks,
            sequence,
            prior_required_sequence,
            prior_debt,
            anchor,
            reply: input.reply,
        };
        self.begin_checkpoint_maintain(super::maintenance::CheckpointResume::TerminalFreeze(
            Box::new(park),
        ))
        .await;
        Ok(FreezeOutcome::Parked)
    }

    /// EXEC-7 (R2-08): the terminal freeze's resume half — maintenance
    /// settled, so assemble, validate, write and acknowledge exactly like
    /// the inline freeze, then run the post-freeze commit tail. The parked
    /// reply is settled here on every path.
    pub(super) async fn finish_terminal_freeze(
        &mut self,
        park: super::maintenance::TerminalFreezePark,
        report: Option<AgentResult<agent_contracts::ContextMaintenanceReport>>,
    ) -> AgentResult<()> {
        let result = self.finish_terminal_freeze_inner(park, report).await;
        // The terminal transaction settled (committed, or rolled back with
        // the task still active): queued input may now drain.
        if let Some(op_tx) = self.op_tx() {
            self.drain_queued_user_input(&op_tx).await;
        }
        result
    }

    async fn finish_terminal_freeze_inner(
        &mut self,
        park: super::maintenance::TerminalFreezePark,
        report: Option<AgentResult<agent_contracts::ContextMaintenanceReport>>,
    ) -> AgentResult<()> {
        // Destructure the parked transaction once: every fallible arm needs
        // a different subset, and nothing may be partially moved.
        let super::maintenance::TerminalFreezePark {
            intent,
            txn,
            task_id,
            anchor_revision,
            event_summary,
            prepared,
            next_focus_revision,
            artifacts,
            final_output_digest,
            terminal_tasks,
            terminal_focus_revision,
            sequence,
            prior_required_sequence,
            prior_debt,
            anchor,
            reply,
        } = park;

        if let Some(Err(error)) = report {
            self.state.checkpoint_debt = prior_debt;
            self.state.required_sequence = prior_required_sequence;
            self.emit_checkpoint_write_failed(error.to_string()).await;
            return self
                .fail_terminal_commit(intent, task_id, prepared, reply, error)
                .await;
        }
        if let Some(Ok(maintain_report)) = report
            && let Err(error) = self
                .emit_context_maintained(ContextMaintenanceTrigger::Checkpoint, maintain_report)
                .await
        {
            self.state.checkpoint_debt = prior_debt;
            self.state.required_sequence = prior_required_sequence;
            self.emit_checkpoint_write_failed(error.to_string()).await;
            return self
                .fail_terminal_commit(intent, task_id, prepared, reply, error)
                .await;
        }
        let snapshot = match self
            .assemble_checkpoint(Some((terminal_tasks, terminal_focus_revision)))
            .await
        {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.state.checkpoint_debt = prior_debt;
                self.state.required_sequence = prior_required_sequence;
                self.emit_checkpoint_write_failed(error.to_string()).await;
                return self
                    .fail_terminal_commit(intent, task_id, prepared, reply, error)
                    .await;
            }
        };
        if let Err(error) = snapshot.validate() {
            self.state.checkpoint_debt = prior_debt;
            self.state.required_sequence = prior_required_sequence;
            return self
                .fail_terminal_commit(
                    intent,
                    task_id,
                    prepared,
                    reply,
                    AgentError::InvalidRequest(format!(
                        "the terminal checkpoint is internally inconsistent; nothing was committed: {error}"
                    )),
                )
                .await;
        }
        let capability_generation = snapshot.capability_generation;
        let Some(store) = self.checkpoint_store() else {
            self.state.checkpoint_debt = prior_debt;
            self.state.required_sequence = prior_required_sequence;
            self.state.checkpoint_write_failed = true;
            let error = Self::terminal_store_missing_error();
            self.emit_checkpoint_write_failed(error.to_string()).await;
            return self
                .fail_terminal_commit(intent, task_id, prepared, reply, error)
                .await;
        };
        let in_flight_handle = tokio::spawn(async move {
            store
                .write_runtime_checkpoint(&snapshot)
                .await
                .map(|stored| (sequence, stored))
        });
        let acked = match in_flight_handle.await {
            Ok(result) => result,
            Err(join_error) => Err(AgentError::InvalidRequest(format!(
                "checkpoint write task failed: {join_error}"
            ))),
        };
        match acked {
            Ok((acked_sequence, stored)) => {
                self.state.checkpoint_write_failed = false;
                self.state.durable_sequence =
                    Some(self.state.durable_sequence.unwrap_or(0).max(acked_sequence));
                let _ = self
                    .core
                    .emit_event(RuntimeEvent::CheckpointDurable {
                        bytes: stored.bytes,
                        artifact: stored.artifact,
                        revision: anchor,
                        checksum: stored.checksum,
                        sequence: acked_sequence,
                        capability_generation,
                    })
                    .await;
                let result = self
                    .commit_task_completion_tail(
                        intent,
                        txn,
                        task_id,
                        anchor_revision,
                        event_summary,
                        prepared,
                        next_focus_revision,
                        artifacts,
                        final_output_digest,
                        Some(acked_sequence),
                    )
                    .await;
                if let Some(reply) = reply {
                    self.settle_operator_completion_reply(reply, result);
                    return Ok(());
                }
                result
            }
            Err(error) => {
                self.state.checkpoint_debt = prior_debt;
                self.state.required_sequence = prior_required_sequence;
                self.emit_checkpoint_write_failed(error.to_string()).await;
                let error = AgentError::Storage(format!(
                    "the terminal checkpoint never landed durably ({error}); the task stays \
                     completion-pending and the completion intent stays retryable"
                ));
                self.fail_terminal_commit(intent, task_id, prepared, reply, error)
                    .await
            }
        }
    }

    /// The parked terminal transaction's failure path: roll the prepared
    /// context back (the freeze never landed), settle the reply, and — for
    /// a model proposal — project the bounded retryable failure onto the
    /// still-live task, exactly like the direct path does.
    #[allow(clippy::too_many_arguments)]
    async fn fail_terminal_commit(
        &mut self,
        intent: CompletionIntent,
        task_id: TaskId,
        prepared: crate::services::PreparedTaskCompletion,
        reply: Option<crate::actor::Reply<AgentResult<()>>>,
        error: AgentError,
    ) -> AgentResult<()> {
        let error = match self.services.rollback_task_completion(prepared).await {
            Ok(()) => error,
            Err(rollback_error) => self.context_transition_failed(rollback_error),
        };
        if intent == CompletionIntent::ModelProposal {
            self.record_completion_commit_failure(task_id, &error).await;
        }
        if let Some(reply) = reply {
            let _ = reply.send(Err(error));
            return Ok(());
        }
        Err(error)
    }

    /// The terminal commit's post-freeze tail: the no-store warning, the
    /// infallible actor assignments, the durable TaskCompleted barrier, and
    /// the completion storage boundary as a spawned operation (EXEC-7).
    #[allow(clippy::too_many_arguments)]
    async fn commit_task_completion_tail(
        &mut self,
        intent: CompletionIntent,
        txn: crate::task::TaskTxn,
        task_id: TaskId,
        anchor_revision: u64,
        event_summary: String,
        prepared: crate::services::PreparedTaskCompletion,
        next_focus_revision: u64,
        artifacts: Vec<String>,
        final_output_digest: Option<String>,
        checkpoint_sequence: Option<u64>,
    ) -> AgentResult<()> {
        if checkpoint_sequence.is_none() {
            let _ = self
                .core
                .emit_warning(
                    "task completed in a composition with no checkpoint store; it is not \
                     resumable by design"
                        .to_string(),
                )
                .await;
        }
        let _ = intent;
        // PHASE Q — the terminal checkpoint authorizes only infallible actor
        // assignments. The context plane is already exactly the one frozen
        // above; publishing its audit and the task outcome happens as one
        // explicit durable event transaction.
        let report = prepared.report;
        self.state.tasks.commit(txn);
        self.state.task_id = None;
        self.state.last_assistant_artifact = None;
        self.state.focus_revision = next_focus_revision;
        let mut terminal_events = vec![RuntimeEvent::TaskCompleted {
            task_id,
            anchor_revision,
            summary: event_summary,
            artifacts,
            final_output_digest,
        }];
        terminal_events.extend(context_maintenance_events(
            ContextMaintenanceTrigger::TaskCompleted,
            report,
        ));
        terminal_events.push(RuntimeEvent::RuntimeCommitBarrier {
            kind: RuntimeCommitKind::TaskCompletion,
            checkpoint_sequence,
            turn: None,
        });
        if let Err(error) = self.core.emit_events_durable(terminal_events).await {
            return Err(self.audit_gap_after_commit(error).await);
        }
        if let Err(error) = self.reconcile_input_checkpoint().await {
            return Err(self.audit_gap_after_commit(error).await);
        }
        self.retire_completed_autonomous_budgets();
        // LONG-TASK advisory: account closure against the opportunity
        // lifecycle. The key repeats the last offered key when the offer's
        // basis survived to the commit; empty rows mean an explicit path.
        if self.services.project_completion_opportunity() {
            let key = self
                .state
                .tasks
                .get(task_id)
                .and_then(|task| task.resume.last_offered_opportunity.clone())
                .unwrap_or_default();
            let _ = self
                .core
                .emit_event(RuntimeEvent::CompletionOpportunity {
                    disposition: CompletionOpportunityDisposition::Completed,
                    task_id,
                    key,
                    anchor_revision,
                    reason: "typed completion record committed".into(),
                })
                .await;
        }
        // 完成边界前的根声明投影：完成任务后 active 通常已切换/清空，
        // 强制推送当前（或空）根集，声明不再保护已完成任务的工作集。
        // EXEC-7 (R2-08): the post-commit boundary (full GC + retained-root
        // enumeration + storage GC) runs as a spawned operation. Landed
        // physical deletes are durable facts; failures are events and never
        // roll the committed outcome back.
        self.begin_completion_boundary().await;
        Ok(())
    }

    /// When the model stops calling tools, the turn's tool observations
    /// become the long-term record, then the final assistant message. Each
    /// observation is tagged with the tool scope that produced it. Context
    /// directives were already executed at operation-commit time (see
    /// `execute_directive`), so finalization only persists observations.
    ///
    /// Finalization is a commit: every mandatory state write (observation
    /// ingest, the maintenance passes, GC and their journal events) must
    /// succeed before the turn is `Committed` and `TurnCompleted` is
    /// emitted. On the first failure the commit aborts — later writes would
    /// build on a state that is already inconsistent — and the runtime
    /// journals `TurnCommitFailed` (naming the phase) plus
    /// `RecoveryRequired` instead of pretending the turn completed.
    pub(super) async fn finalize_turn(
        &mut self,
        content: String,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        if let Some(turn) = self.state.turn.as_ref()
            && let Some(task) = self.state.task_id.and_then(|id| self.state.tasks.get(id))
            && turn.execution.carried_reads != task.resume.carried_reads
        {
            // Model preparation already ingested the reads. Capture both
            // planes at the segment boundary, not after each observation.
            self.accrue_checkpoint_debt(
                crate::checkpoint::CheckpointDebtReason::ReadWindowsChanged,
            );
        }
        // Segment boundary: flush any accrued debt here too, so a failed
        // background write retries at the next turn end even when the
        // closing round had no tool batch.
        self.safe_point_resume_commit().await;
        // LONG-TASK advisory: the turn's final decision ended without a
        // completion proposal, so an outstanding lease is spent as ignored.
        // A pending proposal skips this — Called/Refused own the outcome.
        if self.state.turn.as_ref().is_some_and(|turn| {
            turn.opportunity_lease.is_some() && turn.pending_completion.is_none()
        }) && let Some(task_id) = self.state.tasks.active()
            && let Some(turn) = self.state.turn.as_mut()
        {
            let key = turn.opportunity_lease.take().unwrap_or_default();
            let _ = self
                .core
                .emit_event(RuntimeEvent::CompletionOpportunity {
                    disposition: CompletionOpportunityDisposition::Ignored,
                    task_id,
                    key,
                    anchor_revision: turn.execution.anchor_revision,
                    reason: "final decision ended without calling".into(),
                })
                .await;
        }
        // Turn-end barrier: a resume checkpoint still in flight must land
        // (and publish its outcome) before the durable TurnCompleted
        // event, so the JSONL order proves resume-before-completion. A
        // failure is already published as CheckpointWriteFailed; the turn
        // still completes and nothing claims resumability from it.
        //
        // EXEC-7 (R2-08): when the safe point's checkpoint maintenance is
        // still parked as a spawned prepare, the remaining commit tail parks
        // behind it (resumed by the relay completion) instead of blocking
        // the actor's command branch on the engine. The deferred path skips
        // the immediate debt re-capture below — debt accrued after the
        // freeze stays live for the next settled batch, exactly like any
        // post-freeze accrual.
        if self.state.checkpoint_prepare.is_some()
            && self.state.gc_work.is_none()
            && self
                .relay_parked_checkpoint_prepare(content.clone(), op_tx)
                .await
        {
            return;
        }
        if self.await_pending_checkpoint().await.is_ok() && !self.state.checkpoint_debt.is_empty() {
            // Barrier exit must prove no uncaptured debt remains — not
            // merely that the current JoinHandle ended. Debt accrued while
            // the frozen write was in flight (the safe point above
            // returned early without freezing) gets one final capture
            // here. A failed barrier write keeps its debt restored and
            // fenced for the next settled batch's retry; this re-capture
            // deliberately does not inline-retry a failure.
            self.safe_point_resume_commit().await;
            let _ = self.await_pending_checkpoint().await;
        }
        self.finalize_turn_tail(content, op_tx).await;
    }

    /// EXEC-7 (R2-08): the explicit collect's audit, resumed when the
    /// spawned pass returns. A failed explicit collect is not silent: the
    /// model asked for a pass and the engine refused it.
    pub(super) async fn finish_explicit_collect(
        &mut self,
        report: AgentResult<agent_contracts::ContextGcReport>,
    ) {
        match report {
            Ok(report) => {
                if let Err(error) = self
                    .core
                    .emit_event(RuntimeEvent::ContextGc { report })
                    .await
                {
                    // The GC state change landed but its audit event did
                    // not: surface it instead of letting the state
                    // silently outrun its journal event.
                    let _ = self
                        .core
                        .emit_event(RuntimeEvent::Error {
                            message: error.to_string(),
                        })
                        .await;
                }
            }
            Err(error) => {
                let _ = self
                    .core
                    .emit_event(RuntimeEvent::Error {
                        message: error.to_string(),
                    })
                    .await;
            }
        }
    }

    /// EXEC-7: the turn-commit tail after the turn-end checkpoint barrier —
    /// evidence persistence, the durable TurnCompleted barrier, the resume
    /// install, and any parked completion proposal. Runs either inline after
    /// the barrier or resumed from the safe-point prepare's relay.
    pub(super) async fn finalize_turn_tail(
        &mut self,
        content: String,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        if self.yield_to_steering(0, op_tx).await {
            return;
        }
        // The deferred turn-end barrier: the prepare already landed and put
        // the write in flight — wait for its durable acknowledgement here so
        // the JSONL order still proves resume-before-TurnCompleted. This
        // waits on the store write (bounded), not on the engine.
        if self.await_pending_checkpoint().await.is_ok() && !self.state.checkpoint_debt.is_empty() {
            self.safe_point_resume_commit().await;
            let _ = self.await_pending_checkpoint().await;
        }
        if let Some(turn) = self.state.turn.as_mut() {
            turn.turn_state = TurnState::ModelFinished;
        }
        let mut ingested = false;
        if let Some(turn) = self.state.turn.as_mut() {
            for step in turn
                .turn_frame
                .steps
                .iter()
                .skip(turn.context_ingested_steps)
            {
                let TurnFrameStep::ToolResult {
                    output,
                    scope_id,
                    disposition,
                    facts,
                } = step
                else {
                    continue;
                };
                // Transient results (context search/inspect/fetch) stay out
                // of the long-term context: reading evidence must not
                // duplicate it under a new observation id. The engine
                // already stamped access on the read itself.
                if *disposition != ToolResultDisposition::PersistObservation {
                    continue;
                }
                if let Err(error) = self
                    .services
                    .context_ingest(ContextIngress::ToolObservation {
                        output: output.clone(),
                        scope_id: *scope_id,
                        facts: facts.clone(),
                    })
                    .await
                {
                    return self
                        .commit_failed(TurnCommitPhase::ToolObservationIngest, error)
                        .await;
                }
                ingested = true;
            }
        }
        if let Some(turn) = self.state.turn.as_mut() {
            turn.turn_state = TurnState::Committing;
        }
        if ingested
            || self
                .state
                .turn
                .as_ref()
                .is_some_and(|turn| turn.context_ingested_steps > 0)
        {
            self.spawn_maintenance(
                maintenance::MaintenanceContinuation::AfterTool { content },
                op_tx,
            );
        } else {
            self.finalize_assistant_message(content, op_tx).await;
        }
    }

    pub(super) async fn finalize_assistant_message(
        &mut self,
        content: String,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        if Box::pin(self.stop_publication_if_evidence_unconfirmed()).await {
            return;
        }
        if Box::pin(self.check_handoff_claim(&content, None)).await {
            return;
        }
        let assistant_evidence_identity = self
            .state
            .task_id
            .zip(self.state.turn.as_ref().map(|turn| turn.turn_id));
        let mut pending_assistant_evidence = None;
        // Raw-evidence retention: the exact final assistant response is
        // persisted in full *before* the bounded ContextItem is built, so
        // the raw output survives ContextItem truncation and stays
        // recoverable even when the engine's copy was capped. The artifact
        // name embeds a fresh uuid, so sibling responses never overwrite
        // each other. A failure here aborts the commit exactly like any
        // other mandatory state write.
        if let Some(workspace) = self.services.artifact_workspace() {
            use tokio::io::AsyncWriteExt;
            let mut draft = match workspace
                .create_artifact(self.core.run_id(), "assistant-response", "txt")
                .await
            {
                Ok(draft) => draft,
                Err(error) => {
                    return self
                        .commit_failed(TurnCommitPhase::AssistantMessageArtifact, error)
                        .await;
                }
            };
            if let Err(error) = draft.write_all(content.as_bytes()).await {
                return self
                    .commit_failed(
                        TurnCommitPhase::AssistantMessageArtifact,
                        AgentError::Io(format!("write assistant-response artifact: {error}")),
                    )
                    .await;
            }
            let artifact_ref = match workspace.seal_artifact(draft).await {
                Ok(reference) => reference,
                Err(error) => {
                    return self
                        .commit_failed(TurnCommitPhase::AssistantMessageArtifact, error)
                        .await;
                }
            };
            if let Some((task_id, turn_id)) = assistant_evidence_identity {
                pending_assistant_evidence = Some(AssistantArtifactEvidence {
                    task_id,
                    turn_id,
                    reference: artifact_ref,
                });
            }
        }
        if let Err(error) = self
            .services
            .context_ingest(ContextIngress::AssistantMessage {
                content: content.clone(),
            })
            .await
        {
            return self
                .commit_failed(TurnCommitPhase::AssistantMessageIngest, error)
                .await;
        }
        let nonempty = !content.trim().is_empty();
        if let Err(error) = self
            .core
            .emit_event(RuntimeEvent::AssistantMessage { content })
            .await
        {
            return self
                .commit_failed(TurnCommitPhase::AssistantMessageEvent, error)
                .await;
        }
        if let Some(turn) = self.state.turn.as_mut() {
            turn.nonempty_reply_emitted = nonempty;
        }
        self.spawn_maintenance(
            maintenance::MaintenanceContinuation::AfterModel {
                evidence: pending_assistant_evidence,
            },
            op_tx,
        );
    }

    pub(super) async fn finalize_after_model(
        &mut self,
        pending_assistant_evidence: Option<AssistantArtifactEvidence>,
    ) {
        // Turn boundary: the full GC pass compacts what the per-event
        // residency machine demoted. Eviction is reversible, and the report
        // explains every eviction and reactivation. Push TaskProgress
        // checked paths first so covered file bodies stay Warm/Stored.
        // EXEC-7 (R2-08): the full pass runs as a spawned boundary
        // operation, so a slow engine no longer occupies the actor's
        // command branch — cancel/stop/status stay live while it waits.
        // The commit tail resumes from the completion; a cancelled pass
        // dies with the turn (it never committed, so there is nothing to
        // roll back).
        self.begin_turn_final_gc(pending_assistant_evidence).await;
    }

    /// EXEC-7 (R2-08): the turn-final commit tail, resumed when the spawned
    /// full GC pass returns its report.
    pub(super) async fn finish_turn_final_gc(
        &mut self,
        report: AgentResult<agent_contracts::ContextGcReport>,
        pending_assistant_evidence: Option<AssistantArtifactEvidence>,
    ) {
        let report = match report {
            Ok(report) => report,
            Err(error) => {
                return self.commit_failed(TurnCommitPhase::Gc, error).await;
            }
        };
        // CTX-8 接线 (R3-08): remember what the pass said about the store.
        self.state.store_backpressure = Some(crate::work::StoreBackpressure {
            active: report.externalize_backpressure,
            externalize_deferred: report.externalize_deferred,
            store_io_failures: report.store_io_failures,
        });
        if let Err(error) = self
            .core
            .emit_event(RuntimeEvent::ContextGc { report })
            .await
        {
            return self.commit_failed(TurnCommitPhase::GcEvent, error).await;
        }
        // 输入记录的 Consumed/Archived 必须在显式提交屏障之前入账，
        // 这样同一次 flush 覆盖它们。
        self.emit_input_consumed().await;
        if let Some(applied) = self
            .state
            .turn
            .as_ref()
            .and_then(|turn| turn.applied_input.clone())
        {
            self.emit_input_archived(applied).await;
        }
        // The lifecycle event and its explicit commit marker share one
        // durable batch. Replay keys off the marker, while subscribers see
        // neither member until all mandatory writes and both events have
        // crossed the same flush barrier.
        //
        // Durability acceptance kill point: die before the batch is durable
        // so the finished turn is an uncommitted suffix on disk.
        crate::crash::failpoint("turn-before-commit-barrier");
        if let Err(error) = self
            .core
            .emit_events_durable(vec![
                RuntimeEvent::TurnCompleted,
                RuntimeEvent::RuntimeCommitBarrier {
                    kind: RuntimeCommitKind::Turn,
                    checkpoint_sequence: None,
                    turn: self.state.task_id.zip(self.state.turn.as_ref()).map(
                        |(task_id, turn)| agent_contracts::TurnCommitIdentity {
                            task_id,
                            turn_id: turn.turn_id,
                        },
                    ),
                },
            ])
            .await
        {
            return self
                .commit_failed(TurnCommitPhase::TurnCompletedEvent, error)
                .await;
        }
        let workspace_observation_changed = self
            .state
            .turn
            .as_ref()
            .is_some_and(|turn| turn.workspace_observation.is_some());
        if let Some(turn) = self.state.turn.as_mut() {
            turn.turn_state = TurnState::Committed;
            turn.record_route_after_commit(self.state.task_id);
            // Compare entry-to-entry samples. A failed/cancelled turn never
            // advances the cursor, even if its evidence was checkpointed.
            turn.execution.workspace_baseline = turn
                .workspace_observation
                .take()
                .and_then(|observation| observation.next);
            if self.services.committed_reply_history
                && turn.nonempty_reply_emitted
                && let Some(task_id) = self.state.task_id
                && let Some(applied) = turn.applied_input.as_ref()
                && let Some(directive) = self
                    .state
                    .tasks
                    .get_mut(task_id)
                    .and_then(|task| task.current_directive.as_mut())
            {
                directive.record_reply(
                    task_id,
                    turn.turn_id,
                    applied,
                    &turn.turn_frame.user_message,
                );
            }
            if let Some(views) = turn.staged_investigations.take() {
                turn.execution.investigations = views;
            }
            // Publish observation attribution only after the durable turn barrier.
            turn.execution.answered_reads = self
                .state
                .task_id
                .filter(|_| self.services.direction_history)
                .and_then(|id| self.state.tasks.get(id))
                .and_then(|task| super::direction_history::capture(turn, task));
        }
        if let Some(turn) = self.state.turn.as_ref()
            && let Some(task_id) = self.state.task_id
        {
            self.state
                .tasks
                .install_resume(task_id, turn.execution.clone());
            if workspace_observation_changed && self.checkpoint_store().is_some() {
                self.accrue_checkpoint_debt(
                    crate::checkpoint::CheckpointDebtReason::WorkspaceObservationChanged,
                );
                crate::crash::failpoint("turn-after-commit-before-observation-checkpoint");
                self.safe_point_resume_commit().await;
            }
        }
        // Publish the evidence locator only after the same durable barrier as
        // the turn. A failed commit must not leave a later `/done` pointing
        // at output from a turn the runtime never declared committed.
        self.state.last_assistant_artifact = pending_assistant_evidence;
        // A `task.complete` proposal must run at the safe point — after the
        // turn is durably committed and no operation is in flight — through
        // the same commit transaction as `/done`. A completion failure here
        // is surfaced, never allowed to undo the committed turn.
        let pending_completion = self
            .state
            .turn
            .as_ref()
            .and_then(|turn| turn.pending_completion.clone());
        self.state.turn = None;
        if let Some(proposal) = pending_completion
            && self
                .state
                .tasks
                .active()
                .is_none_or(|task| !self.state.inbox.paused(task))
        {
            match self.settle_rejected_steering().await {
                Ok(false) => {
                    if self.process_pending_completion(proposal).await {
                        // The terminal transaction resumes the input drain.
                        return;
                    }
                }
                Ok(true) => {}
                Err(_) => return,
            }
        }
        if self.state.durable_turn_admission
            && self
                .state
                .tasks
                .active()
                .is_some_and(|task| self.state.autonomous_budgets.contains_key(&task))
        {
            self.accrue_checkpoint_debt(
                crate::checkpoint::CheckpointDebtReason::CommittedAutonomousTurn,
            );
            self.safe_point_resume_commit().await;
        }
        // EXEC-7: this tail may have resumed from the boundary lane — the
        // queued-input drain that used to follow finalize inline runs here,
        // on the actor's own operation channel.
        if let Some(op_tx) = self.op_tx() {
            self.drain_queued_user_input(&op_tx).await;
        }
    }

    /// Run a deferred structured completion proposal after the turn
    /// committed. This is the model-side `task.complete` path: the proposal
    /// becomes the active task's typed CompletionRecord. No active task
    /// (suspended/completed meanwhile) drops the proposal with a warning —
    /// it never fails the already-committed turn.
    /// Returns true when the terminal transaction parked behind the spawned
    /// checkpoint maintenance — the caller must defer any follow-up work
    /// (the queued-input drain) to the terminal resume.
    pub(super) async fn process_pending_completion(
        &mut self,
        proposal: CompletionProposal,
    ) -> bool {
        // Completion waits for its in-flight resume write; a failed one
        // surfaces as CheckpointWriteFailed and never claims resumability.
        let _ = self.await_pending_checkpoint().await;
        if self.state.tasks.active().is_none() {
            let _ = self
                .core
                .emit_warning("completion proposal dropped: no active task".to_string())
                .await;
            return false;
        }
        let task_id = self
            .state
            .tasks
            .active()
            .expect("active task checked above");
        let result = match self.next_focus_revision() {
            Ok(next_focus_revision) => {
                match self
                    .commit_completion(
                        CompletionIntent::ModelProposal,
                        proposal.summary,
                        proposal.artifacts,
                        next_focus_revision,
                        None,
                    )
                    .await
                {
                    // The resume owns the rest, including the typed failure
                    // projection onto the still-live task and the queued-input
                    // drain.
                    CompletionCommitOutcome::Parked => return true,
                    CompletionCommitOutcome::Settled(result, _) => result,
                }
            }
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            self.record_completion_commit_failure(task_id, &error).await;
        }
        false
    }

    /// Persist and project a deferred completion failure onto the still-live
    /// task. The accepted operation never masquerades as completed, and the
    /// next model decision receives one bounded runtime fact instead of
    /// relying on a warning that disappears with the previous turn.
    async fn record_completion_commit_failure(&mut self, task_id: TaskId, error: &AgentError) {
        // An audit-batch failure happens after the terminal checkpoint and
        // infallible TaskManager commit. That outcome is already Completed
        // and recovery-fenced; projecting it as a retryable pending proposal
        // would create false active-task debt that no task can settle.
        if self.state.tasks.completion_of(task_id).is_some()
            || self.state.tasks.active() != Some(task_id)
        {
            let _ = self
                .core
                .emit_warning(format!(
                    "task {task_id} completed, but terminal audit publication failed: {error}"
                ))
                .await;
            return;
        }
        let reason = bounded_preview(
            &error.to_string(),
            agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS,
        );
        if let Some(task) = self.state.tasks.get_mut(task_id) {
            task.resume.record_completion_commit_failure(&reason);
            self.accrue_checkpoint_debt(
                crate::checkpoint::CheckpointDebtReason::CompletionCommitFailed,
            );
        }
        let _ = self
            .core
            .emit_event(RuntimeEvent::CompletionCommitFailed {
                task_id,
                retryable: !matches!(error, AgentError::RecoveryRequired(_)),
                reason: reason.clone(),
            })
            .await;
        self.safe_point_resume_commit().await;
        // Same barrier policy as turn finalization: the pending write must
        // drain before this path ends. Debt frozen out from under that write
        // — the CompletionCommitFailed reason itself when the safe point
        // above returned early — gets one final capture so the barrier
        // leaves nothing uncaptured. A failed write keeps its debt restored
        // and fenced for the next settled batch's retry; this re-capture
        // deliberately does not inline-retry a failure.
        if self.await_pending_checkpoint().await.is_ok() && !self.state.checkpoint_debt.is_empty() {
            self.safe_point_resume_commit().await;
            let _ = self.await_pending_checkpoint().await;
        }
        let _ = self
            .core
            .emit_warning(format!("completion proposal failed: {reason}"))
            .await;
    }

    /// Abort the turn commit: journal the failed phase and the recovery
    /// requirement, then drop the turn frame. No further mandatory writes
    /// happen after a failure — they would build on a state that is already
    /// inconsistent.
    pub(super) async fn commit_failed(&mut self, phase: TurnCommitPhase, error: AgentError) {
        // A failed mandatory turn write means the runtime can no longer
        // prove that context, the event trace and the caller-visible turn
        // outcome describe the same state. Publishing RecoveryRequired is
        // not itself a fence: persist the poisoned state so every later
        // mutation is rejected until a known-good full restore succeeds.
        self.state.recovery_required = true;
        let _ = self
            .core
            .emit_event(RuntimeEvent::TurnCommitFailed {
                phase: phase.as_str().into(),
                message: error.to_string(),
            })
            .await;
        let _ = self.core.emit_event(RuntimeEvent::RecoveryRequired).await;
        self.state.turn = None;
    }

    /// Abort a model-round preparation on an engine/journal fault: same
    /// doctrine as `commit_failed`, one step earlier in the round. The
    /// failed phase is journaled durably, mutation is fenced until a
    /// known-good restore, the applied input is settled so it cannot dangle
    /// at Applied, and the turn frame is dropped.
    pub(super) async fn fail_round_preparation(&mut self, phase: &'static str, error: AgentError) {
        self.state.recovery_required = true;
        let _ = self
            .core
            .emit_event(RuntimeEvent::TurnCommitFailed {
                phase: phase.into(),
                message: error.to_string(),
            })
            .await;
        let _ = self.core.emit_event(RuntimeEvent::RecoveryRequired).await;
        self.settle_aborted_turn().await;
    }

    /// Close the tool scopes this turn still owes a close for. Called
    /// before each model round (drains the exactly-once queue) and on
    /// cancellation, which additionally closes the in-flight operation's
    /// scope — its result will never land to enqueue itself.
    pub(super) async fn close_tool_frames(&mut self) -> AgentResult<()> {
        self.close_tool_scopes(false).await
    }

    /// Shared body: drain `pending_scope_closes`, optionally adding the
    /// in-flight op's scope. Already-closed ids are engine-side no-ops.
    pub(super) async fn close_tool_scopes(&mut self, include_in_flight: bool) -> AgentResult<()> {
        let mut scope_ids: Vec<ScopeId> = Vec::new();
        if let Some(turn) = self.state.turn.as_mut() {
            while let Some(scope_id) = turn.pending_scope_closes.pop_front() {
                scope_ids.push(scope_id);
            }
            if include_in_flight
                && let Some(op) = turn.op.as_ref()
                && let Some(id) = op.scope_id
            {
                scope_ids.push(id);
            }
        }
        scope_ids.sort_unstable_by_key(|scope_id| scope_id.to_string());
        scope_ids.dedup();
        let total_deadline = tokio::time::Instant::now() + TOOL_SCOPE_CLOSE_TOTAL_TIMEOUT;
        for scope_id in scope_ids {
            let remaining = total_deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(AgentError::RecoveryRequired(
                    "tool-scope cleanup exceeded its total deadline".into(),
                ));
            }
            let timeout = remaining.min(TOOL_SCOPE_CLOSE_TIMEOUT);
            match tokio::time::timeout(timeout, self.services.context_close_scope(scope_id)).await {
                Err(_) => {
                    return Err(AgentError::RecoveryRequired(format!(
                        "closing tool scope {scope_id} exceeded the {timeout:?} deadline"
                    )));
                }
                Ok(result) => match result {
                    Ok(transitions) => {
                        // The close is an auditable result: publish the
                        // lifecycle transitions it produced (a tool frame's
                        // durable outcomes promoted out of the frame). An empty
                        // transition list is a no-op close — nothing to report.
                        if !transitions.is_empty() {
                            let _ = self
                                .core
                                .emit_event(RuntimeEvent::ToolScopeClosed {
                                    scope_id,
                                    transitions,
                                })
                                .await;
                        }
                    }
                    Err(error) => {
                        return Err(AgentError::RecoveryRequired(format!(
                            "closing tool scope {scope_id} failed: {error}"
                        )));
                    }
                },
            }
        }
        Ok(())
    }

    /// Cancellation revokes unfinished work, not results that Core already
    /// accepted. Preserve the settled prefix before dropping its TurnFrame.
    /// Normal finalization marks Committing only AFTER every persistable
    /// observation was ingested, so cancellation during its later GC must
    /// not ingest those observations twice. Failed/partial preservation is
    /// recovery-required; it is never retried as a successful cancellation.
    async fn preserve_cancelled_tool_observations(&mut self) -> AgentResult<()> {
        let Some(turn) = self.state.turn.as_ref() else {
            return Ok(());
        };
        if matches!(
            turn.turn_state,
            TurnState::Committing | TurnState::Committed
        ) {
            return Ok(());
        }
        let observations: Vec<ContextIngress> = turn
            .turn_frame
            .steps
            .iter()
            .skip(turn.context_ingested_steps)
            .filter_map(|step| match step {
                TurnFrameStep::ToolResult {
                    output,
                    scope_id,
                    disposition: ToolResultDisposition::PersistObservation,
                    facts,
                } => Some(ContextIngress::ToolObservation {
                    output: output.clone(),
                    scope_id: *scope_id,
                    facts: facts.clone(),
                }),
                _ => None,
            })
            .collect();
        if observations.is_empty() {
            return Ok(());
        }
        let context = self.services.context_engine();
        let mut task = tokio::spawn(async move {
            for observation in observations {
                context.ingest(observation).await?;
            }
            AgentResult::Ok(())
        });
        let result = match tokio::time::timeout(TOOL_SCOPE_CLOSE_TOTAL_TIMEOUT, &mut task).await {
            Ok(Ok(result)) => result,
            Ok(Err(error)) => Err(AgentError::RecoveryRequired(format!(
                "cancelled-turn observation preservation failed: {error}"
            ))),
            Err(_) => {
                task.abort();
                let joined = tokio::time::timeout(TOOL_SCOPE_CLOSE_TIMEOUT, task).await;
                let cleanup = if matches!(joined, Ok(Err(ref error)) if error.is_cancelled()) {
                    "ingest aborted and joined"
                } else {
                    "ingest cleanup could not be confirmed"
                };
                Err(AgentError::RecoveryRequired(format!(
                    "cancelled-turn observation preservation exceeded its total deadline; {cleanup}"
                )))
            }
        };
        if let Err(error) = result {
            let reason =
                format!("cannot retain accepted tool results during cancellation: {error}");
            self.commit_failed(
                TurnCommitPhase::ToolObservationIngest,
                AgentError::RecoveryRequired(reason.clone()),
            )
            .await;
            return Err(AgentError::RecoveryRequired(reason));
        }
        if let Some(turn) = self.state.turn.as_mut() {
            turn.turn_state = TurnState::Committing;
        }
        Ok(())
    }

    /// Cancel the active turn and durably publish its distinct terminal
    /// state. Cancellation is effective before the barrier (the operation
    /// is fenced and its late completion is stale), but a failed barrier
    /// returns `RecoveryRequired` and poisons ordinary mutation rather than
    /// pretending the cancellation was durably acknowledged.
    /// CORE-4: an in-flight model round died with the turn. Its usage is
    /// genuinely unknown — the provider may still bill for work the abort
    /// cut short — so the account carries an explicit `unknown` row instead
    /// of a silent zero. COST-7 (R2-11): the same holds for an in-flight
    /// MAINTENANCE op — the compactor call it may have been running is a
    /// real cost center of its own, so its unknown row names the
    /// maintenance lane. Every other cancellation shape (tool in flight,
    /// idle turn) already committed its rounds. W4 (V7): when the round
    /// settled its known usage BEFORE this barrier (the self-cancelled
    /// outcome path), that row stands and no unknown row is layered on top.
    async fn emit_cancelled_usage_row(
        &mut self,
        cleanup_kind: Option<OpKind>,
        operation_id: Option<OperationId>,
    ) -> AgentResult<()> {
        if let Some(operation_id) = operation_id
            && self.usage_already_accounted(operation_id)
        {
            return Ok(());
        }
        let role = match cleanup_kind {
            Some(OpKind::Model) => {
                self.model_call_role(operation_id.expect("model has an identity"))
            }
            Some(OpKind::Maintenance) => agent_contracts::ModelCallRole::Maintenance,
            _ => return Ok(()),
        };
        let operation_id = operation_id.expect("model and maintenance operations have identities");
        if let Err(error) = self
            .record_model_usage(
                operation_id,
                role,
                &agent_contracts::ModelUsage::default(),
                false,
            )
            .await
        {
            let reason = format!("cancelled operation {operation_id} usage audit failed: {error}");
            self.require_effect_recovery(reason.clone()).await;
            return Err(AgentError::RecoveryRequired(reason));
        }
        Ok(())
    }

    /// COST-7 (R2-11): remember that this operation's cost is already in
    /// the account, so a later stale/duplicate completion of the same
    /// operation cannot supplement the same cost twice.
    pub(super) fn mark_usage_accounted(&mut self, operation_id: OperationId) {
        let queue = &mut self.state.usage_accounted_ops;
        if queue.contains(&operation_id) {
            return;
        }
        queue.push_back(operation_id);
        while queue.len() > MAX_USAGE_ACCOUNTED_OPS {
            queue.pop_front();
        }
    }

    /// COST-7 (R2-11): true when this operation's cost was already accounted
    /// (cancel-time unknown row or an earlier supplement).
    pub(super) fn usage_already_accounted(&self, operation_id: OperationId) -> bool {
        self.state.usage_accounted_ops.contains(&operation_id)
    }

    /// COST-7 (R2-11) + R2: remember that NO further usage evidence may be
    /// added for this operation — either a real value is already booked, or
    /// the cancellation's unknown placeholder has already been improved once.
    /// A placeholder written by `emit_cancelled_usage_row` deliberately does
    /// NOT mark this, so exactly one late result can still supply the real
    /// counters; every booking path does, so a duplicate arrival cannot add a
    /// second row.
    pub(super) fn mark_usage_settled(&mut self, operation_id: OperationId) {
        let queue = &mut self.state.usage_supplemented_ops;
        if queue.contains(&operation_id) {
            return;
        }
        queue.push_back(operation_id);
        while queue.len() > MAX_USAGE_ACCOUNTED_OPS {
            queue.pop_front();
        }
    }

    /// R2: true when no further usage evidence may be added for this
    /// operation. Distinct from `usage_already_accounted`, which is also true
    /// for a cancel-time unknown placeholder that is still improvable.
    pub(super) fn usage_settled(&self, operation_id: OperationId) -> bool {
        self.state.usage_supplemented_ops.contains(&operation_id)
    }

    pub(super) fn note_usage_audit_failure(&mut self, operation_id: OperationId) {
        if self.state.usage_audit_failures.contains(&operation_id) {
            return;
        }
        if self.state.usage_audit_failures.len() < MAX_USAGE_ACCOUNTED_OPS {
            self.state.usage_audit_failures.push(operation_id);
        } else {
            self.state.usage_audit_overflow = true;
        }
    }

    /// Publish through Core before advancing the local accounting fence.
    /// A late reported observation can reconcile a failed unknown write.
    pub(super) async fn record_model_usage(
        &mut self,
        operation_id: OperationId,
        role: agent_contracts::ModelCallRole,
        usage: &agent_contracts::ModelUsage,
        settled: bool,
    ) -> AgentResult<()> {
        if self.usage_settled(operation_id)
            || !settled && self.usage_already_accounted(operation_id)
        {
            return Ok(());
        }
        if self.state.usage_audit_failures.contains(&operation_id) && !usage.has_any_reported() {
            return Err(AgentError::RecoveryRequired(
                "usage audit remains unresolved for this operation".into(),
            ));
        }
        // The exact pending dispatch is the settlement authority. Role is
        // an accounting label and does not confer or bar settlement.
        let durable_task = (settled
            && usage.covers_dispatch()
            && usage
                .attempt_accounting
                .as_ref()
                .is_none_or(|trace| trace.operation_id == operation_id))
        .then(|| self.pending_durable_autonomous_dispatch(operation_id))
        .flatten();
        let event = RuntimeEvent::ModelUsed {
            input_tokens: usage.input_tokens.unwrap_or(0),
            output_tokens: usage.output_tokens.unwrap_or(0),
            cached_input_tokens: usage.cached_input_tokens.unwrap_or(0),
            attempts: if settled && usage.attempt_accounting.is_none() {
                usage.attempts.max(1)
            } else {
                usage.attempts
            },
            retries: usage.retries,
            usage_identity: usage.usage_identity(),
            role,
            usage: Some(usage.clone()),
        };
        let (result, durable_task) = match durable_task {
            Some((task_id, accounted)) => (
                self.core.emit_events_durable(vec![event, accounted]).await,
                Some(task_id),
            ),
            None => (self.core.emit_event(event).await, None),
        };
        if let Err(error) = result {
            self.note_usage_audit_failure(operation_id);
            return Err(error);
        }
        self.state
            .usage_audit_failures
            .retain(|failed| *failed != operation_id);
        self.mark_usage_accounted(operation_id);
        if settled {
            self.mark_usage_settled(operation_id);
        }
        // The Core event is already booked. A failure publishing the
        // handoff receipt must leave it booked so late evidence cannot
        // create another usage row for the same operation.
        if let Some(task_id) = durable_task {
            crate::crash::failpoint("autonomous-after-usage-audit");
            self.settle_durable_autonomous_dispatch(task_id).await?;
        }
        Ok(())
    }

    /// QB (review Q2): settle one live model round's reported usage through
    /// the shared account, INDEPENDENT of the business-acceptance branch.
    /// The stale/`Failed`/`Cancelled` arms already book through this channel
    /// (`mark_usage_settled`/accounted dedup); a `ModelOutput` whose
    /// consumption ACK later fails is the same billed call, so its counters
    /// settle here — once, before the business result can be refused.
    ///
    /// Returns `true` when the settlement is complete. `false` means the
    /// account write itself failed: the booking is NOT claimed, the
    /// operation stays improvable by one late evidence row, and the runtime
    /// fences (recoverable settlement obligation) instead of claiming a
    /// clean round.
    pub(super) async fn settle_model_round_usage(
        &mut self,
        operation_id: OperationId,
        role: agent_contracts::ModelCallRole,
        usage: &agent_contracts::ModelUsage,
    ) -> bool {
        if let Err(error) = self
            .record_model_usage(operation_id, role, usage, true)
            .await
        {
            // The account write failed: this is not a settled booking and
            // must not be reported as one. Keep the obligation recoverable —
            // the operation is deliberately left NOT settled so exactly one
            // late evidence row can still supply the counters — and fence
            // the runtime like every other unprovable mandatory write.
            tracing::warn!(%error, "model usage settlement could not be journaled");
            self.fail_round_preparation("model_usage_settled_event", error)
                .await;
            return false;
        }
        true
    }

    pub(super) fn proof_cleanup_pending(&self) -> bool {
        self.state
            .pending_proof_refresh
            .as_ref()
            .is_some_and(|pending| pending.cancel.is_cancelled())
    }

    pub(super) fn ensure_proof_cleanup_complete(&self) -> AgentResult<()> {
        if self.proof_cleanup_pending() {
            Err(AgentError::RecoveryRequired(
                "trusted proof verifier cleanup is not yet confirmed; retry after it finishes"
                    .into(),
            ))
        } else {
            Ok(())
        }
    }

    pub(super) async fn cancel_pending_proof_refresh(&mut self) -> AgentResult<()> {
        let Some(pending) = self.state.pending_proof_refresh.as_mut() else {
            return Ok(());
        };
        pending.cancel.cancel();
        // Borrow the handle: timeout must not detach the verifier. Its
        // matching completion clears this cleanup fence in the actor loop.
        match tokio::time::timeout(Duration::from_secs(5), &mut pending.task).await {
            Ok(Ok(())) => {
                self.state.pending_proof_refresh = None;
                Ok(())
            }
            Ok(Err(error)) => {
                self.state.pending_proof_refresh = None;
                self.state.recovery_required = true;
                let _ = self.core.emit_event(RuntimeEvent::RecoveryRequired).await;
                Err(AgentError::RecoveryRequired(format!(
                    "proof verifier cleanup task failed: {error}"
                )))
            }
            Err(_) => self.ensure_proof_cleanup_complete(),
        }
    }

    fn wait_for_tool_cleanup(&mut self, operation_id: Option<OperationId>) {
        self.state.pending_tool_cleanup = operation_id;
        self.state.tool_cleanup_deadline =
            operation_id.map(|_| tokio::time::Instant::now() + SHUTDOWN_OPERATION_DRAIN_TIMEOUT);
    }

    pub(super) async fn cancel_turn(
        &mut self,
        reason: TurnCancellationReason,
        operation_id_override: Option<OperationId>,
    ) -> AgentResult<TurnCancelAck> {
        if self.state.effect_commit.is_some() || self.input_commit_in_progress() {
            self.state.commit_interrupt.get_or_insert(reason);
            return Err(AgentError::InvalidRequest(
                "cancellation is pending the effect receipt".into(),
            ));
        }
        if self.defer_task_note_interrupt(Some(reason)) {
            return Err(AgentError::InvalidRequest(
                "cancellation is pending the task note commit receipt".into(),
            ));
        }
        // A deferred proof refresh has already taken the turn edge:
        // `state.turn` is None while the host verifier runs, so its
        // cancellation must be armed before the NoActiveTurn early return —
        // otherwise a hung verifier could never be stopped. Cancelling the
        // token makes the runner's bounded loop kill and reap the
        // verification process tree; the abandoned resume is then dropped
        // by the apply fence (no turn to refresh).
        if let Some(pending) = self.state.pending_proof_refresh.as_ref() {
            pending.cancel.cancel();
        }
        let Some(turn) = self.state.turn.as_ref() else {
            self.cancel_pending_proof_refresh().await?;
            self.cancel_pending_gc_work().await?;
            return Ok(TurnCancelAck::NoActiveTurn);
        };
        let cancelled_generation = self.state.generation;
        let operation_id = turn
            .op
            .as_ref()
            .map(|operation| operation.operation_id)
            .or(operation_id_override);
        let cleanup_kind = turn.op.as_ref().map(|operation| operation.kind);
        // Install the Core-owned fence before any await or cleanup. A tool
        // completion racing cancellation can no longer commit an effect
        // while scope closure is blocked.
        let effective_generation = self.bump_generation()?;
        let tool_identity = self
            .state
            .turn
            .as_ref()
            .and_then(|turn| turn.op.as_ref())
            .and_then(|operation| operation.tool_identity.clone());
        if let Some(operation) = self.state.turn.as_ref().and_then(|turn| turn.op.as_ref()) {
            operation.cancel.cancel();
            // W04: a maintenance operation has no cooperative token inside
            // the engine; aborting the spawned future is its documented
            // safe failure — the fold guard returns every moved record.
            if let Some(abort) = &operation.abort {
                abort.abort();
            }
        }
        let deadline_audit = if reason == TurnCancellationReason::Deadline {
            self.record_autonomous_stop(agent_contracts::AutonomousStopReason::Deadline, None)
                .await
        } else {
            Ok(())
        };
        // Cleanup may fail and clear the turn. Preserve interrupted usage
        // before any cleanup boundary can return RecoveryRequired.
        let usage_audit = self
            .emit_cancelled_usage_row(cleanup_kind, operation_id)
            .await;
        Box::pin(self.interrupt_research(reason)).await;
        let attempted_maintenance_usage_op = (cleanup_kind == Some(OpKind::Maintenance))
            .then_some(operation_id)
            .flatten();
        self.cancel_pending_maintenance(attempted_maintenance_usage_op)
            .await?;
        // EXEC-7 (R2-08): turn-scoped boundary work (the turn-final GC, an
        // explicit collect) joins under the same bounded cleanup cap;
        // idle boundary work is untouched — it has no turn to revoke, and
        // shutdown joins it separately.
        self.cancel_pending_gc_work().await?;
        // EXEC-1: a parked materialization joins under the same bounded
        // cleanup cap; an unconfirmed join fences instead of claiming a
        // trustworthy cancellation.
        self.cancel_pending_materialization().await?;
        self.cancel_pending_revalidation().await?;
        // A deferred proof refresh belongs to the dying turn: arm its
        // cancellation so the runner's own loop kills and reaps the host
        // verifier process, wait (bounded) for that cleanup, and only then
        // drop the parked proposal — abort alone would orphan the child
        // before the fence can ever be crossed by a stale resume.
        let proof_cleanup = self.cancel_pending_proof_refresh().await;
        if let Some(identity) = tool_identity
            && let Err(error) = self.core.cancel_operation(identity)
        {
            self.state.recovery_required = true;
            let _ = self.core.emit_event(RuntimeEvent::RecoveryRequired).await;
            if let Err(audit_error) = self.settle_action_batch().await {
                self.require_effect_recovery(format!(
                    "action-batch audit failed after cancellation admission failed: {audit_error}"
                ))
                .await;
            }
            self.state.turn = None;
            return Err(AgentError::RecoveryRequired(format!(
                "Core could not install the cancelled operation terminal: {error}"
            )));
        }
        if cleanup_kind == Some(OpKind::Tool) {
            self.wait_for_tool_cleanup(operation_id);
        }
        if let Err(error) = self.close_tool_scopes(true).await {
            self.state.recovery_required = true;
            let _ = self
                .core
                .emit_event(RuntimeEvent::Error {
                    message: crate::output::bound_error_message(error.to_string()),
                })
                .await;
            let _ = self.core.emit_event(RuntimeEvent::RecoveryRequired).await;
            if let Err(audit_error) = self.settle_action_batch().await {
                self.require_effect_recovery(format!(
                    "action-batch audit failed after cancellation cleanup failed: {audit_error}"
                ))
                .await;
            }
            self.state.turn = None;
            return Err(error);
        }
        let action_audit_error = if let Err(error) = self.settle_action_batch().await {
            let message = crate::output::bound_error_message(format!(
                "action-batch audit failed during cancellation: {error}"
            ));
            self.require_effect_recovery(message.clone()).await;
            Some(message)
        } else {
            None
        };
        self.preserve_cancelled_tool_observations().await?;
        let mut turn = self
            .state
            .turn
            .take()
            .expect("the active turn was inspected immediately above");
        turn.op = None;
        let event = RuntimeEvent::TurnCancelled {
            turn_id: turn.turn_id,
            task_id: self.state.task_id,
            operation_id,
            cancelled_generation,
            effective_generation,
            reason,
        };
        if let Err(error) = self.core.emit_event_durable(event).await {
            self.state.recovery_required = true;
            let _ = self.core.emit_event(RuntimeEvent::RecoveryRequired).await;
            return Err(AgentError::RecoveryRequired(format!(
                "turn {} was cancelled, but its audit barrier failed: {error}",
                turn.turn_id
            )));
        }
        if reason != TurnCancellationReason::Deadline {
            self.publish_interrupt_committed(
                turn.turn_id,
                turn.applied_input.as_ref().and_then(|input| input.input_id),
                reason,
            )
            .await;
        }
        deadline_audit?;
        usage_audit?;
        proof_cleanup?;
        if let Some(error) = action_audit_error {
            return Err(AgentError::RecoveryRequired(error));
        }
        self.preserve_interrupted_reads(turn.execution).await?;
        Ok(TurnCancelAck::Cancelled {
            turn_id: turn.turn_id,
            task_id: self.state.task_id,
            operation_id,
            cancelled_generation,
            effective_generation,
        })
    }

    /// Complete the actor-owned cleanup and durable cancellation event after
    /// Core has atomically installed both the new epoch and (for a tool)
    /// cancellation terminal.
    pub(super) async fn finish_cancelled_turn(
        &mut self,
        reason: TurnCancellationReason,
        operation_id_override: Option<OperationId>,
        cancelled_generation: u64,
        effective_generation: u64,
    ) -> AgentResult<TurnCancelAck> {
        self.state.generation = effective_generation;
        let Some(turn) = self.state.turn.as_ref() else {
            return self
                .operation_control_recovery(
                    "Core installed an operation cancellation after the active turn disappeared"
                        .into(),
                )
                .await;
        };
        let operation_id = turn
            .op
            .as_ref()
            .map(|operation| operation.operation_id)
            .or(operation_id_override);
        let cleanup_kind = turn.op.as_ref().map(|operation| operation.kind);
        if let Some(operation) = turn.op.as_ref() {
            operation.cancel.cancel();
        }
        let usage_audit = self
            .emit_cancelled_usage_row(cleanup_kind, operation_id)
            .await;
        if cleanup_kind == Some(OpKind::Tool) {
            self.wait_for_tool_cleanup(operation_id);
        }
        if let Err(error) = self.close_tool_scopes(true).await {
            self.state.recovery_required = true;
            let _ = self
                .core
                .emit_event(RuntimeEvent::Error {
                    message: crate::output::bound_error_message(error.to_string()),
                })
                .await;
            let _ = self.core.emit_event(RuntimeEvent::RecoveryRequired).await;
            if let Err(audit_error) = self.settle_action_batch().await {
                self.require_effect_recovery(format!(
                    "action-batch audit failed after cancellation cleanup failed: {audit_error}"
                ))
                .await;
            }
            self.state.turn = None;
            return Err(error);
        }
        let action_audit_error = if let Err(error) = self.settle_action_batch().await {
            let message = crate::output::bound_error_message(format!(
                "action-batch audit failed during cancellation: {error}"
            ));
            self.require_effect_recovery(message.clone()).await;
            Some(message)
        } else {
            None
        };
        self.preserve_cancelled_tool_observations().await?;
        let mut turn = self
            .state
            .turn
            .take()
            .expect("the active turn was inspected immediately above");
        turn.op = None;
        let event = RuntimeEvent::TurnCancelled {
            turn_id: turn.turn_id,
            task_id: self.state.task_id,
            operation_id,
            cancelled_generation,
            effective_generation,
            reason,
        };
        if let Err(error) = self.core.emit_event_durable(event).await {
            self.state.recovery_required = true;
            let _ = self.core.emit_event(RuntimeEvent::RecoveryRequired).await;
            return Err(AgentError::RecoveryRequired(format!(
                "turn {} was cancelled, but its audit barrier failed: {error}",
                turn.turn_id
            )));
        }
        self.publish_interrupt_committed(
            turn.turn_id,
            turn.applied_input.as_ref().and_then(|input| input.input_id),
            reason,
        )
        .await;
        usage_audit?;
        if let Some(error) = action_audit_error {
            return Err(AgentError::RecoveryRequired(error));
        }
        self.preserve_interrupted_reads(turn.execution).await?;
        Ok(TurnCancelAck::Cancelled {
            turn_id: turn.turn_id,
            task_id: self.state.task_id,
            operation_id,
            cancelled_generation,
            effective_generation,
        })
    }

    async fn preserve_interrupted_reads(
        &mut self,
        execution: crate::execution::ExecutionState,
    ) -> AgentResult<()> {
        if let Some(task_id) = self.state.task_id
            && let Some(task) = self.state.tasks.get(task_id)
            && !self.state.recovery_required
            && task.resume.directive_revision == execution.directive_revision
            && (task.resume.carried_reads != execution.carried_reads
                || task.resume.retained_searches != execution.retained_searches
                || task.resume.historical_evidence_reviews != execution.historical_evidence_reviews)
        {
            // These observations were accepted before the cancellation.
            // The cancelled call itself supplies no evidence.
            self.state.tasks.install_resume(task_id, execution);
            self.checkpoint_interrupted_reads().await?;
        }
        Ok(())
    }

    /// Cancel exactly the active tool operation, then return Core's durable
    /// post-cancellation truth. The complete identity comparison is the
    /// trusted-boundary canonicalization step: a caller cannot retarget a
    /// current turn by supplying only a matching operation id.
    pub(super) async fn cancel_operation(
        &mut self,
        identity: ToolOperationIdentity,
    ) -> AgentResult<OperationQueryResult> {
        identity.validate().map_err(AgentError::InvalidRequest)?;
        if self.state.recovery_required {
            return Err(AgentError::RecoveryRequired(
                "runtime recovery is required before operation cancellation may continue".into(),
            ));
        }
        if let AuthorityRecoveryStatus::RecoveryRequired { reason } = self.core.recovery_status() {
            return self
                .operation_control_recovery(format!(
                    "Core authority recovery is required before operation cancellation: {reason}"
                ))
                .await;
        }

        let active_identity = self
            .state
            .turn
            .as_ref()
            .and_then(|turn| turn.op.as_ref())
            .filter(|operation| operation.kind == OpKind::Tool)
            .and_then(|operation| operation.tool_identity.as_ref())
            .ok_or_else(|| {
                AgentError::InvalidRequest(
                    "operation cancellation requires a current in-flight tool operation".into(),
                )
            })?;
        if active_identity != &identity {
            return Err(AgentError::InvalidRequest(
                "operation identity does not match the current in-flight tool operation".into(),
            ));
        }
        if self.state.effect_commit.is_some() {
            return Err(AgentError::InvalidRequest(
                "Core is settling this operation".into(),
            ));
        }
        if self.defer_task_note_interrupt(Some(TurnCancellationReason::Requested)) {
            return Err(AgentError::InvalidRequest(
                "operation cancellation is pending the task note commit receipt".into(),
            ));
        }

        let cancelled_generation = self.state.generation;
        let disposition = match self
            .core
            .cancel_operation_and_advance(identity.clone(), cancelled_generation)
        {
            Ok(disposition) => disposition,
            Err(AgentError::RecoveryRequired(reason)) => {
                return self
                    .operation_control_recovery(format!(
                        "Core could not durably cancel operation {}: {reason}",
                        identity.operation_id
                    ))
                    .await;
            }
            Err(error) => return Err(error),
        };
        let (effective_generation, result) = match disposition {
            OperationCancelDisposition::AlreadySettled(result) => {
                if matches!(result, OperationQueryResult::ExpiredOrPossiblySeen) {
                    return self
                        .operation_control_recovery(format!(
                            "operation {} is expired or only conservatively known; cancellation cannot infer its state",
                            identity.operation_id
                        ))
                        .await;
                }
                return Ok(result);
            }
            OperationCancelDisposition::Cancelled {
                effective_epoch,
                result,
            } => (effective_epoch, result),
        };
        let acknowledgement = self
            .finish_cancelled_turn(
                TurnCancellationReason::Requested,
                Some(identity.operation_id),
                cancelled_generation,
                effective_generation,
            )
            .await?;
        if !matches!(
            acknowledgement,
            TurnCancelAck::Cancelled {
                operation_id: Some(operation_id),
                ..
            } if operation_id == identity.operation_id
        ) {
            return self
                .operation_control_recovery(format!(
                    "operation {} cancellation did not produce its durable turn acknowledgement",
                    identity.operation_id,
                ))
                .await;
        }

        let cancelled = matches!(
            &result,
            OperationQueryResult::Found { snapshot }
                if snapshot.identity == identity
                    && matches!(
                        snapshot.state,
                        OperationState::Terminal {
                            terminal: OperationTerminal::CancelledBeforeCommit,
                            ..
                        }
                    )
        );
        if cancelled {
            Ok(result)
        } else {
            self.operation_control_recovery(format!(
                "operation {} passed the cancellation barrier without a matching Core terminal",
                identity.operation_id,
            ))
            .await
        }
    }

    pub(super) async fn operation_control_recovery<T>(
        &mut self,
        message: String,
    ) -> AgentResult<T> {
        self.state.recovery_required = true;
        let _ = self.core.emit_event(RuntimeEvent::RecoveryRequired).await;
        Err(AgentError::RecoveryRequired(format!(
            "{message}; runtime remains fenced"
        )))
    }
}

/// Whether the only applicable completion blockers are proof-shaped. The
/// runtime-owned proof-refresh transaction may run only then: any other
/// blocker (open loops, effect debt, recovery, approval, operator closure)
/// makes it ineligible and the gate keeps its ordinary refusal.
fn proof_is_sole_blocker(readiness: &CompletionReadiness) -> bool {
    let blockers = readiness.applicable_blockers();
    !blockers.is_empty()
        && blockers.iter().all(|blocker| {
            matches!(
                blocker,
                CompletionBlocker::VerificationNotCurrent
                    | CompletionBlocker::AcceptanceUncovered { .. }
            )
        })
}

/// EXEC-7 (R2-08): how a completion commit settled.
pub(super) enum CompletionCommitOutcome {
    /// Fully settled within the call; the reply channel (if any) comes
    /// back owned by the caller.
    Settled(
        AgentResult<()>,
        Option<crate::actor::Reply<AgentResult<()>>>,
    ),
    /// Parked behind the spawned checkpoint maintenance; the resume
    /// owns the reply and the rest of the transaction.
    Parked,
}

/// EXEC-7 (R2-08): what `begin_terminal_freeze` decided.
pub(super) enum FreezeOutcome {
    /// No checkpoint store exists: the tail runs inline with
    /// `sequence = None` and the not-resumable-by-design warning.
    NoStore(Box<TerminalCommitInput>),
    /// Parked behind the spawned checkpoint maintenance.
    Parked,
}

/// Everything the terminal transaction's tail needs once the freeze's
/// checkpoint maintenance has settled. Built after the completion gate
/// and the context preparation, parked behind the spawned maintenance.
pub(super) struct TerminalCommitInput {
    pub(super) intent: CompletionIntent,
    pub(super) txn: crate::task::TaskTxn,
    pub(super) task_id: TaskId,
    pub(super) anchor_revision: u64,
    pub(super) event_summary: String,
    pub(super) prepared: crate::services::PreparedTaskCompletion,
    pub(super) next_focus_revision: u64,
    /// EXEC-8: the record's bounded evidence facts ride the durable
    /// TaskCompleted event so the completion stays reviewable after it
    /// leaves the hot task window.
    pub(super) artifacts: Vec<String>,
    pub(super) final_output_digest: Option<String>,
    pub(super) reply: Option<crate::actor::Reply<AgentResult<()>>>,
}
