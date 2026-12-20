//! Algorithm tests for ExecutionState (formerly ResumePoint).

use super::state::{
    DELIVERY_ADVISORY_THRESHOLD, FRONTIER_ADVISORY_THRESHOLD, MAX_NEGATIVE_FACTS, MAX_OBLIGATIONS,
    MAX_RESUME_FAILURES, MAX_RESUME_FILES, MAX_REVALIDATE_PER_ROUND, MAX_VERIFICATION_FACTS,
    MAX_VERIFICATION_SOURCES, STALL_THRESHOLD, StallState, VerificationCause, VerificationCoverage,
    VerificationState,
};
use super::*;
use agent_contracts::{
    FrontierDelta, MAX_TASK_ANCHOR_ITEM_CHARS, NegativeFactEventKind, ResourceFreshness,
    ResourceVersionOracle, SettlementLabel, ToolExecutionAttribution, ToolExecutionFacts,
    ToolExecutionPurpose, ToolFailureClass, ToolFailureDomain, ToolOutput, ToolResultDisposition,
    TurnFrame, VerificationReuse,
};
use serde_json::json;

#[test]
fn observation_activity_does_not_invent_a_failed_condition_or_require_a_mutation() {
    let mut state = ExecutionState::default();
    for round in 0..DELIVERY_ADVISORY_THRESHOLD as u64 + 1 {
        state.observe_tool(
            &read_output("report.txt", &format!("rev-{round}")),
            0,
            round + 1,
        );
    }
    assert_eq!(state.unresolved_failed_command_count(), 0);
    assert!(state.verifications.is_empty());
    let before = serde_json::to_value(&state).unwrap();
    let warning = state.delivery_warning().unwrap();
    assert!(warning.starts_with("EXECUTION ACTIVITY:"), "{warning}");
    assert!(!warning.contains("then repeat its check"), "{warning}");
    assert!(
        !warning.contains("identify_one_acceptance_check"),
        "{warning}"
    );
    assert!(warning.contains("ordinary final"), "{warning}");
    assert!(
        !warning.contains("take a necessary authorized action"),
        "{warning}"
    );
    assert_eq!(serde_json::to_value(&state).unwrap(), before);
    assert!(state.convergence.actions_since_delivery_advance >= DELIVERY_ADVISORY_THRESHOLD);
}

fn output(name: &str, ok: bool, summary: &str) -> ToolOutput {
    ToolOutput {
        call_id: "c".into(),
        tool_name: name.into(),
        ok,
        summary: summary.into(),
        model_content: summary.into(),
        artifact_ref: None,
        metadata: json!({
            "path": "src/auth.rs",
            "revision": "abc123",
        }),
    }
}

#[test]
fn written_origin_is_an_exact_bounded_native_receipt_not_the_latest_read() {
    let mut state = ExecutionState::default();
    let digest = agent_contracts::ContentDigest::sha256_bytes(b"handoff").to_string();
    let path = "records/report.txt";
    let fact = |modified| {
        ToolExecutionFacts::from_resource_touches([(path, Some(digest.clone()))])
            .with_mutation_bound(modified)
    };
    for rejected in [
        output("fs.write", false, "refused").with_native_execution_facts(fact(true)),
        output("fs.write", true, "legacy metadata only"),
        output("fs.read", true, "observed").with_native_execution_facts(fact(false)),
        output("fs.write", true, "no mutation").with_native_execution_facts(fact(false)),
    ] {
        state.remember_task_write(&rejected);
    }
    assert!(state.task_written_versions.is_empty());
    let write = output("fs.write", true, "updated").with_native_execution_facts(fact(true));
    state.remember_task_write(&write);
    state.remember_task_write(&write);
    state.upsert_file(
        path,
        digest.clone(),
        5,
        ResourceProvenance::Read,
        ResourceFactKind::FileBody,
    );
    assert_eq!(state.task_written_versions.len(), 1);
    assert!(state.task_wrote(path, &digest));
    assert!(!state.task_wrote("another.txt", &digest));
    assert!(!state.task_wrote(path, "other"));
    let bytes = serde_json::to_vec(&state).unwrap();
    let mut restored: ExecutionState = serde_json::from_slice(&bytes).unwrap();
    assert!(restored.task_wrote(path, &digest));
    validate_resume(&restored).unwrap();
    restored
        .task_written_versions
        .push(restored.task_written_versions[0].clone());
    assert!(validate_resume(&restored).is_err());
    restored.task_written_versions.pop();
    restored.task_written_versions[0].path = "../other.txt".into();
    assert!(validate_resume(&restored).is_err());
    for i in 0..MAX_RESUME_FILES {
        let name = format!("records/{i}.txt");
        let mut changed = write.clone();
        changed.set_native_execution_facts(
            ToolExecutionFacts::from_resource_touches([(name.as_str(), Some(digest.clone()))])
                .with_mutation_bound(true),
        );
        state.remember_task_write(&changed);
    }
    assert_eq!(state.task_written_versions.len(), MAX_RESUME_FILES);
    assert!(!state.task_wrote(path, &digest));
}

#[test]
fn undrained_process_capture_remains_partial_in_validation_and_checkpoint() {
    for (pending, pipes_drained) in [(true, true), (false, false), (true, false), (false, true)] {
        let mut observed = output("process.run", true, "bounded captured prefix")
            .with_native_execution_facts(
                ToolExecutionFacts::empty()
                    .with_process_outcome(agent_contracts::ExecutionProcessOutcome {
                        state: agent_contracts::ExecutionProcessState::Exited,
                        exit_code: Some(0),
                        success: Some(true),
                        output_pending: pending,
                    })
                    .with_observation_window(100, 150),
            );
        observed.metadata["pipes_drained"] = pipes_drained.into();
        let mut state = ExecutionState::default();
        state.observe_tool(&observed, 0, 1);
        assert_eq!(state.validation_observations.len(), 1);
        assert_eq!(
            state.validation_observations[0].output_tail_partial,
            pending || !pipes_drained
        );
        let restored: ExecutionState =
            serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap();
        assert_eq!(
            restored.validation_observations,
            state.validation_observations
        );
        assert!(
            state.verifications.is_empty(),
            "pipe status cannot mint host verification"
        );
    }
}

#[test]
fn session_failure_is_execution_debt_even_when_poll_api_succeeds() {
    let failed = output("process.session", true, "poll delivered exit one")
        .with_native_execution_facts(
            ToolExecutionFacts::empty()
                .with_mutation_bound(true)
                .with_process_outcome(agent_contracts::ExecutionProcessOutcome {
                    state: agent_contracts::ExecutionProcessState::Exited,
                    exit_code: Some(1),
                    success: Some(false),
                    output_pending: false,
                }),
        );
    let mut state = ExecutionState::default();
    state.observe_tool(&failed, 1, 1);
    assert_eq!(state.unresolved_failed_command_count(), 1);
    assert!(!state.decision_state.last_result.as_ref().unwrap().ok);

    let running = output("process.session", true, "poll delivered running")
        .with_native_execution_facts(
            ToolExecutionFacts::empty()
                .with_mutation_bound(true)
                .with_process_outcome(agent_contracts::ExecutionProcessOutcome {
                    state: agent_contracts::ExecutionProcessState::Running,
                    exit_code: None,
                    success: None,
                    output_pending: false,
                }),
        );
    state.observe_tool(&running, 1, 2);
    assert_eq!(
        state.unresolved_failed_command_count(),
        1,
        "a running poll cannot repair a failed execution"
    );
    let mut pending_only = ExecutionState::default();
    pending_only.observe_tool(&running, 1, 1);
    assert_eq!(
        pending_only.unresolved_failed_command_count(),
        0,
        "running is not failure either"
    );
}

#[test]
fn execution_result_requires_natural_complete_child_success() {
    use agent_contracts::{ExecutionProcessOutcome, ExecutionProcessState::*};
    for (process_state, exit_code, success, pending, expected) in [
        (Running, None, None, false, None),
        (Exited, Some(0), Some(true), true, None),
        (Exited, Some(0), Some(true), false, Some(true)),
        (Exited, Some(1), Some(false), false, Some(false)),
        (Stopped, Some(0), Some(true), false, Some(false)),
        (Cancelled, None, None, false, Some(false)),
        (TimedOut, None, None, false, Some(false)),
        (Exited, None, None, false, None),
    ] {
        let observed = output("process.session", true, "API receipt").with_native_execution_facts(
            ToolExecutionFacts::empty().with_process_outcome(ExecutionProcessOutcome {
                state: process_state,
                exit_code,
                success,
                output_pending: pending,
            }),
        );
        assert_eq!(super::state::execution_result(&observed), expected);
    }
    let mut forged = output("process.session", false, "failure");
    forged.metadata = json!({"process_outcome":{"state":"exited","success":true,"exit_code":0}});
    assert_eq!(super::state::execution_result(&forged), Some(false));
}

fn managed_session_result(
    invocation: &agent_contracts::NativeInvocation,
    handle: agent_contracts::ContextItemId,
    success: bool,
) -> ToolOutput {
    ToolOutput {
        call_id: format!("poll-{}", invocation.identity.operation_id),
        tool_name: "process.session".into(),
        ok: true,
        summary: "native process observation".into(),
        model_content: "native process observation".into(),
        artifact_ref: None,
        metadata: json!({}),
    }
    .with_native_execution_facts(
        ToolExecutionFacts::empty()
            .with_mutation_bound(true)
            .with_invocation(Some(invocation.clone()))
            .with_process_session_id(&handle.to_string())
            .with_process_outcome(agent_contracts::ExecutionProcessOutcome {
                state: agent_contracts::ExecutionProcessState::Exited,
                exit_code: Some(if success { 0 } else { 1 }),
                success: Some(success),
                output_pending: false,
            }),
    )
}

fn session_invocation() -> agent_contracts::NativeInvocation {
    agent_contracts::NativeInvocation {
        identity: agent_contracts::ToolOperationIdentity {
            run_id: agent_contracts::RunId::new(),
            task_id: Some(agent_contracts::TaskId::new()),
            turn_id: agent_contracts::TurnId::new(),
            scope_id: None,
            operation_id: agent_contracts::OperationId::new(),
            generation: 1,
            call_id: "start".into(),
            tool_name: "process.session".into(),
            argument_digest: agent_contracts::ArgumentDigest::from_json(
                &json!({"action":"start","argv":["python","verify.py"]}),
            ),
        },
        resolved_program: "/native/python".into(),
        cwd: ".".into(),
        paths_partial: false,
    }
}

#[test]
fn polling_one_failed_execution_with_different_waits_is_one_failure() {
    let invocation = session_invocation();
    let output = managed_session_result(&invocation, agent_contracts::ContextItemId::new(), false);
    let mut state = ExecutionState::default();
    for (round, wait) in [(1, 20000), (2, 0)] {
        let digest = agent_contracts::ArgumentDigest::from_json(
            &json!({"action":"poll","session_id":"same-session","wait_ms":wait}),
        );
        state.observe_tool_with_digest(&output, 1, round, &digest.to_string());
    }
    assert_eq!(
        state.unresolved_failed_command_count(),
        1,
        "observation policy cannot mint a new failed execution"
    );
}

fn launch_stamped(mut output: ToolOutput, material: &str) -> ToolOutput {
    let facts = output
        .native_execution_facts()
        .unwrap()
        .with_process_launch_key(agent_contracts::ContentDigest::sha256_bytes(
            material.as_bytes(),
        ));
    output.set_native_execution_facts(facts);
    output
}

#[test]
fn equivalent_session_retry_settles_failure_without_replaying_old_failure_or_cleanup() {
    let origin = session_invocation();
    let failed = launch_stamped(
        managed_session_result(&origin, agent_contracts::ContextItemId::new(), false),
        "same effective launch",
    );
    let mut retry_origin = origin.clone();
    retry_origin.identity.operation_id = agent_contracts::OperationId::new();
    retry_origin.identity.call_id = "retry-start".into();
    let success = launch_stamped(
        managed_session_result(&retry_origin, agent_contracts::ContextItemId::new(), true),
        "same effective launch",
    );
    let mut state = ExecutionState::default();
    state.observe_tool_with_digest(&failed, 1, 1, "poll-before");
    assert_eq!(state.unresolved_failed_command_count(), 1);
    let running = success.clone().with_native_execution_facts(
        success
            .native_execution_facts()
            .unwrap()
            .with_process_outcome(agent_contracts::ExecutionProcessOutcome {
                state: agent_contracts::ExecutionProcessState::Running,
                exit_code: None,
                success: None,
                output_pending: false,
            }),
    );
    state.observe_tool_with_digest(&running, 1, 2, "poll-new-id");
    assert_eq!(state.unresolved_failed_command_count(), 1);
    let undrained = success.clone().with_native_execution_facts(
        success
            .native_execution_facts()
            .unwrap()
            .with_process_outcome(agent_contracts::ExecutionProcessOutcome {
                state: agent_contracts::ExecutionProcessState::Exited,
                exit_code: Some(0),
                success: Some(true),
                output_pending: true,
            }),
    );
    state.observe_tool_with_digest(&undrained, 1, 3, "poll-new-id-wait-10");
    assert_eq!(state.unresolved_failed_command_count(), 1);
    state.observe_tool_with_digest(&success, 1, 4, "poll-new-id-wait-0");
    assert_eq!(state.unresolved_failed_command_count(), 0);
    state.observe_tool_with_digest(&failed, 1, 5, "old-failed-session-wait-0");
    assert_eq!(
        state.unresolved_failed_command_count(),
        0,
        "historical observation cannot reopen a repaired execution incident"
    );
    let stopped = success.clone().with_native_execution_facts(
        success
            .native_execution_facts()
            .unwrap()
            .with_process_outcome(agent_contracts::ExecutionProcessOutcome {
                state: agent_contracts::ExecutionProcessState::Stopped,
                exit_code: None,
                success: None,
                output_pending: false,
            }),
    );
    state.observe_tool_with_digest(&stopped, 1, 6, "cleanup-stop");
    assert_eq!(state.unresolved_failed_command_count(), 0);
    assert!(
        state.verifications.is_empty(),
        "execution success is not trusted verification"
    );
    let mut restored: ExecutionState =
        serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
    restored.observe_tool_with_digest(&failed, 1, 7, "old-failure-after-restore");
    assert_eq!(restored.unresolved_failed_command_count(), 0);
    super::state::validate_execution_state(&restored).unwrap();
}

#[test]
fn changed_session_environment_task_and_unknown_legacy_launch_do_not_resolve_failure() {
    let origin = session_invocation();
    let failed = launch_stamped(
        managed_session_result(&origin, agent_contracts::ContextItemId::new(), false),
        "environment A",
    );
    let mut state = ExecutionState::default();
    state.observe_tool_with_digest(&failed, 1, 1, "failure");
    for case in 0..3 {
        let mut other = origin.clone();
        other.identity.operation_id = agent_contracts::OperationId::new();
        if case == 1 {
            other.identity.task_id = Some(agent_contracts::TaskId::new());
        }
        let mut output =
            managed_session_result(&other, agent_contracts::ContextItemId::new(), true);
        if case < 2 {
            output = launch_stamped(
                output,
                if case == 0 {
                    "environment B"
                } else {
                    "environment A"
                },
            );
        }
        // Ordinary producer metadata is not the native key.
        output.metadata["process_launch_key"] = json!("environment A");
        state.observe_tool_with_digest(&output, 1, case + 2, "unrelated-success");
        assert_eq!(state.unresolved_failed_command_count(), 1);
    }
}

#[test]
fn concurrent_success_cannot_resolve_an_undrained_failed_session() {
    let origin = session_invocation();
    let failed = launch_stamped(
        managed_session_result(&origin, agent_contracts::ContextItemId::new(), false),
        "same launch",
    );
    let partial = failed.clone().with_native_execution_facts(
        failed
            .native_execution_facts()
            .unwrap()
            .with_process_outcome(agent_contracts::ExecutionProcessOutcome {
                state: agent_contracts::ExecutionProcessState::Exited,
                exit_code: Some(1),
                success: Some(false),
                output_pending: true,
            }),
    );
    let mut other = origin.clone();
    other.identity.operation_id = agent_contracts::OperationId::new();
    let completed = launch_stamped(
        managed_session_result(&other, agent_contracts::ContextItemId::new(), true),
        "same launch",
    );
    let mut state = ExecutionState::default();
    state.observe_tool_with_digest(&partial, 1, 1, "partial");
    state.observe_tool_with_digest(&partial, 1, 2, "partial-again");
    assert_eq!(state.unresolved_failed_command_count(), 1);
    state.observe_tool_with_digest(&completed, 1, 3, "other-completed");
    assert_eq!(
        state.unresolved_failed_command_count(),
        1,
        "a different execution cannot settle output/descendant uncertainty of the old execution"
    );
    assert_eq!(
        state.failed_commands[0].attempts, 1,
        "polls are not fresh execution attempts"
    );
    state.observe_tool_with_digest(&failed, 1, 4, "old-output-now-drained");
    state.observe_tool_with_digest(&completed, 1, 5, "repeat-concurrent-success");
    assert_eq!(
        state.unresolved_failed_command_count(),
        1,
        "a historical concurrent success is not a new repair after settlement"
    );
    let mut fresh = other;
    fresh.identity.operation_id = agent_contracts::OperationId::new();
    let repair = launch_stamped(
        managed_session_result(&fresh, agent_contracts::ContextItemId::new(), true),
        "same launch",
    );
    state.observe_tool_with_digest(&repair, 1, 6, "fresh-repair-after-settlement");
    assert_eq!(state.unresolved_failed_command_count(), 0);
}

#[test]
fn terminal_session_observation_receipts_are_bounded_and_legacy_defaults_empty() {
    let mut state = ExecutionState::default();
    for n in 0..agent_contracts::MAX_PROCESS_SESSION_OBSERVATIONS + 3 {
        let output = managed_session_result(
            &session_invocation(),
            agent_contracts::ContextItemId::new(),
            true,
        );
        state.observe_tool_with_digest(&output, 1, n as u64, "poll");
    }
    assert_eq!(
        state.terminal_session_observations.len(),
        agent_contracts::MAX_PROCESS_SESSION_OBSERVATIONS
    );
    super::state::validate_execution_state(&state).unwrap();
    let mut wire = serde_json::to_value(&state).unwrap();
    wire.as_object_mut()
        .unwrap()
        .remove("terminal_session_observations");
    let old: ExecutionState = serde_json::from_value(wire).unwrap();
    assert!(old.terminal_session_observations.is_empty());
    state.terminal_session_observations.push("bad".into());
    assert!(super::state::validate_execution_state(&state).is_err());
}

#[test]
fn later_file_observation_replaces_the_stale_digest() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 3);
    let mut newer = output("fs.read", true, "read auth");
    newer.metadata = json!({"path": "src/auth.rs", "revision": "def456"});
    resume.observe_tool(&newer, 1, 4);
    assert_eq!(resume.checked_files.len(), 1);
    assert_eq!(resume.checked_files[0].digest, "def456");
}

#[test]
fn failed_file_observation_is_not_checked() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&output("fs.read", false, "missing"), 1, 2);
    assert!(resume.checked_files.is_empty());
    assert_eq!(resume.failed_commands.len(), 1);
    assert_eq!(resume.failed_commands[0].target, "src/auth.rs");
}

#[test]
fn attributed_exploratory_missing_read_is_evidence_not_completion_debt() {
    let mut resume = ExecutionState::default();
    let miss = failed_read("src/speculative.rs", "path_not_found");
    let attribution = RuntimeExecutionAttribution {
        host: ToolExecutionAttribution::bounded(
            ToolExecutionPurpose::Observe,
            ["src/speculative.rs".to_string()],
            VerificationReuse::None,
        ),
        rooted_targets: Vec::new(),
        ..Default::default()
    };

    resume.observe_tool_attributed(&miss, 1, 2, "speculative-read", &attribution);

    assert!(resume.checked_files.is_empty());
    assert!(resume.failed_commands.is_empty());
    assert!(resume.obligations.is_empty());
    assert!(resume.negative_facts.iter().any(|fact| {
        fact.target == "src/speculative.rs" && fact.failure == ToolFailureClass::PathNotFound
    }));
}

#[test]
fn attributed_task_rooted_missing_read_remains_completion_debt() {
    let mut resume = ExecutionState::default();
    let miss = failed_read("src/required.rs", "path_not_found");
    let attribution = RuntimeExecutionAttribution {
        host: ToolExecutionAttribution::bounded(
            ToolExecutionPurpose::Observe,
            ["src/required.rs".to_string()],
            VerificationReuse::None,
        ),
        rooted_targets: vec!["src/required.rs".into()],
        ..Default::default()
    };

    resume.observe_tool_attributed(&miss, 1, 2, "required-read", &attribution);

    assert_eq!(resume.failed_commands.len(), 1);
    assert_eq!(resume.failed_commands[0].target, "src/required.rs");
    assert_eq!(resume.unresolved_failed_command_count(), 1);
}

#[test]
fn unrooted_read_failure_needs_exact_speculative_negative_attribution() {
    for (failure_class, attributed_target) in [
        ("io", "src/denied.rs"),
        ("path_not_found", "src/different.rs"),
    ] {
        let mut resume = ExecutionState::default();
        let failure = failed_read("src/denied.rs", failure_class);
        let attribution = RuntimeExecutionAttribution {
            host: ToolExecutionAttribution::bounded(
                ToolExecutionPurpose::Observe,
                [attributed_target.to_string()],
                VerificationReuse::None,
            ),
            rooted_targets: Vec::new(),
            ..Default::default()
        };

        resume.observe_tool_attributed(&failure, 1, 2, "unadmitted-read", &attribution);

        assert_eq!(
            resume.failed_commands.len(),
            1,
            "{failure_class} with target {attributed_target} must remain conservative"
        );
        assert!(resume.negative_facts.is_empty());
    }
}

/// A refused mutation observed the file it refused to write: the trusted
/// path+revision stamp is a real observation.
fn refused_edit(path: &str, revision: &str, class: &str) -> ToolOutput {
    let mut refusal = output("edit.replace", false, "edit refused");
    refusal.metadata = json!({
        "path": path,
        "revision": revision,
        "failure_class": class,
    });
    refusal
}

#[test]
fn refused_mutation_stamps_the_observed_fact_without_bumping_the_world() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(
        &refused_edit("src/auth.rs", "abc123", "stale_revision"),
        1,
        2,
    );
    // The observation is trusted world truth: the fact table knows
    // src/auth.rs@abc123 is Fresh.
    assert_eq!(resume.checked_files.len(), 1);
    assert_eq!(resume.checked_files[0].path, "src/auth.rs");
    assert_eq!(resume.checked_files[0].digest, "abc123");
    assert_eq!(resume.checked_files[0].freshness, ResourceFreshness::Fresh);
    assert_eq!(
        resume.checked_files[0].provenance,
        ResourceProvenance::MutationRefusal
    );
    // The mutation did not apply: the world revision must not advance.
    assert_eq!(resume.workspace_revision, 0);
    // The failure itself is still recorded: a moved revision owes a
    // reconciliation, tracked by the refusal-lineage machinery.
    assert_eq!(resume.failed_commands.len(), 1);
    assert_eq!(resume.unresolved_failed_command_count(), 1);
}

