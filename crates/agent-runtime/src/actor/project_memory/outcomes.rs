//! Compare routes only when a real lead preceded the work and the same
//! final evidence reached the parent. Previews and failed turns do not vote.
use super::*;
use crate::actor::evidence_review::{admitted_file_window, unique_file_review_source};
use crate::execution::task_notes::{
    guide_outcomes::{Closing, Comparison, Outcome, Route, Transfer},
    observations::Key,
};
use agent_contracts::{FileBodyWindow, ResourceFreshness};

use crate::execution::task_notes::guide_outcomes::methods::calibration::{Forecast, Reviewed};
use crate::execution::task_notes::guide_outcomes::methods::{
    Expansion, Fit, Grounding, State as MethodState, Use,
};
use crate::execution::task_notes::guide_outcomes::results::Strategy;

pub(in crate::actor) struct MethodSignal {
    pub digest: ContentDigest,
    pub exposure: Option<Use>,
    pub(super) calibration: Option<super::methods::Calibration>,
    pub related_problem: bool,
    pub state: MethodState,
    pub recipe: Option<String>,
}

pub(in crate::actor) struct RouteLead {
    pub shown: bool,
    pub strategy: Option<Strategy>,
    pub method: Option<Box<MethodSignal>>,
    pub complete_independent: bool,
    pub effort_profile: Option<ContentDigest>,
}

pub(super) struct Trace {
    effort_profile: Option<ContentDigest>,
    owner: TaskId,
    key: Key,
    revision: u64,
    question: ContentDigest,
    after_assessment: bool,
    decisions: u16,
    next: Option<OperationId>,
    // Last unmodified parent reads which survived assembly.
    pages: Vec<FileBodyWindow>,
    through: usize,
    review_steps: Vec<usize>,
    submitted: bool,
    original_through: Option<usize>,
    // Index of the matched tool result, before any ordinary draft review.
    check: Option<(
        usize,
        crate::execution::task_notes::guide_outcomes::results::Check,
    )>,
    strategy: Option<crate::execution::task_notes::guide_outcomes::results::Strategy>,
    trials: Vec<OperationId>,
    method: Option<Box<MethodSignal>>,
    fit_available: bool,
    forecast: Option<Forecast>,
    staged_review: bool,
    child_decisions: Option<u16>,
    read_fit: Option<Fit>,
    reconsider: bool,
    after_read: Option<Fit>,
    expansion: Option<Box<Expansion>>,
    grounding: Option<Box<Grounding>>,
    supplied_search: Option<(ContentDigest, ContentDigest)>,
    observed: Option<ContentDigest>,
    shelf: Option<Box<crate::execution::task_notes::guide_outcomes::methods::ShelfObservation>>,
    trial_state: Option<crate::execution::task_notes::guide_outcomes::trials::State>,
}

/// Exact file identities, versions and covered ranges. The pre-reply
/// decision and the committed outcome must use the same ordering.
pub(super) fn evidence_digest(pages: &[FileBodyWindow]) -> Option<ContentDigest> {
    let mut scope = Vec::with_capacity(pages.len());
    for w in pages {
        scope.push((
            &w.path,
            w.revision.as_ref()?,
            w.start_line,
            w.end_line,
            w.covers_file,
        ));
    }
    scope.sort();
    Some(ContentDigest::sha256_bytes(
        serde_json::json!(scope).to_string().as_bytes(),
    ))
}

fn question(turn: &ActiveTurn) -> ContentDigest {
    ContentDigest::sha256_bytes(turn.turn_frame.user_message.as_bytes())
}

impl RuntimeActor {
    pub(super) fn other_guide_questions(
        &self,
        turn: &ActiveTurn,
        owner: TaskId,
        key: Key,
    ) -> Option<Transfer> {
        turn.execution.task_notes.outcomes_for(key).transfer(
            owner,
            key,
            question(turn),
            self.state
                .tasks
                .list_records()
                .iter()
                .rev()
                .filter(|t| t.id != owner)
                .map(|t| (t.id, t.resume.task_notes.shared_outcomes(key))),
        )
    }

