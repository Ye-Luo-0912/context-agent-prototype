//! Check scope is a TaskAnchor proposal; this module only joins trusted,
//! checkpointed observations and known resource versions. No PASS authority.
use super::ExecutionState;
use agent_contracts::{
    ArgumentRepairView, ResourceFreshness, ResourceKey, ToolCall, ToolFailureClass, ToolOutput,
    ValidationCheckProposal, ValidationCheckView, ValidationObservationView,
};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CheckObservation {
    pub id: String,
    pub definition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_start_operation_id: Option<agent_contracts::OperationId>,
    pub observation: ValidationObservationView,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unresolved: Option<agent_contracts::UnresolvedValidationObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<ValidationCheckProposal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<agent_contracts::ValidationEvidenceBasis>,
}

pub(crate) fn observation_needs_attention(observation: &ValidationObservationView) -> bool {
    super::state::execution_outcome(observation.ok, observation.process.as_ref()) == Some(false)
        || observation
            .reported
            .as_ref()
            .is_some_and(|report| report.needs_attention())
}

impl ExecutionState {
    /// Scoped reuse needs the original native observation as well as Core's
    /// independent exact-PASS test. Unchanged references can reuse; a new
    /// definition, instance, failure, or unknown launch basis cannot.
    pub(crate) fn validation_reuse_is_current(
        &self,
        context: &super::ValidationDispatchContext,
        argument_digest: &str,
    ) -> bool {
        if !context.requested {
            return true;
        }
        let Some(check) = &context.check else {
            return false;
        };
        let Some(row) = self.validation_check_observations.iter().find(|row| {
            row.id == check.id
                && row.definition == agent_contracts::validation_check_definition(check)
        }) else {
            return false;
        };
        if row.unresolved.is_some()
            || !row.observation.host_verification
            || observation_needs_attention(&row.observation)
            || row
                .observation
                .invocation
                .as_ref()
                .is_none_or(|invocation| {
                    invocation.identity.argument_digest.to_string() != argument_digest
                })
            || super::state::execution_outcome(row.observation.ok, row.observation.process.as_ref())
                != Some(true)
            || !check.source_paths.is_empty()
                && self.validation_source_basis_current(&check.source_paths, &row.observation)
                    != Some(true)
        {
            return false;
        }
        let Some(basis) = &row.basis else {
            return false;
        };
        if basis.invalidated.is_some() || basis.origin_world_revision != self.workspace_revision {
            return false;
        }
        match (&basis.runtime_target, &context.runtime_target) {
            (None, None) => true,
            (Some(old), Some(now)) => {
                old.status == agent_contracts::ValidationRuntimeStatus::LaunchBasisCurrent
                    && now.status == old.status
                    && old.session_id == now.session_id
                    && old.invocation == now.invocation
                    && old.launch_sources == now.launch_sources
            }
            _ => false,
        }
    }

    pub(crate) fn invalidate_validation_checks(
        &mut self,
        output: &ToolOutput,
        footprint: &agent_contracts::MutationFootprint,
    ) {
        use agent_contracts::{MutationFootprint, ValidationInvalidationReason as Reason};
        let native_footprint = output
            .native_execution_facts()
            .map(|facts| facts.mutation_footprint(output.ok, output.may_mutate_workspace()));
        let footprint = native_footprint.as_ref().unwrap_or(footprint);
        let same_session = output.native_execution_facts().and_then(|facts| {
            (output.tool_name == "process.session")
                .then(|| {
                    facts
                        .invocation()
                        .map(|invocation| invocation.identity.operation_id)
                        .or_else(|| {
                            output.metadata["session_origin"]["start_operation_id"]
                                .as_str()
                                .and_then(|id| id.parse::<agent_contracts::OperationId>().ok())
                        })
                })
                .flatten()
        });
        for row in &mut self.validation_check_observations {
            let mut reason = match footprint {
                MutationFootprint::None => None,
                MutationFootprint::Unknown
                    if same_session.is_some() && same_session == row.session_start_operation_id =>
                {
                    None
                }
                MutationFootprint::Unknown => Some(Reason::OpaqueStateChange),
                MutationFootprint::Known(touches) => touches
                    .iter()
                    .any(|touch| {
                        row.proposal
                            .as_ref()
                            .is_some_and(|proposal| proposal.source_paths.contains(&touch.path))
                            || row
                                .observation
                                .source_versions
                                .iter()
                                .any(|source| source.path == touch.path)
                    })
                    .then_some(Reason::SourceChanged),
            };
            if let Some(target) = row
                .basis
                .as_ref()
                .and_then(|basis| basis.runtime_target.as_ref())
                && let Some(session_id) = target.session_id.as_ref()
                && output.native_execution_facts().is_some_and(|facts| {
                    facts.process_session_id() == Some(session_id)
                        && facts.process_outcome().is_some_and(|process| {
                            process.state != agent_contracts::ExecutionProcessState::Running
                        })
                })
            {
                reason = Some(Reason::RuntimeTargetChanged);
            }
            if let (Some(reason), Some(basis)) = (reason, row.basis.as_mut())
                && basis.invalidated.is_none()
            {
                basis.invalidated = Some(agent_contracts::ValidationInvalidation {
                    reason,
                    world_revision: self.workspace_revision,
                    call_id: Some(output.call_id.clone()),
                });
            }
        }
    }

    pub(crate) fn invalidate_validation_after_restore(&mut self) {
        // File identities survive a checkpoint. The outside workspace may
        // have changed even when the task only read files. The next native
        // hash check can confirm a matching body without asking the model
        // to read it again. A missing path may also have reappeared.
        for fact in &mut self.checked_files {
            fact.freshness = ResourceFreshness::NeedsRevalidation;
        }
        for instance in &mut self.runtime_instances {
            instance.continuity_lost = true;
            instance.restored = true;
        }
        for row in &mut self.validation_check_observations {
            if let Some(basis) = row.basis.as_mut()
                && basis.invalidated.is_none()
            {
                basis.invalidated = Some(agent_contracts::ValidationInvalidation {
                    reason: agent_contracts::ValidationInvalidationReason::RestoredRuntime,
                    world_revision: self.workspace_revision,
                    call_id: None,
                });
            }
        }
    }

    /// Checkpoint structure, not an authority proof. Evidence may come from
    /// an ancestor run, but a present TaskId cannot be transplanted to a
    /// different task. Missing legacy invocation/task identity stays unknown.
    pub(crate) fn validate_validation_task_identity(
        &self,
        task_id: agent_contracts::TaskId,
    ) -> Result<(), String> {
        if self
            .runtime_instances
            .iter()
            .any(|instance| instance.invocation.identity.task_id != Some(task_id))
        {
            return Err("native runtime instance belongs to another task".into());
        }
        let linked = self.validation_check_observations.iter().flat_map(|row| {
            std::iter::once(&row.observation)
                .chain(row.unresolved.iter().map(|prior| &prior.observation))
        });
        for observation in self
            .validation_observations
            .iter()
            .chain(linked)
            .chain(self.repair_observation())
        {
            if observation
                .invocation
                .as_ref()
                .and_then(|invocation| invocation.identity.task_id)
                .is_some_and(|observed_task| observed_task != task_id)
            {
                return Err("native validation invocation belongs to another task".into());
            }
        }
        if self.validation_check_observations.iter().any(|row| {
            row.basis
                .as_ref()
                .and_then(|basis| basis.consumer_after.as_ref())
                .is_some_and(|prior| prior.invocation.identity.task_id != Some(task_id))
        }) {
            return Err("delivery preparation belongs to another task".into());
        }
        Ok(())
    }
    /// Removed unfinished evidence shares the unchanged six-row envelope
    /// with current nodes. It is history, not mandatory business work.
    pub(crate) fn validate_validation_check_update(
        &self,
        checks: &[ValidationCheckProposal],
    ) -> Result<(), String> {
        agent_contracts::validate_validation_checks(checks)?;
        let retained = self
            .validation_check_observations
            .iter()
            .filter(|row| {
                self.validation_row_needs_retention(row)
                    && !checks.iter().any(|check| check.id == row.id)
            })
            .count();
        if checks.len() + retained > agent_contracts::MAX_VALIDATION_CHECKS {
            return Err(format!(
                "validation nodes plus {retained} retained evidence rows exceed the {} cap; keep original ids while revising scope or rechecking; removal does not erase evidence",
                agent_contracts::MAX_VALIDATION_CHECKS
            ));
        }
        Ok(())
    }

    /// Active, retained and detached views must resolve the same immutable
    /// target against current native lifecycle facts. Stored evidence remains
    /// unchanged; projection cannot refresh its consumer or clear invalidation.
    fn project_validation_basis(
        &self,
        check: &ValidationCheckProposal,
        row: &CheckObservation,
    ) -> Option<agent_contracts::ValidationEvidenceBasis> {
        let mut projected = row.basis.clone();
        if let Some(basis) = projected.as_mut()
            && let Some(target) = basis.runtime_target.as_ref()
            && let Some(invocation) = target.invocation.as_ref()
            && let Some(session_id) = target.session_id
        {
            let mut pinned = check.clone();
            pinned.runtime_target = Some(session_id);
            if let Some(current) = self.runtime_basis(
                &pinned,
                invocation.identity.task_id,
                invocation.identity.run_id,
            ) {
                let mut current = current;
                if check.runtime_target.is_none()
                    && !matches!(
                        current.status,
                        agent_contracts::ValidationRuntimeStatus::Restored
                            | agent_contracts::ValidationRuntimeStatus::Terminated
                    )
                    && self
                        .runtime_instances
                        .iter()
                        .find(|instance| instance.session_id == session_id)
                        .and_then(|instance| instance.check.as_ref())
                        .is_some_and(|original| {
                            agent_contracts::validation_check_definition(original)
                                != agent_contracts::validation_check_definition(check)
                        })
                {
                    current.status = agent_contracts::ValidationRuntimeStatus::DefinitionChanged;
                }
                basis.runtime_target = Some(current);
            }
        }
        projected
    }

    fn validation_row_needs_retention(&self, row: &CheckObservation) -> bool {
        if row.unresolved.is_some() || observation_needs_attention(&row.observation) {
            return true;
        }
        let paths = row
            .proposal
            .as_ref()
            .map(|p| p.source_paths.clone())
            .unwrap_or_else(|| {
                row.observation
                    .source_versions
                    .iter()
                    .map(|s| s.path.clone())
                    .collect()
            });
        let proposal = row
            .proposal
            .clone()
            .unwrap_or_else(|| ValidationCheckProposal {
                id: row.id.clone(),
                source_paths: paths.clone(),
                ..Default::default()
            });
        ValidationCheckView {
            basis: self.project_validation_basis(&proposal, row),
            proposal,
            observation: Some(row.observation.clone()),
            source_basis_current: self.validation_source_basis_current(&paths, &row.observation),
            ..Default::default()
        }
        .delivery_followup()
        .is_some()
    }

    fn validation_source_basis_current(
        &self,
        paths: &[String],
        observed: &ValidationObservationView,
    ) -> Option<bool> {
        if paths.is_empty() {
            return None;
        }
        let current = self.validation_source_versions(paths);
        if current.iter().any(|now| {
            observed
                .source_versions
                .iter()
                .any(|old| old.path == now.path && old.revision != now.revision)
        }) {
            return Some(false);
        }
        (current.len() == paths.len()
            && current
                .iter()
                .all(|now| observed.source_versions.contains(now)))
        .then_some(true)
    }
    /// Preserve the last explicitly invoked active repair across diagnostic
    /// rounds; rotate unselected checks only when no active repair exists.
    /// These are observation priorities, never acceptance or loaded versions.
    pub(crate) fn validation_source_paths(
        &self,
        checks: &[ValidationCheckProposal],
        round: usize,
    ) -> Vec<String> {
        let repair = self.repair_source_paths(checks);
        if !repair.is_empty() {
            return repair;
        }
        // Projection also retains removed negative history. Its row order is
        // not an index into the active plan, so join by current node identity.
        let followup_ids = self
            .project_validation_checks(checks)
            .into_iter()
            .filter(|view| !view.detached && view.delivery_followup().is_some())
            .map(|view| view.proposal.id)
            .collect::<Vec<_>>();
        if let Some(check) = self
            .validation_check_observations
            .iter()
            .rev()
            .find_map(|row| {
                checks.iter().find(|check| {
                    check.id == row.id
                        && row.definition == agent_contracts::validation_check_definition(check)
                        && !check.source_paths.is_empty()
                        && followup_ids.contains(&check.id)
                })
            })
        {
            return check.source_paths.clone();
        }
        let pairs = checks
            .iter()
            .take(agent_contracts::MAX_VALIDATION_CHECKS)
            .filter(|check| {
                !check.source_paths.is_empty()
                    && check.source_paths.len() <= agent_contracts::MAX_VALIDATION_SOURCES
            })
            .collect::<Vec<_>>();
        let followup = pairs
            .iter()
            .copied()
            .filter(|check| followup_ids.contains(&check.id))
            .collect::<Vec<_>>();
        let candidates = if followup.is_empty() {
            &pairs
        } else {
            &followup
        };
        candidates
            .get(round % candidates.len().max(1))
            .map(|check| check.source_paths.clone())
            .unwrap_or_default()
    }

