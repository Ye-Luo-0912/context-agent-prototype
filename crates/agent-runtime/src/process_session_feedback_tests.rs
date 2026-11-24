use super::*;
use agent_contracts::{
    OperationId, ProcessSessionInventory, ProcessSessionObservation, ProcessSessionStatus,
};

#[test]
fn session_inventory_and_recovery_advice_share_the_existing_prompt_cap() {
    let task = TaskId::new();
    let sessions = (0..16)
        .map(|_| ProcessSessionObservation {
            task_id: Some(task),
            session_id: agent_contracts::ContextItemId::new().to_string(),
            start_operation_id: OperationId::new(),
            start_arguments_digest: "a".repeat(64),
            pid: Some(4242),
            status: ProcessSessionStatus::Running,
            observed_at_ms: 1791566136285,
            elapsed_ms: 100000,
            quiet_polls: 7,
            last_new_output_bytes: 0,
            output_pending: false,
            exit_code: None,
        })
        .collect();
    let progress=TaskProgressView {
        process_sessions:Some(ProcessSessionInventory {sessions,incomplete:false}),
        validation_observations:vec![agent_contracts::ValidationObservationView {
            declared_scope: None,
            reported: None, output_ref: None, output_tail: String::new(), output_tail_partial: false, output_head: String::new(), output_snapshot: None, invocation: None,
            process: None, source_versions: Vec::new(),
            call_id:"latest-native-scope".into(),tool_name:"process.run".into(),ok:false,
            observed_world_revision:0,observation_window_ms:(1791780895378,1791780900412),
            source_basis:Vec::new(),host_verification:false,
            launch_context:Some(agent_contracts::ExecutionLaunchContext {
                platform:agent_contracts::ExecutionLaunchPlatform::Linux,effective_uid:Some(0),
                environment_inherited: None,
            }),
        }],
        decision_budget:Some(agent_contracts::ModelDecisionBudget {current_round:321,max_rounds:400}),
        delivery_warning:Some("EXECUTION DELIVERY STALL: preserve the matching failure check.\n{\"execution_recovery_advice\":{\"suggestion_only\":true,\"unresolved_conditions\":[{\"tool\":\"process.run\",\"failure_class\":\"process_exit\",\"retry_condition\":\"inspect_failure_and_effect_outcome_before_any_retry\"}],\"omitted_conditions\":0}}".into()),
        ..Default::default()
    };
    let before = progress.clone();
    let rendered = render_task_progress(&progress);
    assert!(rendered.chars().count() <= agent_contracts::MAX_TASK_PROGRESS_PROMPT_CHARS);
    assert!(rendered.contains("PROCESS SESSION HANDLES"));
    assert!(rendered.contains("session_id"));
    assert!(rendered.contains("start_operation_id"));
    assert!(rendered.contains("\"pid\":4242"));
    assert!(rendered.contains("not a handle"));
    assert!(rendered.contains("omitted=14"));
    assert!(rendered.contains("round 321 of 400"));
    assert!(rendered.contains("VALIDATION OBSERVATIONS"));
    assert!(rendered.contains("\"effective_uid\":0"));
    assert!(rendered.contains("\"api_ok\":false"));
    assert!(rendered.contains("inspect_failure_and_effect_outcome_before_any_retry"));
    assert_eq!(before, progress, "presentation must not change authority");
    for line in rendered.lines().filter(|line| line.starts_with('{')) {
        serde_json::from_str::<serde_json::Value>(line).unwrap();
    }
}

#[test]
fn incomplete_session_inventory_is_not_rendered_as_empty_success() {
    let inventory = ProcessSessionInventory {
        sessions: Vec::new(),
        incomplete: true,
    };
    let rendered = render_task_progress(&TaskProgressView {
        process_sessions: Some(inventory),
        ..Default::default()
    });
    assert!(rendered.contains("incomplete=true"));
    assert!(!rendered.contains("no active processes"));
    assert!(render_process_sessions(&ProcessSessionInventory::default()).is_none());
}

#[test]
fn active_handles_do_not_bury_latest_failed_process_or_promote_poll_success() {
    let task = TaskId::new();
    let make = |session_id: &str, status, exit_code, observed_at_ms| ProcessSessionObservation {
        task_id: Some(task),
        session_id: session_id.into(),
        start_operation_id: OperationId::new(),
        start_arguments_digest: "a".repeat(64),
        pid: None,
        status,
        observed_at_ms,
        elapsed_ms: 10,
        quiet_polls: 0,
        last_new_output_bytes: 0,
        output_pending: false,
        exit_code,
    };
    let inventory = ProcessSessionInventory {
        incomplete: false,
        sessions: vec![
            make("active-first", ProcessSessionStatus::Running, None, 30),
            make("active-second", ProcessSessionStatus::Running, None, 29),
            make("old-failure", ProcessSessionStatus::Exited, Some(3), 10),
            make("latest-failure", ProcessSessionStatus::Exited, Some(1), 20),
        ],
    };
    let before = inventory.clone();
    let text = render_process_sessions(&inventory).unwrap();
    assert!(text.contains("active-first") && text.contains("latest-failure"));
    assert!(!text.contains("active-second") && !text.contains("old-failure"));
    assert!(text.contains("\"process_success\":false"));
    assert!(text.contains("API success is not process/requirement success"));
    assert!(text.contains("Inspect prior effects") && text.contains("omitted=2"));
    assert_eq!(before, inventory);
    let unknown = ProcessSessionInventory {
        incomplete: true,
        sessions: vec![make(
            "signal-or-unknown",
            ProcessSessionStatus::Exited,
            None,
            40,
        )],
    };
    let text = render_process_sessions(&unknown).unwrap();
    assert!(
        text.contains("\"process_success\":null") && !text.contains("\"process_success\":true")
    );
}

