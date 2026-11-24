//! Retained repair attention is an index into observed failures, never PASS,
//! loaded-code evidence, a second task state, or execution authorization.
use super::{
    ExecutionState, ResourceFact, ResourceFactKind, ResourceProvenance,
    RuntimeExecutionAttribution, validate_resume,
};
use agent_contracts::{
    ArgumentDigest, ContentDigest, ExecutionProcessOutcome, ExecutionProcessState,
    NativeInvocation, OperationId, ResourceFreshness, RunId, TaskId, ToolExecutionAttribution,
    ToolExecutionFacts, ToolExecutionPurpose, ToolOperationIdentity, ToolOutput, TurnId,
    ValidationCheckProposal, ValidationObservationView, ValidationPhase, ValidationScope,
    VerificationReuse,
};
use serde_json::{Value, json};

fn check(id: &str, paths: &[&str]) -> ValidationCheckProposal {
    ValidationCheckProposal {
        id: id.into(),
        requirement: format!("observe original condition for {id}"),
        source_paths: paths.iter().map(|path| (*path).into()).collect(),
        runtime_mode: "independent bounded consumer".into(),
        ..Default::default()
    }
}

fn source(path: &str) -> ResourceFact {
    ResourceFact {
        path: path.into(),
        digest: "same-workspace-version".into(),
        freshness: ResourceFreshness::Fresh,
        turn: 1,
        provenance: ResourceProvenance::Read,
        kind: ResourceFactKind::FileBody,
    }
}

fn task_id() -> TaskId {
    "11111111-1111-4111-8111-111111111111".parse().unwrap()
}

fn result(call_id: &str, operation: &str, check_id: Option<&str>, success: bool) -> ToolOutput {
    let digest = ArgumentDigest::from_json(&json!({"fixture_operation": operation}));
    let invocation = NativeInvocation {
        identity: ToolOperationIdentity {
            run_id: "22222222-2222-4222-8222-222222222222"
                .parse::<RunId>()
                .unwrap(),
            task_id: Some(task_id()),
            turn_id: TurnId::new(),
            scope_id: None,
            operation_id: OperationId::new(),
            generation: 1,
            call_id: call_id.into(),
            tool_name: "process.run".into(),
            argument_digest: digest,
        },
        resolved_program: "/native/fixture".into(),
        cwd: ".".into(),
        paths_partial: false,
    };
    ToolOutput {
        call_id: call_id.into(),
        tool_name: "process.run".into(),
        ok: success,
        summary: "native fixture observation".into(),
        model_content: "native fixture output".into(),
        artifact_ref: None,
        metadata: json!({}),
    }
    .with_native_execution_facts(
        ToolExecutionFacts::empty()
            .with_invocation(Some(invocation))
            .with_mutation_bound(false)
            .with_observation_window(10, 20)
            .with_validation_check_id(check_id)
            .with_validation_scope(check_id.map(|id| ValidationScope {
                phase: ValidationPhase::Candidate,
                target: id.into(),
                recheck_of: None,
            }))
            .with_process_outcome(ExecutionProcessOutcome {
                state: ExecutionProcessState::Exited,
                exit_code: Some(if success { 0 } else { 1 }),
                success: Some(success),
                output_pending: false,
            }),
    )
}

fn observe(state: &mut ExecutionState, output: &ToolOutput, round: u64) {
    state.observe_tool_with_digest(output, 1, round, &argument_digest(output));
}

fn argument_digest(output: &ToolOutput) -> String {
    output
        .native_execution_facts()
        .unwrap()
        .invocation()
        .unwrap()
        .identity
        .argument_digest
        .to_string()
}

fn observe_check(
    state: &mut ExecutionState,
    check: &ValidationCheckProposal,
    output: &ToolOutput,
    round: u64,
) {
    // Actor captures the workspace basis before observing a possibly mutating
    // result, then joins the explicit current check after the result is stored.
    let sources = state.validation_source_versions(&check.source_paths);
    observe(state, output, round);
    state.associate_validation_check(check, output, sources);
    state.select_repair_check(check, output, &argument_digest(output));
}