    pub(crate) fn validation_source_versions(&self, paths: &[String]) -> Vec<ResourceKey> {
        paths
            .iter()
            .take(agent_contracts::MAX_VALIDATION_SOURCES)
            .filter_map(|path| {
                self.checked_files
                    .iter()
                    .find(|fact| {
                        fact.path == *path
                            && fact.freshness == ResourceFreshness::Fresh
                            && !fact.digest.is_empty()
                    })
                    .map(|fact| ResourceKey {
                        path: fact.path.clone(),
                        revision: Some(fact.digest.clone()),
                    })
            })
            .collect()
    }

    /// Captured workspace basis is sampled before an opaque invocation
    /// invalidates it. It describes observed bytes, not what the child loaded.
    #[cfg(test)]
    pub(crate) fn associate_validation_check(
        &mut self,
        check: &ValidationCheckProposal,
        output: &ToolOutput,
        sources: Vec<ResourceKey>,
    ) {
        self.associate_validation_check_pinned(check, output, sources, None);
    }

    pub(crate) fn associate_validation_check_pinned(
        &mut self,
        check: &ValidationCheckProposal,
        output: &ToolOutput,
        mut sources: Vec<ResourceKey>,
        pinned_target: Option<agent_contracts::ValidationRuntimeBasis>,
    ) {
        if let Some(facts) = output.native_execution_facts()
            && let Some(instance) = facts.process_session_id().and_then(|id| {
                self.runtime_instances
                    .iter_mut()
                    .find(|instance| instance.session_id == *id)
            })
            && instance.invocation.identity.call_id == output.call_id
            && instance.check.is_none()
        {
            instance.check = Some(check.clone());
        }
        // A new native session receipt outranks an automatic target sampled
        // before that session existed. Explicit target proposals still mean
        // a checker process aimed at the selected external managed instance.
        let new_instance = output.native_execution_facts().and_then(|facts| {
            (output.tool_name == "process.session"
                && check.runtime_target.is_none()
                && facts
                    .invocation()
                    .is_some_and(|invocation| invocation.identity.call_id == output.call_id))
            .then(|| facts.process_session_id().copied())
            .flatten()
        });
        let pinned_target = if let Some(id) = new_instance {
            let mut exact = check.clone();
            exact.runtime_target = Some(id);
            output
                .native_execution_facts()
                .and_then(|facts| facts.invocation().cloned())
                .and_then(|invocation| {
                    self.runtime_basis(
                        &exact,
                        invocation.identity.task_id,
                        invocation.identity.run_id,
                    )
                })
        } else {
            pinned_target
        };
        let mut runtime_target = pinned_target.or_else(|| {
            let invocation = output
                .native_execution_facts()
                .and_then(|facts| facts.invocation().cloned());
            let Some(invocation) = invocation else {
                return (check.runtime_target.is_some()
                    || self.runtime_history == super::NativeRuntimeHistory::Unknown
                    || self.runtime_instance_overflow
                    || self.runtime_instances.iter().any(|instance| {
                        instance
                            .check
                            .as_ref()
                            .is_some_and(|original| original.id == check.id)
                    }))
                .then_some(agent_contracts::ValidationRuntimeBasis {
                    session_id: check.runtime_target,
                    ..Default::default()
                });
            };
            self.runtime_basis(
                check,
                invocation.identity.task_id,
                invocation.identity.run_id,
            )
        });
        if output
            .native_execution_facts()
            .is_none_or(|facts| facts.invocation().is_none())
            && let Some(target) = runtime_target.as_mut()
        {
            target.status = agent_contracts::ValidationRuntimeStatus::Unobserved;
        }
        let mut definition = agent_contracts::validation_check_definition(check);
        let mut original_proposal = Some(check.clone());
        let mut basis = Some(agent_contracts::ValidationEvidenceBasis {
            origin_world_revision: self.workspace_revision,
            invalidated: None,
            consumer_after: None,
            runtime_target,
        });
        let previous = self
            .validation_check_observations
            .iter()
            .find(|row| row.id == check.id)
            .cloned();
        // Native session provenance is immutable host data, not display
        // text or a handle inferred from a label. A later plan cannot retag
        // an already-running child as having tested a different requirement.
        let session_start_operation_id = if output.tool_name == "process.session" {
            let native = output
                .native_execution_facts()
                .and_then(|facts| facts.invocation().cloned());
            let Some(origin) = native
                .as_ref()
                .map(|invocation| invocation.identity.operation_id)
                .or_else(|| {
                    output.metadata["session_origin"]["start_operation_id"]
                        .as_str()
                        .and_then(|id| id.parse::<agent_contracts::OperationId>().ok())
                })
            else {
                return;
            };
            let is_start = native
                .as_ref()
                .map(|invocation| invocation.identity.call_id == output.call_id)
                .unwrap_or(output.metadata["action"] == "start");
            if !is_start {
                let native = self.runtime_instances.iter().find(|instance| {
                    instance.invocation.identity.operation_id == origin
                        && instance
                            .check
                            .as_ref()
                            .is_some_and(|original| original.id == check.id)
                });
                if let Some(instance) = native {
                    sources = instance.launch_sources.clone();
                    original_proposal = instance.check.clone();
                    definition = agent_contracts::validation_check_definition(
                        original_proposal.as_ref().expect("scoped instance"),
                    );
                    let mut exact = original_proposal.clone().expect("scoped instance");
                    // Polls inherit the start's dependency, not the current
                    // proposal or the checker child's handle. The checker may
                    // exit successfully while its selected service stays live.
                    if exact.runtime_target.is_none() {
                        exact.runtime_target = Some(instance.session_id);
                    }
                    // An independent checker inherits its external target's
                    // pre-dispatch sample. Its own lifecycle must still use
                    // the just-observed receipt (including a real exit).
                    let target = basis
                        .as_ref()
                        .and_then(|basis| basis.runtime_target.clone())
                        .filter(|target| {
                            target.session_id == exact.runtime_target
                                && target.session_id != Some(instance.session_id)
                        });
                    basis = Some(agent_contracts::ValidationEvidenceBasis {
                        origin_world_revision: instance.origin_world_revision,
                        invalidated: None,
                        consumer_after: None,
                        runtime_target: target.or_else(|| {
                            self.runtime_basis(
                                &exact,
                                instance.invocation.identity.task_id,
                                instance.invocation.identity.run_id,
                            )
                        }),
                    });
                } else {
                    let Some(start) = self.validation_check_observations.iter().find(|row| {
                        row.id == check.id && row.session_start_operation_id == Some(origin)
                    }) else {
                        return;
                    };
                    // Polling observes the original child, not a fresh launch.
                    // Current workspace bytes must not rebind its source basis.
                    sources = start.observation.source_versions.clone();
                    // Observe the real original child even if the proposal was
                    // reworded meanwhile. It remains prior-scope evidence.
                    definition = start.definition.clone();
                    original_proposal = start.proposal.clone();
                    basis = start.basis.clone();
                }
            }
            Some(origin)
        } else {
            None
        };
        // A label or child counter cannot certify ordering. Join only two
        // distinct, complete native operations from this task and run.
        let consumer_after = self
            .validation_observations
            .iter()
            .find(|row| row.call_id == output.call_id)
            .and_then(|current| {
                // A session consumer is ordered by its immutable native
                // launch, never by a later poll against an older daemon.
                let started = consumer_started_ms(self, current)?;
                if current.declared_scope.as_ref()?.phase
                    != agent_contracts::ValidationPhase::Delivery
                {
                    return None;
                }
                let invocation = current.invocation.as_ref()?;
                let delivery = current.reported.as_ref()?.delivery.as_ref()?;
                if delivery.isolated || !delivery.after_cleanup {
                    return None;
                }
                self.validation_observations
                    .iter()
                    .find(|prior| {
                        prior.call_id == delivery.after_call_id
                            && matches!(prior.tool_name.as_str(), "process.run" | "verify.run")
                            && prior.call_id != invocation.identity.call_id
                            && prior.ok
                            && prior.process.as_ref().is_some_and(|process| {
                                process.state == agent_contracts::ExecutionProcessState::Exited
                                    && process.success == Some(true)
                                    && process.exit_code == Some(0)
                                    && !process.output_pending
                            })
                            && prior.observation_window_ms.1 <= started
                            && prior.invocation.as_ref().is_some_and(|origin| {
                                origin.identity.call_id == prior.call_id
                                    && origin.identity.task_id.is_some()
                                    && origin.identity.task_id == invocation.identity.task_id
                                    && origin.identity.run_id == invocation.identity.run_id
                                    && origin.identity.operation_id
                                        != invocation.identity.operation_id
                            })
                    })
                    .map(|prior| agent_contracts::ValidationConsumerBasis {
                        call_id: prior.call_id.clone(),
                        invocation: prior.invocation.clone().unwrap(),
                        observation_window_ms: prior.observation_window_ms,
                    })
            });
        if let Some(basis) = basis.as_mut() {
            basis.consumer_after = consumer_after;
        }
        if let Some(basis) = basis.as_mut()
            && basis
                .runtime_target
                .as_ref()
                .is_some_and(|target| target.status.followup().is_some())
            && basis.invalidated.is_none()
        {
            basis.invalidated = Some(agent_contracts::ValidationInvalidation {
                reason: agent_contracts::ValidationInvalidationReason::RuntimeTargetChanged,
                world_revision: self.workspace_revision,
                call_id: Some(output.call_id.clone()),
            });
        }
        let Some(observation) = self
            .validation_observations
            .iter_mut()
            .find(|row| row.call_id == output.call_id)
        else {
            return;
        };
        observation.source_basis = sources
            .iter()
            .map(|source| {
                format!(
                    "{}@{}",
                    source.path,
                    source.revision.as_deref().unwrap_or("unknown")
                )
            })
            .collect();
        observation.source_versions = sources;
        // The independent consumer and its preparation are semantic evidence;
        // a later observation of the same daemon is only lifecycle evidence.
        // Its native receipt was already applied to the instance index and
        // invalidation above. Keep that work (including any unknown mutation
        // or termination), but do not replace the consumer with an empty poll.
        // A new report or a failed lifecycle result still enters the regular
        // negative-evidence path below. Legacy/display identities never join.
        if observation.reported.is_none()
            && !observation_needs_attention(observation)
            && observation.tool_name == "process.session"
            && let Some(invocation) = observation.invocation.as_ref()
            && invocation.identity.call_id != observation.call_id
            && let Some(session_id) = output
                .native_execution_facts()
                .and_then(|facts| facts.process_session_id().copied())
            && previous.as_ref().is_some_and(|old| {
                (matches!(
                    old.observation.tool_name.as_str(),
                    "process.run" | "verify.run"
                ) || old.observation.tool_name == "process.session"
                    && old
                        .basis
                        .as_ref()
                        .is_some_and(|basis| basis.consumer_after.is_some()))
                    && old
                        .observation
                        .declared_scope
                        .as_ref()
                        .is_some_and(|scope| {
                            scope.phase == agent_contracts::ValidationPhase::Delivery
                        })
                    && (old.observation.tool_name == "process.session"
                        && old.observation.invocation.as_ref() == Some(invocation)
                        || old
                            .basis
                            .as_ref()
                            .and_then(|basis| basis.runtime_target.as_ref())
                            .is_some_and(|target| {
                                target.session_id == Some(session_id)
                                    && target.invocation.as_ref() == Some(invocation)
                            }))
            })
        {
            return;
        }
        let inherited = previous.as_ref().and_then(|old| {
            old.unresolved.clone().or_else(|| {
                observation_needs_attention(&old.observation).then(|| {
                    agent_contracts::UnresolvedValidationObservation {
                        definition: old.definition.clone(),
                        observation: old.observation.clone(),
                        proposal: old.proposal.clone(),
                    }
                })
            })
        });
        let reported_recheck = observation
            .reported
            .as_ref()
            .is_some_and(|report| !report.needs_attention() && report.positive_passed > 0)
            && observation.process.as_ref().is_some_and(|process| {
                process.state == agent_contracts::ExecutionProcessState::Exited
                    && process.success == Some(true)
                    && process.exit_code == Some(0)
                    && !process.output_pending
            })
            && observation
                .declared_scope
                .as_ref()
                .is_some_and(|scope| scope.phase == agent_contracts::ValidationPhase::Delivery)
            && basis.as_ref().is_some_and(|basis| {
                basis.invalidated.is_none()
                    && basis.consumer_after.is_some()
                    && basis
                        .runtime_target
                        .as_ref()
                        .is_none_or(|target| target.status.followup().is_none())
            })
            && observation
                .reported
                .as_ref()
                .and_then(|report| report.delivery.as_ref())
                .is_some_and(|delivery| {
                    !delivery.isolated
                        && delivery.after_cleanup
                        && delivery.covers(&check.required_coverage)
                });
        let unresolved = if observation_needs_attention(observation) {
            inherited.clone().or_else(|| {
                Some(agent_contracts::UnresolvedValidationObservation {
                    definition: definition.clone(),
                    observation: observation.clone(),
                    proposal: original_proposal.clone(),
                })
            })
        } else if reported_recheck
            && inherited.as_ref().is_some_and(|old| {
                observation
                    .reported
                    .as_ref()
                    .and_then(|report| report.delivery.as_ref())
                    .is_some_and(|delivery| delivery.rechecks(old))
                    && (old.definition == definition
                        || observation.declared_scope.as_ref().is_some_and(|scope| {
                            scope.recheck_of.as_deref() == Some(old.observation.call_id.as_str())
                        }))
                    && old.observation.declared_scope.as_ref().is_none_or(|scope| {
                        scope.phase != agent_contracts::ValidationPhase::Delivery
                            || observation
                                .declared_scope
                                .as_ref()
                                .is_some_and(|new| new.target == scope.target)
                    })
            })
        {
            None
        } else {
            inherited
        };
        let row = CheckObservation {
            id: check.id.clone(),
            definition,
            session_start_operation_id,
            observation: observation.clone(),
            unresolved,
            proposal: original_proposal,
            basis,
        };
        if previous.is_none()
            && self.validation_check_observations.len() >= agent_contracts::MAX_VALIDATION_CHECKS
        {
            if let Some(index) = self
                .validation_check_observations
                .iter()
                .position(|old| !self.validation_row_needs_retention(old))
            {
                self.validation_check_observations.remove(index);
            } else {
                // Old snapshots may already have a different full proposal.
                // Preserve unfinished history and mark missing association;
                // native call facts/artifacts remain in the original journal.
                self.validation_association_overflow = true;
                return;
            }
        }
        self.validation_check_observations
            .retain(|old| old.id != row.id);
        self.validation_check_observations.push(row);
    }

