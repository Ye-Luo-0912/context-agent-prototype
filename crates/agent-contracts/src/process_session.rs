//! Host-owned session handles, never process progress or completion authority.
use crate::{OperationId, TaskId};
use serde::{Deserialize, Serialize};

pub const MAX_PROCESS_SESSION_OBSERVATIONS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessSessionStatus {
    Started,
    Running,
    Exited,
}

/// Last observation made by an authorized session tool call. A managed
/// handle is live host state; its last Running observation may be stale.
/// No argv, environment, caller label or child output enters this view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessSessionObservation {
    pub task_id: Option<TaskId>,
    pub session_id: String,
    pub start_operation_id: OperationId,
    pub start_arguments_digest: String,
    /// Launch observation from the live host registry. A PID is not a
    /// durable handle, listener identity or proof that an old process lives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    pub status: ProcessSessionStatus,
    pub observed_at_ms: u64,
    pub elapsed_ms: u64,
    pub quiet_polls: u64,
    pub last_new_output_bytes: u64,
    pub output_pending: bool,
    pub exit_code: Option<i32>,
}

/// Nonblocking inventory of this host's task-scoped managed handles.
/// Incomplete enumeration is not an empty set. Derived each round, never
/// restored as a checkpoint claim of surviving child processes.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProcessSessionInventory {
    pub sessions: Vec<ProcessSessionObservation>,
    pub incomplete: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feedback_cycle_legacy_session_observation_does_not_invent_a_live_pid() {
        let legacy = serde_json::json!({"task_id":null,"session_id":"old-session",
            "start_operation_id":OperationId::new(),"start_arguments_digest":"a".repeat(64),
            "status":"running","observed_at_ms":1,"elapsed_ms":0,"quiet_polls":0,
            "last_new_output_bytes":0,"output_pending":false,"exit_code":null});
        let observation: ProcessSessionObservation = serde_json::from_value(legacy).unwrap();
        assert_eq!(observation.pid, None);
        assert!(ProcessSessionInventory::default().sessions.is_empty());
    }
}