    pub(super) fn route_comparison(
        &self,
        turn: &ActiveTurn,
        owner: TaskId,
        key: Key,
    ) -> Option<Comparison> {
        turn.execution.task_notes.outcomes_for(key).compare(
            owner,
            key,
            question(turn),
            self.state
                .tasks
                .list_records()
                .iter()
                .rev()
                .filter(|t| t.id != owner)
                .map(|t| (t.id, t.resume.task_notes.shared_outcomes(key))),
        )
    }
}

impl ActiveTurn {
    /// Only the acknowledged lead on this directive may influence a
    /// later decision. A speculative quote carries no history.
    pub(super) fn received_strategy(
        &self,
        owner: TaskId,
    ) -> Option<(
        crate::execution::task_notes::guide_outcomes::results::Strategy,
        ContentDigest,
        Option<crate::execution::task_notes::guide_outcomes::trials::State>,
    )> {
        let t = self.project_recall.comparison.as_ref()?;
        if t.owner != owner
            || t.next.is_some()
            || t.decisions == 0
            || t.submitted
            || t.revision != self.execution.directive_revision
            || t.question != question(self)
        {
            return None;
        }
        Some((t.strategy?, t.observed?, t.trial_state))
    }

    pub(super) fn received_method(&self, owner: TaskId) -> Option<&MethodSignal> {
        self.received_strategy(owner)?;
        self.project_recall.comparison.as_ref()?.method.as_deref()
    }

    /// Only the response to a consumed request offering the exact
    /// argument can express a choice. Repeating an annotation is ambiguous.
    pub(super) fn pending_fit(&self, owner: TaskId) -> Option<Fit> {
        self.received_method(owner)?.exposure.as_ref()?.purpose?;
        let trace = self.project_recall.comparison.as_ref()?;
        if !trace.fit_available {
            return None;
        }
        let [
            TurnFrameStep::AssistantToolCalls { calls, .. },
            results @ ..,
        ] = self.turn_frame.steps.get(trace.through..)?
        else {
            return None;
        };
        if !(2..=4).contains(&calls.len())
            || calls.len() != results.len()
            || calls.iter().any(|c| c.name != "fs.read" || c.id.is_empty())
        {
            return None;
        }
        let mut picks = calls.iter().filter_map(|c| c.arguments.get("method_fit"));
        let first = picks.next()?.as_str()?;
        if first.len() > 16 || picks.next().is_some() {
            return None;
        }
        serde_json::from_value(serde_json::Value::String(first.into())).ok()
    }

