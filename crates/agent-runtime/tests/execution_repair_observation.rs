//! Public execution-state regressions. Typed native receipts are fixtures;
//! no provider, shell, candidate application, or filesystem mutation is run.
use agent_contracts::{
    ArgumentDigest, ContentDigest, ExecutionProcessOutcome, ExecutionProcessState,
    NativeInvocation, OperationId, RunId, TaskId, ToolExecutionFacts, ToolOperationIdentity,
    ToolOutput, TurnId, ValidationPhase, ValidationScope,
};
use agent_runtime::{ExecutionState, RuntimeCheckpoint};
use serde_json::json;

struct NativeFixture {
    task: TaskId,
    run: RunId,
}

impl NativeFixture {
    fn new() -> Self {
        Self {
            task: TaskId::new(),
            run: RunId::new(),
        }
    }

    fn process(
        &self,
        call_id: &str,
        arguments: &serde_json::Value,
        success: bool,
        scope: Option<ValidationScope>,
        tick: u64,
    ) -> ToolOutput {
        ToolOutput {
            call_id: call_id.into(),
            tool_name: "process.run".into(),
            ok: success,
            summary: if success { "exit 0" } else { "exit 1" }.into(),
            model_content: if success {
                "NATIVE_SUCCESS_FIXTURE"
            } else {
                "ORIGINAL_NATIVE_FAILURE_FIXTURE"
            }
            .into(),
            artifact_ref: None,
            metadata: if success {
                json!({})
            } else {
                json!({"failure_class":"process_exit"})
            },
        }
        .with_native_execution_facts(
            ToolExecutionFacts::empty()
                .with_invocation(Some(NativeInvocation {
                    identity: ToolOperationIdentity {
                        run_id: self.run,
                        task_id: Some(self.task),
                        turn_id: TurnId::new(),
                        scope_id: None,
                        operation_id: OperationId::new(),
                        generation: 1,
                        call_id: call_id.into(),
                        tool_name: "process.run".into(),
                        argument_digest: ArgumentDigest::from_json(arguments),
                    },
                    resolved_program: "offline-fixture".into(),
                    cwd: ".".into(),
                    paths_partial: false,
                }))
                .with_observation_window(tick, tick + 1)
                .with_mutation_bound(false)
                .with_validation_scope(scope)
                .with_process_outcome(ExecutionProcessOutcome {
                    state: ExecutionProcessState::Exited,
                    exit_code: Some(i32::from(!success)),
                    success: Some(success),
                    output_pending: false,
                }),
        )
    }
}

fn resource(call_id: &str, tool: &str, version: &[u8]) -> ToolOutput {
    ToolOutput {
        call_id: call_id.into(),
        tool_name: tool.into(),
        ok: true,
        summary: "source fixture observed".into(),
        model_content: String::from_utf8(version.to_vec()).unwrap(),
        artifact_ref: None,
        metadata: json!({}),
    }
    .with_native_execution_facts(
        ToolExecutionFacts::from_resource_touches(vec![(
            "src/subject.rs",
            Some(ContentDigest::sha256_bytes(version).to_string()),
        )])
        .with_mutation_bound(tool == "fs.write"),
    )
}

fn digest(arguments: &serde_json::Value) -> String {
    ArgumentDigest::from_json(arguments).to_string()
}

fn checkpoint(fixture: &NativeFixture, state: ExecutionState) -> RuntimeCheckpoint {
    RuntimeCheckpoint {
        version: agent_runtime::RUNTIME_CHECKPOINT_VERSION,
        run_metadata: agent_runtime::RunMetadata {
            run_id: fixture.run,
            created_at_ms: 1,
            provider_profile_digest: String::new(),
            system_policy_pin: None,
            task_workspace_binding: None,
        },
        tasks: agent_runtime::TaskManagerSnapshot {
            tasks: vec![agent_runtime::TaskRecordSnapshot {
                cache_ledger: Default::default(),
                id: fixture.task,
                goal: "repair the subject".into(),
                status: agent_runtime::task::TaskStatus::Active,
                created_at_ms: 1,
                last_active_ms: 1,
                tool_requirements: Default::default(),
                anchor: agent_runtime::task::TaskAnchor {
                    original_goal: "repair the subject".into(),
                    ..Default::default()
                },
                resume: state,
                turn_intent: String::new(),
                directive_history: Default::default(),
                current_directive: None,
            }],
            active: Some(fixture.task),
            completed: Vec::new(),
        },
        current_task_id: Some(fixture.task),
        focus_revision: 0,
        last_surface_revision: 0,
        context: json!({}),
        capabilities: Vec::new(),
        authority: None,
        snapshot_sequence: 1,
        capability_generation: 0,
        unresolved_ack_debts: Vec::new(),
        event_cover_seq: 0,
        terminal_commit: false,
    }
}

