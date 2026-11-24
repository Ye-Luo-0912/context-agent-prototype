//! Target-bound, retryable control of one task's input delivery.
use agent_contracts::{RuntimeInputId, TaskId, TurnId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkInputRequest {
    pub task_id: TaskId,
    pub input_id: RuntimeInputId,
    pub action: WorkInputAction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkInputAction {
    Deliver {
        instruction: String,
        #[serde(default)]
        interrupt: bool,
        #[serde(default)]
        expected_revision: Option<u64>,
        #[serde(default)]
        expected_turn: Option<TurnId>,
    },
    Query,
    Withdraw,
    Pause,
    Resume,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputDelivery {
    Unknown,
    Queued,
    Applied,
    TargetClosed,
    TargetUnavailable,
    Withdrawn,
    Pausing,
    Paused,
    Resumed,
    Rejected,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkInputReceipt {
    pub task_id: TaskId,
    pub input_id: RuntimeInputId,
    pub state: InputDelivery,
    pub durable: bool,
    pub sequence: Option<u64>,
    pub directive_revision: Option<u64>,
    pub turn_id: Option<TurnId>,
    /// First fully packed model operation. Provider delivery and use are separate facts.
    pub prepared_operation: Option<agent_contracts::OperationId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskInputsRequest {
    pub task_id: TaskId,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskInputsResponse {
    pub task_id: TaskId,
    pub receipts: Vec<WorkInputReceipt>,
    pub total: usize,
}

impl WorkInputReceipt {
    pub fn validate(&self) -> crate::ValidationResult<()> {
        if self.input_id.0.is_nil()
            || self.task_id.0.is_nil()
            || (self.state == InputDelivery::Unknown) != self.sequence.is_none()
            || self.sequence == Some(0)
            || self
                .prepared_operation
                .is_some_and(|op| op.0.is_nil() || self.state != InputDelivery::Applied)
            || self.turn_id.is_some_and(|turn| turn.0.is_nil())
        {
            return Err(crate::ValidationError::new(
                "work.input",
                "invalid input receipt",
            ));
        }
        Ok(())
    }
}
