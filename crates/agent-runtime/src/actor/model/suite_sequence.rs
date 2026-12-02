use super::*;
use agent_contracts::{
    ExecutionProcessState, SuiteCounts, SuiteEvidence, VerificationProbe, VerificationSourceScope,
};

pub(in crate::actor) struct ObservedRun<'a> {
    id: &'a str,
    pub(in crate::actor) call_id: &'a str,
    pub(in crate::actor) digest: ContentDigest,
    pub(in crate::actor) scope: VerificationSourceScope,
    window: (u64, u64),
    pub(in crate::actor) code: i32,
    counts: Option<SuiteCounts>,
}

impl ObservedRun<'_> {
    fn description(&self) -> String {
        format!(
            "{} (call {}, process exit {}{}).",
            self.id,
            serde_json::json!(self.call_id),
            self.code,
            self.counts
                .map_or_else(String::new, |counts| format!(", {counts}"))
        )
    }
}

pub(super) struct SuiteSequence<'a> {
    first: ObservedRun<'a>,
    dependent_id: &'a str,
    dependent: Option<ObservedRun<'a>>,
    on_pass: bool,
}

impl SuiteSequence<'_> {
    pub(super) fn basis(&self) -> SuiteReplyBasis {
        let last = self.dependent.as_ref().unwrap_or(&self.first);
        SuiteReplyBasis {
            call_id: last.call_id.to_owned(),
            source_digest: last.digest,
            source_scope: last.scope,
            prerequisite: self
                .dependent
                .as_ref()
                .map(|_| (self.first.call_id.to_owned(), self.first.digest)),
        }
    }

    pub(super) fn message(&self) -> ModelMessage {
        let condition = if self.on_pass { "pass" } else { "fail" };
        let outcome = self.dependent.as_ref().map_or_else(
            || {
                format!(
                    "The condition was false; {} did not run.",
                    self.dependent_id
                )
            },
            |run| {
                format!(
                    "The condition was met. Next observed: {}",
                    run.description()
                )
            },
        );
        ModelMessage::user(format!(
            "REQUESTED CONDITIONAL RUN OBSERVED. First observed: {} The condition was {condition}. {outcome} Report the ordered run results to the user in plain text. Each exit applies to its recorded execution. Only the last run's source inputs have been confirmed for this report.",
            self.first.description(),
        ))
    }
}

impl RuntimeActor {
    pub(in crate::actor) fn procedural_verification_sequence(&self) -> Option<(&str, bool, &str)> {
        let task = self.state.tasks.get(self.state.task_id?)?;
        let turn = self.state.turn.as_ref()?;
        let (directive, _) = turn.verification_directives(task);
        crate::task::report_only_sequence(directive, self.services.verification_recipe_probes()?)
    }