fn attribution(material: &str) -> RuntimeExecutionAttribution {
    RuntimeExecutionAttribution {
        host: ToolExecutionAttribution::bounded(
            ToolExecutionPurpose::Opaque,
            Vec::<String>::new(),
            VerificationReuse::None,
        )
        .with_outcome_equivalence_material(material),
        rooted_targets: Vec::new(),
        ..Default::default()
    }
}

fn scoped(mut output: ToolOutput, scope: Option<ValidationScope>) -> ToolOutput {
    let facts = output
        .native_execution_facts()
        .unwrap()
        .with_validation_scope(scope);
    output.set_native_execution_facts(facts);
    output
}

fn failed_fixture() -> (ExecutionState, ValidationCheckProposal) {
    let check = check("original-write", &["src/write.rs"]);
    let mut state = ExecutionState {
        checked_files: vec![source("src/write.rs")],
        ..Default::default()
    };
    observe_check(
        &mut state,
        &check,
        &result(
            "original-failure",
            "write-condition",
            Some(&check.id),
            false,
        ),
        1,
    );
    assert!(state.repair_observation().is_some());
    validate_resume(&state).unwrap();
    (state, check)
}

#[test]
fn explicit_failed_check_keeps_source_material_for_twenty_diagnostic_rounds_and_restore() {
    let first = check("first-write", &["src/schema.rs", "src/consumer.rs"]);
    let second = check("second-write", &["other/consumer.rs"]);
    let third = check("third-write", &["third/consumer.rs"]);
    let checks = vec![first.clone(), second, third];
    let mut state = ExecutionState {
        checked_files: vec![source("src/schema.rs"), source("src/consumer.rs")],
        ..Default::default()
    };
    observe_check(
        &mut state,
        &first,
        &result(
            "first-failed",
            "first-write-condition",
            Some(&first.id),
            false,
        ),
        1,
    );
    for round in 2..=21 {
        observe(
            &mut state,
            &result(
                &format!("diagnostic-{round}"),
                &format!("diagnostic-{round}"),
                None,
                true,
            ),
            round,
        );
        assert_eq!(
            state.validation_source_paths(&checks, round as usize),
            first.source_paths,
            "unrelated diagnostics must not rotate away from the open repair"
        );
        assert_eq!(state.repair_observation().unwrap().call_id, "first-failed");
    }
    assert!(
        state
            .validation_observations
            .iter()
            .all(|row| row.call_id != "first-failed")
    );
    let restored: ExecutionState =
        serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap();
    validate_resume(&restored).unwrap();
    restored
        .validate_validation_task_identity(task_id())
        .unwrap();
    for round in 22..42 {
        assert_eq!(
            restored.validation_source_paths(&checks, round),
            first.source_paths
        );
    }
    assert_eq!(
        restored.repair_observation().unwrap().call_id,
        "first-failed"
    );
    assert!(restored.verifications.is_empty());
}

