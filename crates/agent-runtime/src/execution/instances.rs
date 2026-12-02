//! Bounded native-instance receipts inside ExecutionState. The startup basis
//! is immutable; a later client observes its own workspace, not loaded code.
use super::ExecutionState;
use agent_contracts::{
    ContextItemId, ExecutionProcessOutcome, ExecutionProcessState, NativeInvocation,
    ResourceFreshness, ResourceKey, RunId, TaskId, ToolOutput, ValidationCheckProposal,
    ValidationRuntimeBasis, ValidationRuntimeStatus as Status,
};

const MAX_RUNTIME_INSTANCES: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeRuntimeHistory {
    #[default]
    Complete,
    Unknown,
}

pub(super) fn legacy_history() -> NativeRuntimeHistory {
    NativeRuntimeHistory::Unknown
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ValidationDispatchContext {
    pub requested: bool,
    pub check: Option<ValidationCheckProposal>,
    pub sources: Vec<ResourceKey>,
    pub runtime_target: Option<ValidationRuntimeBasis>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{
        ArgumentDigest, OperationId, ToolExecutionFacts, ToolOperationIdentity, TurnId,
    };
    use serde_json::json;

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
                    id: "api".into(),
                    requirement: "exercise the running service".into(),
                    source_paths: vec!["service.txt".into()],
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
                    argument_digest: ArgumentDigest::from_json(&json!({"fixture":id})),
                },
                resolved_program: "fixture".into(),
                cwd: ".".into(),
                paths_partial: false,
            };
            let mut facts = ToolExecutionFacts::empty()
                .with_invocation(Some(invocation.clone()))
                .with_mutation_bound(false)
                .with_observation_window(tick, tick + 1)
                .with_validation_check_id(Some("api"))
                .with_validation_scope(Some(agent_contracts::ValidationScope {
                    phase: agent_contracts::ValidationPhase::Candidate,
                    target: "service".into(),
                    recheck_of: None,
                }))
                .with_reported_validation(Some(agent_contracts::ReportedValidation {
                    reports: 1,
                    passed: 1,
                    positive_passed: 1,
                    ..Default::default()
                }))
                .with_process_outcome(ExecutionProcessOutcome {
                    state: if session.is_some() {
                        ExecutionProcessState::Running
                    } else {
                        ExecutionProcessState::Exited
                    },
                    success: session.is_none().then_some(true),
                    exit_code: session.is_none().then_some(0),
                    output_pending: false,
                });
            if let Some(session) = session {
                facts = facts.with_process_session_id(&session.to_string());
            }
            ToolOutput {call_id:id.into(),tool_name:tool.into(),ok:true,summary:"native fixture".into(),
                model_content:"positive native fixture".into(),artifact_ref:None,
                metadata:if session.is_some() {json!({"action":"start","session_origin":{"start_operation_id":invocation.identity.operation_id}})} else {json!({})},
            }.with_native_execution_facts(facts)
        }
        fn observe(&self, state: &mut ExecutionState, out: &ToolOutput) {
            let sources = state.validation_source_versions(&self.check.source_paths);
            let argument = out
                .native_execution_facts()
                .unwrap()
                .invocation()
                .unwrap()
                .identity
                .argument_digest
                .to_string();
            state.observe_tool_with_digest(out, 1, 1, &argument);
            state.associate_validation_check(&self.check, out, sources);
        }
    }
    fn source(state: &mut ExecutionState, version: &str) {
        let out = ToolOutput {
            call_id: format!("source-{version}"),
            tool_name: "fs.write".into(),
            ok: true,
            summary: "source changed".into(),
            model_content: version.into(),
            artifact_ref: None,
            metadata: json!({}),
        }
        .with_native_execution_facts(
            ToolExecutionFacts::from_resource_touches([("service.txt", Some(version.into()))])
                .with_mutation_bound(true),
        );
        state.observe_tool(&out, 1, 1);
    }
    fn target(state: &ExecutionState) -> &ValidationRuntimeBasis {
        state
            .validation_check_observations
            .last()
            .unwrap()
            .basis
            .as_ref()
            .unwrap()
            .runtime_target
            .as_ref()
            .unwrap()
    }

    #[test]
    fn checker_poll_keeps_its_explicit_service_target_after_checker_exit() {
        let mut f = Fixture::new();
        let mut state = ExecutionState::default();
        source(&mut state, "v1");
        let service_id = ContextItemId::new();
        let service = f.receipt("service", Some(service_id), 10);
        f.observe(&mut state, &service);
        f.check.runtime_target = Some(service_id);
        let checker = f.receipt("checker", Some(ContextItemId::new()), 20);
        f.observe(&mut state, &checker);
        assert_eq!(target(&state).session_id, Some(service_id));

        let mut poll = checker.clone();
        poll.call_id = "checker-poll".into();
        poll.metadata["action"] = json!("poll");
        poll.set_native_execution_facts(
            poll.native_execution_facts()
                .unwrap()
                .with_observation_window(30, 31)
                .with_process_outcome(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Exited,
                    exit_code: Some(0),
                    success: Some(true),
                    output_pending: false,
                }),
        );
        f.observe(&mut state, &poll);
        assert_eq!(target(&state).session_id, Some(service_id));
        assert_eq!(target(&state).status, Status::LaunchBasisCurrent);
        assert!(
            state.verifications.is_empty(),
            "a checker exit is not Core PASS"
        );
        super::super::state::validate_execution_state(&state).unwrap();

        let original = f.check.clone();
        f.check.runtime_target = Some(ContextItemId::new());
        f.check.requirement = "replacement proposal cannot retag old checker".into();
        f.observe(&mut state, &poll);
        assert_eq!(target(&state).session_id, Some(service_id));
        assert_eq!(
            state.validation_check_observations[0].proposal,
            Some(original.clone())
        );
        f.check = original;

        let mut restored: ExecutionState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        restored.invalidate_validation_after_restore();
        assert_eq!(
            restored.project_validation_checks(std::slice::from_ref(&f.check))[0]
                .runtime_followup(),
            Some("runtime_restored")
        );
        source(&mut state, "v2");
        assert_eq!(
            state.project_validation_checks(std::slice::from_ref(&f.check))[0].runtime_followup(),
            Some("runtime_source_changed")
        );
        let mut stop = service.clone();
        stop.call_id = "stop-service".into();
        stop.metadata["action"] = json!("stop");
        stop.set_native_execution_facts(
            stop.native_execution_facts()
                .unwrap()
                .with_observation_window(40, 41)
                .with_process_outcome(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Stopped,
                    success: None,
                    exit_code: None,
                    output_pending: false,
                }),
        );
        state.observe_tool(&stop, 1, 1);
        assert_eq!(
            state.project_validation_checks(std::slice::from_ref(&f.check))[0].runtime_followup(),
            Some("runtime_terminated")
        );
    }

    #[test]
    fn new_client_cannot_rebind_a_running_instance_to_new_workspace_sources() {
        let f = Fixture::new();
        let mut state = ExecutionState::default();
        source(&mut state, "v1");
        let start = f.receipt("service-start", Some(ContextItemId::new()), 10);
        f.observe(&mut state, &start);
        assert_eq!(target(&state).status, Status::LaunchBasisCurrent);
        source(&mut state, "v2");
        let client = f.receipt("client-v2", None, 20);
        f.observe(&mut state, &client);
        assert_eq!(
            state.validation_check_observations[0]
                .observation
                .source_versions[0]
                .revision
                .as_deref(),
            Some("v2")
        );
        assert_eq!(
            target(&state).launch_sources[0].revision.as_deref(),
            Some("v1")
        );
        assert_eq!(target(&state).status, Status::SourceChanged);
        assert_eq!(
            state.project_validation_checks(std::slice::from_ref(&f.check))[0].delivery_followup(),
            Some("runtime_source_changed")
        );
        super::super::state::validate_execution_state(&state).unwrap();

        // The client replaced the check's last observation. A stop must still
        // bind the original native instance and immutable launch source.
        let mut stop = start.clone();
        stop.call_id = "stop-old".into();
        stop.metadata["action"] = json!("stop");
        stop.set_native_execution_facts(
            stop.native_execution_facts()
                .unwrap()
                .with_observation_window(30, 31)
                .with_process_outcome(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Stopped,
                    exit_code: None,
                    success: None,
                    output_pending: false,
                }),
        );
        f.observe(&mut state, &stop);
        assert_eq!(target(&state).status, Status::Terminated);
        assert_eq!(
            state.validation_check_observations[0].observation.call_id,
            "stop-old"
        );
        assert_eq!(
            target(&state).launch_sources[0].revision.as_deref(),
            Some("v1")
        );
        let new = f.receipt("new-start", Some(ContextItemId::new()), 40);
        f.observe(&mut state, &new);
        let new_client = f.receipt("new-client", None, 50);
        f.observe(&mut state, &new_client);
        assert_eq!(target(&state).status, Status::LaunchBasisCurrent);
        assert_eq!(
            target(&state).launch_sources[0].revision.as_deref(),
            Some("v2")
        );
        assert_eq!(
            target(&state).invocation.as_ref().unwrap().identity.call_id,
            "new-start"
        );
        super::super::state::validate_execution_state(&state).unwrap();
        assert!(state.verifications.is_empty());
    }

    #[test]
    fn multiple_instances_require_an_exact_handle_and_foreign_unknown_handles_stay_unknown() {
        let mut f = Fixture::new();
        let mut state = ExecutionState::default();
        source(&mut state, "v1");
        let first = ContextItemId::new();
        let second = ContextItemId::new();
        f.observe(&mut state, &f.receipt("one", Some(first), 10));
        f.observe(&mut state, &f.receipt("two", Some(second), 20));
        f.observe(&mut state, &f.receipt("ambiguous", None, 30));
        assert_eq!(target(&state).status, Status::Ambiguous);
        f.check.runtime_target = Some(first);
        f.observe(&mut state, &f.receipt("explicit", None, 40));
        assert_eq!(target(&state).session_id, Some(first));
        assert_eq!(target(&state).status, Status::LaunchBasisCurrent);
        f.check.runtime_target = Some(ContextItemId::new());
        f.observe(&mut state, &f.receipt("unknown", None, 50));
        assert_eq!(target(&state).status, Status::Unobserved);
        assert!(target(&state).invocation.is_none());
        super::super::state::validate_execution_state(&state).unwrap();
    }

    #[test]
    fn restore_and_definition_changes_do_not_revive_a_runtime_source_receipt() {
        let mut f = Fixture::new();
        let mut state = ExecutionState::default();
        source(&mut state, "v1");
        f.observe(
            &mut state,
            &f.receipt("start", Some(ContextItemId::new()), 10),
        );
        f.check.requirement = "another definition".into();
        f.observe(&mut state, &f.receipt("new-definition", None, 20));
        assert_eq!(target(&state).status, Status::DefinitionChanged);
        assert_eq!(
            state.project_validation_checks(&[f.check.clone()])[0].runtime_followup(),
            Some("runtime_definition_changed")
        );
        let mut restored: ExecutionState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        restored.invalidate_validation_after_restore();
        f.observe(&mut restored, &f.receipt("after-restore", None, 30));
        assert_eq!(target(&restored).status, Status::Restored);
        super::super::state::validate_execution_state(&restored).unwrap();
        assert!(
            restored
                .validate_validation_task_identity(TaskId::new())
                .is_err()
        );
    }

    #[test]
    fn forged_instance_identity_and_freshness_and_overflow_are_fail_closed() {
        let f = Fixture::new();
        let mut state = ExecutionState::default();
        source(&mut state, "v1");
        f.observe(
            &mut state,
            &f.receipt("start", Some(ContextItemId::new()), 10),
        );
        source(&mut state, "v2");
        f.observe(&mut state, &f.receipt("client", None, 20));
        let mut forged = state.clone();
        forged.validation_check_observations[0]
            .basis
            .as_mut()
            .unwrap()
            .runtime_target
            .as_mut()
            .unwrap()
            .status = Status::LaunchBasisCurrent;
        assert!(super::super::state::validate_execution_state(&forged).is_err());
        let mut forged = state.clone();
        forged.validation_check_observations[0]
            .basis
            .as_mut()
            .unwrap()
            .runtime_target
            .as_mut()
            .unwrap()
            .invocation
            .as_mut()
            .unwrap()
            .identity
            .operation_id = OperationId::new();
        assert!(super::super::state::validate_execution_state(&forged).is_err());
        let start = state.runtime_instances[0].clone();
        for i in 1..=MAX_RUNTIME_INSTANCES {
            f.observe(
                &mut state,
                &f.receipt(
                    &format!("extra-{i}"),
                    Some(ContextItemId::new()),
                    100 + i as u64 * 2,
                ),
            );
        }
        assert_eq!(state.runtime_instances.len(), MAX_RUNTIME_INSTANCES);
        assert!(state.runtime_instance_overflow);
        let mut omitted_scope = f.check.clone();
        omitted_scope.id = "not-in-hot-set".into();
        assert_eq!(
            state
                .runtime_basis(&omitted_scope, Some(f.task), f.run)
                .unwrap()
                .status,
            Status::Ambiguous
        );
        assert_eq!(state.runtime_instances[0], start);
        assert_eq!(
            state
                .runtime_basis(&f.check, Some(f.task), f.run)
                .unwrap()
                .status,
            Status::Ambiguous
        );
        super::super::state::validate_execution_state(&state).unwrap();
    }

    #[test]
    fn scoped_verification_reuse_requires_the_same_native_definition_and_instance() {
        let f = Fixture::new();
        let mut state = ExecutionState::default();
        source(&mut state, "v1");
        f.observe(
            &mut state,
            &f.receipt("start", Some(ContextItemId::new()), 10),
        );
        f.observe(&mut state, &f.receipt("verify", None, 20));
        state.validation_check_observations[0]
            .observation
            .host_verification = true;
        let digest = state.validation_check_observations[0]
            .observation
            .invocation
            .as_ref()
            .unwrap()
            .identity
            .argument_digest
            .to_string();
        let context = ValidationDispatchContext {
            requested: true,
            check: Some(f.check.clone()),
            sources: state.validation_source_versions(&f.check.source_paths),
            runtime_target: state.runtime_basis(&f.check, Some(f.task), f.run),
        };
        assert!(state.validation_reuse_is_current(&context, &digest));
        let mut changed = context.clone();
        changed.check.as_mut().unwrap().requirement = "new scope".into();
        assert!(!state.validation_reuse_is_current(&changed, &digest));
        let mut changed = context.clone();
        changed.runtime_target.as_mut().unwrap().session_id = Some(ContextItemId::new());
        assert!(!state.validation_reuse_is_current(&changed, &digest));
        let mut changed = context.clone();
        changed.runtime_target.as_mut().unwrap().status = Status::SourceChanged;
        assert!(!state.validation_reuse_is_current(&changed, &digest));
        source(&mut state, "v2");
        assert!(!state.validation_reuse_is_current(&context, &digest));
    }

    #[test]
    fn poll_display_metadata_cannot_replace_native_start_identity_or_source_scope() {
        let mut f = Fixture::new();
        let original = f.check.clone();
        let mut state = ExecutionState::default();
        source(&mut state, "v1");
        let start = f.receipt("start", Some(ContextItemId::new()), 10);
        f.observe(&mut state, &start);
        source(&mut state, "v2");
        f.check.requirement = "replacement definition".into();
        let mut poll = start.clone();
        poll.call_id = "poll".into();
        poll.metadata["action"] = json!("start");
        poll.metadata["session_origin"]["start_operation_id"] = json!(OperationId::new());
        poll.set_native_execution_facts(
            poll.native_execution_facts()
                .unwrap()
                .with_observation_window(20, 21),
        );
        f.observe(&mut state, &poll);
        let row = &state.validation_check_observations[0];
        assert_eq!(row.observation.call_id, "poll");
        assert_eq!(row.proposal, Some(original));
        assert_eq!(
            row.observation.source_versions[0].revision.as_deref(),
            Some("v1")
        );
        let projected = state.project_validation_checks(&[f.check]);
        assert!(projected[0].observation.is_none());
        assert!(projected[0].prior_observation.is_some());
        super::super::state::validate_execution_state(&state).unwrap();
    }

    #[test]
    fn partial_source_identities_and_missing_invocations_stay_unknown() {
        let f = Fixture::new();
        let mut state = ExecutionState::default();
        source(
            &mut state,
            &"x".repeat(agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS + 20),
        );
        f.observe(
            &mut state,
            &f.receipt("partial-source-start", Some(ContextItemId::new()), 10),
        );
        assert_eq!(target(&state).status, Status::SourceUnknown);
        let mut client = f.receipt("missing-invocation", None, 20);
        client.set_native_execution_facts(
            client
                .native_execution_facts()
                .unwrap()
                .with_invocation(None),
        );
        let sources = state.validation_source_versions(&f.check.source_paths);
        state.observe_tool(&client, 1, 1);
        state.associate_validation_check(&f.check, &client, sources);
        assert_eq!(target(&state).status, Status::Unobserved);
        super::super::state::validate_execution_state(&state).unwrap();
    }

    #[test]
    fn absent_legacy_history_or_incomplete_inventory_is_not_a_known_empty_set() {
        let f = Fixture::new();
        let mut wire = serde_json::to_value(ExecutionState::default()).unwrap();
        wire.as_object_mut().unwrap().remove("runtime_history");
        let mut state: ExecutionState = serde_json::from_value(wire).unwrap();
        assert_eq!(state.runtime_history, NativeRuntimeHistory::Unknown);
        assert!(state.runtime_basis(&f.check, Some(f.task), f.run).is_some());
        state.reconcile_runtime_inventory(None);
        state.reconcile_runtime_inventory(Some(&agent_contracts::ProcessSessionInventory {
            incomplete: true,
            sessions: vec![],
        }));
        assert_eq!(state.runtime_history, NativeRuntimeHistory::Unknown);
        state.reconcile_runtime_inventory(Some(
            &agent_contracts::ProcessSessionInventory::default(),
        ));
        assert_eq!(state.runtime_history, NativeRuntimeHistory::Complete);
        assert!(state.runtime_basis(&f.check, Some(f.task), f.run).is_none());
    }

    #[test]
    fn new_start_pins_its_own_receipt_instead_of_the_old_pre_dispatch_target() {
        let f = Fixture::new();
        let mut state = ExecutionState::default();
        source(&mut state, "v1");
        f.observe(
            &mut state,
            &f.receipt("old", Some(ContextItemId::new()), 10),
        );
        source(&mut state, "v2");
        let old = state.runtime_basis(&f.check, Some(f.task), f.run).unwrap();
        let id = ContextItemId::new();
        let new = f.receipt("new", Some(id), 20);
        let sources = state.validation_source_versions(&f.check.source_paths);
        state.observe_tool(&new, 1, 1);
        state.associate_validation_check_pinned(&f.check, &new, sources, Some(old));
        assert_eq!(target(&state).session_id, Some(id));
        assert_eq!(
            target(&state).launch_sources[0].revision.as_deref(),
            Some("v2")
        );
        assert_eq!(
            state
                .runtime_basis(&f.check, Some(f.task), f.run)
                .unwrap()
                .status,
            Status::Ambiguous,
            "a subsequent client must still choose between two running instances"
        );
        super::super::state::validate_execution_state(&state).unwrap();
    }

    #[test]
    fn unresolved_prior_scope_protects_its_terminal_start_receipt_from_eviction() {
        let f = Fixture::new();
        let mut state = ExecutionState::default();
        source(&mut state, "v1");
        let old_id = ContextItemId::new();
        let old = f.receipt("old-start", Some(old_id), 10);
        f.observe(&mut state, &old);
        let stopped = |start: &ToolOutput, id: &str, tick: u64| {
            let mut output = start.clone();
            output.call_id = id.into();
            output.metadata["action"] = json!("stop");
            output.set_native_execution_facts(
                output
                    .native_execution_facts()
                    .unwrap()
                    .with_observation_window(tick, tick + 1)
                    .with_process_outcome(ExecutionProcessOutcome {
                        state: ExecutionProcessState::Stopped,
                        exit_code: None,
                        success: None,
                        output_pending: false,
                    }),
            );
            output
        };
        f.observe(&mut state, &stopped(&old, "old-stop", 20));
        f.observe(
            &mut state,
            &f.receipt("replacement", Some(ContextItemId::new()), 30),
        );
        assert!(state.validation_check_observations[0].unresolved.is_some());
        for index in 0..20 {
            let start = f.receipt(
                &format!("unlinked-{index}"),
                Some(ContextItemId::new()),
                100 + index * 4,
            );
            state.observe_tool(&start, 1, 1);
            state.observe_tool(
                &stopped(&start, &format!("unlinked-stop-{index}"), 102 + index * 4),
                1,
                1,
            );
        }
        assert!(
            state
                .runtime_instances
                .iter()
                .any(|instance| instance.session_id == old_id)
        );
        assert_eq!(state.runtime_instances.len(), MAX_RUNTIME_INSTANCES);
        assert!(!state.runtime_instance_overflow);
        super::super::state::validate_execution_state(&state).unwrap();
    }

    fn full_unlinked_ledger(f: &Fixture) -> ExecutionState {
        let mut state = ExecutionState::default();
        source(&mut state, "v1");
        for index in 0..MAX_RUNTIME_INSTANCES {
            state.observe_tool(
                &f.receipt(
                    &format!("historical-{index}"),
                    Some(ContextItemId::new()),
                    10 + index as u64 * 2,
                ),
                1,
                1,
            );
        }
        state
    }

    fn host_row(
        instance: &NativeRuntimeInstance,
        status: agent_contracts::ProcessSessionStatus,
    ) -> agent_contracts::ProcessSessionObservation {
        agent_contracts::ProcessSessionObservation {
            task_id: instance.invocation.identity.task_id,
            session_id: instance.session_id.to_string(),
            start_operation_id: instance.invocation.identity.operation_id,
            start_arguments_digest: instance.invocation.identity.argument_digest.to_string(),
            pid: None,
            status,
            observed_at_ms: 1000,
            elapsed_ms: 1,
            quiet_polls: 0,
            last_new_output_bytes: 0,
            output_pending: false,
            exit_code: None,
        }
    }

    async fn recheck_restored_source(state: &mut ExecutionState, check: &ValidationCheckProposal) {
        assert!(
            state
                .validation_source_versions(&check.source_paths)
                .is_empty()
        );
        let oracle =
            super::super::tests::MapOracle([("service.txt".into(), Some("v1".into()))].into());
        state.revalidate(&oracle, "service.txt").await;
        assert_eq!(
            state.validation_source_versions(&check.source_paths).len(),
            1
        );
    }

    #[tokio::test]
    async fn restored_full_ledger_reclaims_only_host_released_unreferenced_history() {
        let mut f = Fixture::new();
        let original = full_unlinked_ledger(&f);
        let mut restored: ExecutionState =
            serde_json::from_slice(&serde_json::to_vec(&original).unwrap()).unwrap();
        restored.invalidate_validation_after_restore();
        restored.runtime_instance_overflow = true;
        restored.reconcile_runtime_inventory(Some(
            &agent_contracts::ProcessSessionInventory::default(),
        ));
        assert_eq!(restored.runtime_history, NativeRuntimeHistory::Complete);
        assert!(!restored.runtime_instance_overflow);
        assert!(restored.runtime_instances.iter().all(|instance| {
            instance.inventory_released
                && instance.continuity_lost
                && instance.restored
                && instance.process.state == ExecutionProcessState::Running
                && instance.process.success.is_none()
                && instance.process.exit_code.is_none()
        }));
        f.run = RunId::new();
        let fresh_id = ContextItemId::new();
        recheck_restored_source(&mut restored, &f.check).await;
        f.observe(&mut restored, &f.receipt("fresh", Some(fresh_id), 2000));
        assert_eq!(restored.runtime_instances.len(), MAX_RUNTIME_INSTANCES);
        assert!(
            restored.runtime_instances.iter().any(|instance| {
                instance.session_id == fresh_id && !instance.inventory_released
            })
        );
        assert_eq!(target(&restored).status, Status::LaunchBasisCurrent);
        assert!(!restored.runtime_instance_overflow);
        super::super::state::validate_execution_state(&restored).unwrap();
        let roundtrip: ExecutionState =
            serde_json::from_slice(&serde_json::to_vec(&restored).unwrap()).unwrap();
        super::super::state::validate_execution_state(&roundtrip).unwrap();
        assert_eq!(roundtrip.runtime_instances, restored.runtime_instances);
    }

    #[test]
    fn complete_exited_inventory_releases_capacity_without_inventing_child_success() {
        let mut f = Fixture::new();
        let mut state = full_unlinked_ledger(&f);
        state.invalidate_validation_after_restore();
        let inventory = agent_contracts::ProcessSessionInventory {
            sessions: state
                .runtime_instances
                .iter()
                .map(|instance| host_row(instance, agent_contracts::ProcessSessionStatus::Exited))
                .collect(),
            incomplete: false,
        };
        state.reconcile_runtime_inventory(Some(&inventory));
        assert!(state.runtime_instances.iter().all(|instance| {
            instance.inventory_released
                && instance.process.state == ExecutionProcessState::Running
                && instance.process.success.is_none()
        }));
        f.run = RunId::new();
        let fresh_id = ContextItemId::new();
        state.observe_tool(&f.receipt("fresh", Some(fresh_id), 2000), 1, 1);
        assert!(
            state
                .runtime_instances
                .iter()
                .any(|instance| instance.session_id == fresh_id)
        );
        assert!(!state.runtime_instance_overflow);
        super::super::state::validate_execution_state(&state).unwrap();
    }

    #[test]
    fn absent_incomplete_or_identity_unknown_inventory_never_claims_recovered_capacity() {
        let f = Fixture::new();
        let mut state = full_unlinked_ledger(&f);
        state.invalidate_validation_after_restore();
        state.runtime_instance_overflow = true;
        state.reconcile_runtime_inventory(None);
        state.reconcile_runtime_inventory(Some(&agent_contracts::ProcessSessionInventory {
            sessions: vec![],
            incomplete: true,
        }));
        assert!(state.runtime_instance_overflow);
        assert!(
            state
                .runtime_instances
                .iter()
                .all(|instance| !instance.inventory_released)
        );
        let next_id = ContextItemId::new();
        state.observe_tool(&f.receipt("not-admitted", Some(next_id), 2000), 1, 1);
        assert!(
            !state
                .runtime_instances
                .iter()
                .any(|instance| instance.session_id == next_id)
        );

        let mut foreign = host_row(
            &state.runtime_instances[0],
            agent_contracts::ProcessSessionStatus::Running,
        );
        foreign.start_operation_id = OperationId::new();
        state.reconcile_runtime_inventory(Some(&agent_contracts::ProcessSessionInventory {
            sessions: vec![foreign],
            incomplete: false,
        }));
        assert_eq!(state.runtime_history, NativeRuntimeHistory::Unknown);
        assert!(state.runtime_instance_overflow);
        // Space can now be reclaimed, but an unmatched active host identity
        // still prevents automatic uniqueness/freshness claims.
        state.observe_tool(
            &f.receipt("recorded-unknown-host", Some(next_id), 3000),
            1,
            1,
        );
        assert!(
            state
                .runtime_instances
                .iter()
                .any(|instance| instance.session_id == next_id)
        );
        assert_eq!(
            state
                .runtime_basis(&f.check, Some(f.task), f.run)
                .unwrap()
                .status,
            Status::Ambiguous
        );
        super::super::state::validate_execution_state(&state).unwrap();
    }

    #[tokio::test]
    async fn restored_reclamation_preserves_pinned_evidence_and_explicit_historical_targets() {
        let mut f = Fixture::new();
        let mut state = ExecutionState::default();
        source(&mut state, "v1");
        let protected_id = ContextItemId::new();
        f.observe(&mut state, &f.receipt("protected", Some(protected_id), 10));
        let old_basis = target(&state).clone();
        for index in 1..MAX_RUNTIME_INSTANCES {
            state.observe_tool(
                &f.receipt(
                    &format!("unlinked-{index}"),
                    Some(ContextItemId::new()),
                    10 + index as u64 * 2,
                ),
                1,
                1,
            );
        }
        state.invalidate_validation_after_restore();
        state.reconcile_runtime_inventory(Some(
            &agent_contracts::ProcessSessionInventory::default(),
        ));
        f.run = RunId::new();
        let fresh_id = ContextItemId::new();
        recheck_restored_source(&mut state, &f.check).await;
        f.observe(&mut state, &f.receipt("replacement", Some(fresh_id), 2000));
        assert!(
            state
                .runtime_instances
                .iter()
                .any(|instance| instance.session_id == protected_id)
        );
        assert_eq!(
            old_basis.launch_sources,
            state
                .runtime_instances
                .iter()
                .find(|instance| instance.session_id == protected_id)
                .unwrap()
                .launch_sources
        );
        assert_eq!(target(&state).session_id, Some(fresh_id));
        assert_eq!(
            state
                .runtime_basis(&f.check, Some(f.task), f.run)
                .unwrap()
                .status,
            Status::LaunchBasisCurrent
        );
        f.check.runtime_target = Some(protected_id);
        f.observe(&mut state, &f.receipt("inspect-historical", None, 3000));
        assert_eq!(target(&state).session_id, Some(protected_id));
        assert_eq!(target(&state).status, Status::Restored);
        super::super::state::validate_execution_state(&state).unwrap();
    }

    #[test]
    fn full_accounted_running_inventory_recovers_overflow_but_never_revives_released_history() {
        let f = Fixture::new();
        let mut state = full_unlinked_ledger(&f);
        state.runtime_history = NativeRuntimeHistory::Unknown;
        state.runtime_instance_overflow = true;
        let inventory = agent_contracts::ProcessSessionInventory {
            sessions: state
                .runtime_instances
                .iter()
                .map(|instance| host_row(instance, agent_contracts::ProcessSessionStatus::Running))
                .collect(),
            incomplete: false,
        };
        state.reconcile_runtime_inventory(Some(&inventory));
        assert_eq!(state.runtime_history, NativeRuntimeHistory::Complete);
        assert!(!state.runtime_instance_overflow);
        assert!(
            state
                .runtime_instances
                .iter()
                .all(|instance| !instance.inventory_released)
        );
        state.reconcile_runtime_inventory(Some(
            &agent_contracts::ProcessSessionInventory::default(),
        ));
        state.reconcile_runtime_inventory(Some(&inventory));
        assert_eq!(state.runtime_history, NativeRuntimeHistory::Unknown);
        assert!(
            state
                .runtime_instances
                .iter()
                .all(|instance| instance.inventory_released)
        );
        let mut explicit = f.check.clone();
        explicit.runtime_target = Some(state.runtime_instances[0].session_id);
        assert_eq!(
            state
                .runtime_basis(&explicit, Some(f.task), f.run)
                .unwrap()
                .status,
            Status::Unobserved
        );
        // A later Running receipt is lifecycle data only, never a new start.
        let mut late = f.receipt(
            "irrelevant",
            Some(state.runtime_instances[0].session_id),
            2000,
        );
        let invocation = state.runtime_instances[0].invocation.clone();
        late.call_id = "late-poll".into();
        late.set_native_execution_facts(
            late.native_execution_facts()
                .unwrap()
                .with_invocation(Some(invocation)),
        );
        state.observe_tool(&late, 1, 1);
        assert!(state.runtime_instances[0].inventory_released);
        assert_eq!(
            state
                .runtime_basis(&explicit, Some(f.task), f.run)
                .unwrap()
                .status,
            Status::Unobserved
        );
        super::super::state::validate_execution_state(&state).unwrap();
    }

    #[test]
    fn legacy_instance_rows_default_to_occupied_and_native_terminal_cannot_revive() {
        let f = Fixture::new();
        let mut state = ExecutionState::default();
        source(&mut state, "v1");
        let start = f.receipt("start", Some(ContextItemId::new()), 10);
        state.observe_tool(&start, 1, 1);
        let mut wire = serde_json::to_value(&state).unwrap();
        wire["runtime_instances"][0]
            .as_object_mut()
            .unwrap()
            .remove("inventory_released");
        let state: ExecutionState = serde_json::from_value(wire).unwrap();
        assert!(!state.runtime_instances[0].inventory_released);
        let mut state = state;
        let mut terminal = start.clone();
        terminal.call_id = "stop".into();
        terminal.set_native_execution_facts(
            terminal
                .native_execution_facts()
                .unwrap()
                .with_observation_window(20, 21)
                .with_process_outcome(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Stopped,
                    success: None,
                    exit_code: None,
                    output_pending: false,
                }),
        );
        state.observe_tool(&terminal, 1, 1);
        let mut stale = start;
        stale.call_id = "late-poll".into();
        stale.set_native_execution_facts(
            stale
                .native_execution_facts()
                .unwrap()
                .with_observation_window(30, 31),
        );
        state.observe_tool(&stale, 1, 1);
        assert_eq!(
            state.runtime_instances[0].process.state,
            ExecutionProcessState::Stopped
        );
        assert!(state.runtime_instances[0].process.success.is_none());
        super::super::state::validate_execution_state(&state).unwrap();
    }

    #[test]
    fn all_protected_released_history_stays_bounded_and_preserves_unresolved_evidence() {
        let f = Fixture::new();
        let mut state = full_unlinked_ledger(&f);
        for instance in &mut state.runtime_instances {
            instance.check = Some(f.check.clone());
        }
        let mut failure = f.receipt("failed-client", None, 1000);
        failure.set_native_execution_facts(
            failure
                .native_execution_facts()
                .unwrap()
                .with_process_outcome(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Exited,
                    success: Some(false),
                    exit_code: Some(1),
                    output_pending: false,
                }),
        );
        f.observe(&mut state, &failure);
        f.observe(&mut state, &f.receipt("later-client", None, 1100));
        assert!(state.validation_check_observations[0].unresolved.is_some());
        state.invalidate_validation_after_restore();
        state.reconcile_runtime_inventory(Some(
            &agent_contracts::ProcessSessionInventory::default(),
        ));
        let before = state.runtime_instances.clone();
        let prior = state.validation_check_observations[0].unresolved.clone();
        let fresh_id = ContextItemId::new();
        state.observe_tool(
            &f.receipt("cannot-drop-evidence", Some(fresh_id), 2000),
            1,
            1,
        );
        assert_eq!(state.runtime_instances, before);
        assert_eq!(state.validation_check_observations[0].unresolved, prior);
        assert!(state.runtime_instance_overflow);
        assert_eq!(state.runtime_instances.len(), MAX_RUNTIME_INSTANCES);
        super::super::state::validate_execution_state(&state).unwrap();
    }

    #[test]
    fn inserting_a_checker_preserves_its_preflight_target_until_pinned_association() {
        let mut f = Fixture::new();
        let mut state = full_unlinked_ledger(&f);
        state.reconcile_runtime_inventory(Some(
            &agent_contracts::ProcessSessionInventory::default(),
        ));
        let old_id = state.runtime_instances[0].session_id;
        let other_id = state.runtime_instances[1].session_id;
        f.check.runtime_target = Some(old_id);
        let context = ValidationDispatchContext {
            requested: true,
            check: Some(f.check.clone()),
            sources: state.validation_source_versions(&f.check.source_paths),
            runtime_target: state.runtime_basis(&f.check, Some(f.task), f.run),
        };
        assert_eq!(
            context.runtime_target.as_ref().unwrap().session_id,
            Some(old_id)
        );
        assert!(state.validation_check_observations.is_empty());
        let checker_id = ContextItemId::new();
        let checker = f.receipt("checker-session", Some(checker_id), 2000);
        let digest = checker
            .native_execution_facts()
            .unwrap()
            .invocation()
            .unwrap()
            .identity
            .argument_digest
            .to_string();
        state.observe_tool_attributed(
            &checker,
            1,
            1,
            &digest,
            &super::super::RuntimeExecutionAttribution {
                validation: Some(context.clone()),
                ..Default::default()
            },
        );
        assert!(
            state
                .runtime_instances
                .iter()
                .any(|instance| instance.session_id == old_id)
        );
        assert!(
            state
                .runtime_instances
                .iter()
                .any(|instance| instance.session_id == checker_id)
        );
        assert!(
            !state
                .runtime_instances
                .iter()
                .any(|instance| instance.session_id == other_id)
        );
        assert!(!state.runtime_instance_overflow);
        state.associate_validation_check_pinned(
            &f.check,
            &checker,
            context.sources,
            context.runtime_target,
        );
        assert_eq!(target(&state).session_id, Some(old_id));
        assert_eq!(target(&state).status, Status::Unobserved);
        super::super::state::validate_execution_state(&state).unwrap();
        let roundtrip: ExecutionState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        super::super::state::validate_execution_state(&roundtrip).unwrap();
    }

    #[test]
    fn both_preflight_basis_and_declared_target_protect_inflight_capacity() {
        for keep_basis in [false, true] {
            let mut f = Fixture::new();
            let mut state = full_unlinked_ledger(&f);
            state.reconcile_runtime_inventory(Some(
                &agent_contracts::ProcessSessionInventory::default(),
            ));
            let old_id = state.runtime_instances[0].session_id;
            let mut exact = f.check.clone();
            exact.runtime_target = Some(old_id);
            let captured = state.runtime_basis(&exact, Some(f.task), f.run);
            f.check.runtime_target = (!keep_basis).then_some(old_id);
            let context = ValidationDispatchContext {
                requested: true,
                check: Some(f.check.clone()),
                sources: state.validation_source_versions(&f.check.source_paths),
                runtime_target: keep_basis.then_some(captured.unwrap()),
            };
            let id = ContextItemId::new();
            state.observe_native_instance(&f.receipt("checker", Some(id), 2000), Some(&context));
            assert!(
                state
                    .runtime_instances
                    .iter()
                    .any(|instance| instance.session_id == old_id)
            );
            assert!(
                state
                    .runtime_instances
                    .iter()
                    .any(|instance| instance.session_id == id)
            );
            assert!(!state.runtime_instance_overflow);
            assert_eq!(state.runtime_instances.len(), MAX_RUNTIME_INSTANCES);
            super::super::state::validate_execution_state(&state).unwrap();
        }
    }
    #[test]
    fn linked_running_start_reports_lost_continuity_after_complete_inventory_reconciliation() {
        for restored in [false, true] {
            let f = Fixture::new();
            let mut state = ExecutionState::default();
            source(&mut state, "v1");
            let id = ContextItemId::new();
            let start = f.receipt("linked-start", Some(id), 10);
            f.observe(&mut state, &start);
            assert_eq!(
                state.project_validation_checks(std::slice::from_ref(&f.check))[0]
                    .delivery_followup(),
                Some("pending")
            );
            if restored {
                state = serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
                state.invalidate_validation_after_restore();
            }
            state.reconcile_runtime_inventory(Some(
                &agent_contracts::ProcessSessionInventory::default(),
            ));
            let view = state
                .project_validation_checks(std::slice::from_ref(&f.check))
                .remove(0);
            let expected = if restored {
                Status::Restored
            } else {
                Status::Unobserved
            };
            assert_eq!(view.runtime_followup(), expected.followup());
            assert_eq!(view.delivery_followup(), expected.followup());
            assert_eq!(view.observation.as_ref().unwrap().call_id, "linked-start");
            assert_eq!(
                view.observation
                    .as_ref()
                    .unwrap()
                    .process
                    .as_ref()
                    .unwrap()
                    .state,
                ExecutionProcessState::Running
            );
            assert_eq!(
                view.basis
                    .as_ref()
                    .unwrap()
                    .runtime_target
                    .as_ref()
                    .unwrap()
                    .session_id,
                Some(id)
            );
            assert!(state.runtime_instances[0].inventory_released);
            assert!(state.runtime_instances[0].process.success.is_none());
            super::super::state::validate_execution_state(&state).unwrap();
            state.validate_validation_task_identity(f.task).unwrap();
            let roundtrip: ExecutionState =
                serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
            super::super::state::validate_execution_state(&roundtrip).unwrap();
            assert_eq!(
                roundtrip.project_validation_checks(std::slice::from_ref(&f.check)),
                vec![view]
            );
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeRuntimeInstance {
    pub session_id: ContextItemId,
    pub invocation: NativeInvocation,
    pub launch_sources: Vec<ResourceKey>,
    pub check: Option<ValidationCheckProposal>,
    pub started_ms: (u64, u64),
    pub origin_world_revision: u64,
    pub observed_ms: (u64, u64),
    pub process: ExecutionProcessOutcome,
    pub continuity_lost: bool,
    pub restored: bool,
    /// A complete host inventory no longer owns this exact active handle.
    /// This releases only hot-index occupancy; the last native process
    /// outcome is retained and never converted into a successful exit.
    #[serde(default)]
    pub inventory_released: bool,
}

fn sources_valid(sources: &[ResourceKey]) -> bool {
    sources.len() <= agent_contracts::MAX_VALIDATION_SOURCES
        && sources.iter().enumerate().all(|(i, source)| {
            !source.path.is_empty()
                && source.path.chars().count() <= agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS
                && agent_contracts::normalize_resource_path(&source.path) == source.path
                && source.revision.as_ref().is_some_and(|revision| {
                    !revision.is_empty()
                        && revision.chars().count() <= agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS
                })
                && !sources[..i].iter().any(|old| old.path == source.path)
        })
}

impl ExecutionState {
    pub(crate) fn reconcile_runtime_inventory(
        &mut self,
        inventory: Option<&agent_contracts::ProcessSessionInventory>,
    ) {
        let Some(inventory) = inventory.filter(|inventory| !inventory.incomplete) else {
            return;
        };
        for instance in &mut self.runtime_instances {
            let still_managed = inventory.sessions.iter().any(|row| {
                row.session_id == instance.session_id.to_string()
                    && row.start_operation_id == instance.invocation.identity.operation_id
                    && row.task_id == instance.invocation.identity.task_id
                    && row.start_arguments_digest
                        == instance.invocation.identity.argument_digest.to_string()
                    && row.status != agent_contracts::ProcessSessionStatus::Exited
            });
            if instance.process.state == ExecutionProcessState::Running && !still_managed {
                instance.continuity_lost = true;
                instance.inventory_released = true;
            }
        }
        let unrepresented_active = inventory.sessions.iter().any(|row| {
            row.status != agent_contracts::ProcessSessionStatus::Exited
                && !self.runtime_instances.iter().any(|instance| {
                    !instance.inventory_released
                        && instance.process.state == ExecutionProcessState::Running
                        && row.session_id == instance.session_id.to_string()
                        && row.start_operation_id == instance.invocation.identity.operation_id
                        && row.task_id == instance.invocation.identity.task_id
                        && row.start_arguments_digest
                            == instance.invocation.identity.argument_digest.to_string()
                })
        });
        self.runtime_history = if unrepresented_active {
            NativeRuntimeHistory::Unknown
        } else {
            NativeRuntimeHistory::Complete
        };
        // An omitted native start remains unknown while a host handle may
        // still exist. Only a complete inventory that accounts for every
        // active identity can discharge that bounded-index uncertainty.
        if !unrepresented_active {
            self.runtime_instance_overflow = false;
        }
    }

    fn runtime_instance_is_referenced(&self, instance: &NativeRuntimeInstance) -> bool {
        self.validation_check_observations.iter().any(|row| {
            row.observation.tool_name == "process.session"
                && row
                    .basis
                    .as_ref()
                    .is_some_and(|basis| basis.consumer_after.is_some())
                && row.observation.invocation.as_ref() == Some(&instance.invocation)
                || row
                    .basis
                    .as_ref()
                    .and_then(|basis| basis.runtime_target.as_ref())
                    .is_some_and(|basis| basis.session_id == Some(instance.session_id))
                || row
                    .proposal
                    .as_ref()
                    .is_some_and(|proposal| proposal.runtime_target == Some(instance.session_id))
                || row.unresolved.as_ref().is_some_and(|prior| {
                    prior.proposal.as_ref().is_some_and(|proposal| {
                        proposal.runtime_target == Some(instance.session_id)
                    }) || prior
                        .observation
                        .invocation
                        .as_ref()
                        .is_some_and(|invocation| {
                            invocation.identity.operation_id
                                == instance.invocation.identity.operation_id
                        })
                        || instance
                            .check
                            .as_ref()
                            .is_some_and(|check| check.id == row.id)
                })
        })
    }
    pub(crate) fn sampled_launch_sources(&self) -> Vec<ResourceKey> {
        self.checked_files
            .iter()
            .rev()
            .filter(|fact| fact.freshness == ResourceFreshness::Fresh && !fact.digest.is_empty())
            .take(agent_contracts::MAX_VALIDATION_SOURCES)
            .map(|fact| ResourceKey {
                path: fact.path.clone(),
                revision: Some(fact.digest.clone()),
            })
            .collect()
    }

    pub(super) fn observe_native_instance(
        &mut self,
        output: &ToolOutput,
        context: Option<&ValidationDispatchContext>,
    ) {
        if output.tool_name != "process.session" || !output.ok {
            return;
        }
        let Some(facts) = output.native_execution_facts() else {
            return;
        };
        let (Some(id), Some(invocation), Some(process), Some(window)) = (
            facts.process_session_id(),
            facts.invocation(),
            facts.process_outcome(),
            facts.observation_window_ms(),
        ) else {
            return;
        };
        if !invocation.is_bounded()
            || invocation.identity.task_id.is_none()
            || invocation.identity.tool_name != "process.session"
            || window.0 == 0
            || window.1 < window.0
        {
            return;
        }
        if let Some(instance) = self
            .runtime_instances
            .iter_mut()
            .find(|row| row.session_id == *id)
        {
            if instance.invocation != *invocation {
                instance.continuity_lost = true;
                return;
            }
            if window.0 < instance.observed_ms.0 {
                return;
            }
            // A terminal native child cannot be revived by an older running
            // receipt. Polls never resample source versions or scope.
            if instance.process.state != ExecutionProcessState::Running
                && process.state == ExecutionProcessState::Running
            {
                return;
            }
            instance.process = process.clone();
            instance.observed_ms = window;
            return;
        }
        // A poll without its original start supplies no startup source basis.
        if invocation.identity.call_id != output.call_id {
            return;
        }
        if self.runtime_instances.len() >= MAX_RUNTIME_INSTANCES {
            let replace = self.runtime_instances.iter().position(|instance| {
                (instance.process.state != ExecutionProcessState::Running
                    || instance.inventory_released)
                    && !self.runtime_instance_is_referenced(instance)
                    // Pre-dispatch attribution may be the first reference
                    // to this target. It is persisted only after this native
                    // receipt is observed, so protect it during admission too.
                    && context.is_none_or(|context| {
                        context
                            .runtime_target
                            .as_ref()
                            .and_then(|basis| basis.session_id)
                            != Some(instance.session_id)
                            && context
                                .check
                                .as_ref()
                                .and_then(|check| check.runtime_target)
                                != Some(instance.session_id)
                    })
            });
            if let Some(index) = replace {
                self.runtime_instances.remove(index);
            } else {
                self.runtime_instance_overflow = true;
                return;
            }
        }
        let sources = context
            .map(|context| context.sources.clone())
            .unwrap_or_else(|| self.sampled_launch_sources());
        self.runtime_instances.push(NativeRuntimeInstance {
            session_id: *id,
            invocation: invocation.clone(),
            launch_sources: sources,
            check: context.and_then(|context| context.check.clone()),
            started_ms: window,
            observed_ms: window,
            origin_world_revision: self.workspace_revision,
            process: process.clone(),
            continuity_lost: false,
            restored: false,
            inventory_released: false,
        });
    }

    pub(crate) fn runtime_basis(
        &self,
        check: &ValidationCheckProposal,
        task_id: Option<TaskId>,
        run_id: RunId,
    ) -> Option<ValidationRuntimeBasis> {
        let chosen = if let Some(id) = check.runtime_target {
            self.runtime_instances
                .iter()
                .find(|instance| instance.session_id == id)
        } else {
            let scoped = self
                .runtime_instances
                .iter()
                .filter(|instance| {
                    instance
                        .check
                        .as_ref()
                        .is_some_and(|original| original.id == check.id)
                })
                .collect::<Vec<_>>();
            if scoped.is_empty() {
                return (self.runtime_instance_overflow
                    || self.runtime_history == NativeRuntimeHistory::Unknown)
                    .then_some(ValidationRuntimeBasis {
                        status: Status::Ambiguous,
                        ..Default::default()
                    });
            }
            let running = scoped
                .iter()
                .copied()
                .filter(|instance| {
                    instance.process.state == ExecutionProcessState::Running
                        && !instance.inventory_released
                })
                .collect::<Vec<_>>();
            if running.len() > 1
                || self.runtime_instance_overflow
                || self.runtime_history == NativeRuntimeHistory::Unknown
            {
                return Some(ValidationRuntimeBasis {
                    status: Status::Ambiguous,
                    ..Default::default()
                });
            }
            running.first().copied().or_else(|| scoped.last().copied())
        };
        let Some(instance) = chosen else {
            return Some(ValidationRuntimeBasis {
                session_id: check.runtime_target,
                ..Default::default()
            });
        };
        if instance.invocation.identity.task_id != task_id || task_id.is_none() {
            return Some(ValidationRuntimeBasis {
                session_id: check.runtime_target,
                ..Default::default()
            });
        }
        let current = self.validation_source_versions(&check.source_paths);
        let changed = current.iter().any(|source| {
            instance
                .launch_sources
                .iter()
                .any(|old| old.path == source.path && old.revision != source.revision)
        });
        let complete = !check.source_paths.is_empty()
            && current.len() == check.source_paths.len()
            && current.iter().all(|source| {
                instance.launch_sources.contains(source)
                    && source.revision.as_ref().is_some_and(|revision| {
                        revision.chars().count() < agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS
                    })
            });
        let definition_changed = check.runtime_target.is_none()
            && instance.check.as_ref().is_some_and(|original| {
                agent_contracts::validation_check_definition(original)
                    != agent_contracts::validation_check_definition(check)
            });
        let status = if instance.restored || instance.invocation.identity.run_id != run_id {
            Status::Restored
        } else if instance.continuity_lost {
            Status::Unobserved
        } else if instance.process.state != ExecutionProcessState::Running {
            Status::Terminated
        } else if definition_changed {
            Status::DefinitionChanged
        } else if changed {
            Status::SourceChanged
        } else if !complete {
            Status::SourceUnknown
        } else {
            Status::LaunchBasisCurrent
        };
        Some(ValidationRuntimeBasis {
            session_id: Some(instance.session_id),
            invocation: Some(instance.invocation.clone()),
            launch_sources: instance.launch_sources.clone(),
            observed_ms: Some(instance.observed_ms),
            process: Some(instance.process.clone()),
            status,
        })
    }

    pub(super) fn validate_runtime_instances(&self) -> Result<(), String> {
        if self.runtime_instances.len() > MAX_RUNTIME_INSTANCES
            || self
                .runtime_instances
                .iter()
                .enumerate()
                .any(|(index, instance)| {
                    !instance.invocation.is_bounded()
                        || instance.invocation.identity.tool_name != "process.session"
                        || instance.invocation.identity.task_id.is_none()
                        || !sources_valid(&instance.launch_sources)
                        || instance.started_ms.0 == 0
                        || instance.started_ms.1 < instance.started_ms.0
                        || instance.observed_ms.0 < instance.started_ms.0
                        || instance.observed_ms.1 < instance.observed_ms.0
                        || instance.origin_world_revision > self.workspace_revision
                        || instance.inventory_released && !instance.continuity_lost
                        || self.runtime_instances[..index].iter().any(|old| {
                            old.session_id == instance.session_id
                                || old.invocation.identity.operation_id
                                    == instance.invocation.identity.operation_id
                        })
                        || instance.check.as_ref().is_some_and(|check| {
                            !super::validation::validate_historical_proposal(check)
                        })
                })
        {
            return Err("invalid native runtime instance ledger".into());
        }
        Ok(())
    }

    pub(super) fn validate_runtime_basis(
        &self,
        observation: &agent_contracts::ValidationObservationView,
        check: Option<&ValidationCheckProposal>,
        basis: &ValidationRuntimeBasis,
    ) -> bool {
        if !sources_valid(&basis.launch_sources) {
            return false;
        }
        let Some(invocation) = &basis.invocation else {
            return basis.launch_sources.is_empty()
                && basis.observed_ms.is_none()
                && basis.process.is_none()
                && matches!(basis.status, Status::Unobserved | Status::Ambiguous);
        };
        let Some(instance) = self
            .runtime_instances
            .iter()
            .find(|instance| Some(instance.session_id) == basis.session_id)
        else {
            return false;
        };
        if invocation != &instance.invocation
            || basis.launch_sources != instance.launch_sources
            || basis.observed_ms.is_none_or(|window| {
                window.0 < instance.started_ms.0
                    || window.1 < window.0
                    || window.1 > instance.observed_ms.1
            })
            || basis.process.is_none()
            || !invocation.is_bounded()
        {
            return false;
        }
        if let Some(current) = &observation.invocation {
            if current.identity.task_id != invocation.identity.task_id {
                return false;
            }
            let same_session = observation.tool_name == "process.session"
                && current.identity.operation_id == invocation.identity.operation_id;
            if basis.status == Status::LaunchBasisCurrent
                && (current.identity.run_id != invocation.identity.run_id
                    || (!same_session
                        && basis
                            .observed_ms
                            .is_some_and(|window| window.1 > observation.observation_window_ms.0)))
            {
                return false;
            }
        }
        if basis.status == Status::LaunchBasisCurrent {
            if observation.invocation.is_none() {
                return false;
            }
            let Some(check) = check else {
                return false;
            };
            if check.source_paths.is_empty()
                || basis
                    .process
                    .as_ref()
                    .is_none_or(|process| process.state != ExecutionProcessState::Running)
                || check.source_paths.iter().any(|path| {
                    !observation.source_versions.iter().any(|source| {
                        source.path == *path
                            && basis.launch_sources.contains(source)
                            && source.revision.as_ref().is_some_and(|revision| {
                                revision.chars().count()
                                    < agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS
                            })
                    })
                })
            {
                return false;
            }
        }
        true
    }
}
