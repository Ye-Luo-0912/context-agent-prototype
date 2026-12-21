use super::*;
use crate::research::{
    MAX_REPORT_CHARS, ResearchConfig, ResearchCoverage, ResearchHistory, ResearchMessages,
    ResearchReport, RetainedResearchHandoff,
};
use agent_contracts::{
    ContentDigest, CumulativeBudgetState, InputKind, ModelResponseState, ModelUsage,
    ResearchStopReason,
};

const MAX_CHILD_DECISIONS: usize = 5;
const MAX_CHILD_OUTPUT_TOKENS: usize = 768;
const LOCAL_WORK_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct ResearchState {
    history: Option<Box<ResearchHistory>>,
    decisions: usize,
    operation_id: Option<OperationId>,
    last_operation_id: Option<OperationId>,
    closed: bool,
    handoff: Option<ResearchHandoff>,
}

struct ResearchHandoff {
    coverage: ResearchCoverage,
    report: ResearchReport,
}

impl ResearchState {
    fn close(&mut self) {
        self.closed = true;
        self.operation_id = None;
        self.history = None;
        self.handoff = None;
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
        if Box::pin(self.restore_research_handoff(&config)).await {
            return false;
        }
        let turn = self.state.turn.as_ref().expect("research turn is active");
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
        let stop = if turn.research.decisions >= MAX_CHILD_DECISIONS {
            Some(ResearchStopReason::ChildDecisionLimit)
        } else if turn.model_round >= self.decision_round_limit() {
            Some(ResearchStopReason::SharedDecisionBudget)
        } else if self.services.research_workspace().is_none() {
            Some(ResearchStopReason::MissingWorkspace)
        } else if !capabilities.tool_calls || output_cap == 0 {
            Some(ResearchStopReason::UnsupportedModel)
        } else if remaining.as_ref().is_some_and(|budget| {
            budget.exhausted()
                || budget
                    .forward_ceiling
                    .unwrap_or(budget.request_limit)
                    .saturating_sub(budget.requests_used)
                    <= 1
        }) {
            Some(ResearchStopReason::SharedProviderBudget)
        } else {
            None
        };
        if let Some(reason) = stop {
            self.stop_research(reason).await;
            return false;
        }
        let Some(turn) = self.state.turn.as_mut() else {
            return false;
        };
        let research = &mut turn.research;
        if research.history.is_none() {
            let Ok(history) = ResearchHistory::new(config, &turn.turn_frame.user_message) else {
                self.stop_research(ResearchStopReason::InvalidResearchInput)
                    .await;
                return false;
            };
            research.history = Some(Box::new(history));
        }
        let history = research
            .history
            .as_ref()
            .expect("research history initialized");
        let input = match tokio::time::timeout_at(deadline, history.input()).await {
            Ok(Ok(input)) => input,
            Ok(Err(_)) => {
                self.stop_research(ResearchStopReason::ContextPreparationFailed)
                    .await;
                return false;
            }
            Err(_) => {
                self.stop_research(ResearchStopReason::PreparationTimedOut)
                    .await;
                return false;
            }
        };
        let input_tokens = crate::budget::model_message_tokens(&input.into_messages())
            .saturating_add(crate::budget::approx_layer_tokens(&input.tool_schemas));
        if input_tokens.saturating_add(output_cap) > context_window {
            self.stop_research(ResearchStopReason::ContextWindowExceeded)
                .await;
            return false;
        }
        let operation_id = OperationId::new();
        research.operation_id = Some(operation_id);
        research.last_operation_id = Some(operation_id);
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

    async fn restore_research_handoff(&mut self, config: &ResearchConfig) -> bool {
        let deadline = self.research_local_deadline();
        let Some(turn) = self.state.turn.as_mut() else {
            return false;
        };
        // A fresh user input always gets its own independent investigation.
        if turn.research.history.is_some()
            || !turn
                .applied_input
                .as_ref()
                .is_some_and(|input| input.kind == InputKind::TaskContinuation)
        {
            return false;
        }
        let Some(retained) = turn.execution.research_handoff.take() else {
            return false;
        };
        if Some(retained.task_id) != self.state.task_id
            || !retained.matches(
                config,
                turn.execution.directive_revision,
                &turn.turn_frame.user_message,
            )
        {
            return false;
        }
        let Some(workspace) = self.services.research_workspace() else {
            return false;
        };
        let workspace = workspace.clone();
        let core = self.core.clone();
        let cancel = CancellationToken::new();
        let authorized = retained.coverage.reauthorize(|call, spec| {
            let core = core.clone();
            let cancel = cancel.clone();
            async move {
                matches!(
                    core.authorize(&call, &spec, &cancel).await,
                    ApprovalVerdict::Allowed
                ) && !cancel.is_cancelled()
            }
        });
        let reusable = tokio::time::timeout_at(deadline, async {
            authorized.await
                && retained
                    .coverage
                    .finish(&workspace, &retained.report)
                    .await
                    .is_ok()
        })
        .await
            == Ok(true);
        cancel.cancel();
        if reusable {
            turn.research.closed = true;
            turn.research.handoff = Some(ResearchHandoff {
                coverage: retained.coverage.clone(),
                report: retained.report.clone(),
            });
            turn.execution.research_handoff = Some(retained);
        }
        reusable
    }

    pub(super) async fn retain_selected_research_handoff(&mut self) -> AgentResult<()> {
        if self.checkpoint_store().is_none() {
            return Ok(());
        }
        let Some(turn) = self.state.turn.as_mut() else {
            return Ok(());
        };
        if turn.execution.research_handoff.is_some() {
            return Ok(());
        }
        let (Some(handoff), Some(config)) = (&turn.research.handoff, self.services.research())
        else {
            return Ok(());
        };
        let directive_revision = turn.execution.directive_revision;
        let Some(task_id) = self.state.task_id else {
            return Ok(());
        };
        let retained = RetainedResearchHandoff {
            task_id,
            directive_revision,
            instruction_digest: ContentDigest::sha256_bytes(
                turn.turn_frame.user_message.as_bytes(),
            ),
            mode: config.mode(),
            coverage: handoff.coverage.clone(),
            report: handoff.report.clone(),
        };
        if retained.is_bounded(directive_revision) {
            turn.execution.research_handoff = Some(Box::new(retained));
            self.checkpoint_evidence_boundary(
                crate::checkpoint::CheckpointDebtReason::ResearchHandoffPrepared,
            )
            .await?;
        }
        Ok(())
    }

    pub(super) fn is_research_operation(&self, operation_id: OperationId) -> bool {
        self.state
            .turn
            .as_ref()
            .is_some_and(|turn| turn.research.operation_id == Some(operation_id))
    }

    pub(super) async fn stop_research(&mut self, reason: ResearchStopReason) {
        let report = (reason == ResearchStopReason::ChildDecisionLimit)
            .then_some(ResearchReport::DecisionLimited);
        self.close_research(reason, report).await;
    }

    pub(super) async fn finish_failed_research(
        &mut self,
        operation_id: OperationId,
        class: RuntimeFailureClass,
        settled_usage: Option<&ModelUsage>,
    ) {
        let usage_covers_dispatch = settled_usage.is_some_and(ModelUsage::covers_dispatch);
        let retain_coverage = class == RuntimeFailureClass::ModelOutputLimit
            && usage_covers_dispatch
            && settled_usage
                .and_then(|usage| usage.attempt_accounting.as_ref())
                .is_some_and(|trace| trace.operation_id == operation_id && trace.complete())
            && self.is_research_operation(operation_id);
        self.close_research(
            ResearchStopReason::ModelFailed {
                class,
                usage_covers_dispatch,
            },
            retain_coverage.then_some(ResearchReport::OutputLimited),
        )
        .await;
    }

    async fn close_research(&mut self, reason: ResearchStopReason, report: Option<ResearchReport>) {
        let Some(turn) = self.state.turn.as_mut() else {
            return;
        };
        turn.execution.research_handoff = None;
        let research = &mut turn.research;
        let event = RuntimeEvent::ResearchStopped {
            task_id: self.state.task_id,
            turn_id: turn.turn_id,
            operation_id: research.last_operation_id,
            child_decisions: research.decisions,
            reason,
        };
        let handoff = report.and_then(|report| {
            let coverage = research.history.take()?.into_coverage();
            coverage
                .has_reads()
                .then_some(ResearchHandoff { coverage, report })
        });
        research.close();
        if let Err(error) = self.core.emit_event_durable(event).await {
            tracing::warn!(%error, ?reason, "could not persist read-only research stop");
        } else {
            research.handoff = handoff;
        }
    }

    pub(super) async fn interrupt_research(&mut self, cancellation: TurnCancellationReason) {
        if self
            .state
            .turn
            .as_ref()
            .is_some_and(|turn| !turn.research.closed && turn.research.decisions != 0)
        {
            self.stop_research(ResearchStopReason::TurnInterrupted { cancellation })
                .await;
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
            self.stop_research(ResearchStopReason::MissingWorkspace)
                .await;
            return;
        };
        let research = &mut turn.research;
        research.operation_id = None;
        if calls.is_empty() {
            if response_state
                .as_ref()
                .is_some_and(|state| state.needs_continuation(&content))
            {
                self.stop_research(ResearchStopReason::NonFinalResponse)
                    .await;
            } else if content.trim().is_empty() {
                self.stop_research(ResearchStopReason::EmptyResponse).await;
            } else {
                research.closed = true;
                research.handoff = research.history.take().map(|history| ResearchHandoff {
                    coverage: history.into_coverage(),
                    report: ResearchReport::Final(bounded_preview(&content, MAX_REPORT_CHARS)),
                });
            }
            return;
        }
        let last_decision = research.decisions >= MAX_CHILD_DECISIONS;
        let Some(history) = research.history.as_mut() else {
            self.stop_research(ResearchStopReason::InvalidResearchInput)
                .await;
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
        match read {
            Ok(Ok(())) if last_decision => {
                self.stop_research(ResearchStopReason::ChildDecisionLimit)
                    .await;
            }
            Ok(Ok(())) => {}
            Ok(Err(reason)) => self.stop_research(reason).await,
            Err(_) => self.stop_research(ResearchStopReason::ReadTimedOut).await,
        }
    }

    pub(super) async fn current_research_report(&mut self) -> Option<ResearchMessages> {
        let deadline = self.research_local_deadline();
        let handoff = self.state.turn.as_ref()?.research.handoff.as_ref()?;
        let Some(workspace) = self.services.research_workspace() else {
            self.stop_research(ResearchStopReason::MissingWorkspace)
                .await;
            return None;
        };
        let reason = match tokio::time::timeout_at(
            deadline,
            handoff.coverage.finish(workspace, &handoff.report),
        )
        .await
        {
            Ok(Ok(messages)) => return Some(messages),
            Ok(Err(reason)) => reason,
            Err(_) => ResearchStopReason::RevalidationTimedOut,
        };
        self.stop_research(reason).await;
        None
    }
}