#[test]
fn pending_recheck_keeps_original_failure_attention_until_evidence_resolves() {
    let (mut state, check) = failed_fixture();
    let witness = state.repair_observation().unwrap().clone();
    let mut pending = result("recheck-started", "new-recheck", Some(&check.id), true);
    pending.tool_name = "process.session".into();
    pending.metadata["action"] = json!("start");
    let mut invocation = pending
        .native_execution_facts()
        .unwrap()
        .invocation()
        .unwrap()
        .clone();
    invocation.identity.tool_name = "process.session".into();
    pending.set_native_execution_facts(
        pending
            .native_execution_facts()
            .unwrap()
            .with_invocation(Some(invocation))
            .with_process_session_id(&agent_contracts::ContextItemId::new().to_string())
            .with_observation_window(30, 40)
            .with_process_outcome(ExecutionProcessOutcome {
                state: ExecutionProcessState::Running,
                success: None,
                exit_code: None,
                output_pending: false,
            }),
    );
    observe_check(&mut state, &check, &pending, 2);
    assert!(state.validation_check_observations[0].unresolved.is_some());
    assert_eq!(state.repair_observation(), Some(&witness));
    assert_eq!(
        state.project_validation_checks(std::slice::from_ref(&check))[0].delivery_followup(),
        Some("pending")
    );

    // An exit-zero candidate with a different operation has not covered the
    // retained failure either; it must not erase repair attention.
    let mut candidate = result("candidate-only", "candidate-only", Some(&check.id), true);
    candidate.set_native_execution_facts(
        candidate
            .native_execution_facts()
            .unwrap()
            .with_observation_window(50, 60),
    );
    observe_check(&mut state, &check, &candidate, 3);
    assert_eq!(state.repair_observation(), Some(&witness));
    let restored: ExecutionState =
        serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap();
    validate_resume(&restored).unwrap();
    assert_eq!(restored.repair_observation(), Some(&witness));
    assert!(restored.verifications.is_empty());

    let mut switched = restored.clone();
    let next = self::check("selected-other", &["src/other.rs"]);
    observe_check(
        &mut switched,
        &next,
        &result("other-success", "other-condition", Some(&next.id), true),
        4,
    );
    assert!(
        switched.repair_observation().is_none(),
        "explicit check switching still controls attention"
    );

    // A real matching success resolves its failed-command ledger entry.
    let mut success = result(
        "same-operation-success",
        "write-condition",
        Some(&check.id),
        true,
    );
    success.set_native_execution_facts(
        success
            .native_execution_facts()
            .unwrap()
            .with_observation_window(70, 80),
    );
    observe_check(&mut state, &check, &success, 4);
    assert!(state.failed_commands.is_empty());
    assert!(state.repair_observation().is_none());
    assert!(state.verifications.is_empty());
}

#[test]
fn one_source_check_is_eligible_without_a_synthetic_second_file() {
    let (state, original) = failed_fixture();
    let other = check("other", &["other/only.rs"]);
    for round in 0..20 {
        assert_eq!(
            state.validation_source_paths(&[original.clone(), other.clone()], round),
            original.source_paths
        );
    }
    let unobserved = ExecutionState::default();
    assert_eq!(
        unobserved.validation_source_paths(std::slice::from_ref(&other), 9),
        other.source_paths
    );
}

#[test]
fn explicitly_invoked_check_switches_focus_but_unlabelled_failure_does_not() {
    let (mut state, original) = failed_fixture();
    let next = check("new-selected-check", &["src/selected.rs"]);
    state.checked_files.push(source("src/selected.rs"));
    observe_check(
        &mut state,
        &next,
        &result(
            "selected-failure",
            "selected-condition",
            Some(&next.id),
            false,
        ),
        2,
    );
    observe(
        &mut state,
        &result("unlabelled-failure", "diagnostic-condition", None, false),
        3,
    );
    let checks = [original, next.clone()];
    for round in 3..23 {
        assert_eq!(
            state.validation_source_paths(&checks, round),
            next.source_paths
        );
    }
    assert_eq!(
        state.repair_observation().unwrap().call_id,
        "selected-failure"
    );
    assert_eq!(state.unresolved_failed_command_count(), 3);
    validate_resume(&state).unwrap();
}