    pub(crate) fn project_validation_checks(
        &self,
        checks: &[ValidationCheckProposal],
    ) -> Vec<ValidationCheckView> {
        let mut projected: Vec<_> = checks
            .iter()
            .take(agent_contracts::MAX_VALIDATION_CHECKS)
            .map(|check| {
                let current_sources = self.validation_source_versions(&check.source_paths);
                let stored = self
                    .validation_check_observations
                    .iter()
                    .find(|row| row.id == check.id);
                let definition = agent_contracts::validation_check_definition(check);
                let observation = stored
                    .filter(|row| row.definition == definition)
                    .map(|row| row.observation.clone());
                let prior_observation = stored
                    .filter(|row| row.definition != definition)
                    .map(|row| row.observation.clone());
                let unresolved = stored.and_then(|row| {
                    row.unresolved.clone().or_else(|| {
                        observation_needs_attention(&row.observation).then(|| {
                            agent_contracts::UnresolvedValidationObservation {
                                definition: row.definition.clone(),
                                observation: row.observation.clone(),
                                proposal: row.proposal.clone(),
                            }
                        })
                    })
                });
                let source_basis_current = observation.as_ref().and_then(|observed| {
                    if check.source_paths.is_empty() {
                        return None;
                    }
                    if current_sources.iter().any(|current| {
                        observed
                            .source_versions
                            .iter()
                            .any(|old| old.path == current.path && old.revision != current.revision)
                    }) {
                        return Some(false);
                    }
                    (current_sources.len() == check.source_paths.len()
                        && current_sources
                            .iter()
                            .all(|current| observed.source_versions.contains(current)))
                    .then_some(true)
                });
                let basis = stored.and_then(|row| self.project_validation_basis(check, row));
                ValidationCheckView {
                    proposal: check.clone(),
                    current_sources,
                    observation,
                    source_basis_current,
                    prior_observation,
                    unresolved,
                    detached: false,
                    observed_definition: stored.map(|row| row.definition.clone()),
                    basis,
                }
            })
            .collect();
        for row in &self.validation_check_observations {
            if checks.iter().any(|check| check.id == row.id)
                || !self.validation_row_needs_retention(row)
            {
                continue;
            }
            let proposal = row
                .proposal
                .clone()
                .unwrap_or_else(|| ValidationCheckProposal {
                    id: row.id.clone(),
                    ..Default::default()
                });
            projected.push(ValidationCheckView {
                basis: self.project_validation_basis(&proposal, row),
                current_sources: self.validation_source_versions(&proposal.source_paths),
                source_basis_current: self
                    .validation_source_basis_current(&proposal.source_paths, &row.observation),
                proposal,
                observation: Some(row.observation.clone()),
                unresolved: row.unresolved.clone(),
                detached: true,
                observed_definition: Some(row.definition.clone()),
                ..Default::default()
            });
        }
        projected.sort_by_key(|row| !row.detached);
        projected
    }

    /// Trusted no-dispatch schema errors get a tiny durable correction lane.
    /// An unrelated successful call cannot clear it; a successful corrected
    /// call must actually replace the diagnosed field (or its parent list).
    pub(crate) fn observe_argument_repair(&mut self, output: &ToolOutput, call: Option<&ToolCall>) {
        if output.failure_class() == Some(ToolFailureClass::SchemaMismatch)
            && output.tool_name.chars().count() <= agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS
            && output.metadata["executed"] == false
            && let Some(facts) = output.native_execution_facts()
            && let Some(repair) = facts.argument_schema_repair()
        {
            let root = repair.pointer.split('/').nth(1).unwrap_or("");
            let attempts = self
                .argument_repairs
                .iter()
                .find(|row| {
                    row.tool == output.tool_name
                        && row.repair.pointer.split('/').nth(1).unwrap_or("") == root
                })
                .map_or(1, |row| row.attempts.saturating_add(1));
            self.argument_repairs.retain(|row| {
                row.tool != output.tool_name
                    || row.repair.pointer.split('/').nth(1).unwrap_or("") != root
            });
            self.argument_repairs.push(ArgumentRepairView {
                tool: output.tool_name.clone(),
                repair: repair.clone(),
                attempts,
            });
            if self.argument_repairs.len() > agent_contracts::MAX_ARGUMENT_REPAIRS {
                self.argument_repairs.remove(0);
            }
        } else if output.ok
            && let Some(call) =
                call.filter(|call| call.id == output.call_id && call.name == output.tool_name)
        {
            self.argument_repairs.retain(|row| {
                let field = row
                    .repair
                    .pointer
                    .split('/')
                    .nth(1)
                    .unwrap_or("")
                    .replace("~1", "/")
                    .replace("~0", "~");
                row.tool != call.name || (!field.is_empty() && call.arguments.get(&field).is_none())
            });
        }
    }

    pub(crate) fn patch_argument_example(
        &self,
        output: &ToolOutput,
        call: &ToolCall,
    ) -> Option<String> {
        if output.ok || call.name != "edit.patch" || output.tool_name != call.name {
            return None;
        }
        let facts = output.native_execution_facts()?;
        let repair = facts.argument_schema_repair()?;
        let field = repair.pointer.strip_prefix("/files/")?;
        let index: usize = field.strip_suffix("/path").unwrap_or(field).parse().ok()?;
        let file = call
            .arguments
            .get("files")?
            .as_array()?
            .get(index)?
            .as_object()?;
        if file.contains_key("path")
            || !(repair.expected.contains("'path'") || field.ends_with("/path"))
        {
            return None;
        }
        let revision = file
            .get("base_revision")
            .and_then(serde_json::Value::as_str)
            .and_then(|value| value.parse::<agent_contracts::ContentDigest>().ok())?
            .to_string();
        let mut paths = self.checked_files.iter().filter(|fact| {
            fact.digest == revision
                && fact.freshness == agent_contracts::ResourceFreshness::Fresh
                && agent_contracts::resource_path_has_exact_identity(&fact.path)
        });
        let observed = paths
            .next()
            .filter(|_| paths.next().is_none())
            .map(|fact| fact.path.as_str());
        let template = serde_json::json!({"files":[{"path":observed.unwrap_or("<read and confirm the relative path>"),
            "base_revision":revision,"hunks":[{"old":"<observed text>","new":"<replacement>"}]}]});
        let text = format!(
            "\nRequired edit.patch shape for files[{index}] {template}\nUse the intended observed path and original hunks. Confirm the revision before submitting."
        );
        (text.chars().count() <= 900).then_some(text)
    }
}

pub(super) fn validate_observation(row: &ValidationObservationView) -> bool {
    let (start, end) = row.observation_window_ms;
    start > 0
        && row.invocation.as_ref().is_none_or(|invocation| {
            invocation.is_bounded()
                    && super::state::bound_item(&invocation.identity.tool_name) == row.tool_name
                    // A poll carries its original start invocation. Its own
                    // call_id differs; the linked row checks the start op.
                    && (row.tool_name == "process.session"
                        || super::state::bound_item(&invocation.identity.call_id) == row.call_id)
        })
        && end >= start
        && row.call_id.chars().count() <= agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS
        && row.tool_name.chars().count() <= agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS
        && row.source_basis.len() <= agent_contracts::MAX_VALIDATION_SOURCES
        && row
            .source_basis
            .iter()
            .all(|s| s.chars().count() <= agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS * 2)
        && row.source_versions.len() <= agent_contracts::MAX_VALIDATION_SOURCES
        && row.source_versions.iter().all(|source| {
            !source.path.is_empty()
                && source.path.chars().count() <= agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS
                && source.revision.as_ref().is_some_and(|revision| {
                    !revision.is_empty()
                        && revision.chars().count() <= agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS
                })
        })
        && row
            .reported
            .as_ref()
            .is_none_or(|report| report.is_bounded())
        && row
            .output_ref
            .as_ref()
            .is_none_or(|reference| reference.chars().count() <= 200)
        && row.output_tail.chars().count() + row.output_head.chars().count()
            <= agent_contracts::MAX_VALIDATION_OUTPUT_TAIL_CHARS
        && row
            .output_snapshot
            .as_ref()
            .is_none_or(|snapshot| snapshot.matches_excerpts(&row.output_head, &row.output_tail))
        && row
            .declared_scope
            .as_ref()
            .is_none_or(agent_contracts::ValidationScope::is_bounded)
}

/// Native launch time for an independent consumer. A session poll can finish
/// a consumer that started after preparation, but cannot move its launch time
/// forward. Its original start receipt stays pinned while this evidence lives.
fn consumer_started_ms(state: &ExecutionState, row: &ValidationObservationView) -> Option<u64> {
    let invocation = row.invocation.as_ref()?;
    if !invocation.is_bounded() || invocation.identity.tool_name != row.tool_name {
        return None;
    }
    match row.tool_name.as_str() {
        "process.run" | "verify.run" if invocation.identity.call_id == row.call_id => {
            Some(row.observation_window_ms.0)
        }
        "process.session" => {
            if !row.ok
                || !row.process.as_ref().is_some_and(|process| {
                    process.state == agent_contracts::ExecutionProcessState::Exited
                        && process.success == Some(true)
                        && process.exit_code == Some(0)
                        && !process.output_pending
                })
            {
                return None;
            }
            let instance = state
                .runtime_instances
                .iter()
                .find(|instance| &instance.invocation == invocation)?;
            let started = instance.started_ms;
            (started.0 > 0
                && started.0 <= started.1
                && started.0 <= row.observation_window_ms.0
                && started.1 <= row.observation_window_ms.1
                && (invocation.identity.call_id == row.call_id
                    || started.1 <= row.observation_window_ms.0))
                .then_some(started.0)
        }
        _ => None,
    }
}

