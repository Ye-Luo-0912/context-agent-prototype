use super::*;
use agent_contracts::{ExecutionProcessState, SuiteCounts, SuiteEvidence, VerificationProbe};

struct ObservedRun<'a> {
    id: &'a str,
    call_id: &'a str,
    digest: ContentDigest,
    window: (u64, u64),
    code: i32,
    counts: SuiteCounts,
}

impl ObservedRun<'_> {
    fn description(&self) -> String {
        format!(
            "{} (call {}, process exit {}, {}).",
            self.id,
            serde_json::json!(self.call_id),
            self.code,
            self.counts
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
    pub(super) fn requested_suite_sequence(&self) -> Option<SuiteSequence<'_>> {
        let directive = self.report_only_directive()?;
        let probes = self.services.verification_recipe_probes()?;
        let (first_id, on_pass, dependent_id) =
            crate::task::report_only_sequence(directive, probes)?;
        let turn = self.state.turn.as_ref()?;
        // Separate, single-call exchanges prove that the dependent dispatch
        // followed the prerequisite result. With unrelated or repeated work
        // in this turn, the ordinary review path keeps its tools.
        let (first_exchange, rest) = turn.turn_frame.steps.split_at_checked(2)?;
        let first = self.sequence_run(first_id, first_exchange, probes, rest.is_empty())?;
        let dependent = if (first.code == 0) == on_pass {
            let run = self.sequence_run(dependent_id, rest, probes, true)?;
            if run.window.0 < first.window.1 {
                return None;
            }
            Some(run)
        } else if rest.is_empty() {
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

    fn sequence_run<'a>(
        &'a self,
        recipe: &'a str,
        exchange: &'a [TurnFrameStep],
        probes: &[VerificationProbe],
        require_current: bool,
    ) -> Option<ObservedRun<'a>> {
        let [
            TurnFrameStep::AssistantToolCalls { calls, .. },
            TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                ..
            },
        ] = exchange
        else {
            return None;
        };
        let [call] = calls.as_slice() else {
            return None;
        };
        let turn = self.state.turn.as_ref()?;
        let fact = turn.execution.latest_recipe_fact(recipe)?;
        let observed = fact.recipe_observation.as_deref()?;
        let counts = observed.reported_counts?;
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
            || !SuiteEvidence::requires_counts(recipe, &observed.probe.recipe_revision)
            || !counts.is_fully_classified()
            || counts.executed == 0
            || counts.has_inconclusive()
        {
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
            window,
            code,
            counts,
        })
    }
}