#[test]
fn typed_locator_refusals_are_incidents_but_resource_debt_stays_debt() {
    // headline: a refusal that only judges the instruction (missing or
    // ambiguous anchor, hidden boundary) proves the resource is untouched,
    // so it may not block the completion gate; a refusal that signals a
    // real resource state to reconcile (moved revision, missing path) and
    // a process exit keep their debt rows.
    for class in ["no_exact_match", "ambiguous_match", "hidden_path"] {
        let mut resume = ExecutionState::default();
        let incident = resume.observe_tool(&refused_edit("src/auth.rs", "abc123", class), 1, 2);
        assert!(incident.obligation_events.is_empty());
        assert_eq!(
            resume.failed_commands.len(),
            0,
            "{class} refusal must not open a failed-command row"
        );
        assert_eq!(resume.unresolved_failed_command_count(), 0);
        assert!(
            resume.obligations.is_empty(),
            "{class} is an incident, not debt"
        );
        let reread = resume.observe_tool(&read_output("src/auth.rs", "abc123"), 1, 3);
        assert!(
            reread.obligation_events.is_empty(),
            "a reread does not fix an edit"
        );
        assert!(resume.obligations.is_empty());
        assert_eq!(resume.workspace_revision, 0);
    }

    let mut resume = ExecutionState::default();
    resume.observe_tool(
        &refused_edit("src/auth.rs", "rCURRENT", "stale_revision"),
        1,
        1,
    );
    assert_eq!(
        resume.unresolved_failed_command_count(),
        1,
        "a moved revision owes a reconciliation and keeps its debt row"
    );

    let mut resume = ExecutionState::default();
    let mut failed = output("shell.exec", false, "exit 1");
    failed.metadata = json!({"command": "cargo test", "failure_class": "process_exit"});
    resume.observe_tool(&failed, 1, 1);
    assert_eq!(
        resume.unresolved_failed_command_count(),
        1,
        "a process exit has unknown effects and stays completion debt"
    );
}

#[test]
fn attempt_incidents_survive_a_checkpoint_round_trip_as_absence() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(
        &refused_edit("src/auth.rs", "abc123", "ambiguous_match"),
        1,
        2,
    );
    let serialized = serde_json::to_value(&resume).unwrap();
    let restored: ExecutionState = serde_json::from_value(serialized).unwrap();
    assert_eq!(restored, resume);
    assert_eq!(restored.failed_commands.len(), 0);
    assert_eq!(restored.unresolved_failed_command_count(), 0);
}

#[test]
fn refusal_observation_resolves_needs_revalidation_without_a_reread() {
    // headline: after an unknown mutation, a stale_revision
    // refusal already carries the current revision — NeedsRevalidation
    // resolves without the model burning an fs.read.
    let mut resume = ExecutionState::default();
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    let mut unknown = output("shell.exec", true, "exit 0");
    unknown.metadata = json!({"command": "cargo build"});
    resume.observe_tool(&unknown, 1, 2);
    assert_eq!(
        resume.checked_files[0].freshness,
        ResourceFreshness::NeedsRevalidation
    );

    resume.observe_tool(
        &refused_edit("src/auth.rs", "abc123", "stale_revision"),
        1,
        3,
    );
    assert_eq!(
        resume.checked_files[0].freshness,
        ResourceFreshness::Fresh,
        "the refusal's revision stamp revalidates the fact"
    );
    assert!(
        resume
            .view()
            .checked_files
            .contains(&"src/auth.rs@abc123".to_string())
    );
}

#[test]
fn refusal_observation_of_a_changed_digest_marks_the_source_changed() {
    // The file really moved on: the observation updates the digest, the
    // source-changed flag is set, and a verification obligation now
    // exists (Pending — there is no prior PASS evidence to mark Stale).
    let mut resume = ExecutionState::default();
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    resume.observe_tool(
        &refused_edit("src/auth.rs", "def456", "stale_revision"),
        1,
        2,
    );
    assert_eq!(resume.checked_files[0].digest, "def456");
    assert!(resume.verification.source_changed);
    assert_eq!(resume.validity(), VerificationState::Pending);
}

#[test]
fn failed_process_execution_still_bumps_the_world_revision() {
    // process_exit may have partial side effects: it stays conservative
    // (Unknown footprint) and must not be deduplicated away.
    let mut resume = ExecutionState::default();
    let mut failed = output("shell.exec", false, "exit 1");
    failed.metadata = json!({"command": "cargo test", "failure_class": "process_exit"});
    resume.observe_tool(&failed, 1, 1);
    assert_eq!(resume.workspace_revision, 1);
    assert_eq!(
        resume.checked_files.len(),
        0,
        "a failed process produced no trusted resource observation"
    );
}

#[test]
fn repeated_identical_refusals_surface_the_stall_warning() {
    // the fact is already known at the stamped revision, so
    // each identical refusal is provably no-progress; three in a row
    // surface EXECUTION STALL.
    let mut resume = ExecutionState::default();
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    for turn in 2..=3 {
        resume.observe_tool(
            &refused_edit("src/auth.rs", "abc123", "stale_revision"),
            1,
            turn,
        );
        assert!(
            resume.view().stall_warning.is_none(),
            "no warning before the threshold (turn {turn})"
        );
    }
    resume.observe_tool(
        &refused_edit("src/auth.rs", "abc123", "stale_revision"),
        1,
        4,
    );
    let warning = resume.view().stall_warning.expect("stall at 3 consecutive");
    assert!(warning.contains("EXECUTION STALL"));
    assert!(warning.contains("edit.replace"));
    assert!(warning.contains("stale_revision"));
}