    /// Use the newest proposed prerequisite call in this turn even when its
    /// result is still pending. An older PASS cannot authorize a later
    /// dependent after the model has scheduled a new prerequisite.
    pub(in crate::actor) fn current_prerequisite_run<'a>(
        &'a self,
        recipe: &'a str,
    ) -> Option<ObservedRun<'a>> {
        self.latest_sequence_run(recipe, true)
    }

    fn latest_sequence_run<'a>(
        &'a self,
        recipe: &'a str,
        require_current: bool,
    ) -> Option<ObservedRun<'a>> {
        let steps = &self.state.turn.as_ref()?.turn_frame.steps;
        let call = steps.iter().rev().find_map(|step| match step {
            TurnFrameStep::AssistantToolCalls { calls, .. } => calls.iter().rev().find(|call| {
                call.name == "verify.run" && call.arguments["recipe_id"].as_str() == Some(recipe)
            }),
            _ => None,
        })?;
        let step = steps.iter().rev().find(|step| {
            matches!(step, TurnFrameStep::ToolResult { output, .. } if output.call_id == call.id)
        })?;
        self.observed_sequence_run(
            recipe,
            call,
            step,
            self.services.verification_recipe_probes()?,
            require_current,
        )
    }

    /// Exact procedural requests can use the ordinary reporting route after
    /// extra work. Its terminal answer still needs the requested actions to
    /// have settled, or a current prerequisite that disproves the condition.
    pub(in crate::actor) fn unresolved_procedural_verification(&self) -> bool {
        let Some((first, on_pass, dependent)) = self.procedural_verification_sequence() else {
            return false;
        };
        let Some(prerequisite) = self.latest_sequence_run(first, false) else {
            return true;
        };
        if (prerequisite.code == 0) == on_pass {
            self.latest_sequence_run(dependent, true)
                .is_none_or(|run| run.window.0 < prerequisite.window.1)
        } else {
            self.current_prerequisite_run(first).is_none()
        }
    }

    pub(super) fn requested_suite_sequence(&self) -> Option<SuiteSequence<'_>> {
        let directive = self.report_only_directive()?;
        let probes = self.services.verification_recipe_probes()?;
        let (first_id, on_pass, dependent_id) =
            crate::task::report_only_sequence(directive, probes)?;
        let turn = self.state.turn.as_ref()?;
        let steps = &turn.turn_frame.steps;
        // Keep unrelated work on the ordinary review path. When a prior
        // report was invalidated, also accept a complete fresh pair at the
        // end of the same turn.
        if turn.reply_evidence.recovering_suite() {
            for index in (0..steps.len()).rev() {
                if let Some(sequence) = self.completed_suite_sequence(
                    first_id,
                    on_pass,
                    dependent_id,
                    probes,
                    &steps[index..],
                ) {
                    return Some(sequence);
                }
            }
            return None;
        }
        self.completed_suite_sequence(first_id, on_pass, dependent_id, probes, steps)
    }

    fn completed_suite_sequence<'a>(
        &'a self,
        first_id: &'a str,
        on_pass: bool,
        dependent_id: &'a str,
        probes: &[VerificationProbe],
        steps: &'a [TurnFrameStep],
    ) -> Option<SuiteSequence<'a>> {
        let [
            TurnFrameStep::AssistantToolCalls { calls, .. },
            first_step,
            rest @ ..,
        ] = steps
        else {
            return None;
        };
        let first_call = calls.first()?;
        let (dependent_call, dependent_step) = match (calls.as_slice(), rest) {
            ([_], []) => (None, None),
            ([_], [TurnFrameStep::AssistantToolCalls { calls, .. }, step]) if calls.len() == 1 => {
                (calls.first(), Some(step))
            }
            ([_, second], [step]) => (Some(second), Some(step)),
            _ => return None,
        };
        let condition_refused = dependent_call
            .zip(dependent_step)
            .is_some_and(|(call, step)| {
                call.name == "verify.run"
                    && call.arguments == serde_json::json!({"recipe_id": dependent_id})
                    && matches!(step, TurnFrameStep::ToolResult { output, facts: None, .. }
                    if output.call_id == call.id
                        && output.tool_name == call.name
                        && output.metadata["code"] == "runtime.verification_condition_unmet"
                        && output.metadata["prerequisite_call_id"] == first_call.id)
            });
        let first = self.observed_sequence_run(
            first_id,
            first_call,
            first_step,
            probes,
            dependent_step.is_none() || condition_refused,
        )?;
        first.counts?;
        let dependent = if (first.code == 0) == on_pass {
            let run = self.observed_sequence_run(
                dependent_id,
                dependent_call?,
                dependent_step?,
                probes,
                true,
            )?;
            run.counts?;
            if run.window.0 < first.window.1 {
                return None;
            }
            Some(run)
        } else if dependent_step.is_none() || condition_refused {
            None
        } else {
            return None;
        };
        Some(SuiteSequence {
            first,
            dependent_id,
            dependent,
            on_pass,
        })
    }

    fn observed_sequence_run<'a>(
        &'a self,
        recipe: &'a str,
        call: &ToolCall,
        step: &'a TurnFrameStep,
        probes: &[VerificationProbe],
        require_current: bool,
    ) -> Option<ObservedRun<'a>> {
        let TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            ..
        } = step
        else {
            return None;
        };
        let turn = self.state.turn.as_ref()?;
        let fact = turn.execution.latest_recipe_fact(recipe)?;
        let observed = fact.recipe_observation.as_deref()?;
        let counts = observed.reported_counts;
        let window = fact.observation_window_ms?;
        let digest = observed.source_digest?;
        let identity = &facts.invocation()?.identity;
        let process = facts.process_outcome()?;
        let code = process.exit_code?;
        let capture = ArtifactLocator::parse_sealed(output.artifact_ref.as_deref()?).ok()?;
        if call.name != "verify.run"
            || call.arguments != serde_json::json!({"recipe_id": recipe})
            || call.id != output.call_id
            || output.tool_name != call.name
            || identity.run_id != self.core.run_id()
            || identity.task_id != self.state.task_id
            || identity.turn_id != turn.turn_id
            || identity.call_id != call.id
            || identity.tool_name != call.name
            || identity.argument_digest
                != agent_contracts::ArgumentDigest::from_json(&call.arguments)
            || fact.directive_revision != turn.execution.directive_revision
            || fact.anchor_revision != turn.execution.verification.spec_revision
            || output.ok != fact.ok
            || output.ok != (code == 0)
            || process.state != ExecutionProcessState::Exited
            || process.success != Some(code == 0)
            || process.output_pending
            || !observed.exited
            || facts.verification_probe() != Some(&observed.probe)
            || !probes.contains(&observed.probe)
            || facts.observation_window_ms() != Some(window)
            || facts.verification_source_digest() != Some(digest)
            || facts.verification_source_scope() != observed.source_scope
            || output.artifact_ref != fact.evidence_ref
            || capture.owner() != "process"
            || capture.run_id() != identity.run_id
            || output.metadata["pipes_drained"] != true
            || output.metadata["artifact_truncated"] != false
        {
            return None;
        }
        let requires_counts =
            SuiteEvidence::requires_counts(recipe, &observed.probe.recipe_revision);
        if counts.map_or(requires_counts, |counts| {
            !counts.is_fully_classified() || counts.executed == 0 || counts.has_inconclusive()
        }) {
            return None;
        }
        // Only the last run can speak for the present inputs. A dependent
        // process can legitimately change the prerequisite's scope (e.g.
        // CTest writes its logs). This never promotes the earlier observation
        // into fresh proof. recipe_source_scopes rechecks the last digest at
        // commit under precisely these current world and directive revisions.
        if require_current
            && (fact.workspace_revision != turn.execution.workspace_revision
                || observed.source_changed
                || observed.source_unconfirmed)
        {
            return None;
        }
        Some(ObservedRun {
            id: recipe,
            call_id: &output.call_id,
            digest,
            scope: observed.source_scope,
            window,
            code,
            counts: counts.filter(|_| requires_counts),
        })
    }
}