#[test]
fn removed_or_redefined_check_keeps_negative_history_without_monopolizing_new_materials() {
    let (state, original) = failed_fixture();
    let next = check("next-active", &["new/next.rs"]);
    for round in 0..20 {
        assert_eq!(
            state.validation_source_paths(std::slice::from_ref(&next), round),
            next.source_paths
        );
    }
    assert!(
        state
            .project_validation_checks(std::slice::from_ref(&next))
            .iter()
            .any(|row| row.detached && row.proposal.id == original.id)
    );
    let mut redefined = original.clone();
    redefined.requirement = "different current requirement".into();
    redefined.source_paths = vec!["new/redefined.rs".into()];
    let checks = [redefined.clone(), next.clone()];
    let selected = (0..20)
        .map(|round| state.validation_source_paths(&checks, round))
        .collect::<Vec<_>>();
    assert!(selected.iter().all(|paths| paths != &original.source_paths));
    assert!(selected.contains(&redefined.source_paths));
    assert!(selected.contains(&next.source_paths));
    assert!(
        state.project_validation_checks(&checks)[0]
            .prior_observation
            .is_some()
    );
    assert_eq!(state.unresolved_failed_command_count(), 1);
    assert!(state.repair_observation().is_some());
}

#[test]
fn same_workspace_version_freshness_is_never_loaded_consumer_or_pass_evidence() {
    let (mut state, check) = failed_fixture();
    for (freshness, expected_current) in [
        (ResourceFreshness::Fresh, Some(true)),
        (ResourceFreshness::NeedsRevalidation, None),
        (ResourceFreshness::Fresh, Some(true)),
    ] {
        state.checked_files[0].freshness = freshness;
        let projected = state.project_validation_checks(std::slice::from_ref(&check));
        assert_eq!(projected[0].source_basis_current, expected_current);
        assert_eq!(projected[0].delivery_followup(), Some("unresolved"));
        assert!(
            projected[0]
                .basis
                .as_ref()
                .unwrap()
                .consumer_after
                .is_none()
        );
        assert_eq!(
            state.validation_source_paths(std::slice::from_ref(&check), 12),
            check.source_paths
        );
        assert_eq!(state.unresolved_failed_command_count(), 1);
        assert!(state.verifications.is_empty());
    }
}

fn assert_checkpoint_rejected(mut checkpoint: Value, mutate: impl FnOnce(&mut Value)) {
    mutate(&mut checkpoint);
    if let Ok(restored) = serde_json::from_value::<ExecutionState>(checkpoint) {
        assert!(
            validate_resume(&restored).is_err(),
            "corrupted retained witness must fail checkpoint validation"
        );
    }
}

fn rebind_corrupted_witness(checkpoint: &mut Value) {
    let observation: ValidationObservationView =
        serde_json::from_value(checkpoint["repair_focus"]["observation"].clone()).unwrap();
    let digest = super::repair::observation_digest(&observation);
    checkpoint["repair_focus"]["witness_digest"] = json!(digest);
    checkpoint["failed_commands"][0]["native_observation_digest"] = json!(digest);
}

#[test]
fn checkpoint_repair_pointer_scope_revision_and_field_bounds_are_validated() {
    let (state, _) = failed_fixture();
    let checkpoint = serde_json::to_value(&state).unwrap();
    assert_checkpoint_rejected(checkpoint.clone(), |state| {
        state["repair_focus"]["witness_digest"] =
            json!(ContentDigest::sha256_bytes(b"another failure").to_string());
    });
    assert_checkpoint_rejected(checkpoint.clone(), |state| {
        state["repair_focus"]["witness_digest"] = json!("not-a-digest");
    });
    assert_checkpoint_rejected(checkpoint.clone(), |state| {
        state["repair_focus"]["directive_revision"] = json!(999);
    });
    assert_checkpoint_rejected(checkpoint.clone(), |state| {
        state["repair_focus"]["check_id"] = json!("not a valid check id");
    });
    assert_checkpoint_rejected(checkpoint.clone(), |state| {
        state["repair_focus"]["observation"]["observation_window_ms"] = json!([0, 20]);
        rebind_corrupted_witness(state);
    });
    assert_checkpoint_rejected(checkpoint.clone(), |state| {
        state["repair_focus"]["observation"]["output_snapshot"] = Value::Null;
        state["repair_focus"]["observation"]["output_tail"] =
            json!("x".repeat(agent_contracts::MAX_VALIDATION_OUTPUT_TAIL_CHARS + 1));
        rebind_corrupted_witness(state);
    });
    assert_checkpoint_rejected(checkpoint.clone(), |state| {
        state["repair_focus"]["observation"]["source_versions"] = json!(
            (0..=agent_contracts::MAX_VALIDATION_SOURCES)
                .map(|i| json!({"path":format!("source/{i}.rs"),"revision":"v1"}))
                .collect::<Vec<_>>()
        );
        rebind_corrupted_witness(state);
    });
    let mut unknown_field = checkpoint;
    unknown_field["repair_focus"]["permission"] = json!("allow");
    assert!(serde_json::from_value::<ExecutionState>(unknown_field).is_err());
}

