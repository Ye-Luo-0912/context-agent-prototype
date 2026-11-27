//! Accounting evidence for individual provider requests, separate from
//! model output and tool authority.
use serde::{Deserialize, Serialize};

use crate::{AgentResult, ModelUsage, OperationId, TaskId, TurnId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelAttemptProtocol {
    ChatCompletions,
    Responses,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelAttempt {
    pub operation_id: OperationId,
    pub task_id: Option<TaskId>,
    pub turn_id: TurnId,
    pub generation: u64,
    pub number: u32,
    pub protocol: ModelAttemptProtocol,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModelAttemptState {
    /// Permission to enter the network boundary. A crash after this row
    /// leaves the attempt potentially sent and its usage unconfirmed.
    Admitted,
    Settled {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Box<ModelUsage>>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelAttemptAccounting {
    pub operation_id: OperationId,
    pub admitted: u32,
    pub settled: u32,
    pub fully_reported: u32,
    /// An interrupted or failed accounting write leaves incomplete evidence.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub audit_incomplete: bool,
}

impl ModelAttemptAccounting {
    pub fn complete(&self) -> bool {
        !self.audit_incomplete
            && self.admitted > 0
            && self.admitted == self.settled
            && self.admitted == self.fully_reported
    }
}

/// Host-owned lane shared by retry clones of one logical model request.
/// Transports await admission immediately before dispatch and settlement
/// before sending a later attempt. One attempt can be active at a time.
#[async_trait::async_trait]
pub trait ModelAttemptObserver: Send + Sync {
    fn operation_id(&self) -> Option<OperationId> {
        None
    }
    async fn admit(&self, protocol: ModelAttemptProtocol) -> AgentResult<u32>;

    async fn settle(&self, number: u32, usage: Option<&ModelUsage>) -> AgentResult<()>;
}

impl std::fmt::Debug for dyn ModelAttemptObserver {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ModelAttemptObserver")
    }
}