#[test]
fn interleaved_novel_reads_do_not_hide_repeated_unresolved_check_advice() {
    let mut resume = ExecutionState::default();
    let mut failure = output("git.status", false, "Git repository unavailable");
    failure.metadata = json!({
        "failure_class": "process_exit",
        "git_precondition": {
            "kind": "repository_unavailable",
            "evidence": "host_git_rev_parse_c_locale",
        },
    });
    for round in 0..3 {
        resume.observe_tool_with_digest(&failure, 1, round * 2 + 1, "git-status-identity");
        let read = read_output("progress.json", &format!("changed-{round}"));
        resume.observe_tool(&read, 1, round * 2 + 2);
    }
    assert!(
        resume.stall_warning().is_none(),
        "new knowledge resets only consecutive signature"
    );
    assert_eq!(resume.failed_commands[0].attempts, 3);
    let warning = resume
        .delivery_warning()
        .expect("six actions without delivery");
    let advice: serde_json::Value = serde_json::from_str(warning.lines().last().unwrap()).unwrap();
    assert!(
        advice["execution_recovery_advice"]["unresolved_conditions"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let row = &advice["execution_recovery_advice"]["unavailable_prerequisites"][0];
    assert_eq!(row["tool"], "git.status");
    assert_eq!(row["failure_class"], "process_exit");
    assert_eq!(row["attempts"], 3);
    assert_eq!(row["repetition_observed"], true);
    assert_eq!(
        row["retry_condition"],
        "inspect_source_with_fs_tools_or_correct_repository_environment"
    );
    assert_eq!(row["requires_same_check_success"], true);
    assert_eq!(row["retry_after"], "repository_environment_changed");
    assert_eq!(row["adds_task_requirement"], false);
    assert_eq!(row["resolution_requirement"], "matching_trusted_success");
    assert_eq!(row["alternatives"], json!(["fs.list", "fs.read"]));
    assert!(warning.contains("do not repeat an unchanged unavailable check"));
    assert!(
        row["operation_identity"]
            .as_str()
            .unwrap()
            .parse::<agent_contracts::ContentDigest>()
            .is_ok()
    );
    assert!(
        !advice.to_string().contains("git-status-identity"),
        "only hashed identities are projected"
    );

    // Checkpoint-compatible details preserve the cumulative incident count.
    let mut restored: ExecutionState =
        serde_json::from_slice(&serde_json::to_vec(&resume).unwrap()).unwrap();
    super::state::validate_execution_state(&restored).unwrap();
    let mut unrelated = git_status();
    unrelated.tool_name = "git.diff".into();
    restored.observe_tool_with_digest(&unrelated, 1, 8, "git-diff-identity");
    assert_eq!(
        restored.failed_commands[0].attempts, 3,
        "another successful tool is not resolution"
    );
    restored.observe_tool_with_digest(&git_status(), 1, 9, "git-status-identity");
    assert!(restored.failed_commands.is_empty());
}

#[test]
fn prerequisite_advice_keeps_the_shared_bound_and_never_settles_failures() {
    let mut resume = ExecutionState::default();
    for tool in ["git.status", "git.diff"] {
        let mut failure = output(tool, false, "Git repository unavailable");
        failure.metadata = json!({
            "failure_class":"process_exit",
            "git_precondition":{"kind":"repository_unavailable", "evidence":"host_git_rev_parse_c_locale"},
        });
        for round in 0..3 {
            resume.observe_tool_with_digest(&failure, 1, round + 1, tool);
        }
    }
    let before = serde_json::to_value(&resume).unwrap();
    let warning = resume.delivery_warning().expect("six failed observations");
    let advice: serde_json::Value = serde_json::from_str(warning.lines().last().unwrap()).unwrap();
    let projected = &advice["execution_recovery_advice"];
    assert!(
        projected["unresolved_conditions"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        projected["unavailable_prerequisites"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(projected["omitted_conditions"], 0);
    assert!(
        advice.to_string().len() < 1800,
        "{}",
        advice.to_string().len()
    );
    assert_eq!(
        serde_json::to_value(&resume).unwrap(),
        before,
        "advice is a pure projection"
    );
    for row in projected["unavailable_prerequisites"].as_array().unwrap() {
        assert_eq!(row["adds_task_requirement"], false);
        assert_eq!(row["requires_same_check_success"], true);
    }
}

#[test]
fn stall_recovery_advice_is_bounded_body_free_and_keeps_unknown_effect_fence() {
    let mut resume = ExecutionState::default();
    for i in 0..4 {
        let mut failure = pathless_command("process.run", false, "secret command body", "failed");
        failure.metadata = json!({"command": format!("secret-{i}"), "failure_class": "timeout"});
        resume.observe_tool_with_digest(&failure, 1, i + 1, &format!("digest-{i}"));
    }
    resume.observe_tool(&read_output("progress.json", "one"), 1, 5);
    let warning = resume.delivery_warning().unwrap();
    let advice: serde_json::Value = serde_json::from_str(warning.lines().last().unwrap()).unwrap();
    let rows = advice["execution_recovery_advice"]["unresolved_conditions"]
        .as_array()
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(advice["execution_recovery_advice"]["omitted_conditions"], 2);
    assert!(advice.to_string().len() < 1800);
    assert!(!advice.to_string().contains("secret"));
    assert_eq!(
        rows[0]["retry_condition"],
        "inspect_failure_and_effect_outcome_before_any_retry"
    );
    assert!(warning.contains("preserve the recovery fence"));
    assert_eq!(
        resume.failed_commands.len(),
        4,
        "advice does not remove real failure evidence"
    );
}

#[test]
fn task_failures_keep_a_compact_missing_prerequisite_fact() {
    let mut state = ExecutionState::default();
    for name in ["git.status", "git.diff"] {
        let mut failure = output(name, false, "repository unavailable");
        failure.metadata = json!({
            "failure_class":"process_exit",
            "git_precondition":{"kind":"repository_unavailable",
                "evidence":"host_git_rev_parse_c_locale"}
        });
        state.observe_tool_with_digest(&failure, 1, 1, name);
    }
    for i in 0..3 {
        let failure = pathless_command("process.run", false, "private command", "failed");
        state.observe_tool_with_digest(&failure, 1, 2 + i, &format!("task-{i}"));
    }
    state.convergence.actions_since_delivery_advance = DELIVERY_ADVISORY_THRESHOLD;
    let before = serde_json::to_value(&state).unwrap();
    let warning = state.delivery_warning().unwrap();
    let advice: serde_json::Value = serde_json::from_str(warning.lines().last().unwrap()).unwrap();
    let advice = &advice["execution_recovery_advice"];
    assert_eq!(advice["unresolved_conditions"].as_array().unwrap().len(), 2);
    assert_eq!(
        advice["missing_optional_prerequisite_tools"],
        json!(["git.diff", "git.status"])
    );
    assert!(state.has_failures());
    assert_eq!(serde_json::to_value(&state).unwrap(), before);
    assert!(!advice.to_string().contains("private command"));
}

#[test]
fn unrelated_verification_pass_cannot_clear_the_failed_check_identity() {
    let mut resume = ExecutionState::default();
    let mut failure = pathless_command("process.run", false, "failed check", "failed");
    failure.metadata = json!({"command": "check-a", "failure_class": "verification_failure", "verification": true});
    resume.observe_tool_with_digest(&failure, 1, 1, "check-a-digest");
    let mut other = pathless_command("process.run", true, "other pass", "pass");
    other.metadata = json!({"command": "check-b", "verification": true});
    resume.observe_tool_with_digest(&other, 1, 2, "check-b-digest");
    assert_eq!(resume.failed_commands.len(), 1);
    assert_eq!(resume.failed_commands[0].argument_digest, "check-a-digest");
    let mut matching = other;
    matching.metadata = json!({"command": "check-a", "verification": true});
    resume.observe_tool_with_digest(&matching, 1, 3, "check-a-digest");
    assert!(resume.failed_commands.is_empty());
}

#[test]
fn changed_failure_condition_starts_a_new_advisory_attempt_count_without_waiving_debt() {
    let mut resume = ExecutionState::default();
    let missing = missing_program("missing-tool", "epoch-a");
    resume.observe_tool_with_digest(&missing, 1, 1, "same-call");
    resume.observe_tool_with_digest(&missing, 1, 2, "same-call");
    assert_eq!(resume.failed_commands[0].attempts, 2);
    let changed = missing_program("missing-tool", "epoch-b");
    resume.observe_tool_with_digest(&changed, 1, 3, "same-call");
    assert_eq!(
        resume.failed_commands[0].attempts, 1,
        "changed precondition is not an identical repetition"
    );
    assert_eq!(
        resume.open_obligation_count(),
        1,
        "a changed precondition is not recovery"
    );
    assert_eq!(resume.obligations[0].total_attempts, 3);
}

#[test]
fn legacy_failure_advice_keeps_unknown_class_and_does_not_invent_repetition() {
    let mut resume = ExecutionState::default();
    resume.failed_commands.push(FailedCommandFact {
        tool_name: "process.run".into(),
        summary: "legacy failure".into(),
        turn: 1,
        ..FailedCommandFact::default()
    });
    let mut value = serde_json::to_value(&resume).unwrap();
    let row = value["failed_commands"][0].as_object_mut().unwrap();
    row.remove("failure_class");
    row.remove("attempts");
    row.remove("git_repository_unavailable");
    let mut restored: ExecutionState = serde_json::from_value(value).unwrap();
    for round in 0..DELIVERY_ADVISORY_THRESHOLD {
        restored.observe_tool(
            &read_output("progress.json", &format!("{round}")),
            1,
            round as u64 + 2,
        );
    }
    let warning = restored.delivery_warning().unwrap();
    let advice: serde_json::Value = serde_json::from_str(warning.lines().last().unwrap()).unwrap();
    let row = &advice["execution_recovery_advice"]["unresolved_conditions"][0];
    assert!(row["failure_class"].is_null());
    assert_eq!(row["attempts"], 1);
    assert_eq!(row["repetition_observed"], false);
    assert_eq!(restored.failed_commands.len(), 1);
}

#[test]
fn failure_output_reference_survives_checkpoint_and_does_not_resolve_debt() {
    let reference = agent_contracts::ArtifactLocator::sealed(
        agent_contracts::RunId::new(),
        "process-output",
        agent_contracts::ContentDigest::sha256_bytes(b"concrete failure"),
    )
    .unwrap()
    .to_string();
    let mut failure = output("process.run", false, "process completed (exit=1)");
    failure.artifact_ref = Some(reference.clone());
    failure.metadata = json!({"argv":["python3","check.py"],"exit_code":1,"_runtime":{"failure_class":"process_exit"}});
    let mut state = ExecutionState::default();
    state.observe_tool_with_digest(&failure, 1, 1, "exact-operation");
    let encoded = serde_json::to_value(&state).unwrap();
    let mut restored: ExecutionState = serde_json::from_value(encoded.clone()).unwrap();
    for turn in 2..8 {
        restored.observe_tool(&read_output("a.rs", "same-version"), 1, turn);
    }
    let view = restored.view();
    let warning = view.delivery_warning.unwrap();
    assert!(warning.contains("artifact.read") && warning.contains(&reference));
    assert!(warning.contains("\"is_current_verification\":false"));
    assert!(restored.has_failures());
    let mut legacy = encoded;
    legacy["failed_commands"][0]
        .as_object_mut()
        .unwrap()
        .remove("evidence_ref");
    let legacy: ExecutionState = serde_json::from_value(legacy).unwrap();
    assert!(legacy.has_failures());
    assert!(legacy.failed_commands[0].evidence_ref.is_none());
    failure.artifact_ref = Some("artifact://external-path/not-an-identity".into());
    let mut invalid = ExecutionState::default();
    invalid.observe_tool_with_digest(&failure, 1, 1, "exact-operation");
    assert!(invalid.failed_commands[0].evidence_ref.is_none());
}

#[test]
fn task_failures_are_not_hidden_by_repeated_unavailable_git_prerequisites() {
    let mut resume = ExecutionState::default();
    for name in ["git.status", "git.diff"] {
        let mut unavailable = output(name, false, "repository unavailable");
        unavailable.metadata = json!({
            "failure_class": "process_exit",
            "git_precondition": {"kind": "repository_unavailable", "evidence": "host_git_rev_parse_c_locale"}
        });
        for round in 1..=10 {
            resume.observe_tool_with_digest(&unavailable, 1, round, name);
        }
    }
    let mut failure = pathless_command("process.run", false, "check failed", "failed");
    failure.metadata = json!({"failure_class": "verification_failure"});
    resume.observe_tool_with_digest(&failure, 1, 21, "current-check");
    let before = serde_json::to_value(&resume).unwrap();
    let warning = resume.delivery_warning().unwrap();
    let advice: serde_json::Value = serde_json::from_str(warning.lines().last().unwrap()).unwrap();
    let projected = &advice["execution_recovery_advice"];
    assert_eq!(projected["unresolved_conditions"][0]["tool"], "process.run");
    assert_eq!(
        projected["unavailable_prerequisites"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(projected["omitted_conditions"], 1);
    assert_eq!(serde_json::to_value(&resume).unwrap(), before);
    assert_eq!(resume.failed_commands.len(), 3);
}

#[test]
fn latest_condition_and_repeated_condition_share_the_bounded_advice() {
    let mut resume = ExecutionState::default();
    let mut repeated = git_status();
    repeated.ok = false;
    repeated.metadata = json!({"failure_class": "process_exit"});
    for round in 1..=3 {
        resume.observe_tool_with_digest(&repeated, 1, round, "repeated-git");
    }
    for round in 4..=6 {
        let mut one_off = pathless_command("process.run", false, "one-off", "failed");
        one_off.metadata = json!({"failure_class":"process_exit"});
        resume.observe_tool_with_digest(&one_off, 1, round, &format!("new-{round}"));
    }
    let warning = resume.delivery_warning().unwrap();
    let advice: serde_json::Value = serde_json::from_str(warning.lines().last().unwrap()).unwrap();
    let rows = advice["execution_recovery_advice"]["unresolved_conditions"]
        .as_array()
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["tool"], "process.run");
    assert_eq!(rows[0]["attempts"], 1);
    assert_eq!(rows[1]["tool"], "git.status");
    assert_eq!(rows[1]["attempts"], 3);
}

#[test]
fn current_working_set_prioritizes_open_failures_without_erasing_other_debt() {
    let mut state = ExecutionState::default();
    state.observe_tool(&failed_read("src/current.rs", "path_not_found"), 1, 1);
    state.observe_tool(&failed_read("src/other.rs", "path_not_found"), 1, 2);
    let mut old_diagnostic = pathless_command("process.run", false, "old probe", "probe failed");
    old_diagnostic.metadata = json!({"failure_class":"process_exit"});
    for turn in 3..=6 {
        state.observe_tool_with_digest(&old_diagnostic, 1, turn, "old-probe");
    }
    let before = serde_json::to_value(&state).unwrap();
    let view = state.view_for_working_set(&["inspect src/current.rs"], None, None);
    let advice: serde_json::Value = serde_json::from_str(
        view.delivery_warning
            .as_ref()
            .unwrap()
            .lines()
            .last()
            .unwrap(),
    )
    .unwrap();
    let row = &advice["execution_recovery_advice"]["unresolved_conditions"][0];
    assert_eq!(row["tool"], "fs.read");
    assert_eq!(row["working_set_related"], true);
    assert!(view.unresolved_blockers[0].contains("src/current.rs"));
    assert_eq!(state.unresolved_failed_command_count(), 3);
    assert_eq!(
        serde_json::to_value(&state).unwrap(),
        before,
        "scope is not resolution evidence"
    );

    let anchor = crate::task::TaskAnchor {
        revision: 1,
        original_goal: "original goal".into(),
        next_action: "inspect src/current.rs".into(),
        ..Default::default()
    };
    let snapshot =
        RoundExecutionSnapshot::capture(&mut state, "continue", None, Some(&anchor), false, None);
    let advice: serde_json::Value = serde_json::from_str(
        snapshot
            .progress
            .delivery_warning
            .unwrap()
            .lines()
            .last()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        advice["execution_recovery_advice"]["unresolved_conditions"][0]["working_set_related"],
        true
    );

    // Actual matching evidence retires the obsolete missing-file condition.
    // An unrelated old process failure remains unresolved.
    state.observe_tool(&read_output("src/current.rs", "now-present"), 1, 7);
    assert!(
        !state
            .failed_commands
            .iter()
            .any(|row| row.scope_key == "src/current.rs")
    );
    assert!(
        state
            .failed_commands
            .iter()
            .any(|row| row.scope_key == "src/other.rs")
    );
    assert!(
        state
            .failed_commands
            .iter()
            .any(|row| row.argument_digest == "old-probe")
    );
    assert!(!state.execution_ready());
}

#[test]
fn progress_resets_the_stall_counter() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    resume.observe_tool(
        &refused_edit("src/auth.rs", "abc123", "stale_revision"),
        1,
        2,
    );
    resume.observe_tool(
        &refused_edit("src/auth.rs", "abc123", "stale_revision"),
        1,
        3,
    );
    assert_eq!(resume.stall.consecutive_no_progress, 2);
    // A successful write moves the world: progress resets the counter.
    let mut write = output("fs.write", true, "wrote");
    write.metadata = json!({"path": "src/auth.rs", "revision": "def456"});
    resume.observe_tool(&write, 1, 4);
    assert_eq!(resume.stall.consecutive_no_progress, 0);
    // The next refusal (against the new revision) starts counting again.
    resume.observe_tool(
        &refused_edit("src/auth.rs", "def456", "stale_revision"),
        1,
        5,
    );
    assert_eq!(resume.stall.consecutive_no_progress, 1);
    assert!(resume.view().stall_warning.is_none());
}

#[test]
fn stall_signature_change_resets_the_counter() {
    // 换目标让逐签名计数器各自为政，而拒绝时观察到新文件属于 Evidence
    // 进展，同样会清掉聚类。
    let mut resume = ExecutionState::default();
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    resume.observe_tool(&refused_edit("src/a.rs", "rev-a", "stale_revision"), 1, 2);
    resume.observe_tool(&refused_edit("src/b.rs", "rev-b", "stale_revision"), 1, 3);
    resume.observe_tool(&refused_edit("src/a.rs", "rev-a", "stale_revision"), 1, 4);
    assert!(resume.view().stall_warning.is_none());
    assert_eq!(resume.stall.consecutive_no_progress, 1);
    assert_eq!(resume.stall.target, "src/a.rs");
}

fn failed_read(path: &str, class: &str) -> ToolOutput {
    let mut failure = output("fs.read", false, "read refused");
    failure.metadata = json!({
        "path": path,
        "failure_class": class,
    });
    failure
}

#[test]
fn invented_path_streak_across_spellings_surfaces_the_cluster_stall() {
    // 虚构路径连击每次换拼写，任何单一签名都积不起来；类别聚类看到的
    // 是两个不同目标在同一世界里以同一方式失败。
    let mut resume = ExecutionState::default();
    resume.observe_tool(&output("fs.read", true, "read protocol"), 1, 1);
    resume.observe_tool(&failed_read("src/lib.rs", "path_not_found"), 1, 2);
    assert!(
        resume.view().stall_warning.is_none(),
        "one failure is not yet a cluster"
    );
    resume.observe_tool(&failed_read("src/main.rs", "path_not_found"), 1, 3);
    let warning = resume
        .view()
        .stall_warning
        .expect("two distinct targets failed with the same class");
    assert!(warning.contains("EXECUTION STALL"));
    assert!(warning.contains("fs.read"));
    assert!(warning.contains("path_not_found"));
}

#[test]
fn failure_cluster_needs_the_same_failure_class() {
    // 类别不同就是不同的证据：混在一起不能制造连击。
    let mut resume = ExecutionState::default();
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    resume.observe_tool(&failed_read("src/a.rs", "path_not_found"), 1, 2);
    resume.observe_tool(&failed_read("src/b.rs", "ambiguous_match"), 1, 3);
    assert!(resume.view().stall_warning.is_none());
}

#[test]
fn world_progress_clears_the_failure_cluster() {
    // 两次失败之间出现真实观察，说明模型在探索而不是打转：聚类重新
    // 开始计数。
    let mut resume = ExecutionState::default();
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    resume.observe_tool(&failed_read("src/lib.rs", "path_not_found"), 1, 2);
    resume.observe_tool(&output("fs.write", true, "wrote"), 1, 3);
    resume.observe_tool(&failed_read("src/main.rs", "path_not_found"), 1, 4);
    assert!(resume.view().stall_warning.is_none());
}

#[test]
fn duplicate_no_progress_refusal_counts_toward_the_stall_counter() {
    // The runtime's own dedup refusal (nothing executed, no fresh
    // observation) is honest NoProgress: it strengthens the stall signal
    // instead of looping forever at zero cost.
    let mut resume = ExecutionState::default();
    let mut duplicate = output("edit.replace", false, "duplicate");
    duplicate.metadata = json!({
        "path": "src/auth.rs",
        "failure_class": "duplicate_no_progress",
        "executed": false,
    });
    for turn in 1..=3 {
        resume.observe_tool(&duplicate, 1, turn);
    }
    let warning = resume
        .view()
        .stall_warning
        .expect("dedup refusals must accumulate toward the stall");
    assert!(warning.contains("duplicate_no_progress"));
    // Nothing executed: the world never moved.
    assert_eq!(resume.workspace_revision, 0);
}

#[test]
fn native_suppressed_duplicate_is_an_incident_without_new_debt_or_clearing_real_failure() {
    let mut state = ExecutionState::default();
    state.observe_tool(&output("shell.exec", false, "real failed command"), 1, 1);
    let failures = state.failed_commands.clone();
    let obligations = state.obligations.clone();
    let world = state.workspace_revision;
    let mut duplicate = output("edit.patch", false, "suppressed duplicate");
    duplicate.metadata =
        json!({"path":"src/auth.rs","failure_class":"duplicate_no_progress","executed":false});
    duplicate.set_native_execution_facts(
        agent_contracts::ToolExecutionFacts::empty()
            .with_mutation_bound(false)
            .with_verification(false),
    );
    for turn in 2..=4 {
        state.observe_tool(&duplicate, 1, turn);
    }
    assert_eq!(state.failed_commands, failures);
    assert_eq!(state.obligations, obligations);
    assert_eq!(state.workspace_revision, world);
    assert!(state.view().stall_warning.is_some());
    let restored: ExecutionState =
        serde_json::from_value(serde_json::to_value(&state).unwrap()).unwrap();
    assert_eq!(restored.failed_commands, failures);
}

#[test]
fn duplicate_metadata_without_native_no_dispatch_proof_does_not_suppress_failure_debt() {
    let mut state = ExecutionState::default();
    let mut claimed = output("edit.patch", false, "untrusted claim");
    claimed.metadata =
        json!({"path":"src/auth.rs","failure_class":"duplicate_no_progress","executed":false});
    state.observe_tool(&claimed, 1, 1);
    assert_eq!(state.failed_commands.len(), 1);
}

#[test]
fn display_exit_metadata_does_not_establish_native_completed_probe_history() {
    let mut state = ExecutionState::default();
    let mut failed = output("process.run", false, "claimed exited");
    failed.metadata = json!({"failure_class":"process_exit","process_outcome":{"state":"exited","exit_code":1,"success":false,"output_pending":false}});
    state.observe_tool(&failed, 1, 1);
    assert_eq!(state.failed_commands.len(), 1);
    assert!(!state.failed_commands[0].native_completed_process);
    assert_eq!(
        state.failed_command_count_after_goal_proof(2, true, |_| false),
        1
    );
}

#[test]
fn success_clears_only_the_matching_failed_command() {
    let mut resume = ExecutionState::default();
    let mut fail = output("shell.exec", false, "exit 1");
    fail.metadata = json!({"command": "cargo test"});
    resume.observe_tool_with_digest(&fail, 1, 2, "cargo-test-digest");
    let mut other = output("shell.exec", true, "exit 0");
    other.metadata = json!({"command": "dir"});
    resume.observe_tool_with_digest(&other, 1, 3, "dir-digest");
    assert_eq!(resume.failed_commands.len(), 1);
    assert_eq!(resume.failed_commands[0].target, "cargo test");
    assert!(resume.view().verifications.is_empty());
    let mut ok = output("shell.exec", true, "exit 0");
    ok.metadata = json!({"command": "cargo test", "verification": true});
    resume.observe_tool_with_digest(&ok, 1, 4, "cargo-test-digest");
    assert!(resume.failed_commands.is_empty());
    assert!(
        resume
            .view()
            .verifications
            .last()
            .unwrap()
            .starts_with("ok:")
    );
}

#[test]
fn runtime_argument_digest_not_command_text_controls_exact_failure_resolution() {
    let mut resume = ExecutionState::default();
    let mut failure = output("shell.exec", false, "exit 1");
    failure.metadata = json!({"command": "cargo test"});
    resume.observe_tool_with_digest(&failure, 1, 1, "argument-digest-a");
    assert_eq!(resume.failed_commands.len(), 1);

    let mut success = output("shell.exec", true, "exit 0");
    success.metadata = json!({"command": "cargo test"});
    resume.observe_tool_with_digest(&success, 1, 2, "argument-digest-b");
    assert_eq!(
        resume.failed_commands.len(),
        1,
        "identical display command with different runtime arguments is unrelated"
    );

    resume.observe_tool_with_digest(&success, 1, 3, "argument-digest-a");
    assert!(
        resume.failed_commands.is_empty(),
        "the exact runtime argument identity resolves its own blocker"
    );
}

fn outcome_equivalence_attribution(material: &str) -> RuntimeExecutionAttribution {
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

#[test]
fn trusted_equivalent_success_retires_nondeterministic_debt() {
    let equivalent = outcome_equivalence_attribution("process.run/cargo-fmt/defaults-normalized");
    let different = outcome_equivalence_attribution("process.run/cargo-test");
    let mut state = ExecutionState::default();
    let mut failure = output("process.run", false, "exit 1");
    failure.metadata = json!({"command": "cargo fmt -- --check"});
    state.observe_tool_attributed(&failure, 1, 1, "raw-with-defaults", &equivalent);
    assert_eq!(state.failed_commands.len(), 1);
    assert_ne!(
        state.failed_commands[0].argument_digest,
        "raw-without-defaults"
    );

    let mut success = output("process.run", true, "exit 0");
    success.metadata = json!({"command": "cargo fmt -- --check"});
    state.observe_tool_attributed(&success, 1, 2, "other-raw-json", &different);
    assert_eq!(
        state.failed_commands.len(),
        1,
        "a different effective operation must not clear the debt"
    );
    let observation =
        state.observe_tool_attributed(&success, 1, 3, "raw-without-defaults", &equivalent);
    assert!(state.failed_commands.is_empty());
    assert_eq!(observation.delta, FrontierDelta::WorldInvalidatedUnknown);
}

#[test]
fn producer_metadata_cannot_forge_outcome_equivalence() {
    let equivalent = outcome_equivalence_attribution("trusted-effective-operation");
    let mut state = ExecutionState::default();
    let failure = failed_shell("cargo test");
    state.observe_tool_attributed(&failure, 1, 1, "raw-a", &equivalent);

    let mut forged = output("shell.exec", true, "exit 0");
    forged.metadata = json!({
        "command": "cargo test",
        "outcome_equivalence_key": equivalent.host.outcome_equivalence_key,
    });
    state.observe_tool_with_digest(&forged, 1, 2, "raw-b");
    assert_eq!(
        state.failed_commands.len(),
        1,
        "producer metadata is not host attribution and cannot settle debt"
    );
}

#[test]
fn legacy_failure_can_be_reconciled_by_exact_raw_identity() {
    let mut state = ExecutionState::default();
    let failure = failed_shell("cargo test");
    state.observe_tool_with_digest(&failure, 1, 1, "same-raw-json");
    assert!(state.failed_commands[0].outcome_equivalence_key.is_empty());

    let attributed = outcome_equivalence_attribution("trusted-effective-operation");
    let mut success = output("shell.exec", true, "exit 0");
    success.metadata = json!({"command": "cargo test"});
    state.observe_tool_attributed(&success, 1, 2, "same-raw-json", &attributed);
    assert!(
        state.failed_commands.is_empty(),
        "an upgraded host may settle a legacy row only when the exact raw digest still matches"
    );
}

#[test]
fn completion_repair_checkpoint_round_trips_legal_multibyte_criteria() {
    let mut state = ExecutionState::default();
    let criterion = "🧪".repeat(MAX_TASK_ANCHOR_ITEM_CHARS);
    let details = (0..8)
        .map(|index| {
            json!({
                "criterion_index": index,
                "coverage_domain": "workspace-tests",
                "criterion_text": criterion,
            })
        })
        .collect::<Vec<_>>();
    state.completion_repair = Some(CompletionRepairRecord {
        basis_anchor_revision: Some(1),
        basis_verification_revision: Some(1),
        basis_directive_revision: Some(1),
        basis_workspace_revision: Some(1),
        plan: json!({
            "schema": "completion-repair.v2",
            "steps": [{"kind": "proof_refresh", "criterion_details": details}],
        }),
        text: String::new(),
        refused_at_ms: 1,
        refusal_count: 1,
        blocker_fingerprint: agent_contracts::ContentDigest::sha256_bytes(b"proof-blocker")
            .to_string(),
        same_blocker_refusals: 1,
        no_progress_steps: 1,
        best_potential: Some(CompletionRepairPotential {
            proof: 1,
            ..Default::default()
        }),
        terminal: false,
    });
    super::validate_resume(&state)
        .expect("Runtime-generated character-bounded Unicode plans must remain checkpointable");
    let encoded = serde_json::to_vec(&state).unwrap();
    let mut restored: ExecutionState = serde_json::from_slice(&encoded).unwrap();
    let repair = restored
        .completion_repair
        .as_ref()
        .expect("checkpoint round-trip preserves the repair episode");
    assert_eq!(repair.no_progress_steps, 1);
    assert_eq!(repair.best_potential.unwrap().proof, 1);

    restored.on_user_turn("a genuinely new directive");
    assert!(
        restored.completion_repair.is_none(),
        "only new user input, not serialization/continuation, resets the episode"
    );
}

#[test]
fn ls_is_not_a_verification_and_keeps_resource_facts() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    let mut ls = output("shell.exec", true, "exit 0");
    ls.metadata = json!({"command": "ls"});
    resume.observe_tool(&ls, 1, 2);
    assert!(resume.verifications.is_empty());
    assert_eq!(resume.workspace_revision, 1);
    assert_eq!(resume.checked_files.len(), 1);
    assert_eq!(resume.checked_files[0].path, "src/auth.rs");
    assert_eq!(
        resume.checked_files[0].freshness,
        ResourceFreshness::NeedsRevalidation
    );
    assert!(
        resume.view().checked_files.is_empty(),
        "NeedsRevalidation must not render as Checked: {:?}",
        resume.view().checked_files
    );
    assert!(!resume.verification_due_now(""));
}

#[test]
fn cargo_test_command_is_not_a_verification_without_typed_metadata() {
    let mut resume = ExecutionState::default();
    let mut test = output("shell.exec", true, "exit 0");
    test.metadata = json!({"command": "cargo test -p agent-runtime"});
    resume.observe_tool(&test, 1, 1);
    assert!(resume.verifications.is_empty());
    assert_eq!(resume.workspace_revision, 1);
}

#[test]
fn typed_verification_does_not_keep_an_old_pass_after_mutation() {
    let mut resume = ExecutionState::default();
    let mut test = output("shell.exec", true, "exit 0");
    test.metadata = json!({"command": "cargo test", "verification": true});
    resume.observe_tool(&test, 1, 1);
    assert_eq!(resume.view().verifications.len(), 1);

    let mut write = output("fs.write", true, "wrote");
    write.metadata = json!({"path": "src/auth.rs", "revision": "zzz"});
    resume.observe_tool(&write, 1, 2);
    assert!(
        resume.view().verifications.is_empty(),
        "old PASS must not cover a later workspace revision: {:?}",
        resume.view().verifications
    );
    assert_eq!(resume.workspace_revision, 2);
    assert_eq!(resume.verifications.len(), 1);
}

#[test]
fn anchor_revision_change_does_not_promote_old_pass() {
    let mut resume = ExecutionState::default();
    resume.verification.spec_revision = 1;
    let mut test = output("shell.exec", true, "exit 0");
    test.metadata = json!({"command": "cargo test", "verification": true});
    resume.observe_tool(&test, 1, 1);
    // Progress-only anchor bump keeps the Current verifier visible
    // because the verification basis is spec_revision, not the whole
    // anchor revision.
    resume.observe_tool(&output("fs.read", true, "read auth"), 2, 2);
    assert!(
        !resume.view().verifications.is_empty(),
        "progress-only anchor change must not hide Current verification"
    );
    assert_eq!(resume.anchor_revision, 2);
    assert_eq!(resume.verification.spec_revision, 1);
    // Authority change (spec bump) hides the old PASS.
    resume.mark_spec_changed();
    resume.verification.spec_revision = 2;
    resume.anchor_revision = 2;
    assert!(resume.view().verifications.is_empty());
}

#[test]
fn thousands_of_file_observations_stay_capped() {
    let mut resume = ExecutionState::default();
    for index in 0..2000 {
        let mut row = output("fs.read", true, "read");
        row.metadata = json!({"path": format!("src/f{index}.rs"), "revision": format!("{index}")});
        resume.observe_tool(&row, 1, index);
    }
    assert_eq!(resume.checked_files.len(), MAX_RESUME_FILES);
    validate_resume(&resume).unwrap();
}

#[test]
fn patch_files_array_updates_checked_paths_without_wiping_others() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    let mut patch = output("edit.patch", true, "applied");
    patch.metadata = json!({
        "files": [
            {"path": "src/billing.rs", "revision": "bb"},
            {"path": "src/auth.rs", "revision": "aa2"}
        ]
    });
    resume.observe_tool(&patch, 1, 2);
    assert_eq!(resume.workspace_revision, 1);
    assert_eq!(resume.checked_files.len(), 2);
    let auth = resume
        .checked_files
        .iter()
        .find(|row| row.path == "src/auth.rs")
        .expect("auth stays checked");
    assert_eq!(auth.digest, "aa2");
    let billing = resume
        .checked_files
        .iter()
        .find(|row| row.path == "src/billing.rs")
        .expect("patch stamps billing");
    assert_eq!(billing.digest, "bb");
    let view = resume.view();
    assert!(
        view.checked_files
            .iter()
            .any(|row| row == "src/auth.rs@aa2")
    );
    assert!(
        view.checked_files
            .iter()
            .any(|row| row == "src/billing.rs@bb")
    );
}

#[test]
fn open_turn_projection_shows_path_revision_without_persisting() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    let mut patch = output("edit.patch", true, "applied");
    patch.metadata = json!({
        "files": [
            {"path": "src/billing.rs", "revision": "bb"},
            {"path": "src/auth.rs", "revision": "aa2"}
        ]
    });
    let mut turn = TurnFrame::new("continue");
    turn.push_tool_result(patch, None, ToolExecutionFacts::empty());
    let before = resume.clone();
    let view = resume.project_from_turn(&turn, 1, 2);
    assert_eq!(resume, before, "projection must not persist");
    assert_eq!(resume.workspace_revision, 0);
    assert_eq!(view.workspace_revision, 1);
    assert!(
        view.checked_files
            .iter()
            .any(|row| row == "src/auth.rs@aa2")
    );
    assert!(
        view.checked_files
            .iter()
            .any(|row| row == "src/billing.rs@bb")
    );
}

#[test]
fn open_turn_projection_skips_transient_results() {
    let resume = ExecutionState::default();
    let mut fetch = output("context.fetch", true, "body");
    fetch.metadata = json!({"path": "src/secret.rs", "revision": "ss"});
    let mut turn = TurnFrame::new("continue");
    turn.push_tool_result_with(
        fetch,
        None,
        ToolResultDisposition::TransientNoPersist,
        ToolExecutionFacts::empty(),
    );
    let view = resume.project_from_turn(&turn, 1, 2);
    assert!(view.is_empty());
    assert!(resume.checked_files.is_empty());
}

#[test]
fn open_turn_unknown_mutation_keeps_projected_checked_files() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    let mut ls = output("shell.exec", true, "listed");
    ls.metadata = json!({"command": "ls", "mutates_workspace": true});
    let mut turn = TurnFrame::new("continue");
    turn.push_tool_result(ls, None, ToolExecutionFacts::empty());
    let view = resume.project_from_turn(&turn, 1, 2);
    assert!(
        view.checked_files.is_empty(),
        "NeedsRevalidation must not enter Checked: {view:?}"
    );
    assert_eq!(resume.checked_files.len(), 1);
    assert_eq!(
        resume.checked_files[0].freshness,
        ResourceFreshness::Fresh,
        "projection must not persist"
    );
    let projected = resume.apply_open_turn(&turn, 1, 2);
    assert_eq!(
        projected.checked_files[0].freshness,
        ResourceFreshness::NeedsRevalidation
    );
    assert_eq!(view.workspace_revision, 1);
}

#[test]
fn dead_fields_are_ignored_on_old_checkpoints() {
    let value = json!({
        "anchor_revision": 3,
        "objective": "legacy",
        "blockers": ["x"],
        "next_actions": ["y"],
        "last_cursor": "shell.exec",
        "workspace_facts_stale": true,
        "checked_files": [],
        "verifications": [],
        "failed_commands": []
    });
    let resume: ExecutionState = serde_json::from_value(value).unwrap();
    assert_eq!(resume.anchor_revision, 3);
    assert!(resume.view().is_empty());
}

#[test]
fn legacy_failed_command_restores_fail_closed_without_typed_identity() {
    let value = json!({
        "anchor_revision": 3,
        "checked_files": [],
        "verifications": [],
        "failed_commands": [{
            "tool_name": "shell.exec",
            "target": "cargo test",
            "summary": "exit 1",
            "turn": 2
        }]
    });
    let mut resume: ExecutionState = serde_json::from_value(value).unwrap();
    assert_eq!(resume.failed_commands.len(), 1);
    assert_eq!(
        resume.failed_commands[0].domain,
        ToolFailureDomain::NonDeterministic
    );
    assert!(resume.failed_commands[0].argument_digest.is_empty());
    assert!(resume.failed_commands[0].scope_key.is_empty());
    assert!(resume.failed_commands[0].precondition.is_empty());

    let mut success = output("shell.exec", true, "exit 0");
    success.metadata = json!({"command": "cargo test"});
    resume.observe_tool_with_digest(&success, 3, 3, "new-runtime-digest");
    assert_eq!(
        resume.failed_commands.len(),
        1,
        "legacy display text must not become equivalence authority"
    );
}

pub(super) struct MapOracle(pub(super) std::collections::HashMap<String, Option<String>>);

#[async_trait::async_trait]
impl ResourceVersionOracle for MapOracle {
    async fn revision(&self, key: &str) -> agent_contracts::AgentResult<Option<String>> {
        Ok(self.0.get(key).cloned().flatten())
    }
}

#[tokio::test]
async fn unknown_shell_then_same_hash_is_fresh_again() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    let mut ls = output("shell.exec", true, "exit 0");
    ls.metadata = json!({"command": "python -c import visit_all"});
    resume.observe_tool(&ls, 1, 2);
    assert_eq!(
        resume.checked_files[0].freshness,
        ResourceFreshness::NeedsRevalidation
    );
    let mut map = std::collections::HashMap::new();
    map.insert("src/auth.rs".into(), Some("abc123".into()));
    resume
        .revalidate(&MapOracle(map), "append scratch.md")
        .await;
    assert_eq!(resume.checked_files[0].freshness, ResourceFreshness::Fresh);
    assert_eq!(resume.checked_files[0].digest, "abc123");
    assert!(!resume.verification_due_now(""));
    assert!(
        resume
            .view()
            .checked_files
            .iter()
            .any(|row| row == "src/auth.rs@abc123")
    );
}

#[tokio::test]
async fn revalidate_changed_hash_marks_verification_stale() {
    let mut resume = ExecutionState::default();
    let mut test = output("shell.exec", true, "exit 0");
    test.metadata = json!({"command": "cargo test", "verification": true});
    resume.observe_tool(&test, 1, 1);
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    assert_eq!(resume.verification.state, VerificationState::Current);
    let mut ls = output("shell.exec", true, "exit 0");
    ls.metadata = json!({"command": "python -c import visit_all"});
    resume.observe_tool(&ls, 1, 2);
    let mut map = std::collections::HashMap::new();
    map.insert("src/auth.rs".into(), Some("changed".into()));
    resume.revalidate(&MapOracle(map), "src/auth.rs").await;
    assert_eq!(resume.checked_files[0].digest, "changed");
    assert_eq!(resume.checked_files[0].freshness, ResourceFreshness::Fresh);
    assert_eq!(resume.verification.state, VerificationState::Stale);
    assert!(resume.has_unmet_obligation());
    assert!(
        !resume.verification_due_now(""),
        "obligation is not automatically due"
    );
    assert!(resume.verification_due_now("src/auth.rs"));
    assert!(resume.verification_due_now("run the tests"));
}

#[tokio::test]
async fn read_only_checkpoint_requires_a_new_workspace_identity_check() {
    let mut state = ExecutionState::default();
    state.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    assert!(!state.view().checked_files.is_empty());
    assert!(state.verifications.is_empty());
    assert!(state.carried_reads.is_empty());

    state.invalidate_validation_after_restore();
    assert!(state.view().checked_files.is_empty());
    let path = "src/auth.rs";
    state
        .revalidate(&MapOracle([(path.into(), None)].into()), path)
        .await;
    assert_eq!(state.view().missing_files, [path]);
    state.invalidate_validation_after_restore();
    assert!(state.view().missing_files.is_empty());
    state
        .revalidate(&MapOracle([(path.into(), Some("new".into()))].into()), path)
        .await;
    assert_eq!(state.view().checked_files, ["src/auth.rs@new"]);
}

#[tokio::test]
async fn revalidate_missing_path_drops_from_checked_view() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    let mut ls = output("shell.exec", true, "exit 0");
    ls.metadata = json!({"command": "python -c import visit_all"});
    resume.observe_tool(&ls, 1, 2);
    let mut map = std::collections::HashMap::new();
    map.insert("src/auth.rs".into(), None);
    resume.revalidate(&MapOracle(map), "").await;
    assert_eq!(
        resume.checked_files[0].freshness,
        ResourceFreshness::Missing
    );
    assert!(resume.view().checked_files.is_empty());
}