pub(super) fn validate_consumer_basis(
    state: &ExecutionState,
    row: &ValidationObservationView,
    basis: &agent_contracts::ValidationEvidenceBasis,
) -> bool {
    let Some(prior) = &basis.consumer_after else {
        return true;
    };
    let Some(current) = &row.invocation else {
        return false;
    };
    let Some(started) = consumer_started_ms(state, row) else {
        return false;
    };
    let Some(delivery) = row
        .reported
        .as_ref()
        .and_then(|report| report.delivery.as_ref())
    else {
        return false;
    };
    !delivery.isolated
        && delivery.after_cleanup
        && row
            .declared_scope
            .as_ref()
            .is_some_and(|scope| scope.phase == agent_contracts::ValidationPhase::Delivery)
        && prior.call_id == delivery.after_call_id
        && prior.call_id == prior.invocation.identity.call_id
        && matches!(
            prior.invocation.identity.tool_name.as_str(),
            "process.run" | "verify.run"
        )
        && prior.call_id != current.identity.call_id
        && prior.call_id.chars().count() <= agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS
        && prior.invocation.is_bounded()
        && current.is_bounded()
        && prior.invocation.identity.task_id.is_some()
        && prior.invocation.identity.task_id == current.identity.task_id
        && prior.invocation.identity.run_id == current.identity.run_id
        && prior.invocation.identity.operation_id != current.identity.operation_id
        && prior.observation_window_ms.0 > 0
        && prior.observation_window_ms.0 <= prior.observation_window_ms.1
        && prior.observation_window_ms.1 <= started
}

