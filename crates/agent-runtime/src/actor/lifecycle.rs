use super::safepoint::SafepointCapture;
use super::*;

/// Whether a safe-point capture actually carried the failed turn's
/// `FailedTurnYield` obligation. Only a capture whose debt basis froze the
/// reason may mark the parked tail captured; a deferral (older work still
/// in flight) keeps the tail un-captured so the settlement point re-drives
/// the capture, and the durability gate keeps refusing an uncarried debt.
fn captured_failure_obligation(capture: &SafepointCapture) -> bool {
    matches!(
        capture,
        SafepointCapture::Captured { debt_basis, .. }
            if debt_basis.contains(&crate::checkpoint::CheckpointDebtReason::FailedTurnYield)
    )
}

impl RuntimeActor {
    /// Cross the one-shot startup durability boundary. A failed append or
    /// flush may leave a forensic prefix in the journal, so this actor must
    /// never retry startup or accept work that could later be mistaken for a
    /// committed legacy turn.
    pub(super) async fn start_serving(&mut self) -> AgentResult<()> {
        if let Err(error) = self.services.validate_task_workspace() {
            self.state.lifecycle = ActorLifecycle::StartFailed;
            self.state.recovery_required = true;
            return Err(error);
        }
        match self.state.lifecycle {
            ActorLifecycle::NotStarted => match self.core.start().await {
                Ok(()) => {
                    self.state.lifecycle = ActorLifecycle::Serving;
                    Ok(())
                }
                Err(error) => {
                    self.state.lifecycle = ActorLifecycle::StartFailed;
                    self.state.recovery_required = true;
                    Err(AgentError::RecoveryRequired(format!(
                        "runtime startup failed before the serving marker committed: {error}"
                    )))
                }
            },
            ActorLifecycle::Serving => Err(AgentError::InvalidRequest(
                "runtime is already started".into(),
            )),
            ActorLifecycle::StartFailed => Err(AgentError::RecoveryRequired(
                "runtime startup previously failed; this actor cannot enter service".into(),
            )),
        }
    }

    /// Read-only recovery inspection remains available outside service, but
    /// every command that can change runtime, context, task or journal state
    /// crosses this gate first.
    pub(super) fn ensure_serving(&self) -> AgentResult<()> {
        match self.state.lifecycle {
            ActorLifecycle::Serving => Ok(()),
            ActorLifecycle::NotStarted => Err(AgentError::InvalidRequest(
                "runtime must be started before accepting work".into(),
            )),
            ActorLifecycle::StartFailed => Err(AgentError::RecoveryRequired(
                "runtime startup failed; this actor is recovery-fenced".into(),
            )),
        }
    }

    /// A turn is accepted only when the runtime is idle. Serializing every
    /// mutation removes the structural race where focus/pin/task commands
    /// interleaved with an in-flight turn.
    pub(super) fn ensure_idle(&self) -> AgentResult<()> {
        self.ensure_idle_for(false)
    }

    /// A capture may wait behind idle GC without mutating its snapshot
    /// basis. Every serving, recovery, turn and actual commit gate remains.
    pub(super) fn ensure_idle_for_capture(&self) -> AgentResult<()> {
        self.ensure_idle_for(true)
    }

    fn ensure_idle_for(&self, allow_gc_capture_wait: bool) -> AgentResult<()> {
        self.ensure_proof_cleanup_complete()?;
        self.services.validate_task_workspace()?;
        self.ensure_serving()?;
        if self.state.recovery_required {
            Err(AgentError::RecoveryRequired(
                "runtime recovery is required before normal mutation may continue".into(),
            ))
        } else if let Some(operation_id) = self.state.pending_tool_cleanup {
            Err(AgentError::InvalidRequest(format!(
                "agent is finishing explicit cleanup for cancelled tool operation {operation_id}"
            )))
        } else if self.state.gc_work.as_ref().is_some_and(|pending| {
            pending.is_commit_in_flight() && !(allow_gc_capture_wait && pending.can_queue_capture())
        }) {
            // EXEC-7 (R2-08): a task-completion or safe-point commit is in
            // flight as a spawned boundary operation. Its prepared task
            // transaction must apply over exactly the task table it was
            // prepared against, so no new mutation is admitted until the
            // commit settles.
            Err(AgentError::InvalidRequest(
                "a task-completion / checkpoint commit is settling; retry when it completes".into(),
            ))
        } else if self.state.pending_failed_turn_checkpoint.is_some() {
            Err(AgentError::InvalidRequest(
                "a failed-turn checkpoint is settling; retry when it completes".into(),
            ))
        } else {
            self.ensure_no_active_turn()
        }
    }