#[test]
fn known_write_of_a_new_file_does_not_stale_current_verification() {
    let mut resume = ExecutionState::default();
    let mut test = output("shell.exec", true, "exit 0");
    test.metadata = json!({"command": "cargo test", "verification": true});
    resume.observe_tool(&test, 1, 1);
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    assert_eq!(resume.verification.state, VerificationState::Current);
    let mut write = output("fs.write", true, "wrote");
    write.metadata = json!({"path": "src/scratch.md", "revision": "note1"});
    resume.observe_tool(&write, 1, 2);
    assert_eq!(resume.verification.state, VerificationState::Current);
    assert!(!resume.verification_due_now(""));
    assert_eq!(resume.checked_files.len(), 2);
}

#[test]
fn known_write_of_an_existing_digest_stales_verification() {
    let mut resume = ExecutionState::default();
    let mut test = output("shell.exec", true, "exit 0");
    test.metadata = json!({"command": "cargo test", "verification": true});
    resume.observe_tool(&test, 1, 1);
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    let mut write = output("fs.write", true, "wrote");
    write.metadata = json!({"path": "src/auth.rs", "revision": "zzz"});
    resume.observe_tool(&write, 1, 2);
    assert_eq!(resume.verification.state, VerificationState::Stale);
    assert!(resume.has_unmet_obligation());
    assert!(
        !resume.verification_due_now("Append to src/scratch.md"),
        "a note turn must not Prefer-verify"
    );
    assert!(resume.verification_due_now("src/auth.rs"));
    assert!(resume.verification_due_now("run the tests"));
}

#[tokio::test]
async fn unknown_after_current_pass_stales_workspace_coverage_even_when_tracked_hashes_match() {
    let mut resume = ExecutionState::default();
    let mut test = output("shell.exec", true, "exit 0");
    test.metadata = json!({"command": "cargo test", "verification": true});
    resume.observe_tool(&test, 1, 1);
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    assert_eq!(
        resume.verification.coverage,
        VerificationCoverage::Workspace
    );
    let mut py = output("shell.exec", true, "exit 0");
    py.metadata = json!({"command": "python -c import visit_all"});
    resume.observe_tool(&py, 1, 2);
    assert_eq!(resume.verification.state, VerificationState::Stale);
    assert!(resume.verification.unknown_pending);
    assert!(
        !resume.verification_due_now(""),
        "identity not known-changed"
    );
    let mut map = std::collections::HashMap::new();
    map.insert("src/auth.rs".into(), Some("abc123".into()));
    resume.revalidate(&MapOracle(map), "").await;
    assert_eq!(resume.checked_files[0].freshness, ResourceFreshness::Fresh);
    assert!(
        resume.verification.unknown_pending,
        "Workspace coverage cannot recover from tracked-file identity"
    );
    assert_eq!(resume.validity(), VerificationState::Stale);
    assert!(resume.has_unmet_obligation());
    assert!(
        !resume.verification_due_now(""),
        "obligation is not automatically due"
    );
    assert!(resume.verification_due_now("run the tests"));
    assert!(resume.verification_due_now("complete the task"));
}

#[tokio::test]
async fn unknown_after_resources_coverage_recovers_when_covered_hashes_match() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    let mut write = output("fs.write", true, "wrote");
    write.metadata = json!({"path": "src/auth.rs", "revision": "zzz"});
    resume.observe_tool(&write, 1, 2);
    let mut test = output("shell.exec", true, "exit 0");
    test.metadata = json!({"command": "cargo test", "verification": true});
    resume.observe_tool(&test, 1, 3);
    assert_eq!(
        resume.verification.coverage,
        VerificationCoverage::Resources(vec!["src/auth.rs".into()])
    );
    assert_eq!(resume.validity(), VerificationState::Current);
    let mut py = output("shell.exec", true, "exit 0");
    py.metadata = json!({"command": "python -c import visit_all"});
    resume.observe_tool(&py, 1, 4);
    assert_eq!(resume.validity(), VerificationState::Stale);
    let mut map = std::collections::HashMap::new();
    map.insert("src/auth.rs".into(), Some("zzz".into()));
    resume.revalidate(&MapOracle(map), "").await;
    assert!(!resume.verification.unknown_pending);
    assert_eq!(resume.validity(), VerificationState::Current);
    assert!(!resume.has_unmet_obligation());
    assert!(!resume.verification_due_now(""));
}

#[tokio::test]
async fn recall_after_fix_note_turn_does_not_inherit_need_verify() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    let mut edit = output("fs.write", true, "fixed");
    edit.metadata = json!({"path": "src/auth.rs", "revision": "revB"});
    resume.observe_tool(&edit, 1, 1);
    assert!(resume.has_unmet_obligation());
    assert!(
        !resume.verification_due_now("Append to src/scratch.md"),
        "notes are not due"
    );
    assert!(resume.verification_due_now("src/auth.rs"));
    let mut py = output("shell.exec", true, "exit 0");
    py.metadata = json!({"command": "python -c import visit_all"});
    resume.observe_tool(&py, 1, 1);
    assert_eq!(
        resume.checked_files[0].freshness,
        ResourceFreshness::NeedsRevalidation
    );
    let mut map = std::collections::HashMap::new();
    map.insert("src/auth.rs".into(), Some("revB".into()));
    resume.revalidate(&MapOracle(map), "fix util").await;
    assert_eq!(resume.checked_files[0].digest, "revB");
    assert_eq!(resume.checked_files[0].freshness, ResourceFreshness::Fresh);
    assert!(
        resume.has_unmet_obligation(),
        "Known edit still unmet after same-hash revalidate"
    );

    resume.on_user_turn("run the tests");
    assert!(
        resume.has_unmet_obligation(),
        "on_user_turn must not wipe the obligation"
    );
    assert!(
        !resume.verification_due_now("Append to src/scratch.md: HDMI is in drawer 3"),
        "T2 note turn must not Prefer-verify"
    );
    assert!(resume.verification_due_now("run the tests"));
    assert!(
        resume
            .view()
            .checked_files
            .iter()
            .any(|row| row == "src/auth.rs@revB")
    );
}

#[tokio::test]
async fn pending_revalidation_past_the_round_cap_is_not_checked() {
    let mut resume = ExecutionState::default();
    for index in 0..20 {
        let mut row = output("fs.read", true, "read");
        row.metadata = json!({
            "path": format!("src/f{index}.rs"),
            "revision": format!("rev{index}")
        });
        resume.observe_tool(&row, 1, index);
    }
    let mut ls = output("shell.exec", true, "listed");
    ls.metadata = json!({"command": "python -c import visit_all"});
    resume.observe_tool(&ls, 1, 20);
    assert_eq!(resume.checked_files.len(), 20);
    assert!(
        resume
            .checked_files
            .iter()
            .all(|row| row.freshness == ResourceFreshness::NeedsRevalidation)
    );
    assert!(resume.view().checked_files.is_empty());

    let mut map = std::collections::HashMap::new();
    for index in 0..20 {
        map.insert(format!("src/f{index}.rs"), Some(format!("rev{index}")));
    }
    resume.revalidate(&MapOracle(map), "").await;
    let fresh = resume
        .checked_files
        .iter()
        .filter(|row| row.freshness == ResourceFreshness::Fresh)
        .count();
    let pending = resume
        .checked_files
        .iter()
        .filter(|row| row.freshness == ResourceFreshness::NeedsRevalidation)
        .count();
    assert_eq!(fresh, MAX_REVALIDATE_PER_ROUND);
    assert_eq!(pending, 20 - MAX_REVALIDATE_PER_ROUND);
    assert_eq!(resume.view().checked_files.len(), MAX_REVALIDATE_PER_ROUND);
}

#[tokio::test]
async fn checkpoint_body_demand_gets_existing_revalidation_quota_first() {
    let mut resume = ExecutionState::default();
    for index in 0..20 {
        let mut row = output("fs.read", true, "read");
        row.metadata = json!({
            "path": format!("src/f{index}.rs"),
            "revision": format!("rev{index}")
        });
        resume.observe_tool(&row, 1, index);
    }
    let mut process = output("process.run", true, "ran");
    process.metadata = json!({"argv": "compiler"});
    resume.observe_tool(&process, 1, 21);

    let mut map = std::collections::HashMap::new();
    for index in 0..20 {
        map.insert(format!("src/f{index}.rs"), Some(format!("rev{index}")));
    }
    resume
        .revalidate_with_priority(&MapOracle(map), "", &["src/f0.rs@rev0".into()])
        .await;
    assert_eq!(
        resume
            .checked_files
            .iter()
            .find(|row| row.path == "src/f0.rs")
            .expect("priority fact")
            .freshness,
        ResourceFreshness::Fresh,
        "a checkpoint-spilled body must not lose to pure recency"
    );
    assert_eq!(
        resume
            .checked_files
            .iter()
            .filter(|row| row.freshness == ResourceFreshness::Fresh)
            .count(),
        MAX_REVALIDATE_PER_ROUND,
        "priority changes order, never expands the bounded quota"
    );
}

#[test]
fn spec_change_keeps_obligation_without_due_on_notes() {
    let mut resume = ExecutionState::default();
    let mut test = output("shell.exec", true, "exit 0");
    test.metadata = json!({"command": "cargo test", "verification": true});
    resume.observe_tool(&test, 1, 1);
    resume.mark_spec_changed();
    resume.anchor_revision = 2;
    assert_eq!(resume.verification.state, VerificationState::Stale);
    assert_eq!(resume.verification.cause, VerificationCause::SpecChanged);
    assert_eq!(
        resume.verification.coverage,
        VerificationCoverage::Workspace
    );
    assert!(resume.has_unmet_obligation());
    assert!(!resume.verification_due_now("Append to src/scratch.md"));
    assert!(resume.verification_due_now("run the tests"));
    assert!(resume.verification_due_now("complete the task"));
}

#[test]
fn nl_verify_without_obligation_is_not_due() {
    let resume = ExecutionState::default();
    assert!(ExecutionState::turn_requests_verify("run the tests"));
    assert!(ExecutionState::turn_requests_verify(
        "check that tests pass"
    ));
    assert!(!resume.verification_due_now("run the tests"));
    assert!(!resume.verification_due_now("verify that"));
}

#[test]
fn foreground_resources_are_exact_mentions_of_known_paths() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 3);
    let mut scratch = output("fs.read", true, "read scratch");
    scratch.metadata = json!({"path": "src/scratch.md", "revision": "r3"});
    resume.observe_tool(&scratch, 1, 4);
    let keys = resume.foreground_resources("Append to src/scratch.md");
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].path, "src/scratch.md");
    assert_eq!(keys[0].revision.as_deref(), Some("r3"));
    assert!(
        resume
            .foreground_resources("Append to src/scratch.md")
            .iter()
            .all(|key| key.path != "src/auth.rs")
    );
    resume.checked_files[0].freshness = ResourceFreshness::Missing;
    assert!(
        resume
            .foreground_resources("inspect src/auth.rs")
            .is_empty(),
        "Missing paths are not known resources"
    );
}

#[test]
fn foreground_resources_only_include_file_body_reads() {
    let mut resume = ExecutionState::default();

    let mut listing = output("fs.list", true, "listed");
    listing.metadata = json!({
        "path": "src",
        "revision": "listing-rev",
    });
    resume.observe_tool(&listing, 1, 1);
    assert!(
        resume.foreground_resources("inspect src").is_empty(),
        "a directory listing has a path revision but no file body"
    );
    assert_eq!(
        resume.checked_files[0].kind,
        ResourceFactKind::DirectoryListing
    );

    let mut write = output("fs.write", true, "wrote");
    write.metadata = json!({
        "path": "src/new.rs",
        "revision": "written-rev",
    });
    resume.observe_tool(&write, 1, 2);
    assert!(
        resume.foreground_resources("inspect src/new.rs").is_empty(),
        "a mutation result proves a version, not a reusable file body"
    );
    assert_eq!(
        resume
            .checked_files
            .iter()
            .find(|row| row.path == "src/new.rs")
            .expect("write fact")
            .kind,
        ResourceFactKind::Metadata
    );

    let mut read = output("fs.read", true, "read new");
    read.metadata = json!({
        "path": "src/new.rs",
        "revision": "read-rev",
    });
    resume.observe_tool(&read, 1, 3);
    let keys = resume.foreground_resources("inspect src/new.rs");
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].revision.as_deref(), Some("read-rev"));
    assert_eq!(
        resume
            .checked_files
            .iter()
            .find(|row| row.path == "src/new.rs")
            .expect("read fact")
            .kind,
        ResourceFactKind::FileBody
    );
}

// ---- Evidence Frontier / ConvergenceState----

fn pathless_command(name: &str, ok: bool, command: &str, summary: &str) -> ToolOutput {
    ToolOutput {
        call_id: "c".into(),
        tool_name: name.into(),
        ok,
        summary: summary.into(),
        model_content: summary.into(),
        artifact_ref: None,
        metadata: json!({ "command": command }),
    }
}

fn read_output(path: &str, revision: &str) -> ToolOutput {
    let mut out = output("fs.read", true, "read");
    out.metadata = json!({ "path": path, "revision": revision });
    out
}

fn git_status() -> ToolOutput {
    let mut out = output("git.status", true, "on branch main, clean");
    out.metadata = json!({});
    out
}

#[test]
fn git_status_repeat_at_same_revision_is_redundant_evidence() {
    let mut resume = ExecutionState::default();
    let first = resume.observe_tool(&git_status(), 1, 1);
    assert_eq!(
        first.delta,
        agent_contracts::FrontierDelta::EvidenceAdvanced
    );
    assert_eq!(first.actions_since_frontier_advance, 0);
    assert_eq!(resume.evidence.len(), 1);
    assert_eq!(resume.evidence[0].key, "git.status");

    let second = resume.observe_tool(&git_status(), 1, 2);
    assert_eq!(
        second.delta,
        agent_contracts::FrontierDelta::RedundantEvidence
    );
    assert_eq!(second.actions_since_frontier_advance, 1);
    // 重复不新增行，只保留原证据。
    assert_eq!(resume.evidence.len(), 1);
}

#[test]
fn targeted_directive_keeps_unrooted_novel_evidence_off_the_task_frontier() {
    let mut state = ExecutionState::default();
    state.observe_tool(&read_output("src/auth.rs", "rev-a"), 1, 1);
    state.on_user_turn("Refactor src/auth.rs without changing behavior");
    assert!(state.directive_has_rooted_evidence);

    let unrooted = RuntimeExecutionAttribution {
        host: ToolExecutionAttribution::bounded(
            ToolExecutionPurpose::Observe,
            Vec::<String>::new(),
            agent_contracts::VerificationReuse::None,
        ),
        rooted_targets: Vec::new(),
        ..Default::default()
    };
    let observation = state.observe_tool_attributed(&git_status(), 1, 2, "git-status-a", &unrooted);
    assert_eq!(
        observation.delta,
        agent_contracts::FrontierDelta::ExploratoryEvidence
    );
    assert_eq!(observation.actions_since_frontier_advance, 1);
    assert!(
        state.evidence.iter().any(|row| row.key == "git.status"),
        "unrelated evidence remains available even when it is not task progress"
    );

    state.on_user_turn("Survey the workspace broadly");
    assert!(!state.directive_has_rooted_evidence);
    let diff = output("git.diff", true, "new workspace diff");
    let observation = state.observe_tool_attributed(&diff, 1, 3, "git-diff-a", &unrooted);
    assert_eq!(
        observation.delta,
        agent_contracts::FrontierDelta::EvidenceAdvanced,
        "open-ended directives retain broad exploration semantics"
    );
}

#[test]
fn redundant_round_does_not_clear_active_failure_cluster() {
    let mut resume = ExecutionState::default();
    // 先建立已知证据，后面的同版本重读才是冗余而非新证据。
    resume.observe_tool(&git_status(), 1, 1);
    let miss_a = {
        let mut out = pathless_command("process.run", false, "protocol_tests.exe", "not found");
        out.metadata["failure_class"] = json!("command_unavailable");
        out
    };
    resume.observe_tool(&miss_a, 1, 2);
    assert_eq!(resume.failure_cluster.tried_targets.len(), 1);
    let miss_b = {
        let mut out = pathless_command("process.run", false, ".\\protocol_tests.exe", "not found");
        out.metadata["failure_class"] = json!("command_unavailable");
        out
    };
    resume.observe_tool(&miss_b, 1, 3);
    assert_eq!(resume.failure_cluster.tried_targets.len(), 2);

    // 冗余观察不清聚类：换拼写的连击不能靠一次重读洗掉。
    resume.observe_tool(&git_status(), 1, 4);
    assert_eq!(
        resume.convergence.actions_since_frontier_advance, 3,
        "redundant round adds debt without clearing it"
    );
    assert_eq!(resume.failure_cluster.tried_targets.len(), 2);

    // 真正的新证据（新文件身份）才清账。
    let fresh = resume.observe_tool(&read_output("src/other.rs", "r1"), 1, 5);
    assert_eq!(
        fresh.delta,
        agent_contracts::FrontierDelta::EvidenceAdvanced
    );
    assert_eq!(fresh.actions_since_frontier_advance, 0);
    assert!(resume.failure_cluster.tried_targets.is_empty());
}

#[test]
fn fs_read_same_digest_is_redundant_and_new_digest_advances() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&read_output("src/auth.rs", "abc123"), 1, 1);
    let repeat = resume.observe_tool(&read_output("src/auth.rs", "abc123"), 1, 2);
    assert_eq!(
        repeat.delta,
        agent_contracts::FrontierDelta::RedundantEvidence
    );

    let changed = resume.observe_tool(&read_output("src/auth.rs", "def456"), 1, 3);
    assert_eq!(
        changed.delta,
        agent_contracts::FrontierDelta::EvidenceAdvanced
    );
    assert_eq!(resume.evidence.len(), 1);
}

#[test]
fn fs_read_disjoint_windows_remain_redundant_after_an_abab_loop() {
    let mut resume = ExecutionState::default();
    let read = |start: u32, end: u32| {
        let mut out = read_output("src/auth.rs", "abc123");
        out.model_content = format!("lines {start}-{end}");
        out.metadata["start_line"] = json!(start);
        out.metadata["end_line"] = json!(end);
        out
    };

    assert_eq!(
        resume.observe_tool(&read(1, 100), 1, 1).delta,
        agent_contracts::FrontierDelta::EvidenceAdvanced
    );
    assert_eq!(
        resume.observe_tool(&read(101, 200), 1, 2).delta,
        agent_contracts::FrontierDelta::EvidenceAdvanced,
        "a previously uncovered range is new evidence"
    );
    assert_eq!(
        resume.observe_tool(&read(1, 100), 1, 3).delta,
        agent_contracts::FrontierDelta::RedundantEvidence
    );
    assert_eq!(
        resume.observe_tool(&read(101, 200), 1, 4).delta,
        agent_contracts::FrontierDelta::RedundantEvidence
    );
    assert_eq!(resume.evidence.len(), 1);
    assert_eq!(resume.evidence[0].coverage.len(), 2);
}

// ---- BR3: coverage-ledger saturation cannot prove repetition ----

/// A successful `fs.read` window of `src/auth.rs@abc123`. The model content
/// differs per interval so each disjoint window is a distinct semantic
/// observation; the production cap (`MAX_VISIBLE_BODY_WINDOWS`) is used
/// unchanged.
fn windowed_read(start: u32, end: u32) -> ToolOutput {
    windowed_read_at("abc123", start, end)
}

fn windowed_read_at(revision: &str, start: u32, end: u32) -> ToolOutput {
    let mut out = read_output("src/auth.rs", revision);
    out.model_content = format!("lines {start}-{end}");
    out.metadata["start_line"] = json!(start);
    out.metadata["end_line"] = json!(end);
    out
}

#[test]
fn feedback_cycle_interleaved_versioned_reads_keep_actionable_revisit_advice() {
    let mut state = ExecutionState::default();
    let a = windowed_read(1, 10);
    let mut b = windowed_read(1, 10);
    b.metadata["path"] = json!("src/billing.rs");
    for round in 0..4 {
        state.observe_tool_with_digest(&a, 1, round * 2 + 1, "read-a");
        state.observe_tool_with_digest(&b, 1, round * 2 + 2, "read-b");
    }
    assert!(state.stall.consecutive_no_progress < STALL_THRESHOLD);
    let warning = state.view().stall_warning.unwrap_or_default();
    assert!(warning.contains("READ REVISIT"), "{warning}");
    assert!(warning.contains("src/auth.rs") || warning.contains("src/billing.rs"));
    assert!(warning.contains("current_body_guaranteed"));
    assert!(warning.contains("a competing explanation"));
    let encoded = serde_json::to_vec(&state).unwrap();
    let restored: ExecutionState = serde_json::from_slice(&encoded).unwrap();
    super::state::validate_execution_state(&restored).unwrap();
    assert!(
        restored
            .view()
            .stall_warning
            .unwrap_or_default()
            .contains("READ REVISIT")
    );
    state.observe_tool_with_digest(&windowed_read_at("new-version", 1, 10), 1, 9, "read-a-new");
    assert!(
        !state
            .view()
            .stall_warning
            .unwrap_or_default()
            .contains("READ REVISIT")
    );
    assert_eq!(state.evidence[0].repeated_observations, 0);
}

#[test]
fn feedback_cycle_new_or_untracked_ranges_do_not_inherit_duplicate_advice() {
    let mut state = ExecutionState::default();
    fill_disjoint_windows(&mut state);
    for turn in 100..104 {
        state.observe_tool_with_digest(&windowed_read(1, 5), 1, turn, "known-range");
    }
    assert!(state.evidence[0].repeated_observations >= 3);
    let new_start = (agent_contracts::MAX_VISIBLE_BODY_WINDOWS as u32 + 1) * 10;
    state.observe_tool_with_digest(
        &windowed_read(new_start, new_start + 4),
        1,
        105,
        "untracked-range",
    );
    assert_eq!(state.evidence[0].repeated_observations, 0);
    assert!(
        !state
            .view()
            .stall_warning
            .unwrap_or_default()
            .contains("READ REVISIT")
    );
}