    /// This prediction must precede all observations, on the exact
    /// initial read that accepted the method. A late annotation after a
    /// search cannot turn acquired knowledge into foresight.
    pub(super) fn pending_forecast(&self, owner: TaskId) -> Option<Forecast> {
        let trace = self.project_recall.comparison.as_ref()?;
        if trace.decisions != 1
            || trace.through != self.project_recall.lesson_start
            || self.pending_fit(owner) != Some(Fit::Apply)
        {
            return None;
        }
        let seen = self.received_method(owner)?.calibration?;
        let profile = seen.profile;
        let TurnFrameStep::AssistantToolCalls { calls, .. } =
            self.turn_frame.steps.get(trace.through)?
        else {
            return None;
        };
        let mut selected = calls
            .iter()
            .filter(|c| c.arguments.get("read_expectation").is_some());
        let call = selected.next()?;
        if selected.next().is_some() || call.arguments["method_fit"] != "apply" {
            return None;
        }
        let expected = match call.arguments["read_expectation"].as_str()? {
            "originals" => agent_contracts::GuideExpectation::Originals,
            "check" => agent_contracts::GuideExpectation::Check,
            "independent" => agent_contracts::GuideExpectation::Independent,
            _ => return None,
        };
        let review_rule = seen
            .experience
            .other_guides
            .filter(|v| v.unless.is_some() && v.predicted == expected)
            .and_then(|v| v.receipt);
        Some(Forecast {
            profile,
            expected,
            review_rule,
        })
    }
    fn pending_expansion(&self, owner: TaskId, input: &ModelInput) -> Option<Box<Expansion>> {
        let usage = self.received_method(owner)?.exposure.as_ref()?;
        let trace = self.project_recall.comparison.as_ref()?;
        let exception = trace.after_read?;
        let prior = trace.grounding.as_deref()?;
        if trace.decisions != 3
            || trace.read_fit != Some(Fit::Apply)
            || trace.through.checked_add(2) != Some(self.turn_frame.steps.len())
            || !usage.supports_judgment(prior)
            || !prior
                .terms
                .iter()
                .any(|t| t.digest == usage.focus && t.traced)
        {
            return None;
        }
        let inputs = crate::execution::task_notes::guide_outcomes::results::inputs(
            trace
                .pages
                .iter()
                .map(|w| (w.path.as_str(), w.revision.as_deref().unwrap_or_default())),
        )?;
        if Some(inputs) != trace.observed {
            return None;
        }
        super::pace::methods::additional_hit(
            self.turn_frame
                .steps
                .get(self.project_recall.lesson_start..)?,
            input,
            &trace.pages,
            usage.focus,
        )?;
        Some(Box::new(Expansion {
            exception,
            inputs,
            evidence: evidence_digest(&trace.pages)?,
        }))
    }

    fn pending_exception(&self, owner: TaskId) -> Option<Fit> {
        let usage = self.received_method(owner)?.exposure.as_ref()?;
        let trace = self.project_recall.comparison.as_ref()?;
        if !trace.reconsider
            || trace.decisions != 2
            || trace.read_fit != Some(Fit::Apply)
            || !usage.supports_judgment(trace.grounding.as_deref()?)
        {
            return None;
        }
        let [
            TurnFrameStep::AssistantToolCalls { calls, .. },
            TurnFrameStep::ToolResult { output, .. },
        ] = self.turn_frame.steps.get(trace.through..)?
        else {
            return None;
        };
        let [call] = calls.as_slice() else {
            return None;
        };
        if !output.ok
            || call.name != "search.grep"
            || call.id != output.call_id
            || output.tool_name != call.name
            || call.arguments["literal"] != true
            || crate::execution::task_notes::guide_outcomes::methods::token(
                call.arguments["pattern"].as_str()?,
            ) != usage.focus
        {
            return None;
        }
        match call.arguments["method_exception"].as_str()? {
            "trace_callers" => Some(Fit::TraceCallers),
            "check_exception" => Some(Fit::CheckException),
            _ => None,
        }
    }

    pub(super) fn guide_correction_seen(&self, owner: TaskId, key: Key) -> bool {
        use crate::execution::task_notes::guide_outcomes::results::Strategy;
        self.project_recall.comparison.as_ref().is_some_and(|t| {
            t.owner == owner
                && t.key == key
                && t.decisions > 0
                && t.next.is_none()
                && t.revision == self.execution.directive_revision
                && t.question == question(self)
                && matches!(
                    t.strategy,
                    Some(Strategy::RecheckGuide | Strategy::RecheckBoth)
                )
        })
    }

    /// The first parent request carried a unique lead and was acknowledged.
    /// Neither a speculative assembly nor a later hint can create this fact.
    pub(super) fn initial_guide(&self, owner: TaskId) -> Option<Key> {
        let t = self.project_recall.comparison.as_ref()?;
        (t.owner == owner
            && t.revision == self.execution.directive_revision
            && t.through == self.project_recall.lesson_start
            && t.next.is_none()
            && t.decisions == 1
            && t.question == question(self))
        .then_some(t.key)
    }