#[test]
fn role_diagnostic_is_advisory_and_retirement_requires_matching_payload() {
    use crate::execution::ExecutionState;
    let mut state = ExecutionState::default();
    let output = agent_contracts::tool_failure_output(
        "call",
        "context.manage",
        agent_contracts::ToolFailureClass::SchemaMismatch,
        "wrong role",
        "wrong role",
        serde_json::json!({"executed":false,"tool_role_repair":"task.manage","role_repair_key":"a".repeat(64)}),
    ).with_native_execution_facts(agent_contracts::ToolExecutionFacts::empty().with_mutation_bound(false));
    state.observe_progress_role_diagnostic(&output);
    assert!(
        !state.has_failures(),
        "pure argument advice cannot become completion debt"
    );
    assert!(state.view().argument_role_repair.is_some());
    state.retire_progress_role_diagnostic(&"b".repeat(64));
    assert!(state.progress_role_diagnostic.is_some());
    state.retire_progress_role_diagnostic(&"a".repeat(64));
    assert!(state.progress_role_diagnostic.is_none());
}

#[test]
fn validation_windows_are_bounded_evidence_not_continuous_or_deployment_pass() {
    let progress = TaskProgressView {
        workspace_revision: 3,
        validation_observations: vec![agent_contracts::ValidationObservationView {
            declared_scope: None,
            reported: None,
            output_ref: None,
            output_tail: String::new(),
            output_tail_partial: false,
            output_head: String::new(),
            output_snapshot: None,
            invocation: None,
            process: None,
            source_versions: Vec::new(),
            call_id: "sample".into(),
            tool_name: "process.run".into(),
            ok: true,
            observed_world_revision: 2,
            observation_window_ms: (100, 150),
            source_basis: Vec::new(),
            host_verification: false,
            launch_context: Some(agent_contracts::ExecutionLaunchContext {
                platform: agent_contracts::ExecutionLaunchPlatform::Linux,
                effective_uid: Some(0),
                environment_inherited: None,
            }),
        }],
        ..Default::default()
    };
    let text = render_task_progress(&progress);
    assert!(text.contains("VALIDATION OBSERVATIONS"));
    assert!(text.contains("\"effective_uid\":0"));
    assert!(text.contains("\"deployment_user\":\"unknown\""));
    assert!(text.contains("\"world_epoch_matches\":false"));
    assert!(text.contains("\"continuous_coverage\":\"unknown\""));
    assert!(text.contains("\"running_version\":\"unknown\""));
    assert!(text.chars().count() <= agent_contracts::MAX_TASK_PROGRESS_PROMPT_CHARS);
}

#[test]
fn clean_launch_policy_is_visible_without_promoting_deployment_or_acceptance() {
    let mut progress = TaskProgressView {
        validation_observations: vec![agent_contracts::ValidationObservationView {
            declared_scope: None,
            reported: None,
            output_ref: None,
            output_tail: String::new(),
            output_tail_partial: false,
            output_head: String::new(),
            output_snapshot: None,
            invocation: None,
            process: None,
            source_versions: Vec::new(),
            call_id: "clean-check".into(),
            tool_name: "process.run".into(),
            ok: false,
            observed_world_revision: 0,
            observation_window_ms: (10, 20),
            source_basis: Vec::new(),
            host_verification: false,
            launch_context: Some(agent_contracts::ExecutionLaunchContext {
                platform: agent_contracts::ExecutionLaunchPlatform::Linux,
                effective_uid: Some(0),
                environment_inherited: Some(false),
            }),
        }],
        ..Default::default()
    };
    let before = progress.clone();
    let text = render_task_progress(&progress);
    assert!(text.contains("\"environment_inherited\":false"));
    assert!(text.contains("\"deployment_user\":\"unknown\""));
    assert!(text.contains("\"rematerialized_artifact\":\"unknown\""));
    assert!(!text.contains("exact_host_pass=true"));
    assert_eq!(before, progress);
    progress.validation_observations[0]
        .launch_context
        .as_mut()
        .unwrap()
        .environment_inherited = None;
    assert!(!render_task_progress(&progress).contains("environment_inherited"));
}