#[test]
fn checkpoint_success_observation_cannot_be_forged_as_an_open_failure_witness() {
    let (state, _) = failed_fixture();
    assert_checkpoint_rejected(serde_json::to_value(&state).unwrap(), |state| {
        state["repair_focus"]["observation"]["ok"] = json!(true);
        state["repair_focus"]["observation"]["process"]["success"] = json!(true);
        state["repair_focus"]["observation"]["process"]["exit_code"] = json!(0);
        rebind_corrupted_witness(state);
    });
}

#[test]
fn checkpoint_witness_for_another_native_command_cannot_point_at_original_failure() {
    let (state, _) = failed_fixture();
    assert_checkpoint_rejected(serde_json::to_value(&state).unwrap(), |state| {
        state["repair_focus"]["observation"]["invocation"]["identity"]["argument_digest"] = json!(
            ArgumentDigest::from_json(&json!({"fixture_operation":"another-condition"}))
                .to_string()
        );
    });
}

#[test]
fn invented_native_check_label_cannot_retarget_an_active_repair_without_actor_association() {
    let (mut state, original) = failed_fixture();
    let invented = check("invented-label", &["unrelated/invented.rs"]);
    let output = result(
        "invented-failure",
        "invented-condition",
        Some(&invented.id),
        false,
    );
    observe(&mut state, &output, 2);
    // Even explicitly calling the selector cannot substitute for a successful
    // association with Actor's active, definition-matched current check.
    state.select_repair_check(&invented, &output, &argument_digest(&output));
    for round in 0..20 {
        assert_eq!(
            state.validation_source_paths(&[original.clone(), invented.clone()], round),
            original.source_paths
        );
    }
    assert_eq!(
        state.repair_observation().unwrap().call_id,
        "original-failure"
    );
    validate_resume(&state).unwrap();
}

#[test]
fn semantic_same_incident_with_different_raw_arguments_retains_original_snapshot_and_binding() {
    let original = check("semantic-retry", &["src/retry.rs"]);
    let host = attribution("same resolved program cwd environment and effective arguments");
    let mut state = ExecutionState {
        checked_files: vec![source("src/retry.rs")],
        ..Default::default()
    };
    let first = result(
        "first-native-failure",
        "explicit-defaults",
        Some(&original.id),
        false,
    );
    let sources = state.validation_source_versions(&original.source_paths);
    state.observe_tool_attributed(&first, 1, 1, &argument_digest(&first), &host);
    state.associate_validation_check(&original, &first, sources);
    state.select_repair_check(&original, &first, &argument_digest(&first));
    let witness = state.repair_observation().unwrap().clone();
    let focus = serde_json::to_value(&state).unwrap()["repair_focus"].clone();
    let retry = result(
        "repeated-native-failure",
        "implicit-defaults",
        Some(&original.id),
        false,
    );
    assert_ne!(argument_digest(&first), argument_digest(&retry));
    let sources = state.validation_source_versions(&original.source_paths);
    state.observe_tool_attributed(&retry, 1, 2, &argument_digest(&retry), &host);
    state.associate_validation_check(&original, &retry, sources);
    state.select_repair_check(&original, &retry, &argument_digest(&retry));
    assert_eq!(state.unresolved_failed_command_count(), 1);
    assert_eq!(state.failed_commands[0].attempts, 2);
    assert_eq!(
        state.failed_commands[0].argument_digest,
        argument_digest(&retry)
    );
    assert_eq!(state.repair_observation(), Some(&witness));
    assert_eq!(serde_json::to_value(&state).unwrap()["repair_focus"], focus);
    assert_eq!(
        state.failed_commands[0].native_observation_digest,
        Some(super::repair::observation_digest(&witness))
    );
    validate_resume(&state).unwrap();
}