#[test]
fn feedback_cycle_sealed_artifact_pages_are_tracked_but_mutable_drafts_are_not() {
    let reference = format!(
        "artifact://v1/{}/process/{}",
        agent_contracts::RunId::new(),
        "a".repeat(64)
    );
    let mut artifact = output("artifact.read", true, "read original report");
    artifact.metadata = json!({});
    artifact.artifact_ref = Some(reference);
    artifact.model_content = "immutable report page".into();
    artifact.set_native_execution_facts(ToolExecutionFacts::empty().with_mutation_bound(false));
    let mut state = ExecutionState::default();
    for round in 0..4 {
        state.observe_tool_with_digest(&windowed_read(1, 5), 1, round * 2 + 1, "unrelated-read");
        state.observe_tool_with_digest(&artifact, 1, round * 2 + 2, "sealed-page-1");
    }
    let row = state
        .evidence
        .iter()
        .find(|row| row.key.starts_with("artifact.read:"))
        .unwrap();
    assert_eq!(row.repeated_observations, 3);
    assert!(
        state
            .view()
            .stall_warning
            .unwrap_or_default()
            .contains("READ REVISIT")
    );
    let mut expanded_page = artifact.clone();
    expanded_page
        .model_content
        .push_str("\npreviously omitted suffix");
    state.observe_tool_with_digest(&expanded_page, 1, 9, "sealed-page-1");
    assert_eq!(
        state.evidence[0].repeated_observations, 0,
        "a larger delivered page is new evidence even with the same sealed file digest"
    );
    let mut draft = artifact.clone();
    draft.artifact_ref = Some(format!(
        "artifact://v1/{}/process-session/draft/live",
        agent_contracts::RunId::new()
    ));
    let mut drafts = ExecutionState::default();
    for turn in 1..5 {
        drafts.observe_tool_with_digest(&draft, 1, turn, "draft-page");
    }
    assert!(drafts.evidence.is_empty());
}

/// Disjoint windows, one gap wide, so no two fills are adjacent or
/// overlapping: window `index` spans `10*index+1 ..= 10*index+5`.
fn fill_disjoint_windows(resume: &mut ExecutionState) {
    for index in 0..agent_contracts::MAX_VISIBLE_BODY_WINDOWS as u32 {
        let start = index * 10 + 1;
        let observation =
            resume.observe_tool(&windowed_read(start, start + 4), 1, index as u64 + 1);
        assert_eq!(
            observation.delta,
            agent_contracts::FrontierDelta::EvidenceAdvanced,
            "window {index} is a previously unseen range"
        );
    }
    assert_eq!(
        resume.evidence[0].coverage.len(),
        agent_contracts::MAX_VISIBLE_BODY_WINDOWS,
        "the production cap is reached without merging"
    );
}

#[test]
fn saturated_ledger_reports_untracked_novelty_not_repeated() {
    let mut resume = ExecutionState::default();
    fill_disjoint_windows(&mut resume);

    // First read past the local summary cap: the runtime cannot compare
    // what it did not retain. Honest no-progress debt, never a proven
    // repeat and never "repeated behavior" for the stall signature.
    let untracked = resume.observe_tool(&windowed_read(1001, 1005), 1, 99);
    assert_eq!(
        untracked.delta,
        agent_contracts::FrontierDelta::NoProgress,
        "untracked novelty claims neither progress nor repetition"
    );
    assert_eq!(untracked.actions_since_frontier_advance, 1);
    assert_eq!(
        resume.stall.consecutive_no_progress, 0,
        "an untracked window must not drive the stall signature"
    );
    assert!(
        !agent_contracts::visible_body_windows_cover(
            &resume.evidence[0].coverage,
            "src/auth.rs",
            Some("abc123"),
            Some(1001),
            Some(1005)
        ),
        "the ledger must not pretend to cover what it could not retain"
    );
}

#[test]
fn saturated_ledger_still_proves_known_windows_repeated() {
    let mut resume = ExecutionState::default();
    fill_disjoint_windows(&mut resume);

    // Positive control: a retained window is still exactly comparable.
    let repeat = resume.observe_tool(&windowed_read(1, 5), 1, 99);
    assert_eq!(
        repeat.delta,
        agent_contracts::FrontierDelta::RedundantEvidence
    );
    assert_eq!(
        resume.evidence[0].coverage.len(),
        agent_contracts::MAX_VISIBLE_BODY_WINDOWS
    );
}

#[test]
fn bridgeable_window_consolidates_the_saturated_ledger() {
    let mut resume = ExecutionState::default();
    fill_disjoint_windows(&mut resume);

    // (6,10) is adjacent to the retained (1,5) window: coalescing the two
    // into (1,10) keeps the covered union identical and frees no slot
    // beyond the cap, so the observation stays fully tracked.
    let bridged = resume.observe_tool(&windowed_read(6, 10), 1, 99);
    assert_eq!(
        bridged.delta,
        agent_contracts::FrontierDelta::EvidenceAdvanced,
        "an adjacent window is representable without growing the ledger"
    );
    let coverage = &resume.evidence[0].coverage;
    assert!(coverage.len() <= agent_contracts::MAX_VISIBLE_BODY_WINDOWS);
    assert!(
        agent_contracts::visible_body_windows_cover(
            coverage,
            "src/auth.rs",
            Some("abc123"),
            Some(6),
            Some(10)
        ),
        "the bridged window is covered after the merge"
    );
    assert!(
        agent_contracts::visible_body_windows_cover(
            coverage,
            "src/auth.rs",
            Some("abc123"),
            Some(1),
            Some(5)
        ),
        "coalescing preserves the covered union"
    );
    assert_eq!(resume.stall.consecutive_no_progress, 0);
}

#[test]
fn new_revision_resets_untracked_accounting() {
    let mut resume = ExecutionState::default();
    fill_disjoint_windows(&mut resume);
    let untracked = resume.observe_tool(&windowed_read(1001, 1005), 1, 99);
    assert_eq!(untracked.delta, agent_contracts::FrontierDelta::NoProgress);
    assert!(resume.convergence.untracked_observations > 0);

    // A new content revision is a different evidence identity: it replaces
    // the row, starts a fresh bounded ledger and ends the untracked
    // episode instead of inheriting its counters.
    let changed = resume.observe_tool(&windowed_read_at("def456", 1, 5), 1, 100);
    assert_eq!(
        changed.delta,
        agent_contracts::FrontierDelta::EvidenceAdvanced
    );
    assert_eq!(changed.actions_since_frontier_advance, 0);
    assert_eq!(resume.evidence[0].coverage.len(), 1);
    assert_eq!(
        resume.convergence.untracked_observations, 0,
        "a provable advance ends the untracked episode"
    );
}

#[test]
fn frontier_warning_reports_unknown_coverage_not_repetition() {
    let mut resume = ExecutionState::default();
    fill_disjoint_windows(&mut resume);
    for turn in 0..FRONTIER_ADVISORY_THRESHOLD {
        let observation = resume.observe_tool(
            &windowed_read(2001 + turn * 10, 2005 + turn * 10),
            1,
            200 + turn as u64,
        );
        assert_eq!(
            observation.delta,
            agent_contracts::FrontierDelta::NoProgress,
            "untracked windows are honest no-progress, not redundant reads"
        );
    }

    let warning = resume
        .frontier_warning()
        .expect("advisory fires at the threshold");
    assert!(
        warning.contains("coverage"),
        "the hint must express the coverage fact: {warning}"
    );
    assert!(
        !warning.contains("Re-reading known state"),
        "a first read of an untracked region is not a repetition: {warning}"
    );
    assert!(
        resume.stall_warning().is_none(),
        "untracked reads never fabricate a stall"
    );
    assert!(
        !resume
            .convergence
            .recent_deltas
            .iter()
            .any(|delta| { matches!(delta, agent_contracts::FrontierDelta::RedundantEvidence) })
    );
}

/// 审查 5.2/§7 回归：外部控制器每轮都改写它自己的反馈文件时，新内容只是
/// 知识更新。它推进知识前沿，但不得清空交付停滞，否则"又读到一份新的
/// 监控快照"会无限推后任务级停滞。
#[test]
fn externally_updated_feedback_reads_never_clear_the_delivery_stall() {
    let mut resume = ExecutionState::default();
    let mut last = None;
    for round in 0..(DELIVERY_ADVISORY_THRESHOLD as u64 + 1) {
        let mut read = read_output("runtime-feedback/latest.json", &format!("batch-{round}"));
        read.model_content = format!("{{\"batch\":{round},\"elapsed\":{round}}}");
        let observation = resume.observe_tool(&read, 1, round + 1);
        assert_eq!(
            observation.delta,
            FrontierDelta::EvidenceAdvanced,
            "round {round}: a changed feedback body is new knowledge"
        );
        assert_eq!(
            observation.actions_since_frontier_advance, 0,
            "round {round}: the knowledge frontier did advance"
        );
        last = Some(observation);
    }
    let last = last.expect("at least one observation");
    assert!(
        last.actions_since_delivery_advance >= DELIVERY_ADVISORY_THRESHOLD,
        "reading an updated feedback file is not artifact or acceptance progress: {last:?}"
    );
    let warning = resume
        .delivery_warning()
        .expect("the task-level stall must not be deferred by heartbeats");
    assert!(warning.contains("EXECUTION ACTIVITY"), "{warning}");
    assert!(warning.contains("feedback"), "{warning}");
    assert_eq!(
        resume.view().delivery_warning.as_deref(),
        Some(warning.as_str()),
        "the model-visible projection carries the delivery signal"
    );
    assert!(
        resume.frontier_warning().is_none(),
        "knowledge keeps advancing, so the frontier hint stays quiet"
    );
    assert!(
        resume.stall_warning().is_none(),
        "new knowledge is not a repeated-failure stall"
    );
}

/// 交付停滞只被真正的产物变更解除。
#[test]
fn artifact_change_clears_the_delivery_stall() {
    let mut resume = ExecutionState::default();
    for round in 0..(DELIVERY_ADVISORY_THRESHOLD as u64 + 1) {
        let mut read = read_output("runtime-feedback/latest.json", &format!("batch-{round}"));
        read.model_content = format!("{{\"batch\":{round}}}");
        resume.observe_tool(&read, 1, round + 1);
    }
    assert!(resume.delivery_warning().is_some());
    let mut edit = output("edit.replace", true, "edited");
    edit.metadata = json!({ "path": "app/live_backup.py", "revision": "after1" });
    let observation = resume.observe_tool(&edit, 1, 40);
    assert_eq!(observation.delta, FrontierDelta::ObservedWorldChange);
    assert_eq!(
        observation.actions_since_delivery_advance, 0,
        "an accepted artifact change is delivery progress"
    );
    assert!(resume.delivery_warning().is_none());
}

/// 通过的验证是验收证据，同样解除交付停滞。
#[test]
fn passing_verification_clears_the_delivery_stall() {
    let mut resume = ExecutionState::default();
    for round in 0..(DELIVERY_ADVISORY_THRESHOLD as u64 + 1) {
        let mut read = read_output("runtime-feedback/latest.json", &format!("batch-{round}"));
        read.model_content = format!("{{\"batch\":{round}}}");
        resume.observe_tool(&read, 1, round + 1);
    }
    assert!(resume.delivery_warning().is_some());
    let mut verify = output("process.run", true, "cargo test -p app: pass");
    verify.metadata = json!({ "path": "app/live_backup.py", "revision": "rev-9" });
    let trusted = RuntimeExecutionAttribution {
        host: ToolExecutionAttribution::bounded(
            ToolExecutionPurpose::Verify,
            ["app/live_backup.py".into()],
            VerificationReuse::TaskScoped,
        ),
        rooted_targets: vec!["app/live_backup.py".into()],
        ..Default::default()
    };
    let observation = resume.observe_tool_attributed(&verify, 1, 60, "trusted-verify", &trusted);
    assert_eq!(
        observation.actions_since_delivery_advance, 0,
        "a passing verification is acceptance evidence"
    );
    assert!(resume.delivery_warning().is_none());
}

/// 未知足迹既不算交付推进，也不冒充重复行为。
#[test]
fn unknown_footprint_neither_delivers_nor_fabricates_repetition() {
    let mut resume = ExecutionState::default();
    for round in 0..(DELIVERY_ADVISORY_THRESHOLD as u64 + 1) {
        let mut read = read_output("runtime-feedback/latest.json", &format!("batch-{round}"));
        read.model_content = format!("{{\"batch\":{round}}}");
        resume.observe_tool(&read, 1, round + 1);
    }
    let before = resume.convergence.actions_since_delivery_advance;
    let observation = resume.observe_tool(
        &pathless_command("process.run", true, "cargo build", "compiled"),
        1,
        80,
    );
    assert_eq!(observation.delta, FrontierDelta::WorldInvalidatedUnknown);
    assert!(
        observation.actions_since_delivery_advance > before,
        "an unprovable footprint is not delivery progress"
    );
    assert!(resume.delivery_warning().is_some());
}

#[test]
fn known_edit_advances_world_and_invalidates_revision_bound_evidence() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&git_status(), 1, 1);
    let edit = {
        let mut out = output("edit.replace", true, "edited");
        out.metadata = json!({ "path": "src/auth.rs", "revision": "after1" });
        out
    };
    let observation = resume.observe_tool(&edit, 1, 2);
    assert_eq!(
        observation.delta,
        agent_contracts::FrontierDelta::ObservedWorldChange
    );
    assert_eq!(observation.invalidated, 1, "git.status@rev0 expired");
    assert_eq!(resume.evidence.len(), 1);
    assert!(!resume.evidence[0].current, "expired row must not project");
    assert!(resume.view().operational_evidence.is_empty());
    assert_eq!(observation.actions_since_frontier_advance, 0);
}

#[test]
fn unknown_footprint_never_claims_progress_but_accumulates_debt() {
    let mut resume = ExecutionState::default();
    let first = resume.observe_tool(
        &pathless_command("process.run", true, "cargo build", "compiled"),
        1,
        1,
    );
    assert_eq!(
        first.delta,
        agent_contracts::FrontierDelta::WorldInvalidatedUnknown,
        "unknown footprint never claims provable progress"
    );
    assert_eq!(first.actions_since_frontier_advance, 1);

    let second = resume.observe_tool(
        &pathless_command("process.run", true, "cargo build", "compiled"),
        1,
        2,
    );
    // 每个未知足迹轮都推进世界时钟，重复命令构不成"同版本重复"；
    // 债务持续累计，advisory 阈值负责软性压制。
    assert_eq!(
        second.delta,
        agent_contracts::FrontierDelta::WorldInvalidatedUnknown
    );
    assert_eq!(second.actions_since_frontier_advance, 2);
}

#[test]
fn frontier_advisory_fires_after_threshold_and_view_rows_are_typed() {
    let mut resume = ExecutionState::default();
    for turn in 1..6 {
        resume.observe_tool(&git_status(), 1, turn);
    }
    assert_eq!(
        resume.convergence.actions_since_frontier_advance, 4,
        "first observation advanced; four repeats since"
    );
    assert!(resume.frontier_warning().is_none());
    resume.observe_tool(&git_status(), 1, 6);
    let warning = resume.frontier_warning().expect("advisory at threshold");
    assert!(warning.starts_with("EXECUTION FRONTIER UNCHANGED"));
    assert!(warning.contains("recent deltas"));

    let view = resume.view();
    assert_eq!(view.operational_evidence.len(), 1);
    assert!(
        view.operational_evidence[0].starts_with("git.status: on branch main, clean @ world=0"),
        "typed row only, got {}",
        view.operational_evidence[0]
    );
    assert_eq!(view.frontier_warning.as_deref(), Some(warning.as_str()));
}

#[test]
fn evidence_vec_and_delta_ring_stay_bounded() {
    let mut resume = ExecutionState::default();
    for index in 0..24 {
        resume.observe_tool(&read_output(&format!("src/f{index}.rs"), "r"), 1, index + 1);
    }
    assert_eq!(resume.evidence.len(), 16);
    assert_eq!(resume.convergence.recent_deltas.len(), 8);
}

#[test]
fn repeated_identical_verification_pass_is_redundant_not_progress() {
    let mut resume = ExecutionState::default();
    let verify = || {
        let mut out = output("shell.exec", true, "tests passed");
        out.metadata = json!({ "command": "cargo test", "verification": true });
        out
    };
    let first = resume.observe_tool(&verify(), 1, 1);
    assert_eq!(
        first.delta,
        agent_contracts::FrontierDelta::EvidenceAdvanced
    );
    let second = resume.observe_tool(&verify(), 1, 2);
    assert_eq!(
        second.delta,
        agent_contracts::FrontierDelta::RedundantEvidence
    );
}

// ---- Obligation ledger + execution evidence（第二轮评审）----

fn missing_program(argv0: &str, fingerprint: &str) -> ToolOutput {
    missing_program_in_scope(argv0, "scope-a", fingerprint)
}

fn missing_program_in_scope(argv0: &str, scope: &str, fingerprint: &str) -> ToolOutput {
    let mut out = pathless_command("process.run", false, argv0, "program not found");
    out.metadata = json!({
        // 与真实 process.run 一致：argv 是 join 过的字符串；resolver
        // 在 preflight 统一盖章 scope 与 epoch 指纹。
        "argv": argv0,
        "cwd": ".",
        "resolution_scope_key": scope,
        "resolution_fingerprint": fingerprint,
        "failure_class": "path_not_found",
    });
    out
}

/// 成功的命令运行同样携带解析身份（matched-success 的依据）。
fn resolved_command(argv0: &str, scope: &str, fingerprint: &str) -> ToolOutput {
    let mut out = pathless_command("process.run", true, argv0, "ran");
    out.metadata = json!({
        "argv": argv0,
        "cwd": ".",
        "resolution_scope_key": scope,
        "resolution_fingerprint": fingerprint,
    });
    out
}

#[test]
fn obligation_source_tools_track_live_rows_only() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&missing_program("prog_a", "fp-1"), 1, 1);
    assert_eq!(resume.obligations.len(), 1);
    assert_eq!(resume.obligations[0].source_tool_name, "process.run");
    assert_eq!(resume.obligation_source_tools(), vec!["process.run"]);

    // A fingerprint-matched success resolves the row and releases its
    // provenance by construction — no separate lease bookkeeping exists.
    resume.observe_tool(&resolved_command("prog_a", "scope-a", "fp-1"), 1, 2);
    assert!(resume.obligations.is_empty());
    assert!(resume.obligation_source_tools().is_empty());
}

#[test]
fn executable_obligation_opens_and_survives_unrelated_progress() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&missing_program("prog_a", "fp-1"), 1, 1);
    assert_eq!(resume.obligations.len(), 1);
    assert_eq!(resume.obligations[0].attempts, 1);

    // 无关进展 #1：新文件证据。全局债务清零，义务纹丝不动。
    resume.observe_tool(&read_output("src/new.rs", "r1"), 1, 2);
    // 无关进展 #2：已知 mutation 推进世界。
    let mut edit = output("edit.replace", true, "edited other");
    edit.metadata = json!({ "path": "src/other.rs", "revision": "v2" });
    resume.observe_tool(&edit, 1, 3);

    assert_eq!(
        resume.obligations.len(),
        1,
        "unrelated progress must not resolve a blocker"
    );
    assert_eq!(
        resume.convergence.actions_since_frontier_advance, 0,
        "global debt still resets on real advances"
    );
    let view = resume.view();
    assert_eq!(view.unresolved_blockers.len(), 1);
    assert!(view.unresolved_blockers[0].contains("executable_resolution"));
}

#[test]
fn same_fingerprint_accumulates_and_new_fingerprint_advances_the_epoch() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&missing_program("prog_a", "fp-1"), 1, 1);
    resume.observe_tool(&missing_program("prog_b", "fp-1"), 1, 2);
    assert_eq!(resume.obligations[0].attempts, 2);
    assert_eq!(resume.obligations[0].total_attempts, 2);
    assert_eq!(resume.obligations[0].tried_targets.len(), 2);

    // 前置变化（build 完成 / PATH 改变）→ epoch 推进，血统与累计
    // 账目保持：Runtime 不忘掉这个方向已经浪费过两次。
    resume.observe_tool(&missing_program("prog_c", "fp-2"), 1, 3);
    assert_eq!(resume.obligations.len(), 1);
    assert_eq!(resume.obligations[0].precondition, "fp-2");
    assert_eq!(resume.obligations[0].epoch, 2);
    assert_eq!(resume.obligations[0].attempts, 1);
    assert_eq!(resume.obligations[0].total_attempts, 3);
}

#[test]
fn only_candidate_family_matched_success_resolves_the_executable_obligation() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&missing_program("app.exe", "fp-1"), 1, 1);
    assert!(!resume.obligations.is_empty());
    assert_eq!(resume.failed_commands.len(), 1);
    assert_eq!(
        resume.failed_commands[0].domain,
        ToolFailureDomain::ExecutableResolution
    );
    assert_eq!(resume.failed_commands[0].scope_key, "scope-a");
    assert_eq!(resume.failed_commands[0].precondition, "fp-1");

    // Another program's successful launch is a different candidate family
    // and cannot clear app.exe, even if the broader resolver world changed.
    resume.observe_tool(&resolved_command("rustc", "scope-b", "fp-2"), 1, 2);
    assert_eq!(
        resume.obligations.len(),
        1,
        "another program launch is not resolution"
    );
    assert_eq!(resume.failed_commands.len(), 1);

    // 另一个 scope 的成功与本 blocker 无关。
    resume.observe_tool(&resolved_command("other.exe", "scope-b", "fp-2"), 1, 3);
    assert_eq!(resume.obligations.len(), 1);
    assert_eq!(resume.failed_commands.len(), 1);

    // Installing app.exe moves the fingerprint, but a successful launch in
    // the exact app.exe candidate-family scope proves the blocker resolved.
    let resolved = resume.observe_tool(&resolved_command("app.exe", "scope-a", "fp-2"), 1, 4);
    assert!(
        resume.obligations.is_empty(),
        "a candidate-family-matched launch proves resolution works now"
    );
    assert!(resume.failed_commands.is_empty());
    assert!(resolved.obligation_events.iter().any(|event| {
        event.kind == agent_contracts::ObligationEventKind::Resolved
            && event.domain == ToolFailureDomain::ExecutableResolution
            && event.total_attempts == 1
    }));
}

#[test]
fn exact_candidate_family_success_resolves_after_install_epoch_change() {
    let mut resume = ExecutionState::default();
    resume.observe_tool_with_digest(
        &missing_program("app.exe", "fp-1"),
        1,
        1,
        "argument-digest-a",
    );

    // Installation changes the resolver precondition. The same candidate
    // family's successful launch is stronger evidence than that change and
    // resolves both blocker projections immediately.
    resume.observe_tool_with_digest(
        &resolved_command("app.exe", "scope-a", "fp-2"),
        1,
        2,
        "argument-digest-a",
    );
    assert!(resume.obligations.is_empty());
    assert!(resume.failed_commands.is_empty());
}

#[test]
fn executable_resolution_requires_the_exact_program_candidate_family() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(
        &missing_program_in_scope("foo", "scope-foo", "fp-before"),
        1,
        1,
    );

    resume.observe_tool(&resolved_command("bar", "scope-bar", "fp-after"), 1, 2);
    assert_eq!(resume.obligations.len(), 1, "bar cannot resolve foo");
    assert_eq!(resume.failed_commands.len(), 1, "bar cannot clear foo");

    resume.observe_tool(&resolved_command("foo", "scope-foo", "fp-after"), 1, 3);
    assert!(
        resume.obligations.is_empty(),
        "the real foo launch resolves foo"
    );
    assert!(
        resume.failed_commands.is_empty(),
        "both projections resolve together"
    );
}

