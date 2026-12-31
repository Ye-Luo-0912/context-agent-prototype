use super::*;

impl RuntimeActor {
    pub(super) fn observe(&self, observation: RuntimeObservation) {
        match observation {
            RuntimeObservation::Status(reply) => {
                let _ = reply.send(Ok(self.status_snapshot()));
            }
            RuntimeObservation::StatusWithTurnResult(reply) => {
                let mut status = self.status_snapshot();
                let journal = self.services.event_journal();
                tokio::spawn(async move {
                    status.last_turn_result = Some(match (journal, status.focus_task_id) {
                        (Some(journal), Some(task)) => {
                            crate::turn_result::last_turn_result(
                                journal.as_ref(),
                                task,
                                status.run_id,
                                Some(status.watermark),
                            )
                            .await
                        }
                        _ => agent_platform_protocol::WorkTurnResult::Unknown,
                    });
                    let _ = reply.send(Ok(status));
                });
            }
            RuntimeObservation::Inputs { task, reply } => {
                let _ = reply.send(self.ensure_serving().map(|()| self.input_receipts(task)));
            }
            RuntimeObservation::Input { task, id, reply } => {
                let _ = reply.send(self.query_input(task, id));
            }
        }
    }

    fn status_snapshot(&self) -> crate::work::RuntimeStatusSnapshot {
        let focus = self.state.task_id;
        let focused = focus.and_then(|task_id| self.state.tasks.get(task_id));
        crate::work::RuntimeStatusSnapshot {
            authority_recovery: self.core.recovery_status(),
            authority_recovery_operations: self.core.recovery_operations(),
            autonomous_recovery: self.autonomous_recovery_view(),
            active_turn_id: self.state.turn.as_ref().map(|turn| turn.turn_id),
            pending_tool_cleanup_operation_id: self.state.pending_tool_cleanup,
            model_cache_capabilities: self.services.model_transport().cache_capabilities(),
            cache_diagnostics: self.state.cache_diagnostics.snapshot(),
            usage_audit_pending: !self.state.usage_audit_failures.is_empty()
                || self.state.usage_audit_overflow,
            run_id: self.core.run_id(),
            serving: self.state.lifecycle == ActorLifecycle::Serving,
            watermark: self.core.event_sequence(),
            focus_task_id: focus,
            focus_goal: focused.map(|task| task.goal.clone()).unwrap_or_default(),
            focus_anchor_revision: focused.map(|task| task.anchor.revision).unwrap_or(0),
            tasks: self.state.tasks.list(),
            task_hot_state: self.state.tasks.hot_state_summary(),
            restore_evidence_degraded: self.state.restore_evidence_degraded.clone(),
            restore_evidence_omitted_runs: self.state.restore_evidence_omitted_runs,
            store_backpressure: self.state.store_backpressure.clone(),
            // F5: the budget the kernel actually enforces and the
            // typed continuation reason, so a headless client can
            // answer "what is configured?" and "can I continue?"
            // without a GUI and without parsing text.
            max_model_rounds: self.services.max_tool_rounds(),
            continue_readiness: self.continue_readiness(),
            last_turn_result: None,
        }
    }