#[test]
fn interrupted_native_receipts_always_produce_restorable_checkpoints() {
    use ExecutionProcessState::*;
    let fixture = NativeFixture::new();
    let arguments = json!({"argv":["offline-fixture","subject"]});
    for (kind, exit_code, success, pending, failures) in [
        (Stopped, None, None, false, 1),
        (Cancelled, None, None, false, 1),
        (TimedOut, None, None, false, 1),
        (Stopped, Some(0), Some(true), false, 1),
        (Exited, Some(1), Some(false), true, 1),
        (Exited, Some(0), Some(true), false, 0),
        (Exited, Some(0), Some(true), true, 0),
        (Running, None, None, false, 0),
    ] {
        let mut receipt = fixture.process("terminal-poll", &arguments, true, None, 10);
        receipt.tool_name = "process.session".into();
        let mut invocation = receipt
            .native_execution_facts()
            .unwrap()
            .invocation()
            .unwrap()
            .clone();
        invocation.identity.tool_name = "process.session".into();
        invocation.identity.call_id = "session-start".into();
        receipt.set_native_execution_facts(
            receipt
                .native_execution_facts()
                .unwrap()
                .with_invocation(Some(invocation))
                .with_process_session_id(&agent_contracts::ContextItemId::new().to_string())
                .with_process_outcome(ExecutionProcessOutcome {
                    state: kind,
                    exit_code,
                    success,
                    output_pending: pending,
                }),
        );
        let mut state = ExecutionState::default();
        state.observe_tool_with_digest(&receipt, 1, 1, &digest(&arguments));
        assert_eq!(
            state.unresolved_failed_command_count(),
            failures,
            "{kind:?}"
        );
        assert_eq!(
            state.view().repair_observation.is_some(),
            failures > 0,
            "{kind:?}"
        );
        checkpoint(&fixture, state.clone())
            .validate()
            .unwrap_or_else(|error| panic!("{kind:?}: {error}"));
        state.observe_tool_with_digest(&receipt, 1, 2, &digest(&arguments));
        assert_eq!(state.unresolved_failed_command_count(), failures);
        let restored: ExecutionState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        checkpoint(&fixture, restored.clone()).validate().unwrap();
        assert!(restored.verifications.is_empty());
        assert!(!restored.execution_ready());
    }
}

#[test]
fn native_failure_survives_diagnostics_and_checkpoint_until_its_own_success() {
    let fixture = NativeFixture::new();
    let mut state = ExecutionState::default();
    state.observe_tool(
        &resource("source-v1", "fs.read", b"source version one"),
        1,
        1,
    );
    let arguments = json!({"argv":["offline-fixture","subject"]});
    let failed = fixture.process("subject-failed", &arguments, false, None, 10);
    state.observe_tool_with_digest(&failed, 1, 2, &digest(&arguments));
    assert_eq!(state.unresolved_failed_command_count(), 1);
    assert_eq!(
        state
            .view()
            .repair_observation
            .as_ref()
            .map(|row| row.call_id.as_str()),
        Some("subject-failed")
    );

    for index in 0..8 {
        let diagnostic = json!({"argv":["offline-fixture","diagnostic",index]});
        let output = fixture.process(
            &format!("diagnostic-{index}"),
            &diagnostic,
            true,
            None,
            20 + index * 2,
        );
        state.observe_tool_with_digest(&output, 1, 3 + index, &digest(&diagnostic));
    }
    assert_eq!(state.validation_observations.len(), 4);
    assert!(
        state
            .validation_observations
            .iter()
            .all(|row| row.call_id != "subject-failed"),
        "the original failure really left the recent-call ring"
    );
    let wire = serde_json::to_vec(&state).unwrap();
    let mut restored: ExecutionState = serde_json::from_slice(&wire).unwrap();
    checkpoint(&fixture, restored.clone()).validate().unwrap();
    let retained = restored.view().repair_observation.unwrap();
    assert_eq!(retained.call_id, "subject-failed");
    assert!(
        retained
            .output_tail
            .contains("ORIGINAL_NATIVE_FAILURE_FIXTURE")
    );
    assert_eq!(
        retained.invocation.unwrap().identity.task_id,
        Some(fixture.task)
    );

    let failed_again = fixture.process("subject-failed-again", &arguments, false, None, 45);
    restored.observe_tool_with_digest(&failed_again, 1, 11, &digest(&arguments));
    assert_eq!(restored.unresolved_failed_command_count(), 1);
    assert_eq!(restored.failed_commands[0].attempts, 2);
    checkpoint(&fixture, restored.clone()).validate().unwrap();

    restored.observe_tool(
        &resource("source-v2", "fs.write", b"source version two"),
        1,
        12,
    );
    assert_eq!(restored.unresolved_failed_command_count(), 1);
    assert_eq!(
        restored.view().repair_observation.unwrap().call_id,
        "subject-failed"
    );
    let reload_args = json!({"argv":["offline-fixture","reload-only"]});
    let reload = fixture.process("reload-only", &reload_args, true, None, 50);
    restored.observe_tool_with_digest(&reload, 1, 13, &digest(&reload_args));
    assert_eq!(
        restored.unresolved_failed_command_count(),
        1,
        "a successful reload fixture does not demonstrate the failed condition recovered"
    );

    let success = fixture.process("subject-rechecked", &arguments, true, None, 60);
    restored.observe_tool_with_digest(&success, 1, 14, &digest(&arguments));
    assert_eq!(restored.unresolved_failed_command_count(), 0);
    assert!(restored.view().repair_observation.is_none());
    assert!(restored.verifications.is_empty());
    assert!(
        !restored.execution_ready(),
        "incident closure cannot mint trusted task verification"
    );
}