#[test]
fn saturated_failure_working_set_keeps_the_current_incident_and_overflow_debt() {
    let mut resume = ExecutionState::default();
    let mut old = output("process.run", false, "old diagnostic failed");
    old.metadata = json!({"failure_class":"process_exit"});
    for index in 0..MAX_RESUME_FAILURES {
        resume.observe_tool_with_digest(&old, 1, index as u64, &format!("old-{index}"));
    }
    // A long-lived repeated diagnostic must not hide a new argument failure.
    for turn in 32..36 {
        resume.observe_tool_with_digest(&old, 1, turn, "old-0");
    }
    let mut current = output("process.run", false, "missing required argv");
    current.metadata = json!({"failure_class":"schema_mismatch", "executed":false});
    resume.observe_tool_with_digest(&current, 1, 36, "current-read");

    assert_eq!(resume.failed_commands.len(), MAX_RESUME_FAILURES);
    assert!(
        resume.failed_commands.iter().any(|row| {
            row.argument_digest == "current-read"
                && row.failure_class == Some(ToolFailureClass::SchemaMismatch)
        }),
        "the current refusal must remain actionable after saturation"
    );
    assert_eq!(resume.failure_overflow.omitted_failed_commands, 1);
    assert_eq!(
        resume.unresolved_failed_command_count(),
        MAX_RESUME_FAILURES + 1
    );
    assert!(!resume.execution_ready());

    let warning = resume.delivery_warning().unwrap();
    let advice: serde_json::Value = serde_json::from_str(warning.lines().last().unwrap()).unwrap();
    let rows = advice["execution_recovery_advice"]["unresolved_conditions"]
        .as_array()
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["tool"], "process.run");
    assert_eq!(
        rows[0]["retry_condition"],
        "correct_arguments_from_tool_constraints"
    );
    assert_eq!(
        rows[1]["attempts"], 5,
        "keep repeated-condition advice alongside the latest failure"
    );

    let restored: ExecutionState =
        serde_json::from_value(serde_json::to_value(&resume).unwrap()).unwrap();
    assert!(super::state::validate_execution_state(&restored).is_ok());
    assert_eq!(
        restored.unresolved_failed_command_count(),
        MAX_RESUME_FAILURES + 1
    );
    assert!(
        !restored.execution_ready(),
        "serialization cannot waive omitted failures"
    );
}

#[test]
fn unresolved_failure_overflow_survives_directives_and_stays_fail_closed() {
    let mut resume = ExecutionState::default();
    let mut overflow_event = None;
    for index in 0..=MAX_OBLIGATIONS {
        let path = format!("src/missing-{index}.rs");
        let observation =
            resume.observe_tool(&failed_read(&path, "path_not_found"), 1, index as u64);
        overflow_event = observation
            .obligation_events
            .into_iter()
            .find(|event| event.kind == agent_contracts::ObligationEventKind::Overflowed)
            .or(overflow_event);
    }

    assert_eq!(resume.obligations.len(), MAX_OBLIGATIONS);
    assert_eq!(resume.failed_commands.len(), MAX_RESUME_FAILURES);
    assert_eq!(resume.failure_overflow.omitted_obligations, 1);
    assert_eq!(resume.failure_overflow.omitted_failed_commands, 1);
    assert_eq!(resume.open_obligation_count(), MAX_OBLIGATIONS + 1);
    assert_eq!(
        resume.unresolved_failed_command_count(),
        MAX_RESUME_FAILURES + 1
    );
    assert!(
        !resume.execution_ready(),
        "overflow debt must block completion"
    );
    assert_eq!(
        overflow_event.expect("overflow transition").scope_digest,
        format!("src/missing-{MAX_OBLIGATIONS}.rs")
    );
    assert!(
        resume
            .view()
            .unresolved_blockers
            .iter()
            .any(|warning| warning.contains("BLOCKER OVERFLOW"))
    );

    // Obligations retain the first identities while the incident working
    // set retains the newest. Observe the union: exact checks can retire
    // both hot sets, but cannot guess or waive their omitted debt.
    for index in 0..=MAX_OBLIGATIONS {
        resume.observe_tool(
            &read_output(&format!("src/missing-{index}.rs"), "now-present"),
            1,
            20 + index as u64,
        );
    }
    assert!(resume.obligations.is_empty());
    assert!(resume.failed_commands.is_empty());
    assert_eq!(resume.open_obligation_count(), 1);
    assert!(resume.has_failures());

    // Neither TaskContinuation nor an ordinary incremental user directive is
    // a waiver. The old opaque debt stays bound to its opening epoch and
    // continues to block; only operator override/new-task authority can
    // leave it behind.
    resume.on_user_turn("continue the same task with one more requirement");
    assert_eq!(resume.directive_revision, 1);
    assert_eq!(resume.failure_overflow.directive_revision, 0);
    assert_eq!(resume.open_obligation_count(), 1);
    assert!(resume.has_failures());
    assert!(super::state::validate_execution_state(&resume).is_ok());

    let fresh_task = ExecutionState::default();
    assert_eq!(
        fresh_task.failure_overflow,
        UnresolvedFailureOverflow::default()
    );
    assert_eq!(fresh_task.open_obligation_count(), 0);
}

#[test]
fn typed_resolution_preserves_an_unrelated_failure_domain() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&missing_program("app.exe", "fp-1"), 1, 1);
    resume.observe_tool(&failed_read("src/missing.rs", "path_not_found"), 1, 2);
    assert_eq!(resume.failed_commands.len(), 2);
    assert_eq!(resume.obligations.len(), 2);

    resume.observe_tool(&resolved_command("app.exe", "scope-a", "fp-1"), 1, 3);

    assert_eq!(resume.failed_commands.len(), 1);
    assert_eq!(
        resume.failed_commands[0].domain,
        ToolFailureDomain::ResourcePath
    );
    assert_eq!(resume.failed_commands[0].scope_key, "src/missing.rs");
    assert_eq!(resume.obligations.len(), 1);
    assert_eq!(
        resume.obligations[0].domain,
        ToolFailureDomain::ResourcePath
    );
    assert_eq!(resume.obligations[0].scope_key, "src/missing.rs");
}

#[test]
fn a_new_failure_cannot_resolve_itself_from_a_cached_resource_fact() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&read_output("src/unstable.rs", "r1"), 1, 1);

    // The old fact may be stale in reality. The current failed observation
    // is an attempt in this lineage, not proof that its own blocker vanished.
    resume.observe_tool(&failed_read("src/unstable.rs", "path_not_found"), 1, 2);
    assert_eq!(resume.obligations.len(), 1);
    assert_eq!(resume.failed_commands.len(), 1);

    // Nor may a later unrelated success reinterpret that cached pre-failure
    // fact as a new observation of the missing path.
    resume.observe_tool(&read_output("src/other.rs", "other-r1"), 1, 3);
    assert_eq!(resume.obligations.len(), 1);
    assert_eq!(resume.failed_commands.len(), 1);

    resume.observe_tool(&read_output("src/unstable.rs", "r2"), 1, 4);
    assert!(resume.obligations.is_empty());
    assert!(resume.failed_commands.is_empty());
}

#[test]
fn project_marker_blocker_uses_the_typed_marker_not_command_text() {
    let mut resume = ExecutionState::default();
    let mut missing = output("shell.exec", false, "manifest missing");
    missing.metadata = json!({
        "command": "cargo test --workspace",
        "missing_marker": "Cargo.toml",
        "failure_class": "missing_project_marker",
    });
    resume.observe_tool(&missing, 1, 1);
    assert_eq!(resume.obligations.len(), 1);
    assert_eq!(
        resume.obligations[0].domain,
        ToolFailureDomain::ProjectMarker
    );
    assert_eq!(resume.obligations[0].scope_key, "Cargo.toml");
    assert_eq!(resume.failed_commands[0].scope_key, "Cargo.toml");
    assert_ne!(
        resume.failed_commands[0].scope_key, resume.failed_commands[0].target,
        "display command text is not blocker equivalence authority"
    );

    let mut created = output("fs.write", true, "created manifest");
    created.metadata = json!({"path": "Cargo.toml", "revision": "manifest-v1"});
    resume.observe_tool(&created, 1, 2);
    assert!(resume.obligations.is_empty());
    assert!(resume.failed_commands.is_empty());

    // External creation is equally provable through a current exact read;
    // no Runtime mutation is required to retire the missing-marker fact.
    resume.observe_tool(&missing, 1, 3);
    resume.observe_tool(&read_output("Cargo.toml", "manifest-v2"), 1, 4);
    assert!(resume.obligations.is_empty());
    assert!(resume.failed_commands.is_empty());
}

#[test]
fn edit_target_obligation_resolves_only_at_new_digest() {
    let mut resume = ExecutionState::default();
    let refusal = {
        let mut out = output("edit.replace", false, "stale");
        out.metadata = json!({
            "path": "src/auth.rs",
            "revision": "rOLD",
            "failure_class": "stale_revision",
        });
        out
    };
    resume.observe_tool(&refusal, 1, 1);
    assert_eq!(resume.obligations.len(), 1);
    assert_eq!(resume.obligations[0].precondition, "src/auth.rs@rOLD");

    // 同一文件以旧 digest 变 Fresh：blocker 未变，不清账。
    resume.observe_tool(&read_output("src/auth.rs", "rOLD"), 1, 2);
    assert_eq!(resume.obligations.len(), 1);

    // 文件移动到新身份可以解除。
    resume.observe_tool(&read_output("src/auth.rs", "rNEW"), 1, 3);
    assert!(resume.obligations.is_empty());
}

#[test]
fn refused_edit_followup_survives_same_version_reads_but_actual_write_retires_it() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&refused_edit("src/auth.rs", "rOLD", "no_exact_match"), 1, 1);
    assert!(
        resume.obligations.is_empty(),
        "advisory is not completion debt"
    );
    assert_eq!(resume.decision_state.unapplied_edits.len(), 1);
    for round in 2..18 {
        resume.observe_tool(&read_output("src/auth.rs", "rOLD"), 1, round);
    }
    assert_eq!(resume.decision_state.unapplied_edits[0].observed_round, 1);
    assert_eq!(
        resume.decision_state.last_result.as_ref().unwrap().tool,
        "fs.read"
    );
    let restored: ExecutionState =
        serde_json::from_value(serde_json::to_value(&resume).unwrap()).unwrap();
    assert_eq!(restored.decision_state, resume.decision_state);
    resume.observe_tool(&write_of("src/auth.rs", "rNEW"), 1, 18);
    assert!(resume.decision_state.unapplied_edits.is_empty());
    assert!(resume.obligations.is_empty());
}

#[test]
fn changed_edit_refusal_advances_lineage_instead_of_erasing_history() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&refused_edit("src/auth.rs", "rOLD", "stale_revision"), 1, 1);
    resume.observe_tool(
        &refused_edit("src/auth.rs", "rCURRENT", "stale_revision"),
        1,
        2,
    );

    assert_eq!(resume.obligations.len(), 1);
    assert_eq!(resume.obligations[0].epoch, 2);
    assert_eq!(resume.obligations[0].attempts, 1);
    assert_eq!(resume.obligations[0].total_attempts, 2);
    assert_eq!(resume.obligations[0].precondition, "src/auth.rs@rCURRENT");
    assert_eq!(resume.failed_commands.len(), 1);
    assert_eq!(
        resume.failed_commands[0].precondition,
        "src/auth.rs@rCURRENT"
    );
}

#[test]
fn trusted_verification_resolves_only_its_rooted_edit_blocker() {
    let mut state = ExecutionState::default();
    let mut auth_refusal = output("edit.replace", false, "stale auth");
    auth_refusal.metadata = json!({
        "path": "src/auth.rs",
        "revision": "rCURRENT",
        "failure_class": "stale_revision",
    });
    let mut billing_refusal = output("edit.replace", false, "stale billing");
    billing_refusal.metadata = json!({
        "path": "src/billing.rs",
        "revision": "rCURRENT",
        "failure_class": "stale_revision",
    });
    state.observe_tool(&auth_refusal, 1, 1);
    state.observe_tool(&billing_refusal, 1, 2);
    assert_eq!(state.obligations.len(), 2);
    assert_eq!(state.failed_commands.len(), 2);

    // Provider/plugin metadata cannot retire a blocker by declaring itself
    // a verifier. The authority must come from trusted pre-dispatch facts.
    let mut verify = output("verify.run", true, "tests passed");
    verify.metadata = json!({"verification": true});
    state.observe_tool(&verify, 1, 3);
    assert_eq!(
        state.obligations.len(),
        2,
        "legacy producer metadata may record evidence but cannot retire an obligation"
    );
    state.observe_tool_attributed(
        &verify,
        1,
        4,
        "untrusted-verify",
        &RuntimeExecutionAttribution::default(),
    );
    assert_eq!(state.obligations.len(), 2);

    let trusted = RuntimeExecutionAttribution {
        host: ToolExecutionAttribution::bounded(
            ToolExecutionPurpose::Verify,
            ["src/auth.rs".into()],
            VerificationReuse::TaskScoped,
        ),
        rooted_targets: vec!["src/auth.rs".into()],
        ..Default::default()
    };
    let observation = state.observe_tool_attributed(&verify, 1, 5, "trusted-verify", &trusted);
    assert_eq!(state.obligations.len(), 1);
    assert_eq!(state.obligations[0].scope_key, "src/billing.rs");
    assert_eq!(state.failed_commands.len(), 1);
    assert_eq!(state.failed_commands[0].scope_key, "src/billing.rs");
    assert!(observation.obligation_events.iter().any(|event| {
        event.kind == agent_contracts::ObligationEventKind::Resolved
            && event.domain == ToolFailureDomain::EditTarget
    }));
}

#[test]
fn stale_resource_evidence_is_hidden_but_keeps_bounded_fingerprint() {
    // 的原始 bug 场景：edit 之后 Resource 行不得残留 AAA。
    let mut resume = ExecutionState::default();
    resume.observe_tool(&read_output("src/foo.rs", "AAA"), 1, 1);
    assert_eq!(resume.view().operational_evidence.len(), 1);
    let mut edit = output("edit.replace", true, "edited");
    edit.metadata = json!({ "path": "src/foo.rs", "revision": "BBB" });
    resume.observe_tool(&edit, 1, 2);
    assert!(
        resume.view().operational_evidence.is_empty(),
        "evidence for a changed file must not render"
    );
    let dormant = resume
        .evidence
        .iter()
        .find(|row| {
            row.validity
                == agent_contracts::EvidenceValidity::Resource {
                    path: "src/foo.rs".into(),
                    digest: "AAA".into(),
                }
        })
        .expect("bounded semantic fingerprint remains available");
    assert!(!dormant.current, "stale evidence must never project");
}

#[test]
fn identical_read_after_unknown_reconfirms_without_advancing_frontier() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&read_output("src/auth.rs", "r1"), 1, 1);
    let unknown = resume.observe_tool(
        &pathless_command("process.run", true, "rustc --test", "compiled"),
        1,
        2,
    );
    assert_eq!(unknown.invalidated, 1);
    assert!(!resume.evidence[0].current);

    let reconfirmed = resume.observe_tool(&read_output("src/auth.rs", "r1"), 1, 3);
    assert_eq!(
        reconfirmed.delta,
        agent_contracts::FrontierDelta::EvidenceReconfirmed
    );
    assert_eq!(reconfirmed.actions_since_frontier_advance, 2);
    assert!(resume.evidence[0].current);
    assert_eq!(resume.evidence.len(), 1);
}

#[test]
fn restore_rejects_oversized_frontier_fields() {
    use super::state::validate_execution_state;
    let mut state = ExecutionState::default();
    for index in 0..20 {
        state.evidence.push(agent_contracts::ExecutionEvidence {
            key: format!("fs.read:f{index}.rs"),
            outcome: "ok".into(),
            observed_world_revision: 1,
            validity: agent_contracts::EvidenceValidity::WorkspaceRevision(1),
            argument_digest: String::new(),
            outcome_digest: String::new(),
            repeated_observations: 0,
            current: true,
            turn: 1,
            evidence_ref: None,
            coverage: Vec::new(),
        });
    }
    assert!(validate_execution_state(&state).is_err());

    let mut long_key = ExecutionState::default();
    long_key.evidence.push(agent_contracts::ExecutionEvidence {
        key: "k".repeat(MAX_TASK_ANCHOR_ITEM_CHARS + 1),
        outcome: "ok".into(),
        observed_world_revision: 1,
        validity: agent_contracts::EvidenceValidity::WorkspaceRevision(1),
        argument_digest: String::new(),
        outcome_digest: String::new(),
        repeated_observations: 0,
        current: true,
        turn: 1,
        evidence_ref: None,
        coverage: Vec::new(),
    });
    assert!(validate_execution_state(&long_key).is_err());

    let mut coverage_overflow = ExecutionState::default();
    coverage_overflow
        .evidence
        .push(agent_contracts::ExecutionEvidence {
            key: "fs.read:src/auth.rs".into(),
            outcome: "ok".into(),
            observed_world_revision: 1,
            validity: agent_contracts::EvidenceValidity::Resource {
                path: "src/auth.rs".into(),
                digest: "rev-1".into(),
            },
            argument_digest: String::new(),
            outcome_digest: String::new(),
            repeated_observations: 0,
            current: true,
            turn: 1,
            evidence_ref: None,
            coverage: (0..=agent_contracts::MAX_VISIBLE_BODY_WINDOWS)
                .map(|index| agent_contracts::FileBodyWindow {
                    path: "src/auth.rs".into(),
                    revision: Some("rev-1".into()),
                    start_line: Some(index as u32 + 1),
                    end_line: Some(index as u32 + 1),
                    covers_file: false,
                    complete: true,
                })
                .collect(),
        });
    assert!(validate_execution_state(&coverage_overflow).is_err());

    let mut negative_overflow = ExecutionState::default();
    for index in 0..=MAX_NEGATIVE_FACTS {
        negative_overflow
            .negative_facts
            .push(NegativeExecutionFact {
                tool_name: "fs.read".into(),
                target: format!("src/guess-{index}.rs"),
                argument_digest: format!("arg-{index}"),
                failure: agent_contracts::ToolFailureClass::PathNotFound,
                workspace_revision: 0,
                turn: 1,
            });
    }
    assert!(validate_execution_state(&negative_overflow).is_err());

    let mut source_overflow = ExecutionState::default();
    for index in 0..=MAX_VERIFICATION_SOURCES {
        source_overflow
            .verification_sources
            .push(VerificationSourceLease {
                tool_name: format!("verify.{index}"),
                argument_digest: format!("arg-{index}"),
                anchor_revision: 1,
            });
    }
    assert!(validate_execution_state(&source_overflow).is_err());

    let mut valid_failure_overflow = ExecutionState {
        directive_revision: 7,
        failure_overflow: UnresolvedFailureOverflow {
            directive_revision: 7,
            omitted_obligations: 2,
            omitted_failed_commands: 3,
        },
        ..ExecutionState::default()
    };
    assert!(validate_execution_state(&valid_failure_overflow).is_ok());
    valid_failure_overflow.failure_overflow.directive_revision = 6;
    assert!(
        validate_execution_state(&valid_failure_overflow).is_ok(),
        "overflow debt remains valid across later directives"
    );
    valid_failure_overflow.failure_overflow.directive_revision = 8;
    assert!(
        validate_execution_state(&valid_failure_overflow).is_err(),
        "an overflow sentinel cannot claim a future directive epoch"
    );
    valid_failure_overflow.failure_overflow.directive_revision = 7;
    valid_failure_overflow.failure_overflow.omitted_obligations = 4;
    assert!(
        validate_execution_state(&valid_failure_overflow).is_ok(),
        "the independently capped projections may omit different counts"
    );
}

fn attributed_path(
    purpose: ToolExecutionPurpose,
    path: &str,
    rooted: bool,
) -> RuntimeExecutionAttribution {
    RuntimeExecutionAttribution {
        host: ToolExecutionAttribution::bounded(
            purpose,
            [path.to_string()],
            VerificationReuse::None,
        ),
        rooted_targets: rooted.then(|| path.to_string()).into_iter().collect(),
        ..Default::default()
    }
}

fn missing_path(path: &str) -> ToolOutput {
    let mut missing = output("fs.read", false, "path not found");
    missing.metadata = json!({
        "path": path,
        "failure_class": "path_not_found",
    });
    missing
}

#[test]
fn speculative_path_miss_records_negative_fact_without_task_obligation() {
    let mut state = ExecutionState::default();
    let attribution = attributed_path(ToolExecutionPurpose::Observe, "src/guess.rs", false);
    let observation =
        state.observe_tool_attributed(&missing_path("src/guess.rs"), 3, 1, "arg-1", &attribution);

    assert!(state.obligations.is_empty());
    assert_eq!(state.negative_facts.len(), 1);
    assert_eq!(state.negative_facts[0].target, "src/guess.rs");
    assert_eq!(state.view().failed_commands.len(), 1);
    assert!(state.view().failed_commands[0].starts_with("known_absent "));
    assert_eq!(
        observation.negative_fact_events[0].kind,
        NegativeFactEventKind::Recorded
    );
    assert!(
        state
            .current_negative_fact("fs.read", &attribution)
            .is_some()
    );
}

#[test]
fn task_rooted_path_miss_stays_an_obligation() {
    let mut state = ExecutionState::default();
    let attribution = attributed_path(ToolExecutionPurpose::Observe, "src/required.rs", true);
    let observation = state.observe_tool_attributed(
        &missing_path("src/required.rs"),
        3,
        1,
        "arg-1",
        &attribution,
    );

    assert!(state.negative_facts.is_empty());
    assert_eq!(state.obligations.len(), 1);
    assert!(observation.negative_fact_events.is_empty());
}

#[test]
fn workspace_mutation_invalidates_speculative_negative_facts() {
    let mut state = ExecutionState::default();
    let attribution = attributed_path(ToolExecutionPurpose::Observe, "src/guess.rs", false);
    state.observe_tool_attributed(&missing_path("src/guess.rs"), 3, 1, "arg-1", &attribution);

    let mut edit = output("edit.replace", true, "updated workspace");
    edit.metadata = json!({"path": "src/other.rs", "revision": "r2"});
    let edit_attribution = attributed_path(ToolExecutionPurpose::Mutate, "src/other.rs", true);
    let observation = state.observe_tool_attributed(&edit, 3, 2, "arg-2", &edit_attribution);

    assert!(state.negative_facts.is_empty());
    assert!(
        observation
            .negative_fact_events
            .iter()
            .any(|event| event.kind == NegativeFactEventKind::Invalidated)
    );
}

#[test]
fn only_trusted_verify_attribution_mints_reusable_verification() {
    let mut state = ExecutionState::default();
    state.verification.spec_revision = 7;
    let mut verify = output("test.verify", true, "tests passed");
    verify.metadata = json!({"verification": true});
    let untrusted = RuntimeExecutionAttribution::default();
    state.observe_tool_attributed(&verify, 7, 1, "arg-u", &untrusted);
    assert!(state.verifications.is_empty());
    assert!(state.verification_source_tools(7).is_empty());

    let trusted = RuntimeExecutionAttribution {
        host: ToolExecutionAttribution::bounded(
            ToolExecutionPurpose::Verify,
            Vec::<String>::new(),
            VerificationReuse::TaskScoped,
        ),
        rooted_targets: Vec::new(),
        ..Default::default()
    };
    state.observe_tool_attributed(&verify, 7, 2, "arg-t", &trusted);
    assert_eq!(state.verifications.len(), 1);
    assert_eq!(state.verification_source_tools(7), vec!["test.verify"]);
    assert!(state.verification_source_tools(8).is_empty());
}