    /// Ask the approval gate whether a boundary anchor patch (goal /
    /// constraints / waiver) may proceed. The patch is presented as a
    /// synthetic `task.anchor` tool call so existing approval policies (and
    /// the v2 shadow gate) see a typed, serializable request instead of a
    /// side channel. The gate decides; a deny or a failed check errors out
    /// without touching the task table.
    pub(super) async fn authorize_anchor_patch(&self, patch: &AnchorPatch) -> AgentResult<()> {
        let arguments = serde_json::to_value(patch).map_err(|error| {
            AgentError::Internal(format!("anchor patch serialization: {error}"))
        })?;
        let call = ToolCall {
            id: format!("anchor-patch-{}", RunId::new()),
            name: "task.anchor".into(),
            arguments,
        };
        let spec = agent_contracts::ToolSpec {
            name: "task.anchor".into(),
            description: "Patch the task anchor; goal/constraint fields require approval".into(),
            input_schema: serde_json::json!({ "type": "object" }),
            risk: agent_contracts::ToolRisk::WorkspaceWrite,
            output_budget: None,
            roles: Vec::new(),
        };
        let verdict = self
            .core
            .authorize(&call, &spec, &CancellationToken::new())
            .await;
        match verdict {
            ApprovalVerdict::Allowed => Ok(()),
            ApprovalVerdict::Denied(message)
            | ApprovalVerdict::DeniedDetailed { message, .. }
            | ApprovalVerdict::Failed(message) => Err(AgentError::InvalidRequest(format!(
                "boundary anchor patch denied by approval policy: {message}"
            ))),
        }
    }

    pub(super) async fn authorize_user_direction_edit(
        &self,
        arguments: serde_json::Value,
    ) -> AgentResult<()> {
        let call = ToolCall {
            id: format!("user-directions-{}", RunId::new()),
            name: "task.user_directives".into(),
            arguments,
        };
        let spec = agent_contracts::ToolSpec {
            name: call.name.clone(),
            description: "Explicitly replace or retire user directions for a task".into(),
            input_schema: serde_json::json!({"type":"object"}),
            risk: agent_contracts::ToolRisk::WorkspaceWrite,
            output_budget: None,
            roles: Vec::new(),
        };
        match self
            .core
            .authorize(&call, &spec, &CancellationToken::new())
            .await
        {
            ApprovalVerdict::Allowed => Ok(()),
            ApprovalVerdict::Denied(message)
            | ApprovalVerdict::DeniedDetailed { message, .. }
            | ApprovalVerdict::Failed(message) => Err(AgentError::InvalidRequest(format!(
                "user-direction edit denied by approval policy: {message}"
            ))),
        }
    }

    pub(super) fn next_focus_revision(&self) -> AgentResult<u64> {
        self.state
            .focus_revision
            .checked_add(1)
            .ok_or_else(|| AgentError::Internal("runtime focus revision is exhausted".into()))
    }

    /// Ask trusted Core to advance the process-lifetime commit fence. The
    /// actor remains the sole lifecycle scheduler; Core owns only the
    /// monotonic authority value and rejects stale or forged commits.
    pub(super) fn bump_generation(&mut self) -> AgentResult<u64> {
        match self.core.advance_authority_epoch(self.state.generation) {
            Ok(epoch) => {
                self.state.generation = epoch;
                Ok(epoch)
            }
            Err(error) => {
                self.state.recovery_required = true;
                Err(error)
            }
        }
    }

