//! Bounded model reports and Runtime-owned autonomous-run observations.
//! Reports are claims, never task completion, effect permission or recovery.
use serde::{Deserialize, Serialize};

pub const MAX_EXECUTION_DISPOSITION_REASON_CHARS: usize = 512;
pub const MAX_EXECUTION_DISPOSITION_REFS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionDispositionKind {
    Continue,
    ReadyForReview,
    NeedsUserInput,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionBlockerKind {
    Permission,
    ExternalDependency,
    UncertainEffects,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionDispositionReport {
    pub kind: ExecutionDispositionKind,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocker: Option<ExecutionBlockerKind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_call_ids: Vec<String>,
}

impl ExecutionDispositionReport {
    /// Optional protocol field selected by the Runtime's explicit execution
    /// mode. The ordinary task.manage catalog/schema does not pay its cost.
    pub fn input_schema() -> serde_json::Value {
        serde_json::json!({
            "type":"object","additionalProperties":false,"required":["kind","reason"],
            "description":"Submit after other tools. Include the sibling final_answer to deliver a terminal reply now. Descriptive progress can accompany an explicit final_answer. Declare validation checks separately. Ready needs current evidence. Blocked needs a failed current-turn call; permission needs Core approval refusal. Reports grant no completion or permission.",
            "properties":{
                "kind":{"type":"string","enum":["continue","ready_for_review","needs_user_input","blocked"]},
                "reason":{"type":"string","minLength":1,"maxLength":MAX_EXECUTION_DISPOSITION_REASON_CHARS},
                "blocker":{"type":"string","enum":["permission","external_dependency","uncertain_effects"]},
                "evidence_call_ids":{"type":"array","maxItems":MAX_EXECUTION_DISPOSITION_REFS,
                    "items":{"type":"string","minLength":1,"maxLength":128}}
            }
        })
    }

    pub fn final_answer_schema() -> serde_json::Value {
        serde_json::json!({
            "type":"string","minLength":1,"maxLength":crate::MAX_TOOL_MODEL_CONTENT_CHARS,
            "description":"Your complete user-facing answer, published verbatim on turn commit. Use with a terminal execution_disposition in a single-tool batch. Descriptive progress is optional. Omit for continue or to send a separate final reply."
        })
    }

    pub fn validate_final_answer(&self, answer: &str) -> Result<(), String> {
        if self.kind == ExecutionDispositionKind::Continue {
            return Err("final_answer requires a terminal execution_disposition".into());
        }
        if answer.trim().is_empty() || answer.chars().count() > crate::MAX_TOOL_MODEL_CONTENT_CHARS
        {
            return Err(format!(
                "final_answer must contain nonblank text within {} characters",
                crate::MAX_TOOL_MODEL_CONTENT_CHARS
            ));
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.reason.trim().is_empty()
            || self.reason.chars().count() > MAX_EXECUTION_DISPOSITION_REASON_CHARS
        {
            return Err("execution disposition reason must contain 1..=512 characters".into());
        }
        if (self.kind == ExecutionDispositionKind::Blocked) != self.blocker.is_some() {
            return Err("only blocked disposition requires a blocker kind".into());
        }
        if self.evidence_call_ids.len() > MAX_EXECUTION_DISPOSITION_REFS
            || self
                .evidence_call_ids
                .iter()
                .any(|id| id.is_empty() || id.len() > 128 || id.chars().any(char::is_control))
            || self
                .evidence_call_ids
                .iter()
                .enumerate()
                .any(|(i, id)| self.evidence_call_ids[..i].contains(id))
        {
            return Err(
                "execution disposition evidence requires up to four unique call ids".into(),
            );
        }
        if self.kind == ExecutionDispositionKind::Blocked && self.evidence_call_ids.is_empty() {
            return Err("blocked disposition must reference a failed current-turn tool call; use needs_user_input for missing user information".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutonomousStopReason {
    ModelReadyForReview,
    ModelNeedsUserInput,
    ModelBlocked,
    FinalReviewLimit,
    DecisionBudget,
    /// The first turn reached its host-selected allocation. Remaining
    /// decisions are still available to a later turn on the same task.
    HandoffReserve,
    CumulativeBudget,
    Deadline,
    BudgetRecoveryRequired,
    CompletionRepair,
    AuthorityBoundary,
}

/// Body-free model-visible facts. The report's free text stays in Tool/User
/// data and events; it must never be interpolated into a System instruction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutonomousExecutionView {
    pub decisions_used: usize,
    pub decision_limit: usize,
    pub reviews_used: u8,
    pub review_limit: u8,
    pub remaining_ms: u64,
    pub final_review_pending: bool,
    /// Host-selected orchestration target, never permission to close the Task.
    #[serde(default)]
    pub require_verified_task_completion: bool,
    pub reported_disposition: Option<ExecutionDispositionKind>,
    /// An accepted report lost its bound anchor/directive/world/observation
    /// scope. The next final cannot use it as a current disposition.
    #[serde(default)]
    pub disposition_stale: bool,
    /// Proposed check scope only, never proof of complete goal coverage.
    #[serde(default)]
    pub validation_checks: usize,
    #[serde(default)]
    pub validation_gaps: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cumulative_budget: Option<Box<crate::CumulativeBudgetFeedback>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub convergence: Option<Box<crate::AutonomousConvergenceView>>,
}