    pub(super) async fn process(
        &mut self,
        command: RuntimeCommand,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) {
        if matches!(
            &command,
            RuntimeCommand::Start { .. }
                | RuntimeCommand::UserMessage { .. }
                | RuntimeCommand::ReplaceUserDirections { .. }
                | RuntimeCommand::ForgetUserDirections { .. }
                | RuntimeCommand::ReportGuideResult { .. }
                | RuntimeCommand::SetFocus { .. }
                | RuntimeCommand::StartWork { .. }
                | RuntimeCommand::SteerActiveTask { .. }
                | RuntimeCommand::ActivateTask { .. }
                | RuntimeCommand::SuspendTask { .. }
                | RuntimeCommand::ReplaceTaskToolRequirements { .. }
                | RuntimeCommand::UpdateTaskAnchor { .. }
                | RuntimeCommand::PatchTaskAnchor { .. }
                | RuntimeCommand::Pin { .. }
                | RuntimeCommand::CompleteTask { .. }
                | RuntimeCommand::ContinueActiveTask { .. }
                | RuntimeCommand::PrepareRestore { .. }
                | RuntimeCommand::FinalizeRestore { .. }
        ) && self.services.validate_task_workspace().is_err()
        {
            self.state.recovery_required = true;
        }
        match command {
            RuntimeCommand::GuideResults { task_id, reply } => {
                let _ = reply.send(self.guide_results(task_id));
            }
            RuntimeCommand::ReportGuideResult {
                task_id,
                turn_id,
                expected_revision,
                result,
                reason,
                reply,
            } => {
                match self
                    .report_guide_result(task_id, turn_id, expected_revision, result, reason)
                    .await
                {
                    Ok(revision) => {
                        self.finish_operator_edit_checkpoint(
                            maintenance::PendingOperatorEdit { revision, reply },
                            op_tx,
                        )
                        .await
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
            }
            RuntimeCommand::TaskUserDirections { reply } => {
                let _ = reply.send(Ok(self.user_direction_view()));
            }
            RuntimeCommand::ReplaceUserDirections {
                task_id,
                base_revision,
                content,
                reply,
            } => {
                if let Err(error) = self.check_user_direction_basis(task_id, base_revision) {
                    let _ = reply.send(Err(error));
                } else {
                    self.start_turn_with_history(content, reply, op_tx, true)
                        .await;
                }
            }
            RuntimeCommand::ForgetUserDirections {
                task_id,
                base_revision,
                input_ids,
                reply,
            } => {
                let result = self
                    .forget_prior_user_directions(task_id, base_revision, input_ids)
                    .await;
                match result {
                    Ok(revision) => {
                        self.finish_operator_edit_checkpoint(
                            maintenance::PendingOperatorEdit { revision, reply },
                            op_tx,
                        )
                        .await;
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
            }
            RuntimeCommand::Start { reply } => {
                let _ = reply.send(self.start_serving().await);
            }
            RuntimeCommand::EnableDurableTurnAdmission { reply } => {
                let result = self.ensure_idle().and_then(|_| {
                    if self.checkpoint_store().is_none() {
                        return Err(Self::checkpoint_store_missing_error());
                    }
                    self.state.durable_turn_admission = true;
                    Ok(())
                });
                let result = match result {
                    Ok(()) => {
                        let opened = Box::pin(self.open_steering_inbox()).await;
                        if let Err(error) = &opened {
                            self.require_effect_recovery(error.to_string()).await;
                        }
                        opened
                    }
                    err => err,
                };
                let _ = reply.send(result);
            }
            RuntimeCommand::EnableDurableAutonomousBudget {
                resume_with_unknown_usage,
                resume_with_model_change,
                reply,
            } => {
                let _ = reply.send(self.configure_durable_autonomous_budget(
                    resume_with_unknown_usage,
                    resume_with_model_change,
                ));
            }
            RuntimeCommand::EnableAutonomousExecution { policy, reply } => {
                let result = self.configure_autonomous_execution(policy, false);
                let _ = reply.send(result);
            }
            RuntimeCommand::EnableAutonomousVerifiedCompletion { policy, reply } => {
                let result = self.configure_autonomous_execution(policy, true);
                let _ = reply.send(result);
            }
            RuntimeCommand::ConfigureAutonomousTransportRecovery { limit, reply } => {
                let result = self.configure_autonomous_transport_recovery(limit);
                let _ = reply.send(result);
            }
            RuntimeCommand::ConfigureSettledProbeCompletion { enabled, reply } => {
                let result = self.ensure_idle().and_then(|()| {
                    if self.state.retain_settled_probe_failures == enabled {
                        return Ok(());
                    }
                    if !self.state.tasks.list().is_empty() {
                        return Err(AgentError::InvalidRequest(
                            "completion probe policy must be set before creating/restoring tasks"
                                .into(),
                        ));
                    }
                    self.state.retain_settled_probe_failures = enabled;
                    Ok(())
                });
                let _ = reply.send(result);
            }
            RuntimeCommand::ConfigureWorkTaskDefaults {
                mut defaults,
                reply,
            } => {
                let result = self.ensure_idle().and_then(|()| {
                    defaults.required_tools =
                        crate::task::normalize_tool_requirements(defaults.required_tools)?;
                    if defaults.completion_policy
                        == Some(crate::task::TaskCompletionPolicy::EvidenceRequired)
                        && defaults.acceptance_criteria.is_empty()
                    {
                        return Err(AgentError::InvalidRequest(
                            "EvidenceRequired work task defaults require at least one acceptance criterion"
                                .into(),
                        ));
                    }
                    if self.state.work_task_defaults.as_ref() == Some(&defaults) {
                        return Ok(());
                    }
                    if !self.state.tasks.list().is_empty() {
                        return Err(AgentError::InvalidRequest(
                            "work task defaults must be set before creating/restoring tasks".into(),
                        ));
                    }
                    self.state.work_task_defaults = Some(defaults);
                    Ok(())
                });
                let _ = reply.send(result);
            }
            RuntimeCommand::UserMessage { content, reply } => {
                self.start_turn(content, reply, op_tx).await;
            }
            RuntimeCommand::SetFocus { goal, reply } => {
                // A task is the long-lived entity; focus is the attention
                // inside it. The shared `apply_focus` transition keeps the
                // TaskManager commit sequenced after the engine's focus
                // change so the two can never diverge.
                let result = match self.ensure_idle() {
                    Err(error) => Err(error),
                    Ok(()) => self.apply_focus(goal).await.map(|_| ()),
                };
                let _ = reply.send(result);
            }
            RuntimeCommand::StartWork {
                goal,
                client_request_id,
                reply,
            } => {
                match self
                    .start_work(goal.clone(), client_request_id.clone(), op_tx)
                    .await
                {
                    Ok(submission)
                        if submission.disposition
                            == crate::work::WorkSubmissionDisposition::Accepted =>
                    {
                        let record = crate::work::WorkSubmissionRecord {
                            payload_digest: crate::work::submission_payload_digest(&goal),
                            goal,
                            client_request_id,
                            task_id: submission.task_id,
                            turn_id: submission.turn_id,
                        };
                        self.set_turn_start_reply(maintenance::TurnStartReply::Work(
                            reply, submission, record,
                        ));
                    }
                    result => {
                        let _ = reply.send(result);
                    }
                }
            }
            RuntimeCommand::InputReceipts { task, reply } => {
                self.observe(RuntimeObservation::Inputs { task, reply });
            }
            RuntimeCommand::WorkInput { request, reply } => {
                let result = Box::pin(self.control_input(request, op_tx)).await;
                let _ = reply.send(result);
            }
            RuntimeCommand::SteerActiveTask {
                instruction,
                expected_task_id,
                reply,
            } => {
                self.steer_active_task(instruction, expected_task_id, reply, op_tx)
                    .await;
            }
            RuntimeCommand::ActivateTask { task_id, reply } => {
                if let Err(error) = self.services.validate_task_workspace() {
                    let error = self.context_transition_failed(error);
                    let _ = reply.send(Err(error));
                    return;
                }
                let previously_active = self.state.tasks.active();
                if previously_active == Some(task_id) {
                    // Already on it: nothing to move, and re-running the focus
                    // transition would bump the generation for no change.
                    let _ = reply.send(Ok(crate::work::TaskActivation {
                        task_id,
                        previously_active,
                        already_active: true,
                    }));
                    return;
                }
                let result = match self.ensure_idle().and_then(|_| self.next_focus_revision()) {
                    Ok(next_focus_revision) => match self.state.tasks.prepare_activate(task_id) {
                        None => Err(AgentError::InvalidRequest(format!(
                            "task {task_id} does not exist or is completed"
                        ))),
                        Some(txn) => {
                            let goal = self
                                .state
                                .tasks
                                .get(task_id)
                                .map(|task| task.goal.clone())
                                .unwrap_or_default();
                            let event_goal = goal.clone();
                            match self.bump_generation() {
                                Err(error) => Err(error),
                                Ok(_) => match self.services.set_focus(task_id, goal).await {
                                    Ok(report) => {
                                        self.state.tasks.commit(txn);
                                        self.state.task_id = Some(task_id);
                                        self.state.last_assistant_artifact = None;
                                        self.state
                                            .task_requirement_high_water
                                            .entry(task_id)
                                            .or_insert(0);
                                        self.state.focus_revision = next_focus_revision;
                                        self.publish_context_transition(
                                            RuntimeEvent::FocusChanged {
                                                task_id,
                                                goal: event_goal,
                                            },
                                            ContextMaintenanceTrigger::FocusChanged,
                                            report,
                                        )
                                        .await
                                    }
                                    Err(error) => Err(self.context_transition_failed(error)),
                                },
                            }
                        }
                    },
                    Err(error) => Err(error),
                };
                let _ = reply.send(result.map(|()| crate::work::TaskActivation {
                    task_id,
                    previously_active,
                    already_active: false,
                }));
            }
            RuntimeCommand::SuspendTask {
                expected_task_id,
                reply,
            } => {
                let active = self.state.tasks.active();
                // F5: the expectation is compared here, inside the serialized
                // step, before any transition is prepared.
                if let Some(expected) = expected_task_id
                    && active != Some(expected)
                {
                    let _ = reply.send(Ok(crate::work::SuspendOutcome::ExpectedTaskMismatch {
                        active_task_id: active,
                    }));
                    return;
                }
                let result = match self.ensure_idle().and_then(|_| self.next_focus_revision()) {
                    Ok(next_focus_revision) => match self.state.tasks.prepare_suspend() {
                        None => Ok(()),
                        Some(txn) => match self.bump_generation() {
                            Err(error) => Err(error),
                            Ok(_) => match self.services.clear_focus().await {
                                Ok(report) => {
                                    self.state.tasks.commit(txn);
                                    self.state.task_id = None;
                                    self.state.last_assistant_artifact = None;
                                    self.state.focus_revision = next_focus_revision;
                                    self.publish_context_transition(
                                        RuntimeEvent::FocusCleared,
                                        ContextMaintenanceTrigger::FocusChanged,
                                        report,
                                    )
                                    .await
                                }
                                Err(error) => Err(self.context_transition_failed(error)),
                            },
                        },
                    },
                    Err(error) => Err(error),
                };
                let _ = reply.send(result.map(|()| match active {
                    Some(task_id) => crate::work::SuspendOutcome::Suspended { task_id },
                    None => crate::work::SuspendOutcome::NoActiveTask,
                }));
            }
            RuntimeCommand::ListTasks { reply } => {
                let _ = reply.send(Ok(self.state.tasks.list()));
            }
            RuntimeCommand::TaskPlanView { reply } => {
                let view = self
                    .state
                    .task_id
                    .and_then(|task_id| self.state.tasks.get(task_id))
                    .map(|task| crate::task::task_anchor_view(&task.anchor));
                let _ = reply.send(Ok(view));
            }
            RuntimeCommand::ReplaceTaskToolRequirements {
                task_id,
                base_revision,
                entries,
                reply,
            } => {
                let result = match self.ensure_idle() {
                    Err(error) => Err(error),
                    Ok(()) => {
                        self.set_task_tool_requirements(task_id, base_revision, entries)
                            .await
                    }
                };
                let _ = reply.send(result);
            }
            RuntimeCommand::UpdateTaskAnchor {
                task_id,
                base_revision,
                anchor,
                reply,
            } => {
                let result = match self.ensure_idle() {
                    Err(error) => Err(error),
                    Ok(()) => match self.state.tasks.prepare_replace_anchor(
                        task_id,
                        base_revision,
                        anchor,
                    ) {
                        Err(error) => Err(error),
                        Ok((txn, revision, changed_fields)) => {
                            if changed_fields.is_empty() {
                                // Equivalent anchor: idempotent, no change
                                // event, no generation bump.
                                self.state.tasks.commit(txn);
                                Ok(revision)
                            } else {
                                let patch_kind = changed_fields_kind(&changed_fields);
                                match self.bump_generation() {
                                    Err(error) => Err(error),
                                    Ok(_) => {
                                        match self
                                            .core
                                            .emit_event(RuntimeEvent::TaskAnchorChanged {
                                                task_id,
                                                revision,
                                                changed_fields,
                                                patch_kind,
                                            })
                                            .await
                                        {
                                            Err(error) => Err(error),
                                            Ok(()) => {
                                                self.state.tasks.commit(txn);
                                                Ok(revision)
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    },
                };
                let _ = reply.send(result);
            }
            RuntimeCommand::PatchTaskAnchor {
                task_id,
                base_revision,
                patch,
                reply,
            } => {
                let result = match self.ensure_idle() {
                    Err(error) => Err(error),
                    Ok(()) => {
                        match self
                            .state
                            .tasks
                            .prepare_patch_anchor(task_id, base_revision, &patch)
                        {
                            Err(error) => Err(error),
                            Ok((txn, revision, changed_fields, kind)) => {
                                if changed_fields.is_empty() {
                                    // Equivalent patch: idempotent, no change
                                    // event, no generation bump.
                                    self.state.tasks.commit(txn);
                                    Ok(revision)
                                } else {
                                    // Boundary patches touch user authority
                                    // (goal / constraints / waiver) and must
                                    // clear the approval gate first; autonomous
                                    // patches apply directly.
                                    if kind == AnchorPatchKind::Boundary
                                        && let Err(error) =
                                            self.authorize_anchor_patch(&patch).await
                                    {
                                        Err(error)
                                    } else {
                                        match self.bump_generation() {
                                            Err(error) => Err(error),
                                            Ok(_) => {
                                                match self
                                                    .core
                                                    .emit_event(RuntimeEvent::TaskAnchorChanged {
                                                        task_id,
                                                        revision,
                                                        changed_fields,
                                                        patch_kind: kind,
                                                    })
                                                    .await
                                                {
                                                    Err(error) => Err(error),
                                                    Ok(()) => {
                                                        self.state.tasks.commit(txn);
                                                        self.accrue_checkpoint_debt(
                                                            crate::checkpoint::CheckpointDebtReason::TaskAnchorChanged,
                                                        );
                                                        Ok(revision)
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                };
                let _ = reply.send(result);
            }
            RuntimeCommand::Pin { content, reply } => {
                let result = match self.ensure_idle() {
                    Ok(()) => {
                        if content.chars().count() > MAX_PINNED_CONTENT_CHARS {
                            Err(AgentError::InvalidRequest(format!(
                                "pinned content is {} chars, above the {MAX_PINNED_CONTENT_CHARS} cap",
                                content.chars().count()
                            )))
                        } else {
                            let event_content = content.clone();
                            match self.services.pin(content).await {
                                Ok(report) => {
                                    self.publish_context_transition(
                                        RuntimeEvent::Pinned {
                                            content: event_content,
                                        },
                                        ContextMaintenanceTrigger::FocusChanged,
                                        report,
                                    )
                                    .await
                                }
                                Err(error) => Err(self.context_transition_failed(error)),
                            }
                        }
                    }
                    Err(error) => Err(error),
                };
                let _ = reply.send(result);
            }
            RuntimeCommand::CompleteTask { summary, reply } => {
                // EXEC-7 (R2-08): a settled commit comes back with the reply
                // channel owned; a parked one hands the reply to the resume,
                // which settles it after the spawned checkpoint maintenance.
                let outcome = match self.ensure_idle().and_then(|_| self.next_focus_revision()) {
                    Ok(next_focus_revision) => {
                        self.commit_completion(
                            CompletionIntent::ExplicitOperator,
                            summary,
                            Vec::new(),
                            next_focus_revision,
                            Some(reply),
                        )
                        .await
                    }
                    Err(error) => {
                        crate::actor::turn::CompletionCommitOutcome::Settled(Err(error), None)
                    }
                };
                if let crate::actor::turn::CompletionCommitOutcome::Settled(result, Some(reply)) =
                    outcome
                {
                    let _ = reply.send(result);
                }
            }
            RuntimeCommand::Checkpoint {
                for_persistence,
                reply,
            } => {
                // EXEC-7 (R2-08): the capture's maintenance parks the reply
                // on the boundary lane, so a slow engine never blocks the
                // actor's other commands while the reply still carries the
                // same authoritative snapshot.
                match self.ensure_idle_for_capture() {
                    Ok(()) => {
                        if for_persistence {
                            let Some(sequence) = self.state.snapshot_sequence.checked_add(1) else {
                                let _ = reply.send(Err(AgentError::Internal(
                                    "snapshot sequence exhausted".into(),
                                )));
                                return;
                            };
                            self.state.snapshot_sequence = sequence;
                        }
                        self.begin_read_only_capture(reply, op_tx).await;
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
            }
            RuntimeCommand::ContinueActiveTask {
                expected_task_id,
                reply,
            } => {
                // F5: compare the caller's expected task against the live
                // active task before the continuation touches anything. A
                // mismatch starts no turn and re-reads no directive.
                if let Some(expected) = expected_task_id
                    && self.state.tasks.active() != Some(expected)
                {
                    let _ = reply.send(Ok(crate::work::ContinueOutcome::ExpectedTaskMismatch {
                        active_task_id: self.state.tasks.active(),
                    }));
                    return;
                }
                let result = match self.ensure_idle() {
                    Ok(()) => Box::pin(self.continue_active_task_turn(op_tx)).await,
                    Err(error) => Err(error),
                };
                match result {
                    Ok(task_id) => {
                        let turn_id = self
                            .state
                            .turn
                            .as_ref()
                            .expect("prepared continuation")
                            .turn_id;
                        self.set_turn_start_reply(maintenance::TurnStartReply::Continue(
                            reply, task_id, turn_id,
                        ));
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
            }
            RuntimeCommand::StatusSnapshot { reply } => {
                self.observe(RuntimeObservation::Status(reply));
            }
            RuntimeCommand::StatusSnapshotWithTurnResult { reply } => {
                self.observe(RuntimeObservation::StatusWithTurnResult(reply));
            }
            RuntimeCommand::PrepareRestore { checkpoint, reply } => {
                let result = match self.ensure_serving() {
                    Ok(()) => self.prepare_restore(checkpoint).await,
                    Err(error) => Err(error),
                };
                let _ = reply.send(result);
            }
            RuntimeCommand::FinalizeRestore {
                restore_id,
                capabilities_applied,
                reply,
            } => {
                let result = match self.ensure_serving() {
                    Ok(()) => {
                        self.finalize_restore(restore_id, capabilities_applied)
                            .await
                    }
                    Err(error) => Err(error),
                };
                let _ = reply.send(result);
            }
            RuntimeCommand::EmitDiagnostics { reply } => {
                // Diagnostics persist events, so they must follow the startup
                // format marker even though the engine query itself is read-only.
                let result = match self.ensure_serving() {
                    Ok(()) => self.core.emit_diagnostics().await,
                    Err(error) => Err(error),
                };
                let _ = reply.send(result);
            }
            RuntimeCommand::InspectContext { limit, reply } => {
                let _ = reply.send(self.services.inspect_context(limit).await);
            }
            RuntimeCommand::TaskCompletionLookup { task_id, reply } => {
                // EXEC-8 (R2-09): read-only, no fences that could starve —
                // the hot check is one table scan; the cold path reads a
                // bounded tail of the durable journal. No model, no tool,
                // no checkpoint write.
                if self.state.tasks.get(task_id).is_some() {
                    let _ = reply.send(Ok(crate::work::TaskCompletionLookup::Hot));
                    return;
                }
                // EXEC-8 残余 (R3-11): the cold scan runs on its own task —
                // the actor's command branch never waits on journal I/O, so
                // status/cancel/stop stay live during a long scan.
                let journal = self.services.event_journal();
                let runs = {
                    let mut runs = vec![self.core.run_id()];
                    runs.extend(self.state.journal_runs.iter().copied().rev());
                    runs
                };
                tokio::spawn(async move {
                    let result =
                        crate::work::cold_completion_lookup_in(&journal, &runs, task_id).await;
                    let _ = reply.send(result);
                });
            }
            RuntimeCommand::TaskDetail { task_id, reply } => {
                // Read-only, like StatusSnapshot: no idle fence, no model
                // round, no checkpoint. Unknown tasks are a typed error.
                let result = match self.state.tasks.get(task_id) {
                    Some(task) => Ok(crate::work::TaskDetailSnapshot {
                        task: crate::task::TaskInfo {
                            id: task.id,
                            goal: task.goal.clone(),
                            status: task.status,
                            tool_requirement_revision: task.tool_requirements.revision,
                            tool_requirement_count: task.tool_requirements.entries.len(),
                            anchor_revision: task.anchor.revision,
                        },
                        anchor: crate::task::task_anchor_view(&task.anchor),
                    }),
                    None => Err(AgentError::InvalidRequest(format!(
                        "task not found: {task_id}"
                    ))),
                };
                let _ = reply.send(result);
            }
            RuntimeCommand::TaskVerification { task_id, reply } => {
                let Some(task) = self.state.tasks.get(task_id) else {
                    let _ = reply.send(Err(AgentError::InvalidRequest(format!(
                        "task not found: {task_id}"
                    ))));
                    return;
                };
                let mut task = task.clone();
                let mut active_turn = None;
                if self.state.task_id == Some(task_id)
                    && let Some(turn) = &self.state.turn
                {
                    task.resume = turn.execution.clone();
                    active_turn = Some(turn.turn_id);
                }
                let services = self.services.clone();
                tokio::spawn(async move {
                    let value =
                        crate::work::task_verification_view(&task, &services, active_turn).await;
                    let _ = reply.send(Ok(value));
                });
            }
            RuntimeCommand::TaskVerificationActions { task_id, reply } => {
                if self.state.tasks.get(task_id).is_none() {
                    let _ = reply.send(Err(AgentError::InvalidRequest(format!(
                        "task not found: {task_id}"
                    ))));
                    return;
                }
                let journal = self.services.event_journal();
                let run = self.core.run_id();
                tokio::spawn(async move {
                    let result =
                        crate::work::verification_action_history(journal.as_deref(), task_id, run)
                            .await;
                    let _ = reply.send(result);
                });
            }
            RuntimeCommand::QueryWorkSubmission {
                client_request_id,
                payload_digest,
                reply,
            } => {
                // Read-only, like TaskDetail: no idle fence, no model round,
                // no checkpoint. The ledger is bounded and process-local, so
                // an id outside it is `Unknown` — the honest fact, never a
                // claim that the request was not executed.
                let query = match self
                    .state
                    .work_submissions
                    .iter()
                    .find(|record| record.client_request_id == client_request_id)
                {
                    Some(record) => crate::work::WorkSubmissionQuery::Recorded {
                        task_id: record.task_id,
                        payload_digest: record.payload_digest.clone(),
                        matches: payload_digest
                            .as_deref()
                            .map(|asked| asked == record.payload_digest),
                    },
                    None => crate::work::WorkSubmissionQuery::Unknown,
                };
                let _ = reply.send(Ok(query));
            }
            RuntimeCommand::QueryOperation {
                operation_id,
                reply,
            } => {
                // Authority queries are intentionally available while the
                // runtime is fenced: recovery tooling needs the exact truth
                // in order to decide whether mutation may resume.
                let _ = reply.send(Ok(self.core.query_operation(operation_id)));
            }
            RuntimeCommand::CancelOperation { identity, reply } => {
                let result = match self.ensure_serving() {
                    Ok(()) => self.cancel_operation(identity).await,
                    Err(error) => Err(error),
                };
                if result.is_ok() {
                    self.drain_queued_user_input(op_tx).await;
                }
                let _ = reply.send(result);
            }
            RuntimeCommand::CancelTurn {
                expected,
                interrupt_commit,
                reply,
            } => {
                // F5: an expectation is checked against the LIVE turn here,
                // in the same serialized step that would cancel it. A client
                // that snapshotted a turn which has since ended cancels
                // nothing instead of killing its successor.
                if let Some(expected) = expected.filter(|expected| !expected.is_empty()) {
                    let live_task = self.state.task_id;
                    let live_turn = self.state.turn.as_ref().map(|turn| turn.turn_id);
                    let task_matches = expected
                        .task_id
                        .is_none_or(|task_id| live_task == Some(task_id));
                    let turn_matches = expected
                        .turn_id
                        .is_none_or(|turn_id| live_turn == Some(turn_id));
                    if !task_matches || !turn_matches {
                        let _ =
                            reply.send(Ok(crate::work::CancelOutcome::ExpectedIdentityMismatch {
                                active_task_id: live_task,
                                active_turn_id: live_turn,
                            }));
                        return;
                    }
                }
                let result = match self.ensure_serving() {
                    Ok(()) => {
                        if !interrupt_commit
                            && let Some(turn) = self.state.turn.as_ref()
                            && (turn.turn_state == TurnState::Committing
                                || self.input_commit_in_progress()
                                || self.task_note_writing()
                                || self.state.effect_commit.is_some())
                        {
                            // The finalization owner is already persisting
                            // accepted observations. Decline before advancing
                            // the Core generation or touching that worker.
                            let outcome = if self.state.recovery_required {
                                Err(AgentError::RecoveryRequired(
                                    "turn commit already requires recovery".into(),
                                ))
                            } else {
                                Ok(crate::work::CancelOutcome::CommitInProgress {
                                    task_id: self.state.task_id,
                                    turn_id: turn.turn_id,
                                })
                            };
                            let _ = reply.send(outcome);
                            return;
                        }
                        self.cancel_turn(TurnCancellationReason::Requested, None)
                            .await
                    }
                    Err(error) => Err(error),
                };
                if result.is_ok() {
                    self.drain_queued_user_input(op_tx).await;
                }
                let _ = reply.send(result.map(crate::work::CancelOutcome::Acknowledged));
            }
            RuntimeCommand::Stop { .. } => unreachable!("Stop is handled in the run loop"),
        }
    }
}

impl RuntimeActor {}
