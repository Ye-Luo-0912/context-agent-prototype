use super::*;
use crate::research::ResearchHistory;
use agent_contracts::{CumulativeBudgetState, ModelMessage, ModelResponseState};

const MAX_CHILD_DECISIONS: usize = 5;
const MAX_CHILD_OUTPUT_TOKENS: usize = 768;
const MAX_REPORT_CHARS: usize = 3600;
const LOCAL_WORK_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct ResearchState {
    history: Option<Box<ResearchHistory>>,
    decisions: usize,
    operation_id: Option<OperationId>,
    closed: bool,
    report_content: Option<String>,
}

impl ResearchState {
    fn close(&mut self) {
        self.closed = true;
        self.operation_id = None;
        self.history = None;
        self.report_content = None;
    }
}

impl RuntimeActor {
    fn research_local_deadline(&self) -> tokio::time::Instant {
        let local = tokio::time::Instant::now() + LOCAL_WORK_TIMEOUT;
        self.active_execution_deadline()
            .map_or(local, |parent| local.min(parent))
    }

    pub(super) fn is_first_parent_decision(&self, model_round: usize) -> bool {
        let child_decisions = self
            .state
            .turn
            .as_ref()
            .map_or(0, |turn| turn.research.decisions);
        model_round.saturating_sub(child_decisions) == 1
    }

    pub(super) async fn maybe_dispatch_research(
        &mut self,
        op_tx: &mpsc::Sender<OperationCompletion>,
    ) -> bool {
        let Some(config) = self.services.research().cloned() else {
            return false;
        };
        let Some(turn) = self.state.turn.as_ref() else {
            return false;
        };
        if turn.research.closed {
            return false;
        }
        let transport = self.services.model_transport();
        let capabilities = transport.capabilities();
        let output_cap = capabilities.max_output_tokens.min(MAX_CHILD_OUTPUT_TOKENS);
        let context_window = capabilities
            .context_window
            .unwrap_or_else(|| self.services.context_budget_tokens());
        let remaining = transport
            .cumulative_budget_feedback()
            .map(|feedback| feedback.sanitized())
            .filter(|feedback| feedback.state == CumulativeBudgetState::Current)
            .and_then(|feedback| feedback.snapshot);
        let deadline = self.research_local_deadline();
        // The current decision has already been reserved by the normal turn
        // funnel. Leave at least one subsequent decision for the parent.
        let admitted = turn.research.decisions < MAX_CHILD_DECISIONS
            && turn.model_round < self.decision_round_limit()
            && self.services.research_workspace().is_some()
            && capabilities.tool_calls
            && output_cap > 0
            && remaining.as_ref().is_none_or(|budget| {
                !budget.exhausted()
                    && budget
                        .forward_ceiling
                        .unwrap_or(budget.request_limit)
                        .saturating_sub(budget.requests_used)
                        > 1
            });
        let Some(turn) = self.state.turn.as_mut() else {
            return false;
        };
        let research = &mut turn.research;
        if !admitted {
            research.close();
            return false;
        }
        if research.history.is_none() {
            let Ok(history) = ResearchHistory::new(config, &turn.turn_frame.user_message) else {
                research.close();
                return false;
            };
            research.history = Some(Box::new(history));
        }
        let history = research
            .history
            .as_ref()
            .expect("research history initialized");
        let Ok(Ok(input)) = tokio::time::timeout_at(deadline, history.input()).await else {
            research.close();
            return false;
        };
        let input_tokens = crate::budget::model_message_tokens(&input.into_messages())
            .saturating_add(crate::budget::approx_layer_tokens(&input.tool_schemas));
        if input_tokens.saturating_add(output_cap) > context_window {
            research.close();
            return false;
        }
        let operation_id = OperationId::new();
        research.operation_id = Some(operation_id);
        research.decisions += 1;
        let research_round = research.decisions;
        self.dispatch_isolated_model(
            operation_id,
            input,
            model::IsolatedModel::ReadOnlyResearch(output_cap as u32),
            serde_json::json!({ "research_round": research_round }),
            op_tx,
        )
        .await;
        true
    }

    pub(super) fn is_research_operation(&self, operation_id: OperationId) -> bool {
        self.state
            .turn
            .as_ref()
            .is_some_and(|turn| turn.research.operation_id == Some(operation_id))
    }

    pub(super) fn close_research(&mut self) {
        if let Some(turn) = self.state.turn.as_mut() {
            turn.research.close();
        }
    }

    pub(super) async fn accept_research_decision(
        &mut self,
        content: String,
        calls: Vec<ToolCall>,
        response_state: Option<ModelResponseState>,
    ) {
        let deadline = self.research_local_deadline();
        let core = self.core.clone();
        let (Some(turn), Some(workspace)) =
            (self.state.turn.as_mut(), self.services.research_workspace())
        else {
            self.close_research();
            return;
        };
        let research = &mut turn.research;
        research.operation_id = None;
        if calls.is_empty() {
            research.closed = true;
            if content.trim().is_empty() {
                research.close();
            } else {
                research.report_content = Some(bounded_preview(&content, MAX_REPORT_CHARS));
            }
            return;
        }
        if research.decisions >= MAX_CHILD_DECISIONS {
            research.close();
            return;
        }
        let Some(history) = research.history.as_mut() else {
            return;
        };
        let cancel = CancellationToken::new();
        let authorization_cancel = cancel.clone();
        let read = tokio::time::timeout_at(
            deadline,
            history.record_reads(
                workspace,
                content,
                calls,
                response_state,
                move |call, spec| {
                    let core = core.clone();
                    let cancel = authorization_cancel.clone();
                    async move {
                        !cancel.is_cancelled()
                            && matches!(
                                core.authorize(&call, &spec, &cancel).await,
                                ApprovalVerdict::Allowed
                            )
                            && !cancel.is_cancelled()
                    }
                },
            ),
        )
        .await;
        cancel.cancel();
        if !matches!(read, Ok(Ok(()))) {
            research.close();
        }
    }

    pub(super) async fn current_research_report(&mut self) -> Option<ModelMessage> {
        let deadline = self.research_local_deadline();
        let research = &mut self.state.turn.as_mut()?.research;
        let content = research.report_content.as_deref()?;
        let history = research.history.as_ref()?;
        let workspace = self.services.research_workspace()?;
        let report = tokio::time::timeout_at(deadline, history.finish(workspace, content))
            .await
            .ok()
            .flatten();
        if report.is_none() {
            research.close();
        }
        report
    }
}
