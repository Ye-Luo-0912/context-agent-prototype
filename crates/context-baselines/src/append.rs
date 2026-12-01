//! Baseline A: append-only transcript.
//!
//! Every message and tool observation is retained forever; `materialize`
//! returns the full history as the working set. There is no lifecycle
//! maintenance — nothing leaves the working set, so input tokens grow
//! linearly with the task. The experiment harness measures how quickly
//! this crosses the budget.

use std::sync::Mutex as StdMutex;

use agent_contracts::{
    AgentError, AgentResult, ContextDiagnostics, ContextEngine, ContextIngress,
    ContextMaintenanceReport, ContextMaintenanceTrigger, ContextQuery, ContextSelection,
    ContextStateTransition, MaterializedContext, ScopeId, ScopeKind, ScoreBreakdown, TaskId,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::shared::{
    HistoryOwner, Record, active_diagnostics, approx_tokens, materialized_items,
    records_for_ingress,
};

#[derive(Debug, Default, Serialize, Deserialize)]
struct AppendState {
    records: Vec<Record>,
    turn: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    focus_task_id: Option<TaskId>,
    #[serde(default)]
    materialization_revision: u64,
}

impl AppendState {
    fn diagnostics(&self) -> ContextDiagnostics {
        ContextDiagnostics {
            focus_task_id: self.focus_task_id,
            ..active_diagnostics(&self.records, None, 0)
        }
    }
}

/// Baseline A context engine: append-only, no maintenance.
pub struct AppendOnlyEngine {
    state: StdMutex<AppendState>,
}

impl AppendOnlyEngine {
    pub fn new() -> Self {
        Self {
            state: StdMutex::new(AppendState::default()),
        }
    }
}

impl Default for AppendOnlyEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ContextEngine for AppendOnlyEngine {
    async fn ingest(&self, ingress: ContextIngress) -> AgentResult<()> {
        let mut state = self.state.lock().expect("append-only state poisoned");
        let owner = HistoryOwner::current(state.focus_task_id);
        match &ingress {
            ContextIngress::UserMessage { .. } => state.turn += 1,
            ContextIngress::FocusChanged { focus } => state.focus_task_id = Some(focus.task_id),
            ContextIngress::FocusCleared => state.focus_task_id = None,
            ContextIngress::TaskCompleted { task_id, .. }
                if task_id.is_none() || *task_id == state.focus_task_id =>
            {
                state.focus_task_id = None;
            }
            _ => {}
        }
        let records = records_for_ingress(&ingress, state.turn, owner);
        state.records.extend(records);
        Ok(())
    }

    async fn maintain(
        &self,
        _trigger: ContextMaintenanceTrigger,
    ) -> AgentResult<ContextMaintenanceReport> {
        let state = self.state.lock().expect("append-only state poisoned");
        Ok(ContextMaintenanceReport {
            diagnostics: state.diagnostics(),
            turn: state.turn,
            ..ContextMaintenanceReport::default()
        })
    }

    // The baseline retains no scope tree: scope ids are accepted so the
    // runtime's execution-frame protocol works against any engine, and
    // closing is a no-op because nothing is ever scoped.
    async fn open_scope(&self, _kind: ScopeKind, _parent: Option<ScopeId>) -> AgentResult<ScopeId> {
        Ok(ScopeId::new())
    }

    async fn close_scope(&self, _scope_id: ScopeId) -> AgentResult<Vec<ContextStateTransition>> {
        Ok(Vec::new())
    }

    async fn materialize(&self, query: ContextQuery) -> AgentResult<MaterializedContext> {
        let mut state = self.state.lock().expect("append-only state poisoned");
        state.materialization_revision =
            state
                .materialization_revision
                .checked_add(1)
                .ok_or_else(|| {
                    AgentError::Internal("context materialization id is exhausted".into())
                })?;
        let owner = HistoryOwner::current(state.focus_task_id);
        let prior = crate::shared::bounded_prior(
            state
                .records
                .iter()
                .filter(|record| record.visible_in(owner)),
            state.turn,
            query.hints.max_selected_items,
        );
        let items = materialized_items(&prior, None, state.turn);
        let approx_tokens_total: usize = items
            .iter()
            .map(|item| approx_tokens(&item.content))
            .sum::<usize>();
        let selected = prior
            .iter()
            .map(|record| ContextSelection {
                item_id: record.id,
                score: 1.0,
                approx_tokens: approx_tokens(&record.content),
                reason: "append-only baseline: prior history retained".into(),
                breakdown: ScoreBreakdown::default(),
                ..Default::default()
            })
            .collect();
        Ok(MaterializedContext {
            materialization_id: state.materialization_revision,
            focus: None,
            task: None,
            items,
            external: agent_contracts::ContextMapView::default(),
            selected,
            approx_tokens: approx_tokens_total,
            foreground: Vec::new(),
            required_item_ids: Vec::new(),
            // F03: this engine does not resolve mandatory anchor claims; it
            // reports every `PromptRequired` claim as unmet instead of
            // returning an empty miss set that would read as "all satisfied".
            required_misses: crate::shared::required_claim_misses(&query.hints),
            optional_misses: Default::default(),
            diagnostics: state.diagnostics(),
        })
    }

    async fn diagnostics(&self) -> AgentResult<ContextDiagnostics> {
        let state = self.state.lock().expect("append-only state poisoned");
        Ok(state.diagnostics())
    }

    async fn inspect(&self, limit: usize) -> AgentResult<Vec<agent_contracts::ContextItemSummary>> {
        let state = self.state.lock().expect("append-only state poisoned");
        let mut items: Vec<_> = state.records.iter().map(Record::summary).collect();
        if items.len() > limit {
            items.truncate(limit);
        }
        Ok(items)
    }

    async fn checkpoint(&self) -> AgentResult<serde_json::Value> {
        let state = self.state.lock().expect("append-only state poisoned");
        serde_json::to_value(&*state)
            .map_err(|e| AgentError::Internal(format!("append-only checkpoint: {e}")))
    }

    async fn restore(&self, data: serde_json::Value) -> AgentResult<()> {
        let restored: AppendState = serde_json::from_value(data)
            .map_err(|e| AgentError::Internal(format!("append-only restore: {e}")))?;
        *self.state.lock().expect("append-only state poisoned") = restored;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::FocusState;

    #[tokio::test]
    async fn checkpoint_preserves_focus_from_typed_ingress() {
        let task = TaskId::new();
        let engine = AppendOnlyEngine::new();
        engine
            .ingest(ContextIngress::FocusChanged {
                focus: FocusState::for_task(task, "append history"),
            })
            .await
            .unwrap();
        engine
            .ingest(ContextIngress::TaskCompleted {
                task_id: Some(TaskId::new()),
                summary: "a different task finished".into(),
            })
            .await
            .unwrap();

        let restored = AppendOnlyEngine::new();
        restored
            .restore(engine.checkpoint().await.unwrap())
            .await
            .unwrap();
        assert_eq!(
            restored.diagnostics().await.unwrap().focus_task_id,
            Some(task)
        );
        restored
            .ingest(ContextIngress::TaskCompleted {
                task_id: Some(task),
                summary: "the active task finished".into(),
            })
            .await
            .unwrap();
        assert_eq!(restored.diagnostics().await.unwrap().focus_task_id, None);
    }
}
