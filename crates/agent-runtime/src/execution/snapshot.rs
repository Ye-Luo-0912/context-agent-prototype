//! One BeforeModel projection of execution truth.
//!
//! Prompt, ContextHints, and tool-surface policy all read this snapshot.
//! Do not clone `ExecutionState` and replay `TurnFrame` per consumer.

use agent_contracts::{
    ResourceKey, TaskProgressView, TaskVerificationView, VerificationProgressState,
};

use crate::task::TaskAnchor;

use super::{
    ExecutionState, RoundNeeds, VerificationCause, VerificationCoverage, VerificationState,
    derive_round_needs,
};

/// Derived verification fields for one round. Stored obligation/evidence
/// facts live on [`ExecutionState`]; this is the projection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationProjection {
    pub validity: VerificationState,
    pub due: bool,
    pub cause: VerificationCause,
    pub coverage: VerificationCoverage,
    pub required_for_completion: bool,
}

/// Single BeforeModel snapshot. Capture once after revalidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoundExecutionSnapshot {
    pub progress: TaskProgressView,
    pub foreground_resources: Vec<ResourceKey>,
    pub verification: VerificationProjection,
    pub needs: RoundNeeds,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecipeFailureFollowUp {
    pub recipe_id: String,
    pub recipe_revision: String,
    pub observed_world: u64,
    pub current_world: u64,
    pub excerpt: Option<String>,
    pub artifact: String,
}

impl RoundExecutionSnapshot {
    pub fn capture(
        state: &mut ExecutionState,
        turn_intent: &str,
        focus_goal: Option<&str>,
        anchor: Option<&TaskAnchor>,
        has_external_context: bool,
        task_verification: Option<Box<TaskVerificationView>>,
    ) -> Self {
        use VerificationProgressState as State;
        let due = task_verification.as_ref().map_or_else(
            || state.verification_due_now(turn_intent),
            |view| {
                let waiting = ExecutionState::turn_requests_complete(turn_intent)
                    || ExecutionState::turn_requests_verify(turn_intent);
                if !view.criteria.is_empty() {
                    return view.criteria.iter().any(|row| {
                        row.state == State::Failed || (waiting && row.state != State::Current)
                    });
                }
                !view.recipes.iter().any(|row| row.state == State::Current)
                    && (waiting || view.recipes.iter().any(|row| row.state == State::Failed))
            },
        );
        // Current/evolvable scope selects advisory rows. Historical origin
        // and mere age cannot resolve a still-open failure.
        let mut working_set = vec![turn_intent];
        if let Some(anchor) = anchor {
            working_set.push(&anchor.current_interpretation);
            working_set.push(&anchor.next_action);
            working_set.extend(anchor.open_loops.iter().map(String::as_str));
        }
        let mut progress = state.view_for_working_set(&working_set);
        progress.task_verification = task_verification;
        Self {
            // The round snapshot is the model frame's progress source. The
            // current stall/frontier state remains visible until a real
            // frontier advance resets it.
            progress,
            foreground_resources: state.foreground_resources(turn_intent),
            verification: VerificationProjection {
                validity: state.validity(),
                due,
                cause: state.verification.cause,
                coverage: state.verification.coverage.clone(),
                required_for_completion: state.verification.required_for_completion,
            },
            needs: derive_round_needs(
                Some(turn_intent),
                focus_goal,
                anchor,
                due,
                state.has_failures(),
                has_external_context,
            ),
        }
    }

    pub(crate) fn failed_recipe(&self, state: &ExecutionState) -> Option<RecipeFailureFollowUp> {
        use VerificationProgressState as State;
        let scope = self.progress.task_verification.as_ref()?;
        state.recipe_failure_follow_up().filter(|failure| {
            if scope.criteria.is_empty() {
                return !scope.recipes.iter().any(|row| row.state == State::Current);
            }
            scope.recipes.iter().any(|recipe| {
                recipe.recipe_id == failure.recipe_id
                    && scope.criteria.iter().any(|criterion| {
                        recipe.domain.as_deref() == Some(criterion.domain.as_str())
                            && criterion.state != State::Current
                    })
            })
        })
    }
}
