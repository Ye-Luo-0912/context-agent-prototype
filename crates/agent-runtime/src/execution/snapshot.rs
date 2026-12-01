//! One BeforeModel projection of execution truth.
//!
//! Prompt, ContextHints, and tool-surface policy all read this snapshot.
//! Do not clone `ExecutionState` and replay `TurnFrame` per consumer.

use agent_contracts::{
    RecipeVerificationRole, ResourceKey, TaskProgressView, TaskVerificationView,
    VerificationProgressState,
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
    pub(crate) failed_recipe: Option<RecipeFailureFollowUp>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecipeFailureFollowUp {
    pub recipe_id: String,
    pub recipe_revision: String,
    pub observed_world: u64,
    pub current_world: u64,
    pub excerpt: Option<String>,
    pub artifact: String,
    pub matching_captures: usize,
    pub first_checked_world: u64,
}

impl RecipeFailureFollowUp {
    pub(super) fn repetition_warning(&self) -> Option<String> {
        (self.matching_captures >= 2 && self.excerpt.is_some()).then(|| {
            format!(
                "REPEATED RECIPE FAILURE {}: {} independent captures returned the same counterexample at checked workspace revisions {} through {}. The open question is what produced that result. Use the captured failure and choose an observation whose outcome would distinguish plausible explanations. After a relevant change, rerun the applicable check to measure what changed. Preserve behavior covered by passing checks.",
                serde_json::json!(agent_contracts::bounded_preview(&self.recipe_id, 48)),
                self.matching_captures,
                self.first_checked_world,
                self.observed_world,
            )
        })
    }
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
                if view.requested_recipes().next().is_some() {
                    return view
                        .requested_recipes()
                        .any(|row| row.state != State::Current);
                }
                if view.has_deferred_recipe_scope() {
                    return false;
                }
                let unbound = || {
                    view.recipes
                        .iter()
                        .filter(|row| row.role == RecipeVerificationRole::Unbound)
                };
                !unbound().any(|row| row.state == State::Current)
                    && (waiting || unbound().any(|row| row.state == State::Failed))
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
        let failed_recipe = task_verification
            .as_deref()
            .and_then(|scope| scoped_recipe_failure(state, scope));
        let mut progress = state.view_for_working_set(
            &working_set,
            failed_recipe.as_ref(),
            task_verification.as_deref(),
        );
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
            failed_recipe,
        }
    }
}

fn scoped_recipe_failure(
    state: &ExecutionState,
    scope: &TaskVerificationView,
) -> Option<RecipeFailureFollowUp> {
    use VerificationProgressState as State;
    let named = scope.criteria.is_empty() && scope.requested_recipes().next().is_some();
    if scope.criteria.is_empty()
        && !named
        && (scope.has_deferred_recipe_scope()
            || scope.recipes.iter().any(|row| {
                row.role == RecipeVerificationRole::Unbound && row.state == State::Current
            }))
    {
        return None;
    }
    state.recipe_failure_follow_up(|probe| {
        scope.recipes.iter().any(|recipe| {
            recipe.recipe_id == probe.recipe_id
                && recipe.revision == probe.recipe_revision
                && if named {
                    recipe.role == RecipeVerificationRole::Requested
                        && recipe.state == State::Failed
                } else if scope.criteria.is_empty() {
                    recipe.role == RecipeVerificationRole::Unbound
                } else {
                    scope.criteria.iter().any(|criterion| {
                        recipe.domain.as_deref() == Some(criterion.domain.as_str())
                            && criterion.state != State::Current
                    })
                }
        })
    })
}
