//! Observation lifecycle and exact catalog navigation from captured facts.
//! API completion, child completion and a child report are independent.
//! Labels are historical retrieval keys, never lifecycle roots or authority.
use agent_contracts::{ContextItem, ExecutionProcessState, Label, ToolExecutionFacts, ToolOutput};

pub(crate) struct Observation {
    pub failed: bool,
    pub can_verify: bool,
}

pub(crate) fn classify(output: &ToolOutput, facts: Option<&ToolExecutionFacts>) -> Observation {
    let process = facts.and_then(ToolExecutionFacts::process_outcome);
    let report = facts.and_then(ToolExecutionFacts::reported_validation);
    let failed = !output.ok
        || facts
            .and_then(ToolExecutionFacts::failure_diagnosis)
            .is_some()
        || process.is_some_and(|p| {
            p.success == Some(false)
                || matches!(
                    p.state,
                    ExecutionProcessState::TimedOut | ExecutionProcessState::Cancelled
                )
        })
        || report.is_some_and(|r| !r.invalid && r.failed > 0);
    let can_verify = output.ok
        && !failed
        && process.is_none_or(|p| {
            p.state == ExecutionProcessState::Exited && p.success == Some(true) && !p.output_pending
        })
        && report.is_none_or(|r| !r.invalid && r.failed == 0 && r.unknown == 0);
    Observation { failed, can_verify }
}

pub(crate) fn index_identity(
    item: &mut ContextItem,
    call_id: &str,
    facts: Option<&ToolExecutionFacts>,
) {
    let Some(facts) = facts else { return };
    let Some(invocation) = facts.invocation() else {
        return;
    };
    if invocation.identity.task_id != item.task_id {
        return;
    }
    // No stdout, argv, caller intent or arbitrary producer metadata enters
    // these keys. The native invocation has already passed its bounded check.
    let identity = &invocation.identity;
    for key in [
        format!("execution/tool/{}", identity.tool_name),
        format!("execution/call/{}", identity.call_id),
        format!("execution/operation/{}", identity.operation_id),
    ] {
        item.tags.push(Label::extension(key));
    }
    // A poll's immutable origin names the start call; its current Runtime
    // call id is a separate lookup route to this particular observation.
    if call_id != identity.call_id
        && !call_id.is_empty()
        && call_id.len() <= agent_contracts::MAX_OPERATION_CALL_ID_BYTES
        && !call_id.chars().any(char::is_control)
    {
        item.tags
            .push(Label::extension(format!("execution/call/{call_id}")));
    }
    if let Some(session_id) = facts.process_session_id() {
        item.tags
            .push(Label::extension(format!("execution/session/{session_id}")));
    }
}