#[test]
fn semantic_success_with_different_raw_arguments_only_resolves_the_same_validation_subject() {
    let host = attribution("same host-normalized launch operation");
    let original_scope = ValidationScope {
        phase: ValidationPhase::Candidate,
        target: "original consumer".into(),
        recheck_of: None,
    };
    for (phase, target, should_resolve) in [
        (ValidationPhase::Candidate, "original consumer", true),
        (ValidationPhase::Reference, "original consumer", false),
        (ValidationPhase::Candidate, "another consumer", false),
    ] {
        let mut state = ExecutionState::default();
        let bad = scoped(
            result("scoped-failure", "explicit-defaults", None, false),
            Some(original_scope.clone()),
        );
        state.observe_tool_attributed(&bad, 1, 1, &argument_digest(&bad), &host);
        let good = scoped(
            result("new-native-success", "implicit-defaults", None, true),
            Some(ValidationScope {
                phase,
                target: target.into(),
                recheck_of: Some("scoped-failure".into()),
            }),
        );
        state.observe_tool_attributed(&good, 1, 2, &argument_digest(&good), &host);
        assert_eq!(state.failed_commands.is_empty(), should_resolve);
        assert_eq!(state.repair_observation().is_none(), should_resolve);
        assert!(state.verifications.is_empty());
        validate_resume(&state).unwrap();
    }
}

#[test]
fn legacy_unknown_validation_scope_and_present_scope_do_not_reconcile_each_other() {
    let scope = ValidationScope {
        phase: ValidationPhase::Candidate,
        target: "known consumer".into(),
        recheck_of: None,
    };
    let host = attribution("same host-normalized operation cannot fill legacy scope");
    for (prior_scope, next_scope) in [(None, Some(scope.clone())), (Some(scope), None)] {
        let mut state = ExecutionState::default();
        let bad = scoped(
            result("prior-scope-failure", "prior-raw", None, false),
            prior_scope,
        );
        state.observe_tool_attributed(&bad, 1, 1, &argument_digest(&bad), &host);
        let before = state.repair_observation().unwrap().clone();
        let good = scoped(
            result("later-scope-success", "later-raw", None, true),
            next_scope,
        );
        state.observe_tool_attributed(&good, 1, 2, &argument_digest(&good), &host);
        assert_eq!(state.unresolved_failed_command_count(), 1);
        assert_eq!(state.repair_observation(), Some(&before));
        validate_resume(&state).unwrap();
    }
}

fn complete_delivery_check(
    state: &mut ExecutionState,
    check: &ValidationCheckProposal,
    round: u64,
) {
    use agent_contracts::{ReportedDelivery, ReportedValidation, ValidationCoverage};
    let prepare_id = format!("prepare-{}", check.id);
    let mut prepare = result(&prepare_id, &prepare_id, None, true);
    let facts = prepare
        .native_execution_facts()
        .unwrap()
        .with_observation_window(1, 2);
    prepare.set_native_execution_facts(facts);
    observe(state, &prepare, round);
    let consumer_id = format!("consumer-{}", check.id);
    let mut consumer = result(&consumer_id, &consumer_id, Some(&check.id), true);
    let facts = consumer
        .native_execution_facts()
        .unwrap()
        .with_validation_scope(Some(ValidationScope {
            phase: ValidationPhase::Delivery,
            target: check.id.clone(),
            recheck_of: None,
        }))
        .with_reported_validation(Some(ReportedValidation {
            reports: 1,
            passed: 1,
            positive_passed: 1,
            delivery: Some(ReportedDelivery {
                after_call_id: prepare_id,
                isolated: false,
                after_cleanup: true,
                coverage: vec![ValidationCoverage::WriteReadback],
                latency: None,
            }),
            ..Default::default()
        }));
    consumer.set_native_execution_facts(facts);
    observe_check(state, check, &consumer, round + 1);
}

