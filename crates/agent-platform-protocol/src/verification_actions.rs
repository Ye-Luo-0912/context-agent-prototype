//! Read-only, bounded projection of verification actions from trusted runtime events.
use agent_contracts::{
    ApprovalRefusalKind, ArgumentDigest, ExecutionProcessOutcome, RunId, RuntimeEvent,
    RuntimeEventEnvelope, TaskId, TurnId,
};
use serde::{Deserialize, Serialize};

use crate::{ValidationError, ValidationResult, work::validate_text};

pub const WORK_TASK_VERIFICATION_ACTIONS_V1: &str = "task_verification_actions_v1";
pub const MAX_VERIFICATION_ACTIONS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkVerificationAction {
    pub run_id: RunId,
    pub turn_id: TurnId,
    pub sequence: u64,
    pub call_id: String,
    pub recipe_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prerequisite_recipe_id: Option<String>,
    pub outcome: WorkVerificationActionOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkVerificationActionOutcome {
    AwaitingDispatch,
    NotStarted { reason: WorkVerificationNoLaunch },
    ProcessObserved { process: ExecutionProcessOutcome },
    Unconfirmed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkVerificationNoLaunch {
    ConditionUnmet,
    PrerequisiteUnconfirmed,
    PrerequisiteChangedBeforeLaunch,
    ApprovalDenied,
    ApprovalCheckFailed,
}

impl WorkVerificationNoLaunch {
    pub fn description(self) -> &'static str {
        match self {
            Self::ConditionUnmet => "execution condition not met",
            Self::PrerequisiteUnconfirmed => "prerequisite result unconfirmed",
            Self::PrerequisiteChangedBeforeLaunch => {
                "prerequisite source unconfirmed after approval"
            }
            Self::ApprovalDenied => "approval denied",
            Self::ApprovalCheckFailed => "approval check failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkTaskVerificationActionsResponse {
    pub task_id: TaskId,
    pub complete: bool,
    /// Latest actions first, including actions blocked before process launch.
    pub actions: Vec<WorkVerificationAction>,
}

impl WorkTaskVerificationActionsResponse {
    pub fn validate(&self) -> ValidationResult<()> {
        const FIELD: &str = "work.task_verification_actions_v1";
        if self.task_id.0.is_nil() || self.actions.len() > MAX_VERIFICATION_ACTIONS {
            return Err(ValidationError::new(FIELD, "invalid task or action count"));
        }
        let mut identities = std::collections::HashSet::new();
        for action in &self.actions {
            validate_text(FIELD, &action.call_id, 240)?;
            validate_text(FIELD, &action.recipe_id, 240)?;
            if let Some(recipe) = &action.prerequisite_recipe_id {
                validate_text(FIELD, recipe, 240)?;
            }
            if action.run_id.0.is_nil()
                || action.turn_id.0.is_nil()
                || action.sequence == 0
                || !identities.insert((action.run_id, action.turn_id, &action.call_id))
            {
                return Err(ValidationError::new(
                    FIELD,
                    "invalid or duplicate action identity",
                ));
            }
        }
        Ok(())
    }
}

/// A single run's journal projection. Call IDs are scoped to the run and
/// turn. Terminal-only refusals require a proven task-bound model dispatch.
pub fn project_verification_actions(
    events: &[RuntimeEventEnvelope],
    task: TaskId,
) -> (Vec<WorkVerificationAction>, bool) {
    use WorkVerificationActionOutcome as Outcome;
    let mut actions: Vec<WorkVerificationAction> = Vec::new();
    let mut dispatch = None;
    let mut active = None;
    let mut admitted = None;
    let mut bounded = false;
    for row in events {
        match &row.event {
            RuntimeEvent::ModelDispatchRecordedV1 { context, directive } => {
                dispatch = directive
                    .as_ref()
                    .filter(|d| d.task_id == task)
                    .map(|_| (context.turn_id, context.operation_id));
            }
            RuntimeEvent::ModelStarted {
                turn_id,
                operation_id,
                ..
            } => {
                active = dispatch
                    .take()
                    .filter(|identity| identity == &(*turn_id, *operation_id))
                    .map(|_| *turn_id);
                admitted = None;
            }
            RuntimeEvent::OperationAccepted { snapshot } => {
                let id = &snapshot.identity;
                admitted = (snapshot.validate().is_ok()
                    && id.tool_name == "verify.run"
                    && id.run_id == row.run_id
                    && id.task_id == Some(task))
                .then_some(id);
            }
            RuntimeEvent::ToolStarted { call } if call.name == "verify.run" => {
                if let Some(id) = admitted.take().filter(|id| {
                    id.call_id == call.id
                        && id.argument_digest == ArgumentDigest::from_json(&call.arguments)
                }) && let Some(recipe) = recipe_id(&call.arguments)
                {
                    if actions.iter().any(|action| {
                        action.run_id == row.run_id
                            && action.turn_id == id.turn_id
                            && action.call_id == call.id
                    }) {
                        bounded = true;
                        continue;
                    }
                    if actions.len() == MAX_VERIFICATION_ACTIONS {
                        actions.remove(0);
                        bounded = true;
                    }
                    actions.push(WorkVerificationAction {
                        run_id: row.run_id,
                        turn_id: id.turn_id,
                        sequence: row.seq,
                        call_id: call.id.clone(),
                        recipe_id: recipe.into(),
                        prerequisite_recipe_id: None,
                        outcome: Outcome::AwaitingDispatch,
                    });
                }
            }
            RuntimeEvent::ToolFinished { output, facts } if output.tool_name == "verify.run" => {
                if output.call_id.is_empty()
                    || output.call_id.chars().count() > 240
                    || facts.as_ref().is_some_and(|f| f.validate().is_err())
                {
                    continue;
                }
                let facts = facts.as_ref().map(|f| &f.facts);
                let process = facts.and_then(|f| f.process_outcome());
                let invocation = facts.and_then(|f| f.invocation()).map(|f| &f.identity);
                let native_turn = invocation
                    .filter(|id| {
                        id.run_id == row.run_id
                            && id.task_id == Some(task)
                            && id.call_id == output.call_id
                            && id.tool_name == output.tool_name
                    })
                    .map(|id| id.turn_id);
                let Some(turn_id) = native_turn.or(active) else {
                    continue;
                };
                let position = actions.iter().rposition(|a| {
                    a.run_id == row.run_id && a.turn_id == turn_id && a.call_id == output.call_id
                });
                let outcome = if let Some(process) = process.filter(|_| native_turn.is_some()) {
                    Outcome::ProcessObserved {
                        process: process.clone(),
                    }
                } else if !output.ok
                    && output.artifact_ref.is_none()
                    && process.is_none()
                    && invocation.is_none()
                {
                    let reason = if position.is_some() {
                        facts
                            .and_then(|f| f.approval_refusal())
                            .map(|reason| match reason.kind {
                                ApprovalRefusalKind::PolicyDenied => {
                                    WorkVerificationNoLaunch::ApprovalDenied
                                }
                                ApprovalRefusalKind::CheckFailed => {
                                    WorkVerificationNoLaunch::ApprovalCheckFailed
                                }
                            })
                            .or_else(|| {
                                (output.metadata["code"]
                                    == "core.verification_prelaunch_unconfirmed"
                                    && output.metadata["executed"] == false)
                                    .then_some(
                                        WorkVerificationNoLaunch::PrerequisiteChangedBeforeLaunch,
                                    )
                            })
                    } else if output.metadata["executed"] == false && facts.is_none() {
                        match output.metadata["code"].as_str() {
                            Some("runtime.verification_condition_unmet") => {
                                Some(WorkVerificationNoLaunch::ConditionUnmet)
                            }
                            Some("runtime.verification_prerequisite_unconfirmed") => {
                                Some(WorkVerificationNoLaunch::PrerequisiteUnconfirmed)
                            }
                            _ => None,
                        }
                    } else {
                        None
                    };
                    reason.map_or(Outcome::Unconfirmed, |reason| Outcome::NotStarted {
                        reason,
                    })
                } else {
                    Outcome::Unconfirmed
                };
                if let Some(index) = position {
                    let entry = actions.remove(index);
                    actions.push(WorkVerificationAction {
                        sequence: row.seq,
                        outcome,
                        ..entry
                    });
                } else if (matches!(outcome, Outcome::NotStarted { .. }) || native_turn.is_some())
                    && let Some(recipe) = facts
                        .and_then(|f| f.verification_probe())
                        .map(|probe| probe.recipe_id.as_str())
                        .or_else(|| recipe_id(&output.metadata))
                {
                    if actions.len() == MAX_VERIFICATION_ACTIONS {
                        actions.remove(0);
                        bounded = true;
                    }
                    actions.push(WorkVerificationAction {
                        run_id: row.run_id,
                        turn_id,
                        sequence: row.seq,
                        call_id: output.call_id.clone(),
                        recipe_id: recipe.into(),
                        prerequisite_recipe_id: if matches!(
                            outcome,
                            Outcome::NotStarted {
                                reason: WorkVerificationNoLaunch::ConditionUnmet
                                    | WorkVerificationNoLaunch::PrerequisiteUnconfirmed
                            }
                        ) {
                            usable_recipe(&output.metadata["prerequisite_recipe_id"])
                                .map(str::to_owned)
                        } else {
                            None
                        },
                        outcome,
                    });
                }
            }
            RuntimeEvent::TurnCompleted
            | RuntimeEvent::TurnFailed { .. }
            | RuntimeEvent::TurnCancelled { .. }
            | RuntimeEvent::FocusChanged { .. }
            | RuntimeEvent::FocusCleared => {
                active = None;
                admitted = None;
            }
            _ => {}
        }
    }
    for action in &mut actions {
        if action.outcome == WorkVerificationActionOutcome::AwaitingDispatch
            && active != Some(action.turn_id)
        {
            action.outcome = WorkVerificationActionOutcome::Unconfirmed;
        }
    }
    actions.reverse();
    (actions, bounded)
}

fn recipe_id(value: &serde_json::Value) -> Option<&str> {
    usable_recipe(&value["recipe_id"])
}

fn usable_recipe(value: &serde_json::Value) -> Option<&str> {
    value
        .as_str()
        .filter(|value| validate_text("verification_actions.recipe_id", value, 240).is_ok())
}