    pub(in crate::actor) fn stage_route(
        &mut self,
        owner: TaskId,
        op: OperationId,
        input: &ModelInput,
        delivered: RouteLead,
        probes: Option<&[agent_contracts::VerificationProbe]>,
    ) {
        let RouteLead {
            shown: lead,
            effort_profile,
            complete_independent,
            strategy,
            method,
        } = delivered;
        let fit = self.pending_fit(owner);
        let forecast = self.pending_forecast(owner);
        let exception = self.pending_exception(owner);
        let expansion = self.pending_expansion(owner, input);
        let recall = &mut self.project_recall;
        let current = self.execution.directive_revision;
        let end = self.turn_frame.steps.len();
        if recall.directive_revision != Some(current)
            || self.turn_frame.user_message != input.turn_frame.user_message
            || end.saturating_sub(recall.lesson_start) > 96
        {
            recall.comparison = None;
            return;
        }
        if lead
            && end == recall.lesson_start
            && recall.comparison.is_none()
            && input
                .current_state_frame
                .iter()
                .any(|m| m.name.as_deref() == Some("project_memory_lead"))
            && let Some((round, entry)) = &recall.directive_offer
            && *round == self.model_round
            && entry.related_count == 1
            && entry.guide_files.is_some()
            && let Some((revision, binding)) = entry.guide_revision
        {
            let key = Key {
                memory_id: entry.record.memory_id,
                revision,
                binding,
            };
            recall.comparison = Some(Box::new(Trace {
                effort_profile,
                owner,
                key,
                revision: current,
                question: ContentDigest::sha256_bytes(self.turn_frame.user_message.as_bytes()),
                after_assessment: self
                    .execution
                    .task_notes
                    .guide_preferences
                    .get(owner, key)
                    .is_some(),
                decisions: 0,
                next: None,
                pages: Vec::new(),
                through: end,
                review_steps: Vec::new(),
                submitted: false,
                original_through: None,
                check: None,
                method: method.filter(|h| {
                    input.current_state_frame.iter().any(|m| {
                        m.name.as_deref() == Some("working_method")
                            && ContentDigest::sha256_bytes(m.content.as_bytes()) == h.digest
                    })
                }),
                fit_available: false,
                forecast: None,
                staged_review: false,
                child_decisions: None,
                read_fit: None,
                reconsider: false,
                after_read: None,
                expansion: None,
                grounding: None,
                supplied_search: None,
                observed: recall.result_offer.as_ref().map(|o| o.inputs),
                shelf: recall
                    .result_offer
                    .as_ref()
                    .filter(|o| o.owner == owner && o.key == key)
                    .and_then(|o| o.shelf.clone()),
                trial_state: recall
                    .result_offer
                    .as_ref()
                    .and_then(|o| o.trial.as_ref())
                    .map(|trial| trial.state),
                trials: recall
                    .result_offer
                    .as_ref()
                    .map(|o| o.trial_ids(owner, key, strategy))
                    .unwrap_or_default(),
                strategy,
            }));
        }
        let check = recall
            .comparison
            .as_ref()
            .filter(|t| t.next.is_none() && !t.pages.is_empty() && t.check.is_none())
            .and_then(|t| Some((t.through, probes?)));
        let checked = check.and_then(|(at, probes)| {
            super::outcome_check::observed(self, input, owner, at, probes)
        });
        let Some(trace) = self.project_recall.comparison.as_mut() else {
            return;
        };
        if trace.owner != owner
            || trace.revision != current
            || trace.next.is_some()
            || trace.submitted
        {
            self.project_recall.comparison = None;
            return;
        }
        trace.staged_review = complete_independent
            && trace.decisions == 2
            && trace.forecast.is_some()
            && trace.through.checked_add(2) == Some(end)
            && input
                .current_state_frame
                .iter()
                .any(|m| m.name.as_deref() == Some("research_check"));
        if trace.decisions == 0
            && !super::methods::forecast_offered(input)
            && let Some(m) = trace.method.as_mut()
        {
            m.calibration = None;
        }
        if trace.decisions == 1 {
            trace.forecast = forecast;
        }
        if let Some(check) = checked {
            trace.check = Some((end - 1, check));
        }
        if fit.is_some() {
            trace.read_fit = fit;
        }
        trace.reconsider =
            fit == Some(Fit::Apply) && super::methods::reconsideration_offered(input);
        if exception.is_some() {
            trace.after_read = exception;
        }
        if expansion.is_some() {
            trace.expansion = expansion;
        }
        trace.fit_available = trace.method.as_ref().and_then(|m| m.exposure.as_ref())
            .is_some_and(|m| m.purpose.is_some())
            && super::methods::fit_offered(input)
            && !self.turn_frame.steps[self.project_recall.lesson_start..].iter().any(|s|
                matches!(s, TurnFrameStep::AssistantToolCalls{calls,..} if calls.iter().any(|c|c.name=="fs.read")));
        trace.next = Some(op);
        trace.through = end;
        trace.pages.clear();
        for step in &self.turn_frame.steps[self.project_recall.lesson_start..] {
            let TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                disposition: ToolResultDisposition::PersistObservation,
                ..
            } = step
            else {
                continue;
            };
            if output.tool_name != "fs.read" {
                continue;
            }
            let Some(w) = admitted_file_window(output, facts) else {
                continue;
            };
            if output.artifact_ref.is_none()
                && unique_file_review_source(&self.turn_frame, &output.call_id).is_some()
                && unique_file_review_source(&input.turn_frame, &output.call_id)
                    .is_some_and(|(sent, _)| sent.model_content == output.model_content)
                && !trace.pages.contains(&w)
            {
                trace.pages.push(w);
                if trace.pages.len() > MAX_TASK_NOTE_SOURCES {
                    trace.pages.clear();
                    break;
                }
            }
        }
        trace.grounding = super::pace::methods::grounding(
            &self.turn_frame.steps[self.project_recall.lesson_start..],
            input,
            &trace.pages,
            trace
                .method
                .as_ref()
                .and_then(|m| m.exposure.as_ref())
                .filter(|m| m.check == agent_contracts::GuideMethodCheck::TraceUses)
                .map(|m| m.focus),
        );
        trace.supplied_search = if trace.effort_profile.is_some()
            && trace.strategy.is_none()
            && trace.grounding.as_ref().is_some_and(|g| g.together)
        {
            super::pace::methods::supplied_search(
                &self.turn_frame.steps[self.project_recall.lesson_start..],
                input,
                &trace.pages,
            )
        } else {
            None
        };
    }

    pub(super) fn consume_route(&mut self, op: OperationId) {
        let Some(t) = self.project_recall.comparison.as_mut() else {
            return;
        };
        if t.next.take() != Some(op)
            || t.revision != self.execution.directive_revision
            || t.through != self.turn_frame.steps.len()
        {
            self.project_recall.comparison = None;
            return;
        }
        t.decisions = t.decisions.saturating_add(1);
        t.pages
            .retain(|w| self.view_usage.pressure.previous().contains(w));
        if t.grounding
            .as_ref()
            .is_some_and(|g| usize::from(g.files) != t.pages.len())
        {
            t.grounding = None;
        }
        if t.decisions == 2 && t.forecast.is_some() {
            let original = crate::execution::task_notes::guide_outcomes::results::inputs(
                t.pages
                    .iter()
                    .map(|w| (w.path.as_str(), w.revision.as_deref().unwrap_or_default())),
            );
            if original.is_none()
                || original != t.observed
                || !t
                    .method
                    .as_ref()
                    .and_then(|m| m.exposure.as_ref())
                    .is_some_and(|m| {
                        t.grounding
                            .as_deref()
                            .is_some_and(|g| m.supports_judgment(g))
                    })
            {
                t.forecast = None;
            }
        }
        if t.staged_review {
            t.child_decisions = self
                .research
                .reviewed_decisions(t.revision, t.through, &t.pages);
        }
        if t.original_through.is_none()
            && self
                .project_recall
                .guide_visit
                .as_ref()
                .is_some_and(|v| v.original_pages(&t.pages))
        {
            t.original_through = Some(t.through);
        }
    }

    /// The Actor scheduled a review of a model draft. An arbitrary empty
    /// tool batch, continuation or commentary cannot substitute for it.
    pub(in crate::actor) fn note_route_review(&mut self) {
        if let Some(t) = self.project_recall.comparison.as_mut()
            && t.next.is_none()
            && t.through.checked_add(1) == Some(self.turn_frame.steps.len())
        {
            t.review_steps.push(t.through);
        }
    }

    /// Called only after take_disposition_answer checked the bound report,
    /// admitted identity, successful standalone batch and active revisions.
    /// This flag permits counting a *later commit*, never delivering one.
    pub(in crate::actor) fn note_route_submission(&mut self) {
        let Some(t) = self.project_recall.comparison.as_mut() else {
            return;
        };
        let Some(
            [
                TurnFrameStep::AssistantToolCalls { calls, .. },
                TurnFrameStep::ToolResult { output, .. },
            ],
        ) = self.turn_frame.steps.get(t.through..)
        else {
            return;
        };
        let [call] = calls.as_slice() else { return };
        t.submitted = t.next.is_none()
            && call.name == "task.manage"
            && output.tool_name == call.name
            && !call.id.is_empty()
            && output.call_id == call.id
            && output.ok
            && output.metadata["execution_disposition_accepted"] == true
            && output.metadata["final_answer_submitted"] == true
            && call.arguments.as_object().is_some_and(|obj| obj.len() == 3)
            && call.arguments["execution_disposition"]["evidence_call_ids"]
                .as_array()
                .is_some_and(|ids| {
                    !ids.is_empty()
                        && ids.iter().all(|id| {
                            id.as_str()
                                .and_then(|id| unique_file_review_source(&self.turn_frame, id))
                                .and_then(|(out, facts)| admitted_file_window(out, facts?))
                                .is_some_and(|w| t.pages.contains(&w))
                        })
                });
    }

    pub(in crate::actor) fn record_route_after_commit(&mut self, owner: Option<TaskId>) {
        self.record_trial_delivery(owner);
        let Some(trace) = self.project_recall.comparison.take() else {
            return;
        };
        if self.turn_state != TurnState::Committed
            || !self.nonempty_reply_emitted
            || owner != Some(trace.owner)
            || trace.next.is_some()
            || trace.through.checked_add(usize::from(trace.submitted) * 2)
                != Some(self.turn_frame.steps.len())
            || trace.pages.is_empty()
            || trace.revision != self.execution.directive_revision
            || trace.question != question(self)
            || trace
                .check
                .is_some_and(|(at, c)| !super::outcome_check::still_current(self, at, c))
        {
            return;
        }
        let Some(steps) = self
            .turn_frame
            .steps
            .get(self.project_recall.lesson_start..trace.through)
        else {
            return;
        };
        let mut batches = 0u16;
        let mut calls = 0u16;
        let mut searches = 0u16;
        let mut lookups = 0;
        let mut reviewed = false;
        let mut reads = 0usize;
        let mut seen = std::collections::BTreeSet::new();
        let mut pending = std::collections::BTreeMap::new();
        let mut reviews = 0u16;
        for (i, step) in steps.iter().enumerate() {
            match step {
                TurnFrameStep::AssistantToolCalls { calls, content, .. }
                    if calls.is_empty()
                        && !content.trim().is_empty()
                        && pending.is_empty()
                        && trace.review_steps.get(usize::from(reviews))
                            == Some(&(self.project_recall.lesson_start + i)) =>
                {
                    reviews += 1;
                }
                TurnFrameStep::AssistantToolCalls { calls: batch, .. } => {
                    if batch.is_empty()
                        || !pending.is_empty()
                        || batch.len() > 96
                        || trace
                            .check
                            .is_some_and(|(at, _)| self.project_recall.lesson_start + i > at)
                    {
                        return;
                    }
                    batches += 1;
                    for c in batch {
                        if c.id.is_empty() || !seen.insert(c.id.as_str()) {
                            return;
                        }
                        pending.insert(c.id.as_str(), c.name.as_str());
                        match c.name.as_str() {
                            "verify.run"
                                if batch.len() == 1
                                    && trace.check.is_some_and(|(at, _)| {
                                        at == self.project_recall.lesson_start + i + 1
                                    }) => {}
                            agent_contracts::RESEARCH_REQUEST_TOOL
                                if batch.len() == 1
                                    && batches == 2
                                    && trace.child_decisions.is_some()
                                    && i == reads + 1
                                    && reads == trace.pages.len() =>
                            {
                                reviewed = true
                            }
                            "fs.read" => reads += 1,
                            "fs.list" | "search.grep" => searches += 1,
                            PROJECT_MEMORY_TOOL if c.arguments["op"] == "search" => lookups += 1,
                            "capability.manage"
                                if matches!(
                                    c.arguments["op"].as_str(),
                                    Some("search" | "inspect" | "load" | "find_load")
                                ) => {}
                            _ => return,
                        }
                        calls += 1;
                    }
                }
                TurnFrameStep::ToolResult {
                    output,
                    facts,
                    disposition,
                    ..
                } => {
                    if pending.remove(output.call_id.as_str()) != Some(output.tool_name.as_str()) {
                        return;
                    }
                    if output.tool_name == "verify.run" {
                        if !trace.check.is_some_and(|(at, c)| {
                            at == self.project_recall.lesson_start + i && c.passed == output.ok
                        }) {
                            return;
                        }
                        continue;
                    }
                    if !output.ok
                        || facts.as_ref().is_some_and(|f| {
                            f.approval_refusal().is_some()
                                || f.failure_diagnosis().is_some()
                                || f.may_mutate_workspace() == Some(true)
                        })
                    {
                        return;
                    }
                    // A disappeared or clipped page would make a longer route
                    // look like a route which acquired less evidence.
                    if output.tool_name == "fs.read"
                        && (*disposition != ToolResultDisposition::PersistObservation
                            || output.artifact_ref.is_some()
                            || !facts
                                .as_ref()
                                .and_then(|f| admitted_file_window(output, f))
                                .is_some_and(|w| trace.pages.contains(&w)))
                    {
                        return;
                    }
                }
            }
        }
        if !pending.is_empty()
            || usize::from(reviews) != trace.review_steps.len()
            || trace.decisions != batches + reviews + 1
        {
            return;
        }
        let route = match lookups {
            0 => Route::Direct,
            1 if self
                .project_recall
                .guide_visit
                .as_ref()
                .is_some_and(|v| v.filled(trace.owner, trace.key)) =>
            {
                Route::Guide
            }
            _ => return,
        };
        for w in &trace.pages {
            let Some(f) = self.execution.fact_for(&w.path) else {
                return;
            };
            if f.freshness != ResourceFreshness::Fresh || w.revision.as_ref() != Some(&f.digest) {
                return;
            }
        }
        let Some(evidence) = evidence_digest(&trace.pages) else {
            return;
        };
        let extension = if route == Route::Guide && trace.check.is_none() {
            self.project_recall
                .guide_visit
                .as_ref()
                .and_then(|v| v.extension(&trace.pages))
        } else {
            None
        };
        let suggestion = self
            .project_recall
            .guide_visit
            .as_ref()
            .filter(|_| route == Route::Guide && trace.check.is_none())
            .and_then(|v| v.choice(&trace.pages, extension));
        if self.execution.task_notes.guide_learning.paused(trace.key) {
            return;
        }
        let followup = trace
            .original_through
            .filter(|_| {
                route == Route::Guide
                    && extension.is_none()
                    && trace.check.is_none()
                    && reads == trace.pages.len()
            })
            .and_then(|pos| {
                self.project_recall
                    .guide_visit
                    .as_ref()?
                    .followup(&trace.pages, self.turn_frame.steps.get(pos..trace.through)?)
            });
        let inputs = crate::execution::task_notes::guide_outcomes::results::inputs(
            trace
                .pages
                .iter()
                .map(|w| (w.path.as_str(), w.revision.as_deref().unwrap_or_default())),
        );
        let mut method_use = trace.method.and_then(|m| m.exposure).map(Box::new);
        if let Some(m) = method_use.as_mut()
            && inputs.is_some()
            && inputs == trace.observed
            && trace
                .grounding
                .as_deref()
                .is_some_and(|g| m.supports_judgment(g))
        {
            m.fit = trace.read_fit;
            if trace.after_read.is_some() {
                // A later incomplete or untraceable check does not earn
                // adoption credit by falling back to the first judgment.
                if route == Route::Direct
                    && batches == 2
                    && searches == 1
                    && trace.check.is_none()
                    && trace
                        .grounding
                        .as_deref()
                        .is_some_and(|g| m.traced_exception(g) && calls == u16::from(g.files) + 1)
                {
                    m.after_read = trace.after_read;
                } else {
                    m.fit = None;
                }
            }
        }
        if reviewed {
            // Keep this separate even if a later check disqualifies it.
            // It must never fall back into ordinary "direct" results.
            if let (Some(child_decisions), Some(forecast), Some(m), Some(inputs)) = (
                trace.child_decisions,
                trace.forecast,
                method_use.as_deref(),
                inputs,
            ) && batches == 2
                && calls as usize == reads + 1
                && route == Route::Direct
                && m.fit == Some(Fit::Apply)
                && m.after_read.is_none()
                && let Some(case) = m.review_binding(inputs, evidence)
            {
                self.execution.task_notes.guide_reviews.record(Reviewed {
                    owner: trace.owner,
                    key: trace.key,
                    turn: self.turn_id,
                    question: trace.question,
                    case,
                    forecast,
                    parent_decisions: trace.decisions,
                    child_decisions,
                    feedback: None,
                });
            }
            return;
        }
        let mut row = Outcome {
            check: trace.check.map(|(_, v)| v),
            feedback: None,
            strategy: trace.strategy,
            proposal: None,
            trials: trace.trials,
            method: None,
            method_use,
            method_decision: None,
            grounding: trace.grounding,
            inputs,
            followup,
            suggestion,
            extension,
            owner: trace.owner,
            turn: self.turn_id,
            key: trace.key,
            question: trace.question,
            evidence,
            route,
            decisions: trace.decisions,
            batches,
            tools: calls,
            searches,
            after_assessment: trace.after_assessment,
            closing: (reviews > 0 || trace.submitted).then_some(Closing {
                reviews,
                submitted: trace.submitted,
            }),
        };
        if let Some(expansion) = trace.expansion
            && row
                .method_use
                .as_deref()
                .is_some_and(|m| expansion.valid_for(&row, m))
            && let Some(m) = row.method_use.as_mut()
        {
            m.expanded = Some(expansion);
        }
        if let Some(forecast) = trace.forecast
            && forecast.observed(&row).is_some()
            && let Some(m) = row.method_use.as_mut()
        {
            m.forecast = Some(Box::new(forecast));
        }
        if let Some(visit) = trace.shelf {
            visit.attach(&mut row);
        }
        if let Some(profile) = trace.effort_profile
            && let Some(names) = super::guide::quoted_names(&self.turn_frame.user_message, true)
        {
            if let Some((subject, scan)) = trace.supplied_search {
                row.note_supplied_sources(profile, names.len(), subject, scan);
            } else {
                row.note_split(profile, names.len());
            }
        }
        self.execution.task_notes.guide_outcomes.record(row);
    }
}
