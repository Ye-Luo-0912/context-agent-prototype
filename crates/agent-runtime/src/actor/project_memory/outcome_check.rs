//! A completed registered process is a result in its own right. It says
//! nothing about whether the final answer or a navigation choice was good.
use super::*;
use crate::execution::task_notes::guide_outcomes::results::Check;
use agent_contracts::{
    ArtifactLocator, ExecutionProcessState, ToolFailureClass, VerificationProbe,
};

/// Require the actual conclusive verification receipt of this operation,
/// before any compact transcript or later invocation can replace it.
pub(super) fn observed(
    turn: &ActiveTurn,
    input: &ModelInput,
    owner: TaskId,
    since: usize,
    probes: &[VerificationProbe],
) -> Option<Check> {
    let [
        TurnFrameStep::AssistantToolCalls { calls, .. },
        TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            disposition: ToolResultDisposition::PersistObservation,
            ..
        },
    ] = turn.turn_frame.steps.get(since..)?
    else {
        return None;
    };
    let [call] = calls.as_slice() else {
        return None;
    };
    if call.name != "verify.run"
        || call.id.is_empty()
        || call.id != output.call_id
        || output.tool_name != call.name
        || output.metadata["artifact_truncated"] != false
        || output.metadata["pipes_drained"] != true
        || !matches!(input.turn_frame.steps.as_slice(),[..,TurnFrameStep::AssistantToolCalls{calls:shown,..},
            TurnFrameStep::ToolResult{output:sent,..}] if shown==calls && sent.call_id==call.id &&
            sent.tool_name==call.name && sent.ok==output.ok && sent.model_content==output.model_content)
    {
        return None;
    }
    let native = output.native_execution_facts()?;
    let probe = facts.verification_probe()?;
    let digest = facts.verification_source_digest()?;
    let identity = &facts.invocation()?.identity;
    let receipt = ArtifactLocator::parse_sealed(output.artifact_ref.as_deref()?).ok()?;
    let current = turn.execution.latest_recipe_fact(&probe.recipe_id)?;
    let observed = current.recipe_observation.as_deref()?;
    let code =
        turn.execution
            .procedural_verification_exit(current, probes, Some(turn.turn_id), true)?;
    let counts = observed.reported_counts?;
    if !turn.execution.verification_fact_basis_is_current(current)
        || !observed.source_read_only
        || !observed.exited
        || !observed.source_scope.is_project()
        || !probe.is_valid()
        || observed.probe != *probe
        || observed.source_digest != Some(digest)
        || current.evidence_ref != output.artifact_ref
        || current.ok != output.ok
        || counts.executed == 0
        || counts.skipped != 0
        || !counts.is_fully_classified()
        || counts.has_inconclusive()
        || !matches!(current.observation_window_ms,Some((start,end)) if end>=start)
        || identity.task_id != Some(owner)
        || identity.run_id.0.is_nil()
        || identity.turn_id != turn.turn_id
        || identity.call_id != call.id
        || identity.tool_name != call.name
        || identity.argument_digest != ArgumentDigest::from_json(&call.arguments)
        || call.arguments != serde_json::json!({"recipe_id":probe.recipe_id})
        || receipt.owner() != "process"
        || receipt.run_id() != identity.run_id
    {
        return None;
    }
    for facts in [facts.as_ref(), &native] {
        let p = facts.process_outcome()?;
        if facts.approval_refusal().is_some()
            || facts.may_mutate_workspace() != Some(false)
            || facts.verification_probe() != Some(probe)
            || facts.verification_source_digest() != Some(digest)
            || facts.verification_source_scope() != observed.source_scope
            || facts.observation_window_ms() != current.observation_window_ms
            || facts.invocation()?.identity != *identity
            || p.state != ExecutionProcessState::Exited
            || p.output_pending
            || p.exit_code != Some(code)
            || p.success != Some(output.ok)
            || facts.failure_diagnosis().map(|f| f.class)
                != (!output.ok).then_some(ToolFailureClass::ProcessExit)
        {
            return None;
        }
    }
    Some(Check {
        recipe: Check::identity(probe)?,
        source: digest,
        passed: output.ok,
    })
}

/// A draft review can separate the last visible tool result from commit.
/// Recheck its identity and any invalidation observed in that interval.
pub(super) fn still_current(turn: &ActiveTurn, at: usize, check: Check) -> bool {
    let Some(TurnFrameStep::ToolResult {
        output,
        facts: Some(facts),
        ..
    }) = turn.turn_frame.steps.get(at)
    else {
        return false;
    };
    let Some(probe) = facts.verification_probe() else {
        return false;
    };
    let Some(fact) = turn.execution.latest_recipe_fact(&probe.recipe_id) else {
        return false;
    };
    fact.ok == check.passed
        && fact.evidence_ref == output.artifact_ref
        && Check::identity(probe) == Some(check.recipe)
        && fact
            .recipe_observation
            .as_ref()
            .is_some_and(|o| o.source_digest == Some(check.source))
        && turn.execution.verification_fact_basis_is_current(fact)
        && turn
            .execution
            .procedural_verification_exit(
                fact,
                std::slice::from_ref(probe),
                Some(turn.turn_id),
                true,
            )
            .is_some()
}