#[test]
fn dispatcher_lane_facts_verify_without_metadata_stamps() {
    let mut state = ExecutionState::default();
    // The output carries no verification metadata at all; the typed facts
    // captured on the dispatcher lane are the trusted claim.
    let verify = output("test.verify", true, "tests passed");
    let claimed = ToolExecutionFacts::empty().with_verification(true);
    state.observe_tool_facts(&verify, 7, 1, "arg-f", &claimed);
    assert_eq!(state.verifications.len(), 1);
    assert!(state.verifications[0].ok);

    // Frames without a stamped claim keep the legacy metadata read.
    let mut stamped = output("test.verify", true, "tests passed");
    stamped.metadata = json!({"verification": true});
    state.observe_tool_with_digest(&stamped, 7, 2, "arg-s");
    assert_eq!(state.verifications.len(), 2);

    // An unstamped claim falls back per value: no metadata, no fact row.
    let plain = output("test.verify", true, "tests passed");
    let empty = ToolExecutionFacts::empty();
    state.observe_tool_facts(&plain, 7, 3, "arg-p", &empty);
    assert_eq!(state.verifications.len(), 2);
}

#[test]
fn repeated_recipe_failure_is_bound_to_complete_captures_and_the_current_directive() {
    use agent_contracts::{
        ArtifactLocator, ContentDigest, ExecutionProcessOutcome, ExecutionProcessState, RunId,
        VerificationProbe,
    };

    let exact = |source| RuntimeExecutionAttribution {
        host: ToolExecutionAttribution::bounded(
            ToolExecutionPurpose::Verify,
            Vec::<String>::new(),
            VerificationReuse::ExactCurrentWorld,
        )
        .with_verification_identity_material(source),
        ..Default::default()
    };
    let receipt = |recipe: &str, id: &str, text: &str, definition: &[u8]| {
        let mut row = output("verify.run", false, text);
        row.call_id = id.into();
        row.artifact_ref = Some(
            ArtifactLocator::sealed(
                RunId::new(),
                "process",
                ContentDigest::sha256_bytes(text.as_bytes()),
            )
            .unwrap()
            .to_string(),
        );
        row.metadata = json!({
            "artifact_truncated":false,
            "pipes_drained":true,
            "failure_class":"process_exit",
            "command":format!("{recipe} fixture"),
        });
        row.with_native_execution_facts(
            ToolExecutionFacts::empty()
                .with_mutation_bound(false)
                .with_observation_window(10, 11)
                .with_verification_source_digest(Some(ContentDigest::sha256_bytes(
                    b"checked source",
                )))
                .with_process_outcome(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Exited,
                    success: Some(false),
                    exit_code: Some(1),
                    output_pending: false,
                })
                .with_verification_probe(VerificationProbe {
                    recipe_id: recipe.into(),
                    recipe_revision: "4".into(),
                    definition_digest: format!(
                        "sha256-{}",
                        ContentDigest::sha256_bytes(definition)
                    ),
                }),
        )
    };
    let repeated = |state: &ExecutionState| {
        state.view().stall_warning.is_some_and(|warning| {
            warning.starts_with("REPEATED RECIPE FAILURE \"billing.acceptance\"")
        })
    };
    let mut state = ExecutionState::default();
    state.on_user_turn("verify the current billing stage");
    let failed = "exact accepted state expected 0, observed 1";
    let first = receipt(
        "billing.acceptance",
        "check-a",
        failed,
        b"current definition",
    );
    state.observe_tool_attributed(&first, 0, 1, "recipe", &exact("world1"));
    assert!(!repeated(&state));
    let current = state.recipe_failure_follow_up(|_| true).unwrap();
    assert_eq!(current.excerpt.as_deref(), Some(failed));
    assert_eq!(current.matching_captures, 1);
    let mut input = agent_contracts::ModelInput {
        tool_schemas: vec![agent_contracts::ToolSpec {
            name: "verify.run".into(),
            input_schema: json!({"properties": {"recipe_id": {"enum": ["billing.acceptance"]}}}),
            ..Default::default()
        }],
        ..Default::default()
    };
    let note = crate::prompt::recipe_failure_note(&current, &input).unwrap();
    assert_eq!(note.role, agent_contracts::ModelRole::User);
    assert!(note.content.contains(failed));
    input
        .context_frame
        .push(agent_contracts::ModelMessage::user(failed));
    assert!(crate::prompt::recipe_failure_note(&current, &input).is_none());
    input.context_frame.clear();
    let completed_scope = agent_contracts::TaskVerificationView {
        criteria: Vec::new(),
        recipes: vec![agent_contracts::RecipeVerificationView {
            recipe_id: "current-acceptance".into(),
            revision: "1".into(),
            purpose: None,
            domain: None,
            state: agent_contracts::VerificationProgressState::Current,
            role: Default::default(),
            condition: None,
            current_exact_pass: true,
        }],
    };
    let snapshot = super::RoundExecutionSnapshot::capture(
        &mut state,
        "verify the current billing stage",
        None,
        None,
        false,
        Some(Box::new(completed_scope)),
    );
    assert!(snapshot.failed_recipe.is_none());

    // Both arrival orders must surface the required failure, including when
    // the observation stream is read back from a checkpoint.
    use agent_contracts::{
        CriterionVerificationView, RecipeVerificationView, TaskVerificationView,
        VerificationProgressState::Failed,
    };
    let scope = TaskVerificationView {
        criteria: vec![CriterionVerificationView {
            index: 0,
            domain: "billing".into(),
            state: Failed,
        }],
        recipes: [("billing.acceptance", "billing"), ("optional", "explore")]
            .into_iter()
            .map(|(recipe, domain)| RecipeVerificationView {
                recipe_id: recipe.into(),
                revision: "4".into(),
                purpose: None,
                domain: Some(domain.into()),
                state: Failed,
                role: Default::default(),
                condition: None,
                current_exact_pass: false,
            })
            .collect(),
    };
    let required_again = receipt(
        "billing.acceptance",
        "check-a2",
        failed,
        b"current definition",
    );
    let optional = receipt("optional", "explore", "unrelated check failed", b"optional");
    let optional_again = receipt(
        "optional",
        "explore-2",
        "unrelated check failed",
        b"optional",
    );
    let mut covered = scope.clone();
    covered.criteria[0].state = agent_contracts::VerificationProgressState::Current;
    covered.recipes[0].state = agent_contracts::VerificationProgressState::Current;
    for rows in [
        [&first, &required_again, &optional, &optional_again],
        [&optional, &optional_again, &first, &required_again],
    ] {
        let mut ordered = ExecutionState::default();
        ordered.on_user_turn("verify the current billing stage");
        for (index, row) in rows.into_iter().enumerate() {
            ordered.observe_tool_attributed(row, 0, (index + 1) as u64, "recipe", &exact("world1"));
        }
        let mut restored: ExecutionState =
            serde_json::from_slice(&serde_json::to_vec(&ordered).unwrap()).unwrap();
        super::state::validate_execution_state(&restored).unwrap();
        let snapshot = super::RoundExecutionSnapshot::capture(
            &mut restored,
            "verify the current billing stage",
            None,
            None,
            false,
            Some(Box::new(scope.clone())),
        );
        let selected = snapshot.failed_recipe.unwrap();
        assert_eq!(selected.recipe_id, "billing.acceptance");
        assert_eq!(selected.excerpt.as_deref(), Some(failed));
        assert_eq!(selected.matching_captures, 2);
        let warning = snapshot.progress.stall_warning.unwrap();
        assert!(warning.starts_with("REPEATED RECIPE FAILURE \"billing.acceptance\""));
        assert!(warning.contains("2 independent captures"));

        let snapshot = super::RoundExecutionSnapshot::capture(
            &mut restored,
            "verify the current billing stage",
            None,
            None,
            false,
            Some(Box::new(covered.clone())),
        );
        assert!(snapshot.failed_recipe.is_none());
        assert!(
            !snapshot
                .progress
                .stall_warning
                .unwrap_or_default()
                .contains("REPEATED RECIPE FAILURE")
        );
    }

    let mut exploratory = ExecutionState::default();
    exploratory.on_user_turn("verify the current billing stage");
    let mut attribution = exact("world1");
    attribution.host =
        attribution
            .host
            .with_verification_recipe(agent_contracts::VerificationRecipeProvenance {
                recipe_id: "optional".into(),
                recipe_revision: "4".into(),
                coverage_domain: Some("explore".into()),
                domain_declaration_revision: Some(1),
                domain_source_digest: ContentDigest::sha256_bytes(b"explore").to_string(),
                class_identity_digest: ContentDigest::sha256_bytes(b"optional").to_string(),
            });
    for turn in 1..=6 {
        let mut check = optional.clone();
        check.call_id = format!("explore-{turn}");
        exploratory.observe_tool_attributed(&check, 0, turn, "recipe", &attribution);
    }
    for required_first in [true, false] {
        let mut mixed = ExecutionState::default();
        mixed.on_user_turn("verify the current billing stage");
        let required_round = if required_first { 1 } else { 7 };
        for round in 1..=7 {
            if round == required_round {
                mixed.observe_tool_attributed(&first, 0, round, "required", &exact("world1"));
            } else {
                let mut check = optional.clone();
                check.call_id = format!("mixed-explore-{round}");
                mixed.observe_tool_attributed(&check, 0, round, "optional", &attribution);
            }
        }
        // Compare the advisory at the same delivery-activity threshold in
        // both orders. A new failure can otherwise reset that counter.
        mixed.convergence.actions_since_delivery_advance = DELIVERY_ADVISORY_THRESHOLD;
        let mut restored: ExecutionState =
            serde_json::from_slice(&serde_json::to_vec(&mixed).unwrap()).unwrap();
        super::state::validate_execution_state(&restored).unwrap();
        for state in [&mut mixed, &mut restored] {
            let progress = super::RoundExecutionSnapshot::capture(
                state,
                "verify the current billing stage",
                None,
                None,
                false,
                Some(Box::new(scope.clone())),
            )
            .progress;
            let delivery = progress.delivery_warning.unwrap();
            assert!(
                delivery.contains("unresolved failed operations: 1"),
                "{delivery}"
            );
            assert!(
                delivery.contains("last blocker: process_exit on billing.acceptance fixture"),
                "{delivery}"
            );
            assert!(!delivery.contains("optional fixture"), "{delivery}");
        }
    }
    let scoped = |state: &mut ExecutionState| {
        super::RoundExecutionSnapshot::capture(
            state,
            "verify the current billing stage",
            None,
            None,
            false,
            Some(Box::new(covered.clone())),
        )
        .progress
    };
    let progress = scoped(&mut exploratory);
    assert!(progress.delivery_warning.is_none());
    assert!(
        !progress
            .stall_warning
            .unwrap_or_default()
            .starts_with("EXECUTION STALL:")
    );
    assert!(!exploratory.failed_commands.is_empty());
    for row in &mut exploratory.failed_commands {
        row.native_observation_digest = None;
    }
    let progress = scoped(&mut exploratory);
    assert!(
        progress.delivery_warning.is_some(),
        "unbound failure stays visible"
    );
    assert!(
        progress
            .stall_warning
            .unwrap()
            .starts_with("EXECUTION STALL:")
    );

    for next in [
        receipt(
            "billing.acceptance",
            "new-output",
            "another failed assertion",
            b"current definition",
        ),
        receipt(
            "billing.acceptance",
            "new-definition",
            failed,
            b"replaced definition",
        ),
        {
            let mut clipped = receipt(
                "billing.acceptance",
                "truncated",
                failed,
                b"current definition",
            );
            clipped.metadata["artifact_truncated"] = json!(true);
            clipped
        },
        first.clone(),
    ] {
        let mut alternative = state.clone();
        alternative.observe_tool_attributed(&next, 0, 2, "recipe", &exact("world1"));
        assert!(!repeated(&alternative), "{}", next.call_id);
    }

    state.workspace_revision += 1;
    state.mark_source_changed("billing.py");
    let prior = state.recipe_failure_follow_up(|_| true).unwrap();
    assert!(prior.excerpt.is_none());
    let note = crate::prompt::recipe_failure_note(&prior, &input).unwrap();
    assert!(note.content.contains("Recipe recheck after source change"));
    assert!(!note.content.contains(failed));
    input.tool_schemas.clear();
    assert!(crate::prompt::recipe_failure_note(&prior, &input).is_none());
    let second = receipt(
        "billing.acceptance",
        "check-b",
        failed,
        b"current definition",
    );
    state.observe_tool_attributed(&second, 0, 2, "recipe", &exact("world2"));
    assert!(repeated(&state));
    let multiple = state.recipe_failure_follow_up(|_| true).unwrap();
    assert_eq!(multiple.matching_captures, 2);
    assert_eq!(
        (multiple.first_checked_world, multiple.observed_world),
        (0, 1)
    );
    assert!(state.trusted_verification_identity().is_none());

    let encoded = serde_json::to_vec(&state).unwrap();
    let mut restored: ExecutionState = serde_json::from_slice(&encoded).unwrap();
    super::state::validate_execution_state(&restored).unwrap();
    assert!(repeated(&restored));
    assert_eq!(
        restored
            .recipe_failure_follow_up(|_| true)
            .unwrap()
            .excerpt
            .as_deref(),
        Some(failed)
    );
    restored.mark_source_changed("billing.py");
    assert!(!repeated(&restored));
    state.on_user_turn("now verify a different requirement");
    assert!(!repeated(&state));
    assert!(state.recipe_failure_follow_up(|_| true).is_none());
}

#[test]
fn native_recipe_results_keep_identity_and_source_currency_across_checkpoint() {
    use agent_contracts::{
        ContentDigest, ExecutionProcessOutcome, ExecutionProcessState, RecipeVerificationRole,
        VerificationProbe, VerificationProgressState,
    };
    let mut tasks = crate::task::TaskManager::default();
    let (txn, task_id) = tasks.prepare_create("check the current source").unwrap();
    tasks.commit(txn);
    let task = tasks.get(task_id).unwrap();
    let probe = |name: &str| VerificationProbe {
        recipe_id: name.into(),
        recipe_revision: "1".into(),
        definition_digest: format!("sha256-{}", ContentDigest::sha256_bytes(name.as_bytes())),
    };
    let catalog = [probe("base"), probe("extra")];
    let source = ContentDigest::sha256_bytes(b"observed source");
    let project = |state: &ExecutionState, directive: &str| {
        crate::task::project_task_verification(
            task,
            state,
            &[],
            directive,
            &[],
            Some(&catalog),
            None,
        )
        .unwrap()
    };
    let attribution = RuntimeExecutionAttribution {
        host: ToolExecutionAttribution::bounded(
            ToolExecutionPurpose::Verify,
            Vec::<String>::new(),
            VerificationReuse::TaskScoped,
        ),
        ..Default::default()
    };
    let observe = |state: &mut ExecutionState, name: &str, ok, round| {
        let mut receipt = output("verify.run", ok, name);
        receipt.call_id = format!("call-{round}");
        receipt.set_native_execution_facts(
            ToolExecutionFacts::empty()
                .with_mutation_bound(false)
                .with_observation_window(1, 2)
                .with_process_outcome(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Exited,
                    success: Some(ok),
                    exit_code: Some(i32::from(!ok)),
                    output_pending: false,
                })
                .with_verification_probe(probe(name))
                .with_verification_source_digest(Some(source))
                .with_verification_purpose("Host description"),
        );
        state.observe_tool_attributed(&receipt, 0, round, name, &attribution);
    };
    for order in [
        [("base", true), ("extra", false)],
        [("extra", false), ("base", true)],
    ] {
        let mut state = ExecutionState::default();
        let directive = "Run extra. base is supplementary.";
        let pending = project(&state, directive);
        let required = pending.requested_recipes().next().unwrap();
        assert_eq!(required.recipe_id, "extra");
        assert_eq!(required.state, VerificationProgressState::NotRun);
        for (round, (recipe, ok)) in order.into_iter().enumerate() {
            observe(&mut state, recipe, ok, round as u64 + 1);
        }
        let bytes = serde_json::to_vec(&state).unwrap();
        let mut restored: ExecutionState = serde_json::from_slice(&bytes).unwrap();
        restored.revalidate_recipe_sources(
            agent_contracts::VerificationSourceScope::Project,
            Some(source),
        );
        for (directive, wanted, status, due) in [
            (
                "Run extra. base is supplementary.",
                "extra",
                VerificationProgressState::Failed,
                true,
            ),
            (
                "Run base. extra is supplementary.",
                "base",
                VerificationProgressState::Current,
                false,
            ),
        ] {
            let view = project(&restored, directive);
            assert_eq!(view.recipes[0].recipe_id, wanted);
            assert_eq!(view.recipes[0].state, status);
            assert_eq!(view.recipes[0].role, RecipeVerificationRole::Requested);
            assert_eq!(view.recipes[1].role, RecipeVerificationRole::Supplementary);
            assert_eq!(
                RoundExecutionSnapshot::capture(
                    &mut restored,
                    directive,
                    None,
                    None,
                    false,
                    Some(view)
                )
                .verification
                .due,
                due,
            );
        }
        for directive in ["Run base and extra.", "运行 base 和 extra。"] {
            let view = project(&restored, directive);
            assert_eq!(view.requested_recipes().count(), 2);
            assert_eq!(view.recipes[0].recipe_id, "extra");
            assert_eq!(view.recipes[0].state, VerificationProgressState::Failed);
            let snapshot = RoundExecutionSnapshot::capture(
                &mut restored,
                directive,
                None,
                None,
                false,
                Some(view),
            );
            assert!(snapshot.verification.due);
        }
        let conditional = "Run extra unless the change is documentation only.";
        let view = project(&restored, conditional);
        assert_eq!(view.requested_recipes().count(), 0);
        assert_eq!(view.recipes[0].role, RecipeVerificationRole::Conditional);
        let snapshot = RoundExecutionSnapshot::capture(
            &mut restored,
            conditional,
            None,
            None,
            false,
            Some(view),
        );
        assert!(!snapshot.verification.due);
        assert!(snapshot.failed_recipe.is_none());

        let correction = "Skip extra.";
        let prior = [agent_contracts::UserDirectiveView {
            input_id: agent_contracts::RuntimeInputId::new(),
            content: "Run base and extra.".into(),
        }];
        let mut corrected = restored.clone();
        corrected.on_user_turn(correction);
        let encoded = serde_json::to_vec(&corrected).unwrap();
        let mut corrected: ExecutionState = serde_json::from_slice(&encoded).unwrap();
        corrected.revalidate_recipe_sources(
            agent_contracts::VerificationSourceScope::Project,
            Some(source),
        );
        let corrected_view = |state: &ExecutionState| {
            crate::task::project_task_verification(
                task,
                state,
                &[],
                correction,
                &prior,
                Some(&catalog),
                None,
            )
            .unwrap()
        };
        let view = corrected_view(&corrected);
        assert_eq!(view.recipes[0].recipe_id, "base");
        assert_eq!(view.recipes[0].state, VerificationProgressState::Stale);
        assert_eq!(view.recipes[1].role, RecipeVerificationRole::Withdrawn);
        observe(&mut corrected, "base", true, 3);
        let view = corrected_view(&corrected);
        assert_eq!(view.recipes[0].state, VerificationProgressState::Current);
        let snapshot = RoundExecutionSnapshot::capture(
            &mut corrected,
            correction,
            None,
            None,
            false,
            Some(view),
        );
        assert!(!snapshot.verification.due);
        assert!(snapshot.failed_recipe.is_none());

        let recipe_state = |state: &ExecutionState, name| {
            let receipt = state.latest_recipe_fact(name).unwrap();
            receipt
                .recipe_view(state.verification_fact_basis_is_current(receipt))
                .unwrap()
                .state
        };
        assert_eq!(
            recipe_state(&restored, "base"),
            VerificationProgressState::Current
        );
        assert_eq!(
            recipe_state(&restored, "extra"),
            VerificationProgressState::Failed
        );
        assert!(restored.trusted_verification_identity().is_none());
        let mut reopened = restored.clone();
        let scope = agent_contracts::VerificationSourceScope::Project;
        reopened.revalidate_recipe_sources(scope, None);
        assert_ne!(
            recipe_state(&reopened, "base"),
            VerificationProgressState::Current
        );
        reopened.revalidate_recipe_sources(
            agent_contracts::VerificationSourceScope::CtestBuild,
            Some(source),
        );
        assert_ne!(
            recipe_state(&reopened, "base"),
            VerificationProgressState::Current
        );
        reopened.revalidate_recipe_sources(scope, Some(source));
        assert_eq!(
            recipe_state(&reopened, "base"),
            VerificationProgressState::Current
        );
        reopened.revalidate_recipe_sources(
            agent_contracts::VerificationSourceScope::Project,
            Some(ContentDigest::sha256_bytes(b"external change")),
        );
        assert_eq!(
            project(&reopened, "Run base. extra is supplementary.").recipes[0].state,
            VerificationProgressState::Stale
        );

        let mut changed_catalog = catalog.clone();
        changed_catalog[0].definition_digest = probe("different command").definition_digest;
        let changed_view = crate::task::project_task_verification(
            task,
            &restored,
            &[],
            "Run base.",
            &[],
            Some(&changed_catalog),
            None,
        )
        .unwrap();
        assert_eq!(
            changed_view.recipes[0].state,
            VerificationProgressState::Stale
        );

        restored.mark_source_changed("meter.py");
        observe(&mut restored, "extra", true, 3);
        assert_eq!(
            recipe_state(&restored, "base"),
            VerificationProgressState::Stale
        );
        assert_eq!(
            recipe_state(&restored, "extra"),
            VerificationProgressState::Current
        );
    }
}

#[test]
fn domain_equivalent_pass_requires_matching_class_identity_and_declaration() {
    fn attribution_for(
        recipe_id: &str,
        class: &str,
        declaration_revision: u64,
    ) -> RuntimeExecutionAttribution {
        RuntimeExecutionAttribution {
            host: agent_contracts::ToolExecutionAttribution::bounded(
                ToolExecutionPurpose::Verify,
                Vec::<String>::new(),
                VerificationReuse::ExactCurrentWorld,
            )
            .with_verification_identity_material(format!("recipe:{recipe_id}|env:e").as_str())
            .with_verification_recipe(agent_contracts::VerificationRecipeProvenance {
                recipe_id: recipe_id.into(),
                recipe_revision: "rev-1".into(),
                coverage_domain: Some("workspace-tests".into()),
                domain_declaration_revision: Some(declaration_revision),
                domain_source_digest: agent_contracts::ContentDigest::sha256_bytes(
                    b"workspace-tests/source",
                )
                .to_string(),
                class_identity_digest: class.into(),
            }),
            rooted_targets: Vec::new(),
            ..Default::default()
        }
    }

    let mut state = ExecutionState::default();
    state.verification.spec_revision = 7;
    let verify = output("test.verify", true, "tests passed");
    state.observe_tool_attributed(
        &verify,
        7,
        1,
        "arg-a",
        &attribution_for("verify.a", "class-1", 3),
    );

    // A sibling recipe from the same declared class and shared execution
    // identity satisfies the due verification without a dispatch.
    let sibling =
        state.current_domain_verification_pass(7, &attribution_for("verify.b", "class-1", 3));
    assert!(sibling.is_some());
    assert_eq!(
        sibling.unwrap().recipe_provenance.unwrap().recipe_id,
        "verify.a"
    );

    // Declaration revision bump invalidates older facts.
    assert!(
        state
            .current_domain_verification_pass(7, &attribution_for("verify.b", "class-1", 4))
            .is_none()
    );
    // Recomposition under the same numeric revision is fenced by the stable
    // source digest too.
    let mut recomposed = attribution_for("verify.b", "class-1", 3);
    recomposed
        .host
        .verification_recipe
        .as_mut()
        .unwrap()
        .domain_source_digest =
        agent_contracts::ContentDigest::sha256_bytes(b"recomposed/source").to_string();
    assert!(
        state
            .current_domain_verification_pass(7, &recomposed)
            .is_none()
    );
    // Class execution-identity drift invalidates.
    assert!(
        state
            .current_domain_verification_pass(7, &attribution_for("verify.b", "class-2", 3))
            .is_none()
    );
    // A request whose host resolved no coverage domain fails closed.
    let no_domain = RuntimeExecutionAttribution {
        host: agent_contracts::ToolExecutionAttribution::bounded(
            ToolExecutionPurpose::Verify,
            Vec::<String>::new(),
            VerificationReuse::ExactCurrentWorld,
        )
        .with_verification_identity_material("recipe:b|env:e"),
        rooted_targets: Vec::new(),
        ..Default::default()
    };
    assert!(
        state
            .current_domain_verification_pass(7, &no_domain)
            .is_none()
    );
}