pub(super) fn validate_historical_proposal(proposal: &ValidationCheckProposal) -> bool {
    let mut without_edges = proposal.clone();
    without_edges.relations = None;
    agent_contracts::validate_validation_checks(&[without_edges]).is_ok()
        && agent_contracts::validate_validation_check_relations(proposal).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::{ResourceFact, ResourceFactKind, ResourceProvenance};
    use agent_contracts::{
        ArgumentSchemaRepair, ExecutionProcessOutcome, ExecutionProcessState, ToolExecutionFacts,
    };

    fn source(path: &str, version: &str) -> ResourceFact {
        ResourceFact {
            path: path.into(),
            digest: version.into(),
            freshness: ResourceFreshness::Fresh,
            turn: 1,
            provenance: ResourceProvenance::Read,
            kind: ResourceFactKind::FileBody,
        }
    }
    fn check() -> ValidationCheckProposal {
        ValidationCheckProposal {
            id: "write-path".into(),
            requirement: "write and read back after independent startup".into(),
            source_paths: vec!["src/schema.rs".into(), "src/consumer.rs".into()],
            runtime_mode: "fresh startup".into(),
            ..Default::default()
        }
    }
    fn output(id: &str, tool: &str, ok: bool) -> ToolOutput {
        ToolOutput {
            call_id: id.into(),
            tool_name: tool.into(),
            ok,
            summary: "bounded fixture".into(),
            model_content: String::new(),
            artifact_ref: None,
            metadata: serde_json::json!({}),
        }
    }

    #[test]
    fn runtime_target_exit_requires_an_observed_matching_session_identity() {
        let target_id = agent_contracts::ContextItemId::new();
        let other_id = agent_contracts::ContextItemId::new();
        for (target, observed, invalidates) in [
            (None, None, false),
            (Some(target_id), None, false),
            (None, Some(target_id), false),
            (Some(target_id), Some(other_id), false),
            (Some(target_id), Some(target_id), true),
        ] {
            let mut state = ExecutionState::default();
            let receipt = output("check", "process.run", true).with_native_execution_facts(
                ToolExecutionFacts::empty()
                    .with_observation_window(1, 2)
                    .with_mutation_bound(false)
                    .with_process_outcome(ExecutionProcessOutcome {
                        state: ExecutionProcessState::Exited,
                        exit_code: Some(0),
                        success: Some(true),
                        output_pending: false,
                    }),
            );
            state.observe_tool(&receipt, 1, 1);
            state.associate_validation_check(&check(), &receipt, Vec::new());
            state.validation_check_observations[0]
                .basis
                .as_mut()
                .unwrap()
                .invalidated = None;
            state.validation_check_observations[0]
                .basis
                .as_mut()
                .unwrap()
                .runtime_target = Some(agent_contracts::ValidationRuntimeBasis {
                session_id: target,
                ..Default::default()
            });
            let mut facts = ToolExecutionFacts::empty()
                .with_mutation_bound(false)
                .with_process_outcome(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Exited,
                    exit_code: Some(0),
                    success: Some(true),
                    output_pending: false,
                });
            if let Some(id) = observed {
                facts = facts.with_process_session_id(&id.to_string());
            }
            let tool = if observed.is_some() {
                "process.session"
            } else {
                "process.run"
            };
            let observation =
                output("unrelated-exit", tool, true).with_native_execution_facts(facts);
            state.invalidate_validation_checks(
                &observation,
                &agent_contracts::MutationFootprint::None,
            );
            let invalidation = state.validation_check_observations[0]
                .basis
                .as_ref()
                .unwrap()
                .invalidated
                .as_ref();
            assert_eq!(
                invalidation.is_some(),
                invalidates,
                "target={target:?}, observed={observed:?}"
            );
            if let Some(invalidation) = invalidation {
                assert_eq!(
                    invalidation.reason,
                    agent_contracts::ValidationInvalidationReason::RuntimeTargetChanged
                );
            }
        }
    }

    fn ordered_consumer(state: &mut ExecutionState, mut out: ToolOutput) -> ToolOutput {
        use agent_contracts::*;
        let task_id = TaskId::new();
        let run_id = RunId::new();
        let invocation = |id: &str| NativeInvocation {
            identity: ToolOperationIdentity {
                run_id,
                task_id: Some(task_id),
                turn_id: TurnId::new(),
                scope_id: None,
                operation_id: OperationId::new(),
                generation: 1,
                call_id: id.into(),
                tool_name: "process.run".into(),
                argument_digest: ArgumentDigest::from_json(&serde_json::json!({"fixture":id})),
            },
            resolved_program: "fixture-consumer".into(),
            cwd: ".".into(),
            paths_partial: false,
        };
        let prep_id = format!("prepare-{}", out.call_id);
        let prep = output(&prep_id, "process.run", true).with_native_execution_facts(
            ToolExecutionFacts::empty()
                .with_invocation(Some(invocation(&prep_id)))
                .with_mutation_bound(false)
                .with_observation_window(1, 2)
                .with_process_outcome(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Exited,
                    exit_code: Some(0),
                    success: Some(true),
                    output_pending: false,
                }),
        );
        state.observe_tool(&prep, 1, 1);
        let facts = out.native_execution_facts().unwrap();
        let mut report = facts.reported_validation().unwrap().clone();
        report.delivery = Some(ReportedDelivery {
            after_call_id: prep_id,
            isolated: false,
            after_cleanup: true,
            coverage: vec![
                ValidationCoverage::WriteReadback,
                ValidationCoverage::Content,
                ValidationCoverage::Freshness,
                ValidationCoverage::Latency,
            ],
            latency: Some(ReportedLatency {
                samples: 20,
                p95_us: 100,
                budget_us: 1000,
            }),
        });
        let facts = facts
            .with_invocation(Some(invocation(&out.call_id)))
            .with_observation_window(10, 20)
            .with_mutation_bound(false)
            .with_reported_validation(Some(report));
        out.set_native_execution_facts(facts);
        out
    }

    #[test]
    fn isolated_missing_coverage_and_unordered_reports_cannot_clear_delivery_failure() {
        use agent_contracts::*;
        for gap in [
            "isolated",
            "cleanup",
            "coverage",
            "order",
            "legacy",
            "self",
            "cross_run",
            "cross_task",
            "running",
            "overlap",
            "samples",
            "latency",
            "rewrite",
            "raised_budget",
        ] {
            let mut state = ExecutionState::default();
            let mut check = check();
            check.source_paths.clear();
            check.required_coverage = vec![
                ValidationCoverage::WriteReadback,
                ValidationCoverage::Latency,
            ];
            let bad = output("actual-write-failed", "process.run", false)
                .with_native_execution_facts(
                    ToolExecutionFacts::empty()
                        .with_observation_window(3, 4)
                        .with_process_outcome(ExecutionProcessOutcome {
                            state: ExecutionProcessState::Exited,
                            exit_code: Some(7),
                            success: Some(false),
                            output_pending: false,
                        }),
                );
            let bad = if gap == "raised_budget" {
                let facts = bad.native_execution_facts().unwrap();
                bad.with_native_execution_facts(facts.with_reported_validation(Some(
                    ReportedValidation {
                        reports: 1,
                        failed: 1,
                        delivery: Some(ReportedDelivery {
                            after_call_id: "old-cleanup".into(),
                            isolated: false,
                            after_cleanup: true,
                            coverage: vec![ValidationCoverage::Latency],
                            latency: Some(ReportedLatency {
                                samples: 20,
                                p95_us: 271_200,
                                budget_us: 20_000,
                            }),
                        }),
                        ..Default::default()
                    },
                )))
            } else {
                bad
            };
            state.observe_tool(&bad, 1, 1);
            state.associate_validation_check(&check, &bad, vec![]);
            let good = output("reported-good", "process.run", true).with_native_execution_facts(
                ToolExecutionFacts::empty()
                    .with_observation_window(10, 20)
                    .with_process_outcome(ExecutionProcessOutcome {
                        state: ExecutionProcessState::Exited,
                        exit_code: Some(0),
                        success: Some(true),
                        output_pending: false,
                    })
                    .with_validation_scope(Some(ValidationScope {
                        phase: ValidationPhase::Delivery,
                        target: "delivered fixture".into(),
                        recheck_of: None,
                    }))
                    .with_reported_validation(Some(ReportedValidation {
                        reports: 1,
                        passed: 2,
                        positive_passed: 2,
                        ..Default::default()
                    })),
            );
            let mut good = ordered_consumer(&mut state, good);
            let mut facts = good.native_execution_facts().unwrap();
            let mut report = facts.reported_validation().unwrap().clone();
            match gap {
                "isolated" => report.delivery.as_mut().unwrap().isolated = true,
                "cleanup" => report.delivery.as_mut().unwrap().after_cleanup = false,
                "coverage" => {
                    report.delivery.as_mut().unwrap().coverage =
                        vec![ValidationCoverage::WriteReadback]
                }
                "order" => {
                    report.delivery.as_mut().unwrap().after_call_id = "unknown-preparation".into()
                }
                "self" => report.delivery.as_mut().unwrap().after_call_id = good.call_id.clone(),
                "cross_run" | "cross_task" | "running" | "overlap" => {
                    let prior = state
                        .validation_observations
                        .iter_mut()
                        .find(|row| row.call_id.starts_with("prepare-"))
                        .unwrap();
                    match gap {
                        "cross_run" => {
                            prior.invocation.as_mut().unwrap().identity.run_id = RunId::new()
                        }
                        "cross_task" => {
                            prior.invocation.as_mut().unwrap().identity.task_id =
                                Some(TaskId::new())
                        }
                        "running" => {
                            prior.process = Some(ExecutionProcessOutcome {
                                state: ExecutionProcessState::Running,
                                exit_code: None,
                                success: None,
                                output_pending: true,
                            })
                        }
                        _ => prior.observation_window_ms = (1, 50),
                    }
                }
                "samples" => {
                    report
                        .delivery
                        .as_mut()
                        .unwrap()
                        .latency
                        .as_mut()
                        .unwrap()
                        .samples = 1
                }
                "latency" => {
                    report
                        .delivery
                        .as_mut()
                        .unwrap()
                        .latency
                        .as_mut()
                        .unwrap()
                        .p95_us = 1001
                }
                "rewrite" => {
                    check.required_coverage = vec![ValidationCoverage::WriteReadback];
                    check.runtime_mode = "reworded requirement".into();
                    report.delivery.as_mut().unwrap().coverage =
                        vec![ValidationCoverage::WriteReadback];
                    report.delivery.as_mut().unwrap().latency = None;
                    let mut scope = facts.validation_scope().unwrap().clone();
                    scope.recheck_of = Some("actual-write-failed".into());
                    facts = facts.with_validation_scope(Some(scope));
                }
                "raised_budget" => {
                    report.delivery.as_mut().unwrap().latency = Some(ReportedLatency {
                        samples: 20,
                        p95_us: 100_000,
                        budget_us: 1_000_000,
                    })
                }
                _ => report.delivery = None,
            }
            good.set_native_execution_facts(facts.with_reported_validation(Some(report)));
            state.observe_tool(&good, 2, 2);
            state.associate_validation_check(&check, &good, vec![]);
            let view = state.project_validation_checks(&[check]);
            assert!(view[0].unresolved.is_some(), "{gap}");
            assert!(view[0].delivery_followup().is_some(), "{gap}");
            assert!(
                state.verifications.is_empty(),
                "child reports cannot become host PASS"
            );
        }
    }

    #[test]
    fn separate_post_cleanup_consumer_retains_binding_and_reopens_after_mutation_or_restore() {
        use agent_contracts::*;
        let mut state = ExecutionState::default();
        let mut check = check();
        check.source_paths.clear();
        check.required_coverage = vec![
            ValidationCoverage::WriteReadback,
            ValidationCoverage::Latency,
        ];
        let good = output("post-cleanup-consumer", "process.run", true)
            .with_native_execution_facts(
                ToolExecutionFacts::empty()
                    .with_observation_window(10, 20)
                    .with_process_outcome(ExecutionProcessOutcome {
                        state: ExecutionProcessState::Exited,
                        exit_code: Some(0),
                        success: Some(true),
                        output_pending: false,
                    })
                    .with_validation_scope(Some(ValidationScope {
                        phase: ValidationPhase::Delivery,
                        target: "delivered fixture".into(),
                        recheck_of: None,
                    }))
                    .with_reported_validation(Some(ReportedValidation {
                        reports: 1,
                        passed: 2,
                        positive_passed: 2,
                        ..Default::default()
                    })),
            );
        let good = ordered_consumer(&mut state, good);
        state.observe_tool(&good, 1, 2);
        state.associate_validation_check(&check, &good, vec![]);
        let view = state.project_validation_checks(std::slice::from_ref(&check));
        assert_eq!(view[0].delivery_followup(), None);
        let prior = view[0]
            .basis
            .as_ref()
            .unwrap()
            .consumer_after
            .as_ref()
            .unwrap();
        assert_eq!(prior.call_id, "prepare-post-cleanup-consumer");
        assert!(validate_consumer_basis(
            &state,
            view[0].observation.as_ref().unwrap(),
            view[0].basis.as_ref().unwrap()
        ));
        let bytes = serde_json::to_vec(&state).unwrap();
        let mut restored: ExecutionState = serde_json::from_slice(&bytes).unwrap();
        restored.invalidate_validation_after_restore();
        assert_eq!(
            restored.project_validation_checks(std::slice::from_ref(&check))[0].delivery_followup(),
            Some("state_changed")
        );
        state.invalidate_validation_checks(
            &output("later-import", "process.run", true),
            &agent_contracts::MutationFootprint::Unknown,
        );
        assert_eq!(
            state.project_validation_checks(&[check])[0].delivery_followup(),
            Some("state_changed")
        );
        assert!(state.verifications.is_empty());
        let mut transplanted = view[0].basis.clone().unwrap();
        transplanted
            .consumer_after
            .as_mut()
            .unwrap()
            .invocation
            .identity
            .task_id = Some(TaskId::new());
        assert!(!validate_consumer_basis(
            &state,
            view[0].observation.as_ref().unwrap(),
            &transplanted
        ));
    }

    #[test]
    fn lifecycle_later_opaque_change_requires_recheck_despite_unchanged_source_and_positive_report()
    {
        let mut state = ExecutionState::default();
        let check = check();
        let positive = output("positive-consumer", "process.run", true)
            .with_native_execution_facts(
                ToolExecutionFacts::empty()
                    .with_mutation_bound(true)
                    .with_observation_window(1, 2)
                    .with_validation_scope(Some(agent_contracts::ValidationScope {
                        phase: agent_contracts::ValidationPhase::Delivery,
                        target: "actual-entry".into(),
                        recheck_of: None,
                    }))
                    .with_reported_validation(Some(agent_contracts::ReportedValidation {
                        reports: 1,
                        passed: 2,
                        positive_passed: 1,
                        negative_passed: 1,
                        ..Default::default()
                    }))
                    .with_process_outcome(ExecutionProcessOutcome {
                        state: ExecutionProcessState::Exited,
                        exit_code: Some(0),
                        success: Some(true),
                        output_pending: false,
                    }),
            );
        let positive = ordered_consumer(&mut state, positive);
        state.observe_tool(&positive, 1, 1);
        state.associate_validation_check(&check, &positive, vec![]);
        assert_eq!(
            state.project_validation_checks(std::slice::from_ref(&check))[0].delivery_followup(),
            None
        );
        let imported = output("later-import", "process.run", true)
            .with_native_execution_facts(ToolExecutionFacts::empty().with_mutation_bound(true));
        state.observe_tool(&imported, 1, 2);
        assert_eq!(
            state.project_validation_checks(&[check])[0].delivery_followup(),
            Some("state_changed")
        );
    }

    #[test]
    fn lifecycle_known_changes_are_scoped_and_restore_does_not_make_old_receipts_fresh() {
        let mut state = ExecutionState::default();
        let check = check();
        let positive = output("consumer", "process.run", true).with_native_execution_facts(
            ToolExecutionFacts::empty()
                .with_observation_window(1, 2)
                .with_validation_scope(Some(agent_contracts::ValidationScope {
                    phase: agent_contracts::ValidationPhase::Delivery,
                    target: "consumer".into(),
                    recheck_of: None,
                }))
                .with_reported_validation(Some(agent_contracts::ReportedValidation {
                    reports: 1,
                    passed: 1,
                    positive_passed: 1,
                    ..Default::default()
                }))
                .with_process_outcome(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Exited,
                    exit_code: Some(0),
                    success: Some(true),
                    output_pending: false,
                }),
        );
        let positive = ordered_consumer(&mut state, positive);
        state.observe_tool(&positive, 1, 1);
        state.associate_validation_check(&check, &positive, vec![]);
        for (id, path) in [
            ("unrelated-write", "notes.txt"),
            ("source-write", "src/schema.rs"),
        ] {
            let edit = output(id, "fs.write", true).with_native_execution_facts(
                ToolExecutionFacts::from_resource_touches([(path, Some("v2".to_string()))])
                    .with_mutation_bound(true),
            );
            state.observe_tool(&edit, 1, 2);
            let row = &state.project_validation_checks(std::slice::from_ref(&check))[0];
            if id == "unrelated-write" {
                assert_eq!(row.delivery_followup(), None);
            } else {
                assert_eq!(row.delivery_followup(), Some("state_changed"));
            }
        }
        let mut restored: ExecutionState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        super::super::state::validate_execution_state(&restored).unwrap();
        let old = restored.validation_check_observations[0].basis.clone();
        restored.invalidate_validation_after_restore();
        assert_eq!(
            restored.validation_check_observations[0].basis, old,
            "original invalidation remains linked"
        );
        let mut legacy = serde_json::to_value(&state).unwrap();
        legacy["validation_check_observations"][0]
            .as_object_mut()
            .unwrap()
            .remove("basis");
        let legacy: ExecutionState = serde_json::from_value(legacy).unwrap();
        assert_eq!(
            legacy.project_validation_checks(&[check])[0].delivery_followup(),
            Some("basis_unknown")
        );
    }

    #[test]
    fn lifecycle_old_session_cannot_clear_original_failure_after_an_intervening_mutation() {
        let mut state = ExecutionState::default();
        let check = check();
        let bad = output("old-failure", "process.run", false)
            .with_native_execution_facts(ToolExecutionFacts::empty().with_observation_window(1, 2));
        state.observe_tool(&bad, 1, 1);
        state.associate_validation_check(&check, &bad, vec![]);
        let origin = agent_contracts::OperationId::new();
        let mut start = output("start", "process.session", true).with_native_execution_facts(
            ToolExecutionFacts::empty()
                .with_mutation_bound(true)
                .with_observation_window(3, 4)
                .with_process_outcome(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Running,
                    exit_code: None,
                    success: None,
                    output_pending: false,
                }),
        );
        start.metadata["session_origin"] = serde_json::json!({"start_operation_id":origin});
        start.metadata["action"] = serde_json::json!("start");
        state.observe_tool(&start, 1, 2);
        state.associate_validation_check(&check, &start, vec![]);
        let import = output("import", "process.run", true)
            .with_native_execution_facts(ToolExecutionFacts::empty().with_mutation_bound(true));
        state.observe_tool(&import, 1, 3);
        let mut poll = output("poll", "process.session", true).with_native_execution_facts(
            ToolExecutionFacts::empty()
                .with_mutation_bound(true)
                .with_observation_window(5, 6)
                .with_process_outcome(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Exited,
                    exit_code: Some(0),
                    success: Some(true),
                    output_pending: false,
                })
                .with_validation_scope(Some(agent_contracts::ValidationScope {
                    phase: agent_contracts::ValidationPhase::Delivery,
                    target: "consumer".into(),
                    recheck_of: Some("old-failure".into()),
                }))
                .with_reported_validation(Some(agent_contracts::ReportedValidation {
                    reports: 1,
                    passed: 1,
                    positive_passed: 1,
                    ..Default::default()
                })),
        );
        poll.metadata["session_origin"] = serde_json::json!({"start_operation_id":origin});
        poll.metadata["action"] = serde_json::json!("poll");
        state.observe_tool(&poll, 1, 4);
        state.associate_validation_check(&check, &poll, vec![]);
        let row = &state.validation_check_observations[0];
        assert!(row.basis.as_ref().unwrap().invalidated.is_some());
        assert_eq!(
            row.unresolved.as_ref().unwrap().observation.call_id,
            "old-failure"
        );
    }

    #[test]
    fn necessary_evidence_records_exact_utf8_head_tail_and_rejects_corrupt_restore() {
        let mut state = ExecutionState::default();
        let text = format!(
            "FIRST_NEEDED_ERROR 写入 failed\n{}\nLAST_OBSERVATION",
            "x\\\"界".repeat(400)
        );
        let mut result = output("original", "process.run", false)
            .with_native_execution_facts(ToolExecutionFacts::empty().with_observation_window(1, 2));
        result.model_content = text.clone();
        state.observe_tool(&result, 1, 1);
        let row = &state.validation_observations[0];
        assert!(row.output_head.contains("FIRST_NEEDED_ERROR"));
        assert!(row.output_tail.ends_with("LAST_OBSERVATION"));
        assert!(
            row.output_head.chars().count() + row.output_tail.chars().count()
                <= agent_contracts::MAX_VALIDATION_OUTPUT_TAIL_CHARS
        );
        let snapshot = row.output_snapshot.as_ref().unwrap();
        assert_eq!(
            snapshot.sha256,
            agent_contracts::ContentDigest::sha256_bytes(text.as_bytes())
        );
        assert_eq!(
            &text[snapshot.head_bytes.0..snapshot.head_bytes.1],
            row.output_head
        );
        assert_eq!(
            &text[snapshot.tail_bytes.0..snapshot.tail_bytes.1],
            row.output_tail
        );
        let bytes = serde_json::to_vec(&state).unwrap();
        let mut restored: ExecutionState = serde_json::from_slice(&bytes).unwrap();
        super::super::state::validate_execution_state(&restored).unwrap();
        restored.validation_observations[0].output_head.push('x');
        assert!(super::super::state::validate_execution_state(&restored).is_err());
        let mut legacy = serde_json::to_value(&state).unwrap();
        for key in ["output_head", "output_snapshot"] {
            legacy["validation_observations"][0]
                .as_object_mut()
                .unwrap()
                .remove(key);
        }
        let legacy: ExecutionState = serde_json::from_value(legacy).unwrap();
        assert!(legacy.validation_observations[0].output_snapshot.is_none());
        assert!(legacy.validation_observations[0].output_head.is_empty());
        super::super::state::validate_execution_state(&legacy).unwrap();
    }
    #[test]
    fn requirement_graph_retains_original_failure_definition_after_rewrite_removal_and_restore() {
        let mut state = ExecutionState::default();
        let mut original = check();
        original.relations = Some(agent_contracts::ValidationCheckRelations::default());
        for id in ["original-write-failure", "later-failure"] {
            let mut result = output(id, "process.run", true).with_native_execution_facts(
                ToolExecutionFacts::empty()
                    .with_observation_window(1, 2)
                    .with_process_outcome(ExecutionProcessOutcome {
                        state: ExecutionProcessState::Exited,
                        exit_code: Some(7),
                        success: Some(false),
                        output_pending: false,
                    }),
            );
            result.artifact_ref = Some(format!("artifact://{id}"));
            result.model_content = "exact necessary failure line".into();
            state.observe_tool(&result, 1, 1);
            state.associate_validation_check(&original, &result, vec![]);
        }
        let failed = &state.validation_check_observations[0]
            .unresolved
            .as_ref()
            .unwrap();
        assert_eq!(failed.observation.call_id, "original-write-failure");
        assert_eq!(failed.proposal.as_ref(), Some(&original));
        let mut rewritten = original.clone();
        rewritten.requirement = "different consumer".into();
        let view = state.project_validation_checks(&[rewritten]);
        assert!(view[0].observation.is_none());
        assert_eq!(view[0].unresolved.as_ref().unwrap(), *failed);
        state.validate_validation_check_update(&[]).unwrap();
        let view = state.project_validation_checks(&[]);
        assert!(view[0].detached);
        assert_eq!(view[0].proposal, original);
        assert_eq!(
            view[0]
                .unresolved
                .as_ref()
                .unwrap()
                .observation
                .output_ref
                .as_deref(),
            Some("artifact://original-write-failure")
        );
        let encoded = serde_json::to_vec(&state).unwrap();
        let restored: ExecutionState = serde_json::from_slice(&encoded).unwrap();
        super::super::state::validate_execution_state(&restored).unwrap();
        assert_eq!(restored.project_validation_checks(&[]), view);
        let replacement: Vec<_> = (0..agent_contracts::MAX_VALIDATION_CHECKS)
            .map(|i| ValidationCheckProposal {
                id: format!("replacement-{i}"),
                requirement: "new requirement".into(),
                ..Default::default()
            })
            .collect();
        assert!(
            restored
                .validate_validation_check_update(&replacement)
                .unwrap_err()
                .contains("retained evidence")
        );
        let mut tampered = restored;
        tampered.validation_check_observations[0]
            .proposal
            .as_mut()
            .unwrap()
            .requirement = "altered historical scope".into();
        assert!(super::super::state::validate_execution_state(&tampered).is_err());
    }

    #[test]
    fn requirement_graph_saturation_preserves_unfinished_evidence_and_exposes_unknown_association()
    {
        let mut state = ExecutionState::default();
        for i in 0..=agent_contracts::MAX_VALIDATION_CHECKS {
            let mut check = check();
            check.id = format!("failure-{i}");
            let result = output(&format!("call-{i}"), "process.run", false)
                .with_native_execution_facts(
                    ToolExecutionFacts::empty().with_observation_window(1, 2),
                );
            state.observe_tool(&result, 1, 1);
            state.associate_validation_check(&check, &result, vec![]);
        }
        assert_eq!(
            state.validation_check_observations.len(),
            agent_contracts::MAX_VALIDATION_CHECKS
        );
        assert_eq!(
            state.validation_check_observations[0].observation.call_id,
            "call-0"
        );
        assert!(state.view().validation_association_overflow);
        assert_eq!(
            state.validation_observations.last().unwrap().call_id,
            "call-6"
        );
    }
    #[test]
    fn check_joins_exact_workspace_basis_and_child_failure_without_acceptance() {
        let mut state = ExecutionState {
            checked_files: vec![
                source("src/schema.rs", "v1"),
                source("src/consumer.rs", "v2"),
            ],
            ..Default::default()
        };
        let check = check();
        let basis = state.validation_source_versions(&check.source_paths);
        let result = output("poll", "process.run", false).with_native_execution_facts(
            ToolExecutionFacts::empty()
                .with_mutation_bound(true)
                .with_observation_window(10, 20)
                .with_process_outcome(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Exited,
                    exit_code: Some(7),
                    success: Some(false),
                    output_pending: false,
                }),
        );
        state.observe_tool(&result, 1, 2);
        state.associate_validation_check(&check, &result, basis);
        let unknown = state.project_validation_checks(std::slice::from_ref(&check));
        assert_eq!(
            unknown[0].source_basis_current, None,
            "opaque mutations require hash revalidation"
        );
        for fact in &mut state.checked_files {
            fact.freshness = ResourceFreshness::Fresh;
        }
        let view = state.project_validation_checks(std::slice::from_ref(&check));
        assert_eq!(view[0].source_basis_current, Some(true));
        assert!(!view[0].observation.as_ref().unwrap().ok);
        assert_eq!(
            view[0]
                .observation
                .as_ref()
                .unwrap()
                .process
                .as_ref()
                .unwrap()
                .success,
            Some(false)
        );
        assert!(state.verifications.is_empty());
        let bytes = serde_json::to_vec(&state).unwrap();
        let restored: ExecutionState = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            restored.project_validation_checks(std::slice::from_ref(&check)),
            view
        );
        let mut changed = restored;
        changed.checked_files[0].digest = "v3".into();
        assert_eq!(
            changed.project_validation_checks(std::slice::from_ref(&check))[0].source_basis_current,
            Some(false)
        );
        let mut new_scope = check;
        new_scope.runtime_mode = "different deployment".into();
        assert!(
            changed.project_validation_checks(&[new_scope])[0]
                .observation
                .is_none()
        );
    }
    #[test]
    fn legacy_or_forged_observations_keep_child_and_check_coverage_unknown() {
        let legacy = serde_json::json!({"call_id":"old","tool_name":"process.run","ok":true,
            "observed_world_revision":0,"observation_window_ms":[1,2],"source_basis":[],"host_verification":false});
        let row: ValidationObservationView = serde_json::from_value(legacy).unwrap();
        assert!(row.process.is_none() && row.source_versions.is_empty());
        let state: ExecutionState = serde_json::from_value(serde_json::json!({"anchor_revision":0,
            "checked_files":[],"verifications":[],"failed_commands":[]}))
        .unwrap();
        assert!(
            state.project_validation_checks(&[check()])[0]
                .observation
                .is_none()
        );
        let mut forged = output("bad", "foreign.check", true).with_native_execution_facts(
            ToolExecutionFacts::empty()
                .with_validation_check_id(Some("write-path"))
                .with_process_outcome(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Exited,
                    exit_code: Some(0),
                    success: Some(true),
                    output_pending: false,
                })
                .with_observation_window(1, 2),
        );
        agent_contracts::sanitize_untrusted_producer_output(&mut forged);
        assert!(forged.native_execution_facts().is_none());
    }
    #[test]
    fn core_field_bound_repair_survives_unrelated_success_and_retires_only_corrected_field() {
        let mut state = ExecutionState::default();
        let repair = ArgumentSchemaRepair {
            pointer: "/plan_progress/2".into(),
            expected: "at most 200 characters".into(),
            actual: "208 characters".into(),
            max_length: Some(200),
            max_items: None,
        };
        let result = agent_contracts::tool_failure_output(
            "bad",
            "task.manage",
            ToolFailureClass::SchemaMismatch,
            "bad field",
            "bad field",
            serde_json::json!({"executed":false}),
        )
        .with_native_execution_facts(
            ToolExecutionFacts::empty().with_argument_schema_repair(repair),
        );
        state.observe_argument_repair(&result, None);
        state.observe_argument_repair(&result, None);
        assert_eq!(state.argument_repairs[0].attempts, 2);
        let mut state: ExecutionState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        assert!(
            !state.has_failures(),
            "pure schema advice never becomes completion debt"
        );
        let success = output("ok", "task.manage", true);
        let unrelated = ToolCall {
            id: "ok".into(),
            name: "task.manage".into(),
            arguments: serde_json::json!({"next_action":"inspect"}),
        };
        state.observe_argument_repair(&success, Some(&unrelated));
        assert_eq!(state.argument_repairs.len(), 1);
        let corrected = ToolCall {
            arguments: serde_json::json!({"plan_progress":["shortened"]}),
            ..unrelated
        };
        state.observe_argument_repair(&success, Some(&corrected));
        assert!(state.argument_repairs.is_empty());
        let forged = agent_contracts::tool_failure_output(
            "forge",
            "task.manage",
            ToolFailureClass::SchemaMismatch,
            "bad",
            "bad",
            serde_json::json!({"executed":false,"schema":{"max_length":200}}),
        );
        state.observe_argument_repair(&forged, None);
        assert!(state.argument_repairs.is_empty());
    }

    #[test]
    fn changing_check_scope_cannot_relabel_an_existing_session_poll() {
        let mut state = ExecutionState::default();
        let original = check();
        let origin = agent_contracts::OperationId::new();
        let mut start = output("start", "process.session", true).with_native_execution_facts(
            ToolExecutionFacts::empty()
                .with_mutation_bound(true)
                .with_observation_window(10, 20),
        );
        start.metadata["session_origin"] = serde_json::json!({"start_operation_id":origin});
        start.metadata["action"] = serde_json::json!("start");
        state.observe_tool(&start, 1, 1);
        state.associate_validation_check(&original, &start, Vec::new());
        let mut changed = original.clone();
        changed.requirement = "another proposed scope".into();
        let mut poll = start.clone();
        poll.call_id = "poll".into();
        poll.metadata["action"] = serde_json::json!("poll");
        state.observe_tool(&poll, 2, 2);
        state.associate_validation_check(&changed, &poll, Vec::new());
        assert!(
            state.project_validation_checks(&[changed])[0]
                .observation
                .is_none()
        );
        state.associate_validation_check(&original, &poll, Vec::new());
        assert_eq!(
            state.project_validation_checks(&[original])[0]
                .observation
                .as_ref()
                .unwrap()
                .call_id,
            "poll"
        );
    }

    #[test]
    fn session_poll_preserves_launch_source_versions_after_workspace_edit() {
        let mut state = ExecutionState {
            checked_files: vec![
                source("src/schema.rs", "v1"),
                source("src/consumer.rs", "v1"),
            ],
            ..Default::default()
        };
        let check = check();
        let origin = agent_contracts::OperationId::new();
        let mut start = output("start", "process.session", true).with_native_execution_facts(
            ToolExecutionFacts::empty().with_observation_window(10, 20),
        );
        start.metadata["session_origin"] = serde_json::json!({"start_operation_id":origin});
        start.metadata["action"] = serde_json::json!("start");
        let launch_sources = state.validation_source_versions(&check.source_paths);
        assert_eq!(launch_sources.len(), 2);
        state.observe_tool(&start, 1, 1);
        state.associate_validation_check(&check, &start, launch_sources.clone());
        state.checked_files[0].digest = "v2".into();
        let mut poll = start.clone();
        poll.call_id = "poll".into();
        poll.metadata["action"] = serde_json::json!("poll");
        let polled_sources = state.validation_source_versions(&check.source_paths);
        state.observe_tool(&poll, 1, 2);
        state.associate_validation_check(&check, &poll, polled_sources);
        for fact in &mut state.checked_files {
            fact.freshness = ResourceFreshness::Fresh;
        }
        let projected = state.project_validation_checks(&[check]);
        assert_eq!(
            projected[0].observation.as_ref().unwrap().source_versions,
            launch_sources
        );
        assert_eq!(projected[0].source_basis_current, Some(false));
    }

    #[test]
    fn invoked_followup_keeps_its_sources_stable_until_another_check_is_selected() {
        let mut state = ExecutionState::default();
        let first = check();
        let mut second = first.clone();
        second.id = "later-write".into();
        second.source_paths = vec!["late/schema.rs".into(), "late/consumer.rs".into()];
        let mut third = first.clone();
        third.id = "restored-write".into();
        third.source_paths = vec!["restore/schema.rs".into(), "restore/consumer.rs".into()];
        let out = output("exit0", "process.run", true).with_native_execution_facts(
            ToolExecutionFacts::empty()
                .with_observation_window(1, 2)
                .with_process_outcome(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Exited,
                    exit_code: Some(0),
                    success: Some(true),
                    output_pending: false,
                }),
        );
        state.observe_tool(&out, 1, 1);
        state.associate_validation_check(&first, &out, Vec::new());
        let checks = [first.clone(), second.clone(), third.clone()];
        assert_eq!(
            state.validation_source_paths(&checks, 0),
            first.source_paths
        );
        assert_eq!(
            state.validation_source_paths(&checks, 1),
            first.source_paths
        );
        assert_eq!(
            state.validation_source_paths(&checks, 2),
            first.source_paths
        );
        assert!(
            state.verifications.is_empty(),
            "exit0 is only an invocation outcome"
        );
        let restored: ExecutionState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        assert_eq!(
            restored.validation_source_paths(&checks, 1),
            first.source_paths
        );
        assert!(restored.validation_source_paths(&[], 0).is_empty());
    }

    #[test]
    fn exit_zero_report_failure_survives_scope_rewording_restore_and_unrelated_success() {
        let mut state = ExecutionState::default();
        let original = check();
        let mut bad = output("reported-negative", "process.run", true).with_native_execution_facts(
            ToolExecutionFacts::empty()
                .with_observation_window(10, 20)
                .with_process_outcome(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Exited,
                    exit_code: Some(0),
                    success: Some(true),
                    output_pending: false,
                })
                .with_reported_validation(Some(agent_contracts::ReportedValidation {
                    reports: 1,
                    failed: 1,
                    ..Default::default()
                })),
        );
        bad.model_content = "ORIGINAL_NEGATIVE_WITNESS failed=1; child exit0".into();
        bad.artifact_ref = Some("artifact:original-negative".into());
        state.observe_tool(&bad, 1, 1);
        state.associate_validation_check(&original, &bad, Vec::new());
        let mut changed = original.clone();
        changed.runtime_mode = "reworded mode".into();
        let projected = state.project_validation_checks(std::slice::from_ref(&changed));
        assert!(projected[0].observation.is_none());
        assert!(projected[0].prior_observation.is_some());
        assert_eq!(
            projected[0]
                .unresolved
                .as_ref()
                .unwrap()
                .observation
                .output_tail,
            bad.model_content
        );
        let bytes = serde_json::to_vec(&state).unwrap();
        let mut restored: ExecutionState = serde_json::from_slice(&bytes).unwrap();
        let good = output("unrelated-exit0", "process.run", true).with_native_execution_facts(
            ToolExecutionFacts::empty()
                .with_observation_window(30, 40)
                .with_process_outcome(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Exited,
                    exit_code: Some(0),
                    success: Some(true),
                    output_pending: false,
                }),
        );
        restored.observe_tool(&good, 2, 2);
        restored.associate_validation_check(&changed, &good, Vec::new());
        assert!(
            restored.project_validation_checks(&[changed])[0]
                .unresolved
                .is_some()
        );
        assert!(restored.verifications.is_empty());
        let recheck = output("explicit-recheck", "process.run", true).with_native_execution_facts(
            ToolExecutionFacts::empty()
                .with_validation_scope(Some(agent_contracts::ValidationScope {
                    phase: agent_contracts::ValidationPhase::Delivery,
                    target: "final restored consumer".into(),
                    recheck_of: None,
                }))
                .with_observation_window(50, 60)
                .with_process_outcome(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Exited,
                    exit_code: Some(0),
                    success: Some(true),
                    output_pending: false,
                })
                .with_reported_validation(Some(agent_contracts::ReportedValidation {
                    reports: 1,
                    passed: 1,
                    positive_passed: 1,
                    ..Default::default()
                })),
        );
        let recheck = ordered_consumer(&mut restored, recheck);
        restored.observe_tool(&recheck, 3, 3);
        restored.associate_validation_check(&original, &recheck, Vec::new());
        assert!(
            restored.project_validation_checks(&[original])[0]
                .unresolved
                .is_none()
        );
        assert!(
            restored.verifications.is_empty(),
            "reported pass is not trusted verification"
        );
    }

    #[test]
    fn reference_report_cannot_clear_delivery_fault_and_explicit_recheck_survives_rewording() {
        use agent_contracts::{ReportedValidation, ValidationPhase, ValidationScope};
        let mut state = ExecutionState::default();
        let original = check();
        let report = |id, phase, target: &str, failed, recheck_of| {
            output(id, "process.run", true).with_native_execution_facts(
                ToolExecutionFacts::empty()
                    .with_observation_window(10, 20)
                    .with_process_outcome(ExecutionProcessOutcome {
                        state: ExecutionProcessState::Exited,
                        exit_code: Some(0),
                        success: Some(true),
                        output_pending: false,
                    })
                    .with_validation_scope(Some(ValidationScope {
                        phase,
                        target: target.into(),
                        recheck_of,
                    }))
                    .with_reported_validation(Some(ReportedValidation {
                        reports: 1,
                        passed: 1,
                        positive_passed: 1,
                        failed,
                        ..Default::default()
                    })),
            )
        };
        let bad = report(
            "write-failed",
            ValidationPhase::Delivery,
            "restored-data",
            1,
            None,
        );
        state.observe_tool(&bad, 1, 1);
        state.associate_validation_check(&original, &bad, vec![]);
        let baseline = report(
            "baseline-ok",
            ValidationPhase::Reference,
            "source-data",
            0,
            None,
        );
        state.observe_tool(&baseline, 2, 2);
        state.associate_validation_check(&original, &baseline, vec![]);
        assert!(
            state.project_validation_checks(std::slice::from_ref(&original))[0]
                .unresolved
                .is_some()
        );
        let mut state: ExecutionState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        let mut changed = original.clone();
        changed.runtime_mode = "final imported-state writes/readback".into();
        let wrong = report(
            "other-target",
            ValidationPhase::Delivery,
            "empty-data",
            0,
            Some("write-failed".into()),
        );
        let wrong = ordered_consumer(&mut state, wrong);
        state.observe_tool(&wrong, 3, 3);
        state.associate_validation_check(&changed, &wrong, vec![]);
        assert!(
            state.project_validation_checks(std::slice::from_ref(&changed))[0]
                .unresolved
                .is_some()
        );
        let recheck = report(
            "delivery-recheck",
            ValidationPhase::Delivery,
            "restored-data",
            0,
            Some("write-failed".into()),
        );
        let recheck = ordered_consumer(&mut state, recheck);
        state.observe_tool(&recheck, 4, 4);
        state.associate_validation_check(&changed, &recheck, vec![]);
        let view = state.project_validation_checks(&[changed]);
        assert!(view[0].unresolved.is_none() && view[0].delivery_followup().is_none());
        assert!(
            state.verifications.is_empty(),
            "a child recheck never mints Core PASS"
        );
    }

    #[test]
    fn poll_after_scope_change_updates_original_child_without_retagging_coverage() {
        let mut state = ExecutionState::default();
        let original = check();
        let origin = agent_contracts::OperationId::new();
        let mut start = output("old-start", "process.session", true).with_native_execution_facts(
            ToolExecutionFacts::empty().with_observation_window(10, 20),
        );
        start.metadata["action"] = serde_json::json!("start");
        start.metadata["session_origin"] = serde_json::json!({"start_operation_id":origin});
        state.observe_tool(&start, 1, 1);
        state.associate_validation_check(&original, &start, Vec::new());
        let mut changed = original.clone();
        changed.requirement = "a different scope".into();
        let mut poll = output("old-child-failed", "process.session", true)
            .with_native_execution_facts(
                ToolExecutionFacts::empty()
                    .with_observation_window(30, 40)
                    .with_reported_validation(Some(agent_contracts::ReportedValidation {
                        reports: 1,
                        failed: 1,
                        ..Default::default()
                    })),
            );
        poll.metadata["action"] = serde_json::json!("poll");
        poll.metadata["session_origin"] = serde_json::json!({"start_operation_id":origin});
        state.observe_tool(&poll, 2, 2);
        state.associate_validation_check(&changed, &poll, Vec::new());
        let views = state.project_validation_checks(&[changed]);
        assert!(views[0].observation.is_none());
        assert_eq!(
            views[0].prior_observation.as_ref().unwrap().call_id,
            "old-child-failed"
        );
        assert!(views[0].unresolved.is_some());
    }

    mod lifecycle {
        use super::*;
        use agent_contracts::{
            ArgumentDigest, ContextItemId, NativeInvocation, OperationId, ReportedDelivery,
            ReportedValidation, RunId, TaskId, ToolOperationIdentity, TurnId, ValidationCoverage,
            ValidationInvalidationReason, ValidationPhase, ValidationScope,
        };

        struct Fixture {
            task: TaskId,
            run: RunId,
            check: ValidationCheckProposal,
        }

        impl Fixture {
            fn new() -> Self {
                Self {
                    task: TaskId::new(),
                    run: RunId::new(),
                    check: ValidationCheckProposal {
                        id: "service".into(),
                        requirement: "exercise the running service".into(),
                        source_paths: vec!["service.txt".into()],
                        required_coverage: vec![ValidationCoverage::Content],
                        ..Default::default()
                    },
                }
            }

            fn receipt(&self, id: &str, session: Option<ContextItemId>, tick: u64) -> ToolOutput {
                let tool = if session.is_some() {
                    "process.session"
                } else {
                    "process.run"
                };
                let invocation = NativeInvocation {
                    identity: ToolOperationIdentity {
                        task_id: Some(self.task),
                        run_id: self.run,
                        turn_id: TurnId::new(),
                        scope_id: None,
                        operation_id: OperationId::new(),
                        generation: 1,
                        call_id: id.into(),
                        tool_name: tool.into(),
                        argument_digest: ArgumentDigest::from_json(
                            &serde_json::json!({"fixture":id}),
                        ),
                    },
                    resolved_program: "fixture".into(),
                    cwd: ".".into(),
                    paths_partial: false,
                };
                let mut facts = ToolExecutionFacts::empty()
                    .with_invocation(Some(invocation))
                    .with_mutation_bound(false)
                    .with_observation_window(tick, tick + 1)
                    .with_validation_check_id(Some(&self.check.id))
                    .with_process_outcome(ExecutionProcessOutcome {
                        state: if session.is_some() {
                            ExecutionProcessState::Running
                        } else {
                            ExecutionProcessState::Exited
                        },
                        exit_code: session.is_none().then_some(0),
                        success: session.is_none().then_some(true),
                        output_pending: false,
                    });
                if let Some(session) = session {
                    facts = facts.with_process_session_id(&session.to_string());
                }
                output(id, tool, true).with_native_execution_facts(facts)
            }

            fn observe(&self, state: &mut ExecutionState, out: &ToolOutput) {
                let sources = state.validation_source_versions(&self.check.source_paths);
                let digest = out
                    .native_execution_facts()
                    .unwrap()
                    .invocation()
                    .unwrap()
                    .identity
                    .argument_digest
                    .to_string();
                state.observe_tool_with_digest(out, 1, 1, &digest);
                state.associate_validation_check(&self.check, out, sources);
            }

            fn delivery(&self) -> ToolOutput {
                let mut client = self.receipt("delivery-client", None, 30);
                let facts = client
                    .native_execution_facts()
                    .unwrap()
                    .with_validation_scope(Some(ValidationScope {
                        phase: ValidationPhase::Delivery,
                        target: "service".into(),
                        recheck_of: None,
                    }))
                    .with_reported_validation(Some(ReportedValidation {
                        reports: 1,
                        passed: 1,
                        positive_passed: 1,
                        delivery: Some(ReportedDelivery {
                            after_call_id: "cleanup".into(),
                            isolated: false,
                            after_cleanup: true,
                            coverage: vec![ValidationCoverage::Content],
                            latency: None,
                        }),
                        ..Default::default()
                    }));
                client.set_native_execution_facts(facts);
                client
            }

            fn setup(&self) -> (ExecutionState, ToolOutput) {
                let mut state = ExecutionState {
                    checked_files: vec![source("service.txt", "v1")],
                    ..Default::default()
                };
                let start = self.receipt("service-start", Some(ContextItemId::new()), 10);
                self.observe(&mut state, &start);
                self.observe(&mut state, &self.receipt("cleanup", None, 20));
                self.observe(&mut state, &self.delivery());
                (state, start)
            }

            fn continuation(
                &self,
                start: &ToolOutput,
                id: &str,
                process: ExecutionProcessOutcome,
            ) -> ToolOutput {
                let mut poll = start.clone();
                poll.call_id = id.into();
                let facts = poll
                    .native_execution_facts()
                    .unwrap()
                    .with_observation_window(40, 41)
                    .with_reported_validation(None)
                    .with_process_outcome(process);
                poll.set_native_execution_facts(facts);
                poll
            }

            fn running_poll(&self, start: &ToolOutput) -> ToolOutput {
                self.continuation(
                    start,
                    "read-only-poll",
                    ExecutionProcessOutcome {
                        state: ExecutionProcessState::Running,
                        exit_code: None,
                        success: None,
                        output_pending: false,
                    },
                )
            }

            fn view(&self, state: &ExecutionState) -> ValidationCheckView {
                state
                    .project_validation_checks(std::slice::from_ref(&self.check))
                    .remove(0)
            }

            fn roundtrip(&self, state: &ExecutionState) -> ExecutionState {
                crate::execution::validate_resume(state).unwrap();
                state.validate_validation_task_identity(self.task).unwrap();
                let restored: ExecutionState =
                    serde_json::from_slice(&serde_json::to_vec(state).unwrap()).unwrap();
                crate::execution::validate_resume(&restored).unwrap();
                assert_eq!(self.view(state), self.view(&restored));
                restored
            }
        }

        #[test]
        fn naturally_exited_session_consumer_uses_its_native_launch_order() {
            for before_cleanup in [false, true] {
                let mut f = Fixture::new();
                let mut state = ExecutionState {
                    checked_files: vec![source("service.txt", "v1")],
                    ..Default::default()
                };
                let service_id = ContextItemId::new();
                let service = f.receipt("service-start", Some(service_id), 10);
                f.observe(&mut state, &service);
                f.check.runtime_target = Some(service_id);
                let mut checker = f.receipt(
                    "async-consumer",
                    Some(ContextItemId::new()),
                    if before_cleanup { 15 } else { 30 },
                );
                checker.set_native_execution_facts(
                    checker
                        .native_execution_facts()
                        .unwrap()
                        .with_validation_scope(Some(ValidationScope {
                            phase: ValidationPhase::Delivery,
                            target: "service".into(),
                            recheck_of: None,
                        })),
                );
                let cleanup = f.receipt("cleanup", None, 20);
                if before_cleanup {
                    f.observe(&mut state, &checker);
                }
                f.observe(&mut state, &cleanup);
                if !before_cleanup {
                    f.observe(&mut state, &checker);
                }
                let mut finished = f.continuation(
                    &checker,
                    "async-finished",
                    ExecutionProcessOutcome {
                        state: ExecutionProcessState::Exited,
                        exit_code: Some(0),
                        success: Some(true),
                        output_pending: false,
                    },
                );
                finished.set_native_execution_facts(
                    finished
                        .native_execution_facts()
                        .unwrap()
                        .with_reported_validation(
                            f.delivery()
                                .native_execution_facts()
                                .unwrap()
                                .reported_validation()
                                .cloned(),
                        ),
                );
                f.observe(&mut state, &finished);
                let view = f.view(&state);
                assert_eq!(
                    view.delivery_followup(),
                    if before_cleanup {
                        Some("consumer_order_unobserved")
                    } else {
                        None
                    }
                );
                f.roundtrip(&state);
                assert!(state.verifications.is_empty());
                if !before_cleanup {
                    let original = view.clone();
                    let mut quiet = f.continuation(
                        &checker,
                        "quiet-completed-poll",
                        ExecutionProcessOutcome {
                            state: ExecutionProcessState::Exited,
                            exit_code: Some(0),
                            success: Some(true),
                            output_pending: false,
                        },
                    );
                    quiet.set_native_execution_facts(
                        quiet
                            .native_execution_facts()
                            .unwrap()
                            .with_observation_window(50, 51),
                    );
                    f.observe(&mut state, &quiet);
                    assert_eq!(
                        f.view(&state),
                        original,
                        "empty polls retain the settled consumer and its preparation"
                    );

                    let mut missing_start = state.clone();
                    let invocation = original
                        .observation
                        .as_ref()
                        .unwrap()
                        .invocation
                        .as_ref()
                        .unwrap();
                    missing_start
                        .runtime_instances
                        .retain(|row| &row.invocation != invocation);
                    assert!(!validate_consumer_basis(
                        &missing_start,
                        original.observation.as_ref().unwrap(),
                        original.basis.as_ref().unwrap()
                    ));
                    assert!(crate::execution::validate_resume(&missing_start).is_err());

                    // The checker start must survive bounded index churn even
                    // though its explicit target points to another instance.
                    for index in 0..20 {
                        let start = f.receipt(
                            &format!("unlinked-{index}"),
                            Some(ContextItemId::new()),
                            100 + index * 4,
                        );
                        state.observe_tool(&start, 1, 1);
                        let mut exited = start.clone();
                        exited.call_id = format!("unlinked-exit-{index}");
                        exited.set_native_execution_facts(
                            exited
                                .native_execution_facts()
                                .unwrap()
                                .with_observation_window(102 + index * 4, 103 + index * 4)
                                .with_process_outcome(ExecutionProcessOutcome {
                                    state: ExecutionProcessState::Exited,
                                    exit_code: Some(0),
                                    success: Some(true),
                                    output_pending: false,
                                }),
                        );
                        state.observe_tool(&exited, 1, 1);
                    }
                    assert!(!state.runtime_instance_overflow);
                    assert_eq!(f.view(&state).delivery_followup(), None);
                    let mut restored = f.roundtrip(&state);
                    restored.invalidate_validation_after_restore();
                    assert_eq!(
                        f.view(&restored).runtime_followup(),
                        Some("runtime_restored")
                    );
                }
            }
        }

        #[test]
        fn empty_read_only_poll_preserves_independent_delivery_and_checkpoint_basis() {
            let f = Fixture::new();
            let (mut state, start) = f.setup();
            let before = f.view(&state);
            assert_eq!(before.delivery_followup(), None);
            for _ in 0..5 {
                f.observe(&mut state, &f.running_poll(&start));
            }
            let after = f.view(&state);
            assert_eq!(after.observation, before.observation);
            assert_eq!(after.current_sources, before.current_sources);
            assert_eq!(after.source_basis_current, Some(true));
            assert_eq!(after.delivery_followup(), None);
            let before_basis = before.basis.as_ref().unwrap();
            let after_basis = after.basis.as_ref().unwrap();
            assert_eq!(after_basis.consumer_after, before_basis.consumer_after);
            assert_eq!(
                after_basis.origin_world_revision,
                before_basis.origin_world_revision
            );
            assert_eq!(after_basis.invalidated, None);
            let before_target = before_basis.runtime_target.as_ref().unwrap();
            let after_target = after_basis.runtime_target.as_ref().unwrap();
            assert_eq!(after_target.session_id, before_target.session_id);
            assert_eq!(after_target.invocation, before_target.invocation);
            assert_eq!(after_target.launch_sources, before_target.launch_sources);
            assert_eq!(after_target.process, before_target.process);
            assert_eq!(after_target.status, before_target.status);
            assert_eq!(after_target.observed_ms, Some((40, 41)));
            assert_eq!(f.view(&f.roundtrip(&state)), after);
            assert!(
                state.verifications.is_empty(),
                "a consumer report never mints Core PASS"
            );
        }

        #[test]
        fn opaque_poll_keeps_semantic_consumer_but_cannot_refresh_its_validity() {
            let f = Fixture::new();
            let (mut state, start) = f.setup();
            let mut poll = f.running_poll(&start);
            poll.set_native_execution_facts(
                poll.native_execution_facts()
                    .unwrap()
                    .with_mutation_bound(true),
            );
            f.observe(&mut state, &poll);
            let view = f.view(&state);
            assert_eq!(
                view.observation.as_ref().unwrap().call_id,
                "delivery-client"
            );
            assert_eq!(view.delivery_followup(), Some("runtime_source_unknown"));
            assert_eq!(view.source_basis_current, None);
            assert_eq!(
                view.basis
                    .as_ref()
                    .unwrap()
                    .invalidated
                    .as_ref()
                    .unwrap()
                    .reason,
                ValidationInvalidationReason::OpaqueStateChange
            );
            f.roundtrip(&state);
            assert!(state.verifications.is_empty());
        }

        #[test]
        fn lifecycle_failure_or_new_negative_report_is_not_hidden_by_a_prior_consumer() {
            for report_failure in [false, true] {
                let f = Fixture::new();
                let (mut state, start) = f.setup();
                let mut event = f.running_poll(&start);
                if report_failure {
                    event.set_native_execution_facts(
                        event
                            .native_execution_facts()
                            .unwrap()
                            .with_reported_validation(Some(ReportedValidation {
                                reports: 1,
                                failed: 1,
                                ..Default::default()
                            })),
                    );
                } else {
                    event = f.continuation(
                        &start,
                        "stop",
                        ExecutionProcessOutcome {
                            state: ExecutionProcessState::Stopped,
                            exit_code: None,
                            success: None,
                            output_pending: false,
                        },
                    );
                }
                f.observe(&mut state, &event);
                let view = f.view(&state);
                assert_eq!(view.observation.as_ref().unwrap().call_id, event.call_id);
                assert_eq!(
                    view.unresolved.as_ref().unwrap().observation.call_id,
                    event.call_id
                );
                assert!(view.delivery_followup().is_some());
                if !report_failure {
                    assert_eq!(view.runtime_followup(), Some("runtime_terminated"));
                } else {
                    let quiet = f.continuation(
                        &start,
                        "quiet-after-failure",
                        ExecutionProcessOutcome {
                            state: ExecutionProcessState::Running,
                            exit_code: None,
                            success: None,
                            output_pending: false,
                        },
                    );
                    f.observe(&mut state, &quiet);
                    assert_eq!(
                        f.view(&state)
                            .unresolved
                            .as_ref()
                            .unwrap()
                            .observation
                            .call_id,
                        event.call_id,
                        "a quiet follow-up cannot erase the negative report"
                    );
                }
                f.roundtrip(&state);
            }
        }

        #[test]
        fn successful_exit_source_change_and_redefinition_do_not_rebind_old_delivery() {
            let f = Fixture::new();
            let (mut state, start) = f.setup();
            let exited = f.continuation(
                &start,
                "exited",
                ExecutionProcessOutcome {
                    state: ExecutionProcessState::Exited,
                    exit_code: Some(0),
                    success: Some(true),
                    output_pending: false,
                },
            );
            f.observe(&mut state, &exited);
            assert_eq!(
                f.view(&state).observation.as_ref().unwrap().call_id,
                "delivery-client"
            );
            assert_eq!(
                f.view(&state).runtime_followup(),
                Some("runtime_terminated")
            );
            f.roundtrip(&state);

            let (mut state, start) = f.setup();
            let edited = output("edit", "fs.write", true).with_native_execution_facts(
                ToolExecutionFacts::from_resource_touches([("service.txt", Some("v2".into()))])
                    .with_mutation_bound(true),
            );
            state.observe_tool(&edited, 1, 1);
            f.observe(&mut state, &f.running_poll(&start));
            let view = f.view(&state);
            assert_eq!(
                view.observation.as_ref().unwrap().call_id,
                "delivery-client"
            );
            assert_eq!(view.source_basis_current, Some(false));
            assert_eq!(view.runtime_followup(), Some("runtime_source_changed"));
            assert_eq!(
                view.basis
                    .as_ref()
                    .unwrap()
                    .runtime_target
                    .as_ref()
                    .unwrap()
                    .launch_sources[0]
                    .revision
                    .as_deref(),
                Some("v1")
            );
            let mut changed = f.check.clone();
            changed.requirement = "a replacement definition".into();
            let poll = f.running_poll(&start);
            let sources = state.validation_source_versions(&changed.source_paths);
            state.observe_tool(&poll, 1, 1);
            state.associate_validation_check(&changed, &poll, sources);
            let projected = state.project_validation_checks(&[changed]);
            assert!(projected[0].observation.is_none());
            assert_eq!(
                projected[0].prior_observation.as_ref().unwrap().call_id,
                "delivery-client"
            );
            f.roundtrip(&state);
        }

        #[test]
        fn removal_retains_original_unobserved_coverage_but_releases_finished_evidence() {
            let mut f = Fixture::new();
            f.check.required_coverage = vec![ValidationCoverage::Latency];
            let (state, _) = f.setup();
            assert_eq!(
                f.view(&state).delivery_followup(),
                Some("coverage_unobserved")
            );
            let detached = state.project_validation_checks(&[]);
            assert_eq!(detached.len(), 1);
            assert_eq!(detached[0].proposal, f.check);
            assert_eq!(detached[0].delivery_followup(), Some("coverage_unobserved"));
            assert!(detached[0].detached);
            let six_new = (0..agent_contracts::MAX_VALIDATION_CHECKS)
                .map(|i| ValidationCheckProposal {
                    id: format!("new-{i}"),
                    requirement: "new scope".into(),
                    ..Default::default()
                })
                .collect::<Vec<_>>();
            assert!(state.validate_validation_check_update(&six_new).is_err());
            f.roundtrip(&state);

            let f = Fixture::new();
            let (state, _) = f.setup();
            assert_eq!(f.view(&state).delivery_followup(), None);
            assert!(state.project_validation_checks(&[]).is_empty());
            assert!(state.validate_validation_check_update(&six_new).is_ok());
        }

        #[test]
        fn inventory_release_keeps_same_runtime_gap_in_active_and_removed_evidence() {
            let f = Fixture::new();
            let (mut state, _) = f.setup();
            let before = f.view(&state);
            assert_eq!(before.delivery_followup(), None);
            let stored_basis = state.validation_check_observations[0].basis.clone();
            let session_id = before
                .basis
                .as_ref()
                .unwrap()
                .runtime_target
                .as_ref()
                .unwrap()
                .session_id
                .unwrap();
            state.reconcile_runtime_inventory(Some(&agent_contracts::ProcessSessionInventory {
                sessions: Vec::new(),
                incomplete: false,
            }));

            let active = f.view(&state);
            assert_eq!(active.runtime_followup(), Some("runtime_unobserved"));
            assert_eq!(active.delivery_followup(), Some("runtime_unobserved"));
            assert_eq!(active.observation, before.observation);
            assert_eq!(state.validation_check_observations[0].basis, stored_basis);
            let detached = state.project_validation_checks(&[]);
            assert_eq!(detached.len(), 1);
            assert!(detached[0].detached);
            assert_eq!(detached[0].proposal, f.check);
            assert_eq!(detached[0].observation, before.observation);
            assert_eq!(detached[0].basis, active.basis);
            assert_eq!(detached[0].delivery_followup(), Some("runtime_unobserved"));
            assert!(state.runtime_instances.iter().any(|instance| {
                instance.session_id == session_id && instance.inventory_released
            }));
            let restored = f.roundtrip(&state);
            assert_eq!(restored.project_validation_checks(&[]), detached);
            assert!(state.verifications.is_empty());
        }
    }
}
