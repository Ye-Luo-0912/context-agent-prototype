//! The model worker writes attempt receipts through Core's event authority.
//! RuntimeActor still owns logical round admission and budget settlement.
use std::sync::Weak;

use agent_contracts::{
    AgentError, AgentResult, ModelAttempt, ModelAttemptAccounting, ModelAttemptObserver,
    ModelAttemptProtocol, ModelAttemptState, ModelUsage, OperationId, RuntimeEvent, TaskId, TurnId,
    UsageIdentity,
};
use agent_core::CorePort;
use tokio::sync::Mutex;

pub(super) struct AttemptJournal {
    core: Weak<dyn CorePort>,
    operation_id: OperationId,
    task_id: Option<TaskId>,
    turn_id: TurnId,
    generation: u64,
    state: Mutex<AttemptState>,
}

#[derive(Default)]
struct AttemptState {
    admitted: u32,
    settled: u32,
    fully_reported: u32,
    pending: Option<ModelAttempt>,
    total: ModelUsage,
    writing: bool,
    fault: Option<String>,
}

pub(super) struct AttemptReport {
    pub usage: Option<ModelUsage>,
    pub fault: Option<String>,
}

impl AttemptJournal {
    pub(super) fn new(
        core: Weak<dyn CorePort>,
        operation_id: OperationId,
        task_id: Option<TaskId>,
        turn_id: TurnId,
        generation: u64,
    ) -> Self {
        Self {
            core,
            operation_id,
            task_id,
            turn_id,
            generation,
            state: Mutex::default(),
        }
    }

    pub(super) async fn report(&self) -> AttemptReport {
        let state = self.state.lock().await;
        let audit_incomplete = state.writing || state.fault.is_some();
        let usage = (state.admitted > 0 || audit_incomplete).then(|| ModelUsage {
            attempts: state.admitted,
            retries: state.admitted.saturating_sub(1),
            attempt_accounting: Some(Box::new(ModelAttemptAccounting {
                operation_id: self.operation_id,
                admitted: state.admitted,
                settled: state.settled,
                fully_reported: state.fully_reported,
                audit_incomplete,
            })),
            ..state.total.clone()
        });
        AttemptReport {
            usage,
            fault: state.fault.clone(),
        }
    }

    async fn record(
        &self,
        state: &mut AttemptState,
        attempt: ModelAttempt,
        event: ModelAttemptState,
    ) -> AgentResult<()> {
        let Some(core) = self.core.upgrade() else {
            return Err(state.fail("provider attempt journal is closed"));
        };
        // If the worker is dropped at the durable barrier, its report
        // must never certify that the attempt ledger was complete.
        state.writing = true;
        let result = core
            .emit_event_durable(RuntimeEvent::ModelAttempt {
                attempt,
                state: event,
            })
            .await;
        state.writing = false;
        result.map_err(|error| state.fail(&format!("provider attempt audit failed: {error}")))
    }
}

impl AttemptState {
    fn check_open(&self) -> AgentResult<()> {
        if let Some(error) = &self.fault {
            return Err(AgentError::RecoveryRequired(error.clone()));
        }
        if self.writing {
            return Err(AgentError::RecoveryRequired(
                "provider attempt audit is incomplete".into(),
            ));
        }
        Ok(())
    }

    fn fail(&mut self, message: &str) -> AgentError {
        let message = crate::output::bound_error_message(message.to_owned());
        self.fault = Some(message.clone());
        AgentError::RecoveryRequired(message)
    }
}

#[async_trait::async_trait]
impl ModelAttemptObserver for AttemptJournal {
    fn operation_id(&self) -> Option<OperationId> {
        Some(self.operation_id)
    }
    async fn admit(&self, protocol: ModelAttemptProtocol) -> AgentResult<u32> {
        let mut state = self.state.lock().await;
        state.check_open()?;
        if state.pending.is_some() {
            return Err(state.fail("prior provider attempt has no terminal receipt"));
        }
        let number = state
            .admitted
            .checked_add(1)
            .ok_or_else(|| state.fail("provider attempt counter exhausted"))?;
        let attempt = ModelAttempt {
            operation_id: self.operation_id,
            task_id: self.task_id,
            turn_id: self.turn_id,
            generation: self.generation,
            number,
            protocol,
        };
        self.record(&mut state, attempt.clone(), ModelAttemptState::Admitted)
            .await?;
        state.admitted = number;
        state.pending = Some(attempt);
        Ok(number)
    }

    async fn settle(&self, number: u32, usage: Option<&ModelUsage>) -> AgentResult<()> {
        let mut state = self.state.lock().await;
        state.check_open()?;
        let Some(attempt) = state
            .pending
            .as_ref()
            .filter(|attempt| attempt.number == number)
            .cloned()
        else {
            return Err(state.fail("provider attempt settlement did not match admission"));
        };
        let usage = usage.filter(|usage| usage.has_any_reported()).map(|usage| {
            Box::new(ModelUsage {
                attempts: 0,
                retries: 0,
                attempt_accounting: None,
                runtime_timing: None,
                ..usage.clone()
            })
        });
        if let Some(usage) = &usage {
            // Keep the observed lower bound even when the write fails.
            // Only the durable receipt can certify complete accounting.
            state.total.add_reported(usage);
        }
        let fully_reported = usage
            .as_ref()
            .is_some_and(|usage| usage.usage_identity() == UsageIdentity::Observed);
        self.record(&mut state, attempt, ModelAttemptState::Settled { usage })
            .await?;
        state.pending = None;
        state.settled += 1;
        state.fully_reported += u32::from(fully_reported);
        Ok(())
    }
}