#[test]
fn equivalent_launch_of_another_validation_subject_cannot_close_the_failure() {
    let fixture = NativeFixture::new();
    let mut state = ExecutionState::default();
    let subject = |target: &str, phase| ValidationScope {
        target: target.into(),
        phase,
        recheck_of: None,
    };
    // Native scopes are host observations. Even exact raw operation identity
    // does not waive the subject bound into an earlier trusted receipt.
    let failed_args = json!({"argv":["offline-fixture"]});
    let failed = fixture.process(
        "candidate-a-failed",
        &failed_args,
        false,
        Some(subject("subject-a", ValidationPhase::Candidate)),
        10,
    );
    state.observe_tool_with_digest(&failed, 1, 1, &digest(&failed_args));
    for (index, (target, phase)) in [
        ("subject-b", ValidationPhase::Candidate),
        ("subject-a", ValidationPhase::Reference),
    ]
    .into_iter()
    .enumerate()
    {
        let output = fixture.process(
            &format!("different-subject-{index}"),
            &failed_args,
            true,
            Some(subject(target, phase)),
            20 + index as u64 * 2,
        );
        state.observe_tool_with_digest(&output, 1, 2 + index as u64, &digest(&failed_args));
        assert_eq!(
            state.unresolved_failed_command_count(),
            1,
            "exact operation identity cannot override a different declared subject or phase"
        );
    }
    let recheck = fixture.process(
        "candidate-a-rechecked",
        &failed_args,
        true,
        Some(ValidationScope {
            recheck_of: Some("candidate-a-failed".into()),
            ..subject("subject-a", ValidationPhase::Candidate)
        }),
        30,
    );
    state.observe_tool_with_digest(&recheck, 1, 4, &digest(&failed_args));
    assert_eq!(state.unresolved_failed_command_count(), 0);
    assert!(state.view().repair_observation.is_none());
    assert!(!state.execution_ready());
}

#[test]
fn retained_witness_rejects_a_foreign_task_and_directive_change_only_resets_attention() {
    let fixture = NativeFixture::new();
    let mut state = ExecutionState::default();
    let arguments = json!({"argv":["offline-fixture","subject"]});
    let failed = fixture.process("subject-failed", &arguments, false, None, 10);
    state.observe_tool_with_digest(&failed, 1, 1, &digest(&arguments));
    for index in 0..8 {
        let other_args = json!({"argv":["offline-fixture","other",index]});
        let other = fixture.process(
            &format!("other-{index}"),
            &other_args,
            true,
            None,
            20 + index * 2,
        );
        state.observe_tool_with_digest(&other, 1, 2 + index, &digest(&other_args));
    }
    let checkpoint = checkpoint(&fixture, state.clone());
    checkpoint.validate().unwrap();
    let mut wire = serde_json::to_value(&checkpoint).unwrap();
    wire["tasks"]["tasks"][0]["resume"]["repair_focus"]["observation"]["invocation"]["identity"]
        ["task_id"] = json!(TaskId::new());
    let corrupt: RuntimeCheckpoint = serde_json::from_value(wire).unwrap();
    assert!(
        corrupt.validate().is_err(),
        "a foreign-task retained witness must be refused before restore"
    );

    let mut positive_wire = serde_json::to_value(&checkpoint).unwrap();
    let witness = &mut positive_wire["tasks"]["tasks"][0]["resume"]["repair_focus"]["observation"];
    witness["ok"] = json!(true);
    witness["process"]["success"] = json!(true);
    witness["process"]["exit_code"] = json!(0);
    let false_positive: RuntimeCheckpoint = serde_json::from_value(positive_wire).unwrap();
    assert!(
        false_positive.validate().is_err(),
        "a retained failure witness cannot be replaced by an unlinked positive observation"
    );

    state.on_user_turn("change the investigation focus");
    assert!(state.view().repair_observation.is_none());
    assert_eq!(state.unresolved_failed_command_count(), 1);
    assert!(state.verifications.is_empty());
    assert!(!state.execution_ready());
}