    pub(super) fn issue_surface_revision(&mut self) -> AgentResult<u64> {
        let revision = self
            .state
            .last_surface_revision
            .checked_add(1)
            .ok_or_else(|| AgentError::Internal("round surface revision is exhausted".into()))?;
        self.state.last_surface_revision = revision;
        Ok(revision)
    }

    pub(super) fn ensure_no_active_turn(&self) -> AgentResult<()> {
        self.ensure_proof_cleanup_complete()?;
        if self.state.turn.is_some() {
            Err(AgentError::InvalidRequest(
                "agent is busy: a turn is already running".into(),
            ))
        } else {
            Ok(())
        }
    }

    /// Shared focus transition for `SetFocus` and `StartWork` (P1): create
    /// or resume the task for `goal`, switch the engine's focus, and commit
    /// the TaskManager transition only after the engine succeeded, so the two
    /// planes can never diverge. An oversized goal or a saturated catalog
    /// fails closed here, before any engine or event mutation.
    pub(super) async fn apply_focus(&mut self, goal: String) -> AgentResult<TaskId> {
        self.apply_focus_with_created(goal)
            .await
            .map(|(task_id, _)| task_id)
    }

    pub(super) async fn apply_focus_with_created(
        &mut self,
        goal: String,
    ) -> AgentResult<(TaskId, bool)> {
        if let Err(error) = self.services.validate_task_workspace() {
            return Err(self.context_transition_failed(error));
        }
        let next_focus_revision = self.next_focus_revision()?;
        let (txn, task_id) = self
            .state
            .tasks
            .prepare_create_in_workspace(&goal, self.services.isolated_task_id())?;
        let newly_created = self.state.tasks.get(task_id).is_none();
        let event_goal = goal.clone();
        self.bump_generation()?;
        match self.services.set_focus(task_id, goal).await {
            Ok(report) => {
                self.state.tasks.commit(txn);
                self.state.task_id = Some(task_id);
                self.state.last_assistant_artifact = None;
                self.state
                    .task_requirement_high_water
                    .entry(task_id)
                    .or_insert(0);
                self.state.focus_revision = next_focus_revision;
                if newly_created && let Err(error) = self.register_autonomous_task(task_id).await {
                    self.require_effect_recovery(error.to_string()).await;
                    return Err(error);
                }
                self.publish_context_transition(
                    RuntimeEvent::FocusChanged {
                        task_id,
                        goal: event_goal,
                    },
                    ContextMaintenanceTrigger::FocusChanged,
                    report,
                )
                .await?;
                Ok((task_id, newly_created))
            }
            Err(error) => Err(self.context_transition_failed(error)),
        }
    }

    /// Shared whole-set tool-requirement replace behind the CAS boundary,
    /// used by the `ReplaceTaskToolRequirements` command and by `StartWork`'s
    /// long-task checklist attach. The caller owns the idle check.
    pub(super) async fn set_task_tool_requirements(
        &mut self,
        task_id: TaskId,
        base_revision: u64,
        entries: Vec<ToolSurfaceRequirement>,
    ) -> AgentResult<u64> {
        let entries = crate::task::normalize_tool_requirements(entries)?;
        let (txn, revision) = self.state.tasks.prepare_replace_tool_requirements(
            task_id,
            base_revision,
            entries.clone(),
        )?;
        let changed = revision != base_revision;
        if changed {
            self.bump_generation()?;
            self.core
                .emit_event(RuntimeEvent::TaskToolRequirementsChanged {
                    task_id,
                    revision,
                    requirements: entries,
                })
                .await?;
            self.state.tasks.commit(txn);
            self.state
                .task_requirement_high_water
                .insert(task_id, revision);
        } else {
            self.state.tasks.commit(txn);
        }
        Ok(revision)
    }