#[test]
fn exact_verification_pass_reuse_requires_the_complete_current_identity() {
    let mut state = ExecutionState::default();
    state.verification.spec_revision = 7;
    state.on_user_turn("verify current state");
    let verify = output("test.verify", true, "tests passed");
    let exact = RuntimeExecutionAttribution {
        host: ToolExecutionAttribution::bounded(
            ToolExecutionPurpose::Verify,
            Vec::<String>::new(),
            VerificationReuse::ExactCurrentWorld,
        )
        .with_verification_identity_material("test-runner:v2|policy:p3|env:win11"),
        rooted_targets: Vec::new(),
        ..Default::default()
    };

    let observation = state.observe_tool_attributed(&verify, 7, 1, "arg-a", &exact);
    assert_eq!(observation.verification_pass_events.len(), 1);
    assert_eq!(
        observation.verification_pass_events[0].kind,
        agent_contracts::VerificationPassEventKind::Recorded
    );
    assert!(
        state
            .current_exact_verification_pass("test.verify", "arg-a", 7, &exact)
            .is_some()
    );
    let verification_count = state.verifications.len();
    let reused = state.observe_reused_verification(&verify, 7, 2);
    assert_eq!(
        reused.delta,
        agent_contracts::FrontierDelta::RedundantEvidence
    );
    assert_eq!(state.verifications.len(), verification_count);
    assert!(
        state
            .current_exact_verification_pass("test.verify", "arg-b", 7, &exact)
            .is_none()
    );

    let changed_environment = RuntimeExecutionAttribution {
        host: ToolExecutionAttribution::bounded(
            ToolExecutionPurpose::Verify,
            Vec::<String>::new(),
            VerificationReuse::ExactCurrentWorld,
        )
        .with_verification_identity_material("test-runner:v2|policy:p3|env:linux"),
        rooted_targets: Vec::new(),
        ..Default::default()
    };
    assert!(
        state
            .current_exact_verification_pass("test.verify", "arg-a", 7, &changed_environment)
            .is_none()
    );

    state.on_user_turn("verify current state again");
    assert!(
        state
            .current_exact_verification_pass("test.verify", "arg-a", 7, &exact)
            .is_none(),
        "a later user directive must be able to request a real rerun"
    );

    state.observe_tool_attributed(&verify, 7, 2, "arg-a", &exact);
    let mut edit = output("edit.replace", true, "updated workspace");
    edit.metadata = json!({"path": "src/other.rs", "revision": "r2"});
    let edit_attribution = attributed_path(ToolExecutionPurpose::Mutate, "src/other.rs", true);
    state.observe_tool_attributed(&edit, 7, 3, "edit-a", &edit_attribution);
    assert!(
        state
            .current_exact_verification_pass("test.verify", "arg-a", 7, &exact)
            .is_none(),
        "an admitted workspace revision change must force real verification"
    );
}

fn verified_ok() -> ToolOutput {
    let mut out = output("shell.exec", true, "exit 0");
    // A verifier that names its covered resource has a Known footprint, so
    // the pass admits the current world instead of re-arming Unknown
    // pending. The touched revision must match the fact it admits.
    out.metadata = json!({
        "command": "cargo test",
        "verification": true,
        "path": "src/auth.rs",
        "revision": "v2",
    });
    out
}

fn write_of(path: &str, revision: &str) -> ToolOutput {
    let mut out = output("fs.write", true, "wrote");
    out.metadata = json!({"path": path, "revision": revision});
    out
}

#[test]
fn settlement_is_working_without_covered_mutation() {
    let mut resume = ExecutionState::default();
    assert_eq!(resume.settlement(), SettlementLabel::Working);
    assert!(!resume.execution_ready());
    assert!(resume.view().settlement.is_none());

    // Read-only exploration admits no mutation; the task has not settled.
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    assert_eq!(resume.settlement(), SettlementLabel::Working);
    assert!(!resume.execution_ready());
    assert!(resume.view().settlement.is_none());
}

/// Exact host-attributed verifier for the settlement tests. Without an
/// exact verification identity the execution-ready gate fails closed, so
/// every positive must go through this attribution.
fn observed_exact_pass(resume: &mut ExecutionState, anchor_revision: u64, turn: u64) {
    let attribution = RuntimeExecutionAttribution {
        host: ToolExecutionAttribution::bounded(
            ToolExecutionPurpose::Verify,
            Vec::<String>::new(),
            VerificationReuse::ExactCurrentWorld,
        )
        .with_verification_identity_material("test-runner:v1|env:win"),
        rooted_targets: Vec::new(),
        ..Default::default()
    };
    resume.observe_tool_attributed(
        &verified_ok(),
        anchor_revision,
        turn,
        "arg-settle",
        &attribution,
    );
}

#[test]
fn mutation_then_current_verification_is_verified_current() {
    let mut resume = ExecutionState::default();
    // A covered mutation needs a tracked path first: a write to a known
    // digest marks the source changed and makes verification due.
    resume.observe_tool(&output("fs.read", true, "read auth"), 1, 1);
    resume.observe_tool(&write_of("src/auth.rs", "v2"), 1, 2);
    assert_eq!(resume.settlement(), SettlementLabel::VerificationDue);
    assert!(!resume.execution_ready());

    observed_exact_pass(&mut resume, 1, 3);
    assert_eq!(resume.validity(), VerificationState::Current);
    // Execution-local top is VerifiedCurrent: the world is verified, but
    // whether the whole task rises to a candidate is the actor-owned join.
    assert_eq!(resume.settlement(), SettlementLabel::VerifiedCurrent);
    assert!(resume.execution_ready());
    assert!(
        resume.view().settlement.is_none(),
        "execution state never projects the settlement fact"
    );
}

#[test]
fn mutation_after_verification_returns_to_due() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&write_of("src/auth.rs", "v2"), 1, 1);
    observed_exact_pass(&mut resume, 1, 2);
    assert_eq!(resume.settlement(), SettlementLabel::VerifiedCurrent);

    resume.observe_tool(&write_of("src/auth.rs", "v3"), 1, 3);
    assert_eq!(resume.validity(), VerificationState::Stale);
    assert_eq!(resume.settlement(), SettlementLabel::VerificationDue);
    assert!(!resume.execution_ready());
}

#[test]
fn failed_verification_is_due_not_settled() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&write_of("src/auth.rs", "v2"), 1, 1);
    let mut fail = output("shell.exec", false, "tests failed");
    fail.metadata = json!({"command": "cargo test", "verification": true});
    resume.observe_tool(&fail, 1, 2);
    assert_eq!(resume.settlement(), SettlementLabel::VerificationDue);
    assert!(!resume.execution_ready());
}

#[test]
fn open_obligation_with_current_verification_is_working() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&write_of("src/auth.rs", "v2"), 1, 1);
    observed_exact_pass(&mut resume, 1, 2);
    resume.observe_tool(&missing_program("prog_a", "fp-1"), 1, 3);
    assert_eq!(resume.settlement(), SettlementLabel::Working);
    assert!(!resume.execution_ready());

    // A typed resolution drains the ledger; the resolving command is itself
    // a world change, so settlement needs a fresh verification on top.
    resume.observe_tool(&resolved_command("prog_a", "scope-a", "fp-1"), 1, 4);
    observed_exact_pass(&mut resume, 1, 5);
    assert_eq!(resume.settlement(), SettlementLabel::VerifiedCurrent);
    assert!(resume.execution_ready());
}

#[test]
fn open_obligation_without_current_verification_is_working() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&missing_program("prog_a", "fp-1"), 1, 1);
    assert_eq!(resume.settlement(), SettlementLabel::Working);
    assert!(!resume.execution_ready());
}

#[test]
fn verified_current_survives_progress_only_anchor_change() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&write_of("src/auth.rs", "v2"), 1, 1);
    observed_exact_pass(&mut resume, 1, 2);
    // Progress-only anchor advancement keeps the verification basis: the
    // current verifier stays current (basis == 0 on both sides).
    resume.anchor_revision = 5;
    assert_eq!(resume.settlement(), SettlementLabel::VerifiedCurrent);
    assert!(resume.execution_ready());

    // A boundary change to the verification basis reopens the obligation.
    resume.verification.spec_revision = 2;
    assert_eq!(resume.settlement(), SettlementLabel::VerificationDue);
    assert!(!resume.execution_ready());
}

#[test]
fn execution_ready_matches_verified_current_label() {
    let mut resume = ExecutionState::default();
    assert_eq!(
        resume.execution_ready(),
        resume.settlement() == SettlementLabel::VerifiedCurrent
    );
    resume.observe_tool(&write_of("src/auth.rs", "v2"), 1, 1);
    assert_eq!(
        resume.execution_ready(),
        resume.settlement() == SettlementLabel::VerifiedCurrent
    );

    observed_exact_pass(&mut resume, 1, 2);
    assert!(resume.execution_ready());
    assert_eq!(resume.settlement(), SettlementLabel::VerifiedCurrent);

    // Every reopening input must flip readiness and the label together.
    resume.observe_tool(&missing_program("prog_a", "fp-1"), 1, 3);
    assert_eq!(
        resume.execution_ready(),
        resume.settlement() == SettlementLabel::VerifiedCurrent
    );
    assert!(!resume.execution_ready());
    assert_eq!(resume.settlement(), SettlementLabel::Working);
}

/// Untrusted verifier: the same reuse class as `observed_exact_pass` but
/// without exact identity material, so the pass can never bind the world.
fn observed_untrusted_pass(resume: &mut ExecutionState, anchor_revision: u64, turn: u64) {
    let attribution = RuntimeExecutionAttribution {
        host: ToolExecutionAttribution::bounded(
            ToolExecutionPurpose::Verify,
            Vec::<String>::new(),
            VerificationReuse::ExactCurrentWorld,
        ),
        rooted_targets: Vec::new(),
        ..Default::default()
    };
    resume.observe_tool_attributed(
        &verified_ok(),
        anchor_revision,
        turn,
        "arg-settle",
        &attribution,
    );
}

/// A failed shell command: records a failed command whose Unknown-side
/// footprint bumps the world revision, so readiness must reopen.
fn failed_shell(command: &str) -> ToolOutput {
    let mut fail = output("shell.exec", false, "command failed");
    fail.metadata = json!({"command": command});
    fail
}

#[test]
fn trusted_verification_pass_keeps_an_unrelated_failure_blocker() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&write_of("src/auth.rs", "v2"), 1, 1);
    resume.observe_tool(&failed_shell("cargo build"), 1, 2);
    assert_eq!(resume.failed_commands.len(), 1);
    assert!(!resume.execution_ready());

    // A trusted verification PASS is evidence for its declared verifier,
    // not a universal eraser for an unrelated shell failure.
    observed_exact_pass(&mut resume, 1, 3);
    assert_eq!(resume.failed_commands.len(), 1);
    assert_eq!(resume.settlement(), SettlementLabel::Working);
    assert!(!resume.execution_ready());
}

#[test]
fn untrusted_verification_pass_keeps_failed_attempts_open() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&write_of("src/auth.rs", "v2"), 1, 1);
    resume.observe_tool(&failed_shell("cargo build"), 1, 2);
    assert_eq!(resume.failed_commands.len(), 1);

    // A PASS without exact identity cannot bind the world tuple: the
    // failure history stays open and readiness fails closed.
    observed_untrusted_pass(&mut resume, 1, 3);
    assert_eq!(resume.failed_commands.len(), 1);
    assert_eq!(resume.settlement(), SettlementLabel::Working);
    assert!(!resume.execution_ready());
}

#[test]
fn failed_verification_does_not_resolve_failure_history() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&write_of("src/auth.rs", "v2"), 1, 1);
    resume.observe_tool(&failed_shell("cargo build"), 1, 2);
    let mut fail = output("shell.exec", false, "tests failed");
    fail.metadata = json!({"command": "cargo test", "verification": true});
    resume.observe_tool(&fail, 1, 3);
    assert!(!resume.failed_commands.is_empty());
    assert_eq!(resume.settlement(), SettlementLabel::VerificationDue);
    assert!(!resume.execution_ready());
}

#[test]
fn failure_after_trusted_verification_reblocks_readiness() {
    let mut resume = ExecutionState::default();
    resume.observe_tool(&write_of("src/auth.rs", "v2"), 1, 1);
    observed_exact_pass(&mut resume, 1, 2);
    assert!(resume.execution_ready());

    // A new failure after the trusted verification reopens the fail-closed
    // gate. Another unrelated PASS must not erase it.
    resume.observe_tool_with_digest(&failed_shell("cargo build"), 1, 3, "cargo-build-digest");
    assert_eq!(resume.failed_commands.len(), 1);
    assert_eq!(resume.settlement(), SettlementLabel::VerificationDue);
    assert!(!resume.execution_ready());

    observed_exact_pass(&mut resume, 1, 4);
    assert_eq!(resume.failed_commands.len(), 1);
    assert_eq!(resume.settlement(), SettlementLabel::Working);
    assert!(!resume.execution_ready());

    // The exact failed operation succeeds, which resolves its own blocker.
    // That command may have mutated the workspace, so a fresh verifier is
    // still required before readiness returns.
    let mut build_ok = output("shell.exec", true, "build succeeded");
    build_ok.metadata = json!({"command": "cargo build"});
    resume.observe_tool_with_digest(&build_ok, 1, 5, "cargo-build-digest");
    assert!(resume.failed_commands.is_empty());
    assert!(!resume.execution_ready());
    observed_exact_pass(&mut resume, 1, 6);
    assert_eq!(resume.settlement(), SettlementLabel::VerifiedCurrent);
    assert!(resume.execution_ready());
}

#[test]
fn stall_advice_persists_through_non_advancing_projections() {
    let mut state = ExecutionState {
        stall: StallState {
            consecutive_no_progress: STALL_THRESHOLD,
            tool: "shell.exec".into(),
            target: "cargo test".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let first = state.view_emitting();
    assert!(
        first.stall_warning.is_some(),
        "first projection of a stalled period must emit the hint"
    );
    assert!(!state.stall_advice_emitted);
    let second = state.view_emitting();
    assert!(
        second.stall_warning.is_some(),
        "the current stalled state must remain visible on every model projection"
    );

    // A provable advance ends the period; the next stall re-emits.
    state.observe_tool(&read_output("src/auth.rs", "rev-advance"), 1, 99);
    assert!(!state.stall_advice_emitted);
    state.stall = StallState {
        consecutive_no_progress: STALL_THRESHOLD,
        tool: "shell.exec".into(),
        target: "cargo test".into(),
        ..Default::default()
    };
    let reemit = state.view_emitting();
    assert!(
        reemit.stall_warning.is_some(),
        "a fresh stalled period after an advance re-emits the hint"
    );
}

#[test]
fn frontier_advice_persists_until_an_advance() {
    let mut state = ExecutionState::default();
    state.convergence.actions_since_frontier_advance = FRONTIER_ADVISORY_THRESHOLD;
    let first = state.view_emitting();
    assert!(
        first.frontier_warning.is_some(),
        "first projection past the frontier threshold must emit the advisory"
    );
    assert!(!state.frontier_advice_emitted);
    let second = state.view_emitting();
    assert!(
        second.frontier_warning.is_some(),
        "the current frontier debt must remain visible on every model projection"
    );

    state.observe_tool(&read_output("src/auth.rs", "rev-advance"), 1, 7);
    assert!(!state.frontier_advice_emitted);
    state.convergence.actions_since_frontier_advance = FRONTIER_ADVISORY_THRESHOLD;
    let reemit = state.view_emitting();
    assert!(
        reemit.frontier_warning.is_some(),
        "a fresh non-advancing period after an advance re-emits"
    );
}

#[test]
fn emission_ledger_survives_resume_serialization() {
    let mut state = ExecutionState {
        stall: StallState {
            consecutive_no_progress: STALL_THRESHOLD,
            tool: "shell.exec".into(),
            target: "cargo test".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let first = state.view_emitting();
    assert!(first.stall_warning.is_some());
    assert!(!state.stall_advice_emitted);
    let wire = serde_json::to_string(&state).expect("ExecutionState must serialize");
    let mut back: ExecutionState =
        serde_json::from_str(&wire).expect("ExecutionState must deserialize");
    assert!(!back.stall_advice_emitted);
    assert!(!back.frontier_advice_emitted);
    // A restored mid-period state keeps projecting the same current hint.
    assert!(
        back.view_emitting().stall_warning.is_some(),
        "restoring a stalled period must preserve its current hint"
    );
}

#[test]
fn view_stays_a_pure_read_and_never_consumes_the_ledger() {
    let state = ExecutionState {
        stall: StallState {
            consecutive_no_progress: STALL_THRESHOLD,
            tool: "shell.exec".into(),
            target: "cargo test".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let pure = state.view();
    assert!(pure.stall_warning.is_some());
    assert!(!state.stall_advice_emitted);
}

/// W05: a legal task can require one proof per coverage domain (the
/// contract allows 16), and acceptance receipts resolve against the exact
/// retained PASS fact they name. The cap therefore matches the contract
/// maximum and its eviction keeps the latest proof per verifier identity:
/// a repeated same-domain verification must not evict another domain's
/// only retained PASS.
#[test]
fn verification_cap_keeps_one_current_proof_per_domain_identity() {
    let mut resume = ExecutionState::default();
    fn push_pass(resume: &mut ExecutionState, identity: &str, turn: u64) {
        resume.verifications.push(super::state::VerificationFact {
            summary: format!("pass {identity}"),
            ok: true,
            turn,
            anchor_revision: 1,
            workspace_revision: 1,
            source_tool_name: "verifier.exec".into(),
            argument_digest: format!("digest-{identity}"),
            verification_identity: identity.into(),
            directive_revision: 1,
            evidence_ref: None,
            recipe_provenance: None,
            recipe_observation: None,
            observation_window_ms: None,
        });
    }
    // Nine distinct domains — beyond the old cap of 8, inside the contract
    // maximum — must all stay queryable after capping.
    for domain in 0..9usize {
        push_pass(&mut resume, &format!("domain-{domain}"), domain as u64);
    }
    resume.cap(&mut Vec::new());
    assert_eq!(
        resume.verifications.len(),
        9,
        "nine distinct domain proofs fit under the contract-sized cap"
    );

    // Repeat domain-0 until the cap overflows: every other domain's only
    // proof must survive, and the retained domain-0 row is the newest.
    for repeat in 0..8u64 {
        push_pass(&mut resume, "domain-0", 20 + repeat);
    }
    assert!(resume.verifications.len() > MAX_VERIFICATION_FACTS);
    resume.cap(&mut Vec::new());
    // One proof per identity: the survivors are exactly the nine
    // distinct identities' newest proofs, bounded below the cap.
    assert_eq!(resume.verifications.len(), 9);
    for domain in 0..9usize {
        let identity = format!("domain-{domain}");
        assert!(
            resume
                .verifications
                .iter()
                .any(|fact| fact.verification_identity == identity),
            "the repeat storm must not evict {identity}'s only proof"
        );
    }
    let domain0: Vec<_> = resume
        .verifications
        .iter()
        .filter(|fact| fact.verification_identity == "domain-0")
        .collect();
    assert_eq!(domain0.len(), 1, "one proof per identity");
    assert_eq!(domain0[0].turn, 27, "the newest proof per identity wins");

    // A real basis change still invalidates exactly as before: the check
    // definition moved, so the retained proofs stop covering.
    resume.mark_spec_changed();
    resume.verification.spec_revision = 2;
    assert!(
        resume.view().verifications.is_empty(),
        "a spec change must still hide the retained proofs"
    );
}

#[test]
fn verification_observation_keeps_source_epoch_and_interval_without_scope_upgrade() {
    let mut state = ExecutionState::default();
    let mut check = output("verify.run", true, "sample passed");
    check.metadata["verification"] = json!(true);
    check.set_native_execution_facts(
        ToolExecutionFacts::empty()
            .with_verification(true)
            .with_mutation_bound(false)
            .with_observation_window(100, 150),
    );
    state.observe_tool(&check, 1, 1);
    assert_eq!(
        state.verifications[0].observation_window_ms,
        Some((100, 150))
    );
    let view = state.view();
    assert!(view.verifications[0].contains("observed_ms=100..150"));
    assert!(view.verifications[0].contains("source_world="));
    assert!(view.verifications[0].contains("running_version=unknown continuous_coverage=unknown"));
    assert!(!view.verification_status.unwrap().current_exact_pass);
    let mut legacy = check.clone();
    legacy.set_native_execution_facts(
        ToolExecutionFacts::empty()
            .with_verification(true)
            .with_mutation_bound(false),
    );
    state.observe_tool(&legacy, 1, 2);
    assert!(
        state
            .verifications
            .last()
            .unwrap()
            .observation_window_ms
            .is_none()
    );
}

#[test]
fn opaque_process_observations_do_not_mint_verification_and_restore_unknown_legacy() {
    let mut state = ExecutionState::default();
    for i in 0..6 {
        let mut result = output("process.run", true, "exit0");
        result.call_id = format!("call-{i}");
        result.set_native_execution_facts(
            ToolExecutionFacts::empty()
                .with_mutation_bound(true)
                .with_observation_window(100 + i, 101 + i),
        );
        state.observe_tool(&result, 1, i);
    }
    assert_eq!(state.validation_observations.len(), 4);
    assert!(state.verifications.is_empty());
    assert!(
        state
            .validation_observations
            .iter()
            .all(|row| !row.host_verification)
    );
    let encoded = serde_json::to_value(&state).unwrap();
    let decoded: ExecutionState = serde_json::from_value(encoded.clone()).unwrap();
    assert_eq!(
        decoded.validation_observations,
        state.validation_observations
    );
    let mut old = encoded;
    old.as_object_mut()
        .unwrap()
        .remove("validation_observations");
    let legacy: ExecutionState = serde_json::from_value(old).unwrap();
    assert!(legacy.validation_observations.is_empty());
    let mut forged = output("process.run", true, "not trusted");
    forged.metadata = json!({"observation_window_ms":[1,2],"verification":true});
    let mut empty = ExecutionState::default();
    empty.observe_tool(&forged, 1, 1);
    assert!(empty.validation_observations.is_empty());
}