#[test]
fn detached_failure_cannot_make_latest_completed_check_steal_pending_check_sources() {
    let (mut state, removed) = failed_fixture();
    let pending = check("active-pending", &["active/pending.rs"]);
    let completed = check("active-completed", &["active/completed.rs"]);
    state.checked_files.push(source("active/pending.rs"));
    state.checked_files.push(source("active/completed.rs"));
    let mut running = result("pending-child", "pending-child", Some(&pending.id), true);
    let facts = running
        .native_execution_facts()
        .unwrap()
        .with_process_outcome(ExecutionProcessOutcome {
            state: ExecutionProcessState::Running,
            exit_code: None,
            success: None,
            output_pending: false,
        });
    running.set_native_execution_facts(facts);
    observe_check(&mut state, &pending, &running, 2);
    complete_delivery_check(&mut state, &completed, 3);
    assert!(state.repair_observation().is_none());
    let checks = [pending.clone(), completed.clone()];
    let projected = state.project_validation_checks(&checks);
    assert!(projected[0].detached);
    assert_eq!(projected[0].proposal.id, removed.id);
    assert_eq!(projected[0].delivery_followup(), Some("unresolved"));
    let active_completed = projected
        .iter()
        .find(|view| !view.detached && view.proposal.id == completed.id)
        .unwrap();
    assert_eq!(active_completed.delivery_followup(), None);
    assert!(
        active_completed
            .basis
            .as_ref()
            .unwrap()
            .consumer_after
            .is_some()
    );
    assert_eq!(
        projected
            .iter()
            .find(|view| !view.detached && view.proposal.id == pending.id)
            .unwrap()
            .delivery_followup(),
        Some("pending")
    );
    for round in 0..20 {
        assert_eq!(
            state.validation_source_paths(&checks, round),
            pending.source_paths
        );
    }
    assert!(state.verifications.is_empty());
    validate_resume(&state).unwrap();
}

#[test]
fn detached_failure_does_not_prevent_fair_rotation_when_all_current_consumers_are_complete() {
    let (mut state, removed) = failed_fixture();
    let first = check("first-completed", &["active/first.rs"]);
    let latest = check("latest-completed", &["active/latest.rs"]);
    state.checked_files.push(source("active/first.rs"));
    state.checked_files.push(source("active/latest.rs"));
    complete_delivery_check(&mut state, &first, 2);
    complete_delivery_check(&mut state, &latest, 4);
    assert!(state.repair_observation().is_none());
    let checks = [first.clone(), latest.clone()];
    let projected = state.project_validation_checks(&checks);
    assert_eq!(projected[0].proposal.id, removed.id);
    assert!(projected[0].detached);
    assert_eq!(projected[0].delivery_followup(), Some("unresolved"));
    for view in projected.iter().filter(|view| !view.detached) {
        assert_eq!(view.delivery_followup(), None);
        assert!(view.basis.as_ref().unwrap().consumer_after.is_some());
    }
    for round in 0..20 {
        assert_eq!(
            state.validation_source_paths(&checks, round),
            checks[round % checks.len()].source_paths,
            "a detached negative history must not invent current followup work"
        );
    }
    assert!(state.verifications.is_empty());
    validate_resume(&state).unwrap();
}