    pub(super) fn context_transition_failed(&mut self, error: AgentError) -> AgentError {
        if matches!(&error, AgentError::RecoveryRequired(_)) {
            self.state.recovery_required = true;
            let core = self.core.clone();
            tokio::spawn(async move {
                let _ = core.emit_event(RuntimeEvent::RecoveryRequired).await;
            });
        }
        error
    }

    /// Publish the audit/UI events for an already committed context/task
    /// transition. Event persistence may still fail, but it can no longer
    /// leave the context plane ahead of the task authority plane.
    pub(super) async fn publish_context_transition(
        &mut self,
        event: RuntimeEvent,
        trigger: ContextMaintenanceTrigger,
        report: ContextMaintenanceReport,
    ) -> AgentResult<()> {
        if let Err(error) = self.core.emit_event(event).await {
            return Err(self.audit_gap_after_commit(error).await);
        }
        if let Err(error) = self.emit_context_maintained(trigger, report).await {
            return Err(self.audit_gap_after_commit(error).await);
        }
        Ok(())
    }

    pub(super) async fn emit_context_maintained(
        &self,
        trigger: ContextMaintenanceTrigger,
        report: ContextMaintenanceReport,
    ) -> AgentResult<()> {
        for event in context_maintenance_events(trigger, report) {
            self.core.emit_event(event).await?;
        }
        Ok(())
    }

    pub(super) async fn audit_gap_after_commit(&mut self, error: AgentError) -> AgentError {
        self.state.recovery_required = true;
        let _ = self.core.emit_event(RuntimeEvent::RecoveryRequired).await;
        AgentError::RecoveryRequired(format!(
            "context/task transition committed, but its audit event failed ({error})"
        ))
    }

    /// The Actor snapshots bounded projection data; the existing GC worker
    /// applies it transactionally before any collection is allowed to run.
    pub(super) fn gc_projection_ingress(&self, force_anchor: bool) -> Vec<ContextIngress> {
        let roots = self
            .state
            .tasks
            .active()
            .and_then(|id| self.state.tasks.get(id))
            .map(|task| crate::task::anchor_root_claims(&task.anchor))
            .unwrap_or_default();
        let mut ingress = Vec::new();
        if force_anchor || !roots.is_empty() {
            ingress.push(ContextIngress::ContextDirective {
                action: agent_contracts::ContextAction::AnchorRoots { roots },
            });
        }
        ingress.push(ContextIngress::ContextDirective {
            action: agent_contracts::ContextAction::CheckedFiles {
                files: self.projected_checked_files(),
            },
        });
        ingress
    }

    fn projected_checked_files(&self) -> Vec<String> {
        if !self.services.project_task_progress() {
            return Vec::new();
        }
        let Some(task) = self
            .state
            .tasks
            .active()
            .and_then(|task_id| self.state.tasks.get(task_id))
        else {
            return Vec::new();
        };
        let view = match self.state.turn.as_ref() {
            Some(turn) => turn.execution.view(),
            None => task.resume.view(),
        };
        view.checked_files
    }

    /// EXEC-7 (R2-08): the post-completion boundary's resume half. The
    /// completion itself is already committed; a GC failure is surfaced as
    /// an `Error` event and never rolls the outcome back. The full pass and
    /// the storage boundary ran in the spawned boundary operation; only
    /// their audit events are emitted here, in the same order the inline
    /// version used.
    pub(super) async fn finish_completion_boundary(
        &mut self,
        gc: AgentResult<agent_contracts::ContextGcReport>,
        storage: AgentResult<agent_contracts::StorageGcReport>,
    ) {
        // CTX-8 接线 (R3-08): observe the boundary pass for the status
        // snapshot. A backpressured pass throttles NEW body production; a
        // clean pass lifts the throttle. The observation rides the typed
        // status snapshot — the throttle itself lives in the engine's
        // pending/owned items, never in a second GC authority.
        self.state.store_backpressure = match (&gc, &storage) {
            (Ok(gc_report), _) => Some(crate::work::StoreBackpressure {
                active: gc_report.externalize_backpressure,
                externalize_deferred: gc_report.externalize_deferred,
                store_io_failures: gc_report.store_io_failures,
            }),
            (Err(_), _) => None,
        };
        match gc {
            Ok(report) => {
                if let Err(error) = self
                    .core
                    .emit_event(RuntimeEvent::ContextGc { report })
                    .await
                {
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
                        message: format!("post-completion GC failed: {error}"),
                    })
                    .await;
            }
        }
        match storage {
            Ok(report) => {
                if let Err(error) = self
                    .core
                    .emit_event(RuntimeEvent::StorageGc { report })
                    .await
                {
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
                        message: format!("storage GC at task completion failed: {error}"),
                    })
                    .await;
            }
        }
    }

    /// Seal the authoritative user bytes at admission. A queued or resumed
    /// source can reuse its already validated identity.
    pub(super) async fn seal_user_input(
        &self,
        input: &mut RuntimeInputEnvelope,
        content: &str,
    ) -> AgentResult<()> {
        if content.len() > USER_INPUT_MAX_BYTES || input.bytes != content.len() as u64 {
            return Err(AgentError::InvalidRequest(
                "user input length does not match admission".into(),
            ));
        }
        let digest = ContentDigest::sha256_bytes(content.as_bytes());
        if input
            .digest
            .as_deref()
            .is_some_and(|stored| stored.parse::<ContentDigest>().ok() != Some(digest))
        {
            return Err(AgentError::InvalidRequest(
                "user input digest does not match admission".into(),
            ));
        }
        if input.body_ref.is_none()
            && let Some(workspace) = self.services.artifact_workspace()
        {
            input.body_ref = Some(
                workspace
                    .write_artifact(
                        self.core.run_id(),
                        USER_INPUT_ARTIFACT_OWNER,
                        "txt",
                        content.as_bytes(),
                    )
                    .await?,
            );
        }
        input.digest = Some(digest.to_string());
        Ok(())
    }

    pub(super) async fn emit_user_input(&self, input: RuntimeInputEnvelope) -> AgentResult<()> {
        if let Err(reason) = input.validate() {
            return Err(AgentError::InvalidRequest(reason));
        }
        self.core
            .emit_event(RuntimeEvent::UserMessageAccepted { input })
            .await
    }

    /// 清理中的 UserMessage fail closed，留下 Rejected。RecoveryRequired 是栅栏。
    pub(super) async fn record_rejected_user_dialogue(&self, content: &str) -> AgentResult<()> {
        let input = RuntimeInputEnvelope::user_dialogue(
            content.to_owned(),
            Some(RuntimeInputId::new()),
            self.state.task_id,
            None,
            None,
            None,
        )
        .with_lifecycle(InputLifecycle::Rejected);
        self.emit_user_input(input).await
    }

    pub(super) fn cancellation_preview(reason: TurnCancellationReason) -> &'static str {
        match reason {
            TurnCancellationReason::Requested => "cancel turn",
            TurnCancellationReason::OperationCancelled => "operation cancelled",
            TurnCancellationReason::Deadline => "autonomous execution deadline elapsed",
            TurnCancellationReason::Shutdown => "shutdown",
        }
    }

    pub(super) async fn publish_interrupt_committed(
        &self,
        turn_id: TurnId,
        causal_parent: Option<RuntimeInputId>,
        reason: TurnCancellationReason,
    ) {
        let preview = Self::cancellation_preview(reason);
        let input = RuntimeInputEnvelope {
            preview: bounded_preview(preview, USER_INPUT_PREVIEW_CHARS),
            input_id: Some(RuntimeInputId::new()),
            task_id: self.state.task_id,
            turn_id: Some(turn_id),
            causal_parent,
            source: InputSource::User,
            authority: InputAuthority::UserSteering,
            kind: InputKind::CancelTurn,
            lifecycle: InputLifecycle::InterruptCommitted,
            body_ref: None,
            digest: None,
            bytes: preview.len() as u64,
            proposal: StatePatchProposal::None,
        };
        let _ = self.emit_user_input(input).await;
    }

    pub(super) async fn emit_input_consumed(&mut self) {
        let Some(turn) = self.state.turn.as_mut() else {
            return;
        };
        if turn.input_consumed {
            return;
        }
        let Some(applied) = turn.applied_input.clone() else {
            return;
        };
        turn.input_consumed = true;
        let _ = self
            .emit_user_input(applied.with_lifecycle(InputLifecycle::Consumed))
            .await;
    }

    pub(super) async fn emit_input_archived(&self, applied: RuntimeInputEnvelope) {
        let _ = self
            .emit_user_input(applied.with_lifecycle(InputLifecycle::Archived))
            .await;
    }

    /// Settle a turn that ends without its commit barrier (a refused round,
    /// an exhausted round budget, a failed provider call): the applied user
    /// input must not dangle at Applied forever. The committed interruption
    /// is the input's terminal audit record, then the turn frame is dropped.
    pub(super) async fn settle_aborted_turn(&mut self) {
        if let Err(error) = self.settle_action_batch().await {
            self.require_effect_recovery(format!(
                "action-batch audit failed while aborting the turn: {error}"
            ))
            .await;
        }
        if let Some(turn) = self.state.turn.take()
            && !turn.input_consumed
            && let Some(applied) = turn.applied_input
        {
            let _ = self
                .emit_user_input(applied.with_lifecycle(InputLifecycle::InterruptCommitted))
                .await;
        }
    }

    /// Publish the lifecycle terminal for a turn that failed after its
    /// operation result was classified and its applied input/action batch was
    /// settled. The diagnostic `Failure` and any `ModelUsed` row are emitted
    /// before this barrier; consumers therefore receive one explicit end
    /// fact without having to infer it from either channel.
    pub(super) async fn publish_turn_failed(
        &mut self,
        turn_id: TurnId,
        task_id: Option<TaskId>,
        class: agent_contracts::RuntimeFailureClass,
        retryable: bool,
    ) {
        let event = RuntimeEvent::TurnFailed {
            turn_id,
            task_id,
            class,
            retryable,
        };
        crate::crash::failpoint("turn-before-failure-terminal");
        if let Err(error) = self.core.emit_event_durable(event).await {
            // The turn itself is already dropped, but its terminal audit
            // could not be made durable. Fence subsequent mutations and
            // expose the recovery requirement instead of claiming a clean
            // failed terminal.
            self.state.recovery_required = true;
            let _ = self
                .core
                .emit_event(RuntimeEvent::Error {
                    message: crate::output::bound_error_message(format!(
                        "failed to persist the model turn failure terminal: {error}"
                    )),
                })
                .await;
            let _ = self.core.emit_event(RuntimeEvent::RecoveryRequired).await;
        } else {
            crate::crash::failpoint("turn-after-failure-terminal");
        }
    }

    /// Settle a turn that stopped with a typed failure before it reached the
    /// normal commit barrier. The diagnostic `Failure`/`Error` row is emitted
    /// by the caller; this helper owns the common cleanup and publishes the
    /// durable lifecycle terminal only after the applied input and action
    /// batch have been settled.
    pub(super) async fn settle_failed_turn(
        &mut self,
        class: agent_contracts::RuntimeFailureClass,
        retryable: bool,
    ) {
        // A failure is also a continuation boundary. Input lifecycle events
        // and sealed input bodies alone do not update restore=latest.
        let settled = self.state.turn.as_ref().is_some_and(|turn| {
            turn.op.is_none()
                && turn.pending_tools.is_empty()
                && turn
                    .action_batch
                    .as_ref()
                    .is_none_or(|batch| batch.requested == batch.terminal)
        });
        let healthy = !self.state.recovery_required
            && self.state.pending_tool_cleanup.is_none()
            && !matches!(
                self.core.recovery_status(),
                agent_contracts::AuthorityRecoveryStatus::RecoveryRequired { .. }
            );
        if class != agent_contracts::RuntimeFailureClass::RoundBudget
            && settled
            && healthy
            && self.state.tasks.active().is_some()
            && self.checkpoint_store().is_some()
        {
            if let Err(error) = self.settle_action_batch().await {
                self.require_effect_recovery(format!(
                    "failed-turn batch settlement failed: {error}"
                ))
                .await;
            } else {
                self.resume_failed_turn_checkpoint(class, retryable, false)
                    .await;
                return;
            }
        }
        self.finish_failed_turn(class, retryable).await;
    }

    /// Runs on the existing checkpoint/operation lane. Slow checkpoint
    /// maintenance parks this tail, leaving status/cancellation responsive.
    pub(super) async fn resume_failed_turn_checkpoint(
        &mut self,
        class: agent_contracts::RuntimeFailureClass,
        retryable: bool,
        captured: bool,
    ) {
        let mut captured = captured;
        // The boundary lane is single-owner. If an older idle completion/GC
        // is still running, park only this failed-turn continuation and return
        // to the actor loop; awaiting `checkpoint_prepare` here would make
        // status/cancel commands wait behind unrelated maintenance.
        if self.state.gc_work.is_some() {
            // The first entry still has to admit the failed-turn debt and
            // assemble its checkpoint. Do that before parking; otherwise the
            // occupied lane would return without creating the checkpoint the
            // continuation promises. A pre-existing snapshot still in flight
            // defers the capture: the parked tail stays UN-captured and is
            // re-driven from that work's settlement point, so the failure's
            // debt lands in its own later snapshot instead of being claimed
            // by an acknowledgement that never froze it.
            if !captured {
                self.accrue_checkpoint_debt(
                    crate::checkpoint::CheckpointDebtReason::FailedTurnYield,
                );
                captured = captured_failure_obligation(&self.safe_point_resume_commit().await);
            }
            if self.state.pending_failed_turn_checkpoint.is_none() {
                self.state.pending_failed_turn_checkpoint =
                    Some(super::maintenance::PendingFailedTurnCheckpoint {
                        class,
                        retryable,
                        captured,
                    });
            }
            return;
        }
        // Cancellation may have dropped the turn while this continuation was
        // parked. Still land its already-admitted checkpoint preparation, but
        // never publish a second TurnFailed terminal for a TurnCancelled turn.
        if self.state.turn.is_none() {
            if self.state.checkpoint_prepare.is_some()
                && let Some(op_tx) = self.op_tx()
            {
                let _ = self
                    .relay_checkpoint_prepare(
                        super::maintenance::GcContinuation::SafepointFailure {
                            class,
                            retryable,
                            captured,
                        },
                        &op_tx,
                    )
                    .await;
            }
            return;
        }
        if self.state.recovery_required {
            self.finish_failed_turn(class, retryable).await;
            return;
        }
        if self.state.checkpoint_prepare.is_some()
            && let Some(op_tx) = self.op_tx()
            && self
                .relay_checkpoint_prepare(
                    super::maintenance::GcContinuation::SafepointFailure {
                        class,
                        retryable,
                        captured,
                    },
                    &op_tx,
                )
                .await
        {
            return;
        }
        if let Err(error) = self.await_pending_checkpoint().await {
            self.require_effect_recovery(format!("failed-turn checkpoint barrier failed: {error}"))
                .await;
            self.finish_failed_turn(class, retryable).await;
            return;
        }
        if !captured {
            self.accrue_checkpoint_debt(crate::checkpoint::CheckpointDebtReason::FailedTurnYield);
            captured = captured_failure_obligation(&self.safe_point_resume_commit().await);
            // A deferred capture here (older work landed into a new in-flight
            // write) still parks the tail un-captured behind the relay, so
            // its settlement re-drives the capture.
            if self.state.checkpoint_prepare.is_some()
                && let Some(op_tx) = self.op_tx()
                && self
                    .relay_checkpoint_prepare(
                        super::maintenance::GcContinuation::SafepointFailure {
                            class,
                            retryable,
                            captured,
                        },
                        &op_tx,
                    )
                    .await
            {
                return;
            }
        }
        // Includes capture/serialization failures which may leave no write
        // handle: the required watermark and debt must both be satisfied.
        if let Err(error) = self.continuation_durability_gate().await {
            self.require_effect_recovery(format!("failed turn is not durably resumable: {error}"))
                .await;
        }
        self.finish_failed_turn(class, retryable).await;
    }

    pub(super) async fn finish_failed_turn(
        &mut self,
        class: agent_contracts::RuntimeFailureClass,
        retryable: bool,
    ) {
        let identity = self
            .state
            .turn
            .as_ref()
            .map(|turn| (turn.turn_id, self.state.task_id));
        self.settle_aborted_turn().await;
        if let Some((turn_id, task_id)) = identity {
            self.publish_turn_failed(turn_id, task_id, class, retryable)
                .await;
        }
    }

    /// 周转中最多排队 `USER_INPUT_QUEUE_CAP` 条。槽满则 Rejected。
    pub(super) async fn queue_user_dialogue(&mut self, content: String) -> AgentResult<()> {
        // 与 start_turn 同一入口策略：超限正文在持久化/入账前拒绝。
        if content.len() > USER_INPUT_MAX_BYTES {
            return Err(AgentError::InvalidRequest(format!(
                "user input is {} bytes, above the {USER_INPUT_MAX_BYTES} byte cap",
                content.len()
            )));
        }
        if self.state.pending_user_input.is_some() || self.steering_pending() {
            let _ = self.record_rejected_user_dialogue(&content).await;
            return Err(AgentError::InvalidRequest(format!(
                "agent is busy: a turn is already running and {USER_INPUT_QUEUE_CAP} user message is already queued"
            )));
        }
        let input_id = RuntimeInputId::new();
        let mut input = RuntimeInputEnvelope::user_dialogue(
            content.clone(),
            Some(input_id),
            self.state.task_id,
            None,
            None,
            None,
        )
        .with_lifecycle(InputLifecycle::Queued);
        self.seal_user_input(&mut input, &content).await?;
        input.causal_parent = self
            .state
            .turn
            .as_ref()
            .and_then(|turn| turn.applied_input.as_ref())
            .and_then(|applied| applied.input_id);
        self.emit_user_input(input.clone()).await?;
        self.state.pending_user_input = Some(QueuedUserDialogue { content, input });
        Ok(())
    }

    pub(super) async fn drain_queued_user_input(
        &mut self,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        if self.state.stopping
            || self.state.recovery_required
            || self.state.turn.is_some()
            || self
                .state
                .gc_work
                .as_ref()
                .is_some_and(|pending| pending.is_commit_in_flight())
            || self.state.pending_tool_cleanup.is_some()
            || self.proof_cleanup_pending()
        {
            return;
        }
        if self
            .state
            .tasks
            .active()
            .is_some_and(|task| self.state.inbox.paused(task))
        {
            return;
        }
        if self.steering_pending() {
            match self.begin_pending_steer(op_tx).await {
                Ok(false) => {}
                Ok(true) => return,
                Err(error) => {
                    if !self.state.recovery_required {
                        self.require_effect_recovery(format!(
                            "pending instruction could not start: {error}"
                        ))
                        .await;
                    }
                    return;
                }
            }
        }
        let Some(queued) = self.state.pending_user_input.take() else {
            return;
        };
        if let Err(error) = self
            .begin_applied_turn(queued.content, queued.input, op_tx)
            .await
        {
            let _ = self
                .core
                .emit_event(RuntimeEvent::Error {
                    message: format!("queued user input failed to start: {error}"),
                })
                .await;
        }
    }
}
