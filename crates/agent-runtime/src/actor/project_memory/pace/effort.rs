//! A current decision about what still needs checking. Neither a
//! prediction nor a past correction can authorize another action.
use super::*;
use crate::actor::evidence_review::{admitted_file_window, unique_file_review_source};
use crate::execution::task_notes::guide_outcomes::{
    methods::Fit,
    results::{Strategy, inputs},
    trials::State,
};
use agent_contracts::ToolCall;

pub(super) struct Choice {
    pub reason: &'static str,
    pub action: &'static str,
    pub guidance: &'static str,
}

fn guard_hint(guard: agent_contracts::GuideStrategyGuard) -> &'static str {
    use agent_contracts::GuideStrategyGuard::*;
    match guard {
        CallerOverride => {
            "Compare real callers with these defaults. If an override could matter, trace it. Answer from the originals only when supported."
        }
        DifferentConditions => {
            "Check the branch conditions for this request. Resolve any difference before relying on a pattern from another case."
        }
        VerificationRequired => {
            "Determine whether the request needs verification. Check the authorized current result or state the gap. Similar readings cannot confirm execution."
        }
    }
}
fn decide(
    strategy: Strategy,
    trial: Option<State>,
    actions: usize,
    uncovered: bool,
    independent: bool,
) -> Option<Choice> {
    if actions == 0 {
        return None;
    }
    let (reason, disputed) = match strategy {
        Strategy::RecheckGuide | Strategy::RecheckDirect | Strategy::RecheckBoth => {
            ("reply_corrected", true)
        }
        Strategy::CompareChecks => ("mixed_checks", true),
        Strategy::InspectFailure | Strategy::RecheckTest => ("check_failed", true),
        Strategy::ReviewTrial => match trial? {
            State::Conflict => ("conflicting_trials", true),
            State::BasisCorrected | State::Counterexample => ("counterexample", true),
            _ => return None,
        },
        Strategy::TestDirect | Strategy::TestGuide => ("route_trial", false),
        Strategy::TryDirect | Strategy::TryGuide => ("earlier_reports", false),
    };
    let (action, guidance) = if uncovered {
        (
            "check_gap",
            "A quoted name is missing. Check whether it matters. Read only a decisive gap or answer with the supported facts and limits.",
        )
    } else if disputed && actions >= 3 && independent {
        (
            "independent_if_needed",
            "If a disputed inference matters, use research_scope with a neutral question, authorized paths and independent review. Otherwise check directly or answer if supported.",
        )
    } else if disputed && actions == 1 {
        (
            "last_check",
            "Only one tool round before the reply. Check the decisive uncertainty directly or answer with limits. Do not delegate.",
        )
    } else if disputed {
        (
            "compare_sources",
            "Compare the originals before relying on the disputed result. Only read further if a specific uncertainty could change the answer.",
        )
    } else {
        (
            "answer_if_supported",
            "Check each requested fact. If supported, answer now. A cheaper route or earlier report is not proof. Verify any decisive gap.",
        )
    };
    Some(Choice {
        reason,
        action,
        guidance,
    })
}

/// Re-evaluate the next action after seeing the originals. Missing
/// evidence and the last reply reservation override historical popularity.
fn adapt(
    mut ordinary: Choice,
    state: crate::execution::task_notes::guide_outcomes::methods::State,
    goal: Option<agent_contracts::GuideMethodCheck>,
    fulfilled: bool,
    available: bool,
    strategy: Strategy,
) -> Choice {
    use crate::execution::task_notes::guide_outcomes::methods::State as Practice;
    use agent_contracts::GuideMethodCheck as Kind;
    if ordinary.action == "check_gap" {
        return ordinary;
    }
    match state {
        Practice::Counterexample => {
            ordinary.reason = "method_counterexample";
            return ordinary;
        }
        Practice::DifferentPriorities => {
            ordinary.reason = "different_methods";
            return ordinary;
        }
        Practice::Unused | Practice::CompareOnly => {
            ordinary.reason = "unused_method";
            if ordinary.action == "independent_if_needed" {
                ordinary.action = "compare_sources";
                ordinary.guidance = "The older check was not observed on repeated occasions. Review current facts and state remaining gaps. Prior disuse alone is not a reason to delegate.";
            }
            return ordinary;
        }
        Practice::SourceWithdrawn => return ordinary,
        _ => {}
    }
    if !fulfilled && available {
        match goal {
            Some(Kind::TraceUses) => {
                return Choice {
                    reason: "missing_use_check",
                    action: "inspect_uses",
                    guidance: "If a caller could change the answer, check actual uses of the named symbol. Do not infer callers from a definition alone. Otherwise answer with limits.",
                };
            }
            Some(Kind::RecheckSuite) => {
                return Choice {
                    reason: "previous_failed_check",
                    action: "consider_named_check",
                    guidance: "Compare the expected behavior first. If the current task needs the named check and it is authorized, use its actual receipt. Otherwise leave it unverified.",
                };
            }
            _ => {}
        }
    }
    if fulfilled
        && state == Practice::Supported
        && !strategy.about_test()
        && strategy != Strategy::RecheckBoth
    {
        return Choice {
            reason: "reported_method_evidence",
            action: "answer_if_supported",
            guidance: "The selected evidence is now visible. Check every requested fact. Answer if supported, or resolve a specific gap. Earlier reports are not current proof.",
        };
    }
    ordinary
}

/// A declared mismatch can change the next question to inspect. It
/// cannot start an action, hide an unresolved field or reserve a child.
fn reassess(fit: Option<Fit>, can_trace: bool, ordinary: Choice) -> Choice {
    let (reason, action, guidance) = match fit {
        Some(Fit::TraceCallers) if can_trace => (
            "caller_requested",
            "inspect_uses",
            "You identified a caller question. Check actual uses if missing, including overrides. Distinguish definitions from calls.",
        ),
        Some(Fit::TraceCallers) => (
            "caller_requested",
            "compare_sources",
            "Use actual callers visible here. If a caller remains unknown, check it within budget or state the limit.",
        ),
        Some(Fit::CheckException) => (
            "exception_requested",
            "compare_sources",
            "Check the exceptional branch and its conditions against the ordinary case. Resolve any decisive gap or state it.",
        ),
        Some(Fit::Verify) => (
            "verification_requested",
            "check_verification",
            "A request for verification needs a matching current result. Use an authorized check if available and needed, or report what remains unverified.",
        ),
        Some(Fit::Different) => (
            "different_purpose",
            "compare_sources",
            "Set the earlier method aside. Check this request against the current originals. Answer directly if supported.",
        ),
        _ => return ordinary,
    };
    Choice {
        reason,
        action,
        guidance,
    }
}

/// Reconsider a forecast only *after* confirming the original pages in
/// this packet. A review can challenge reasoning, never supply an
/// unobserved caller or turn an old check into current verification.
fn calibrate(
    prior: crate::execution::task_notes::guide_outcomes::methods::calibration::Experience,
    expected: Option<agent_contracts::GuideExpectation>,
    actions: usize,
    independent: bool,
    trace: bool,
) -> Option<Choice> {
    use agent_contracts::GuideExpectation as Expect;
    if prior.independent_corrected > 0 && expected == Some(Expect::Independent) {
        return Some(Choice {
            reason: "review_needed_correction",
            action: "compare_sources",
            guidance: "An independently reviewed answer still needed correction. Check the actual branch yourself. Report any uncertainty.",
        });
    }
    if let Some(pair) = prior.same_question
        && prior.expanded == 0
    {
        use agent_contracts::ReplyResult::{NeedsCorrection, Worked};
        match (pair.originals, pair.reviewed) {
            (Worked, Worked)
                if expected == Some(Expect::Independent)
                    && pair.reviewed_rounds > pair.originals_rounds
                    && !prior.needs_caution() =>
            {
                return Some(Choice {
                    reason: "review_extra_work",
                    action: "compare_sources",
                    guidance: "Both answers to this exact question were rated useful. Review took more decisions. Keep any required review. If optional, check for a specific remaining dispute first.",
                });
            }
            (NeedsCorrection, Worked)
                if independent && actions >= 3 && prior.independent_corrected == 0 =>
            {
                return Some(Choice {
                    reason: "review_comparison",
                    action: "independent_if_needed",
                    guidance: "On this question the reviewed answer was rated useful and the other needed correction. If a material dispute remains, consider a neutral independent check. Verify its interpretation.",
                });
            }
            _ => {}
        }
    }
    if let Some(why) = prior.reported_reasons
        && prior.expanded == 0
        && prior.same_question.is_none()
    {
        if why.missed_condition > 0 {
            return Some(if trace && actions >= 2 {
                Choice {
                    reason: "missed_condition",
                    action: "inspect_uses",
                    guidance: "An operator reported a missed condition. Check whether a caller overrides the default. Trace only an unresolved use.",
                }
            } else {
                Choice {
                    reason: "missed_condition",
                    action: "compare_sources",
                    guidance: "A condition was missed before. Compare the decisive branch with the exception and state any unresolved dependency.",
                }
            });
        }
        if why.premature_answer > 0 {
            return Some(Choice {
                reason: "premature_answer",
                action: "compare_sources",
                guidance: "A previous answer was marked premature. Match each requested conclusion to its source and preserve time to report unresolved gaps.",
            });
        }
        // Optional work only. No inference about answer correctness,
        // required verification, or the cause of an earlier error.
        if !prior.needs_caution()
            && prior.unrated == 0
            && prior.other_fields.is_none_or(|s| s.corrected == 0)
        {
            if why.reconsider_review && expected == Some(Expect::Independent) {
                return Some(Choice {
                    reason: "review_cost_reported",
                    action: "compare_sources",
                    guidance: "The operator found prior reviews redundant. Keep required checks. Identify a disputed inference before seeking another optional review.",
                });
            }
            if why.reconsider_search && expected == Some(Expect::Check) && trace {
                return Some(Choice {
                    reason: "search_cost_reported",
                    action: "compare_sources",
                    guidance: "Previous searches were reported unhelpful. Identify a specific gap in the originals before another optional search. Keep required checks.",
                });
            }
        }
    }
    if (prior.expanded > 0 || prior.originals_corrected > 0) && trace && actions >= 2 {
        return Some(Choice {
            reason: if prior.expanded > 0 {
                "broader_read_seen"
            } else {
                "originals_needed_correction"
            },
            action: "inspect_uses",
            guidance: "Earlier answers on this setup needed wider evidence or correction. Check whether a real caller changes this answer. Trace only a decisive gap.",
        });
    }
    if !prior.needs_caution()
        && prior.same_question.is_none()
        && let Some(c) = prior.other_guides
        && c.unless.is_some()
        && expected == Some(c.predicted)
    {
        use crate::execution::task_notes::guide_outcomes::methods::calibration::lessons::Pattern;
        match c.pattern {
            Pattern::OriginalsCorrected if independent && actions >= 3 => {
                return Some(Choice {
                    reason: "other_guides_review_helped",
                    action: "independent_if_needed",
                    guidance: "On two other guides only reviewed answers were rated useful. Check the rule's exception and this case first. If a material inference remains disputed, consider a neutral independent check.",
                });
            }
            Pattern::OriginalsCorrected => {
                return Some(Choice {
                    reason: "other_guides_review_limited",
                    action: "compare_sources",
                    guidance: "Answers on other sources needed correction without review. Check the decisive branch yourself. Preserve time to reply and state unresolved uncertainty.",
                });
            }
            Pattern::ReviewCorrected => {
                return Some(Choice {
                    reason: "other_guides_review_corrected",
                    action: "compare_sources",
                    guidance: "Reviewed answers on two other guides needed correction. Check the guard and the current branch yourself, including after any required review.",
                });
            }
            Pattern::BothWorked
                if c.reviewed_rounds > c.originals_rounds
                    && expected == Some(Expect::Independent) =>
            {
                return Some(Choice {
                    reason: "other_guides_review_cost",
                    action: "compare_sources",
                    guidance: "Both routes worked elsewhere. Independent review took more decisions. Keep required checks. Ask what a further optional review could settle here.",
                });
            }
            _ => {}
        }
    }
    if expected == Some(Expect::Independent) || prior.checked_corrected > 0 {
        if actions >= 3 && independent && prior.independent_corrected == 0 {
            return Some(Choice {
                reason: if prior.checked_corrected > 0 {
                    "check_needed_correction"
                } else {
                    "review_forecast"
                },
                action: "independent_if_needed",
                guidance: "Reassess the disputed inference first. For a material ambiguity, consider a neutral independent question on the authorized sources. Otherwise answer if supported.",
            });
        }
        return Some(Choice {
            reason: "review_limited",
            action: "compare_sources",
            guidance: "Compare the decisive conditions directly. Preserve the reply and identify any unresolved inference.",
        });
    }
    if prior.originals_corrected > 0 || prior.expanded > 0 || prior.independent_corrected > 0 {
        return Some(Choice {
            reason: "prior_gap",
            action: "compare_sources",
            guidance: "Check the exceptional condition against the current facts. Keep time to answer. Identify any remaining gap.",
        });
    }
    if expected == Some(Expect::Originals)
        && prior.other_fields.is_some_and(|s| s.corrected >= 2)
        && prior.originals_worked == 0
        && prior.checked_worked == 0
        && prior.independent_worked == 0
    {
        return Some(Choice {
            reason: "other_fields_corrected",
            action: "compare_sources",
            guidance: "Other field sets for this purpose had errors. Compare the conditions in this case. Do not copy an older conclusion or assume the same exception applies.",
        });
    }
    if expected == Some(Expect::Check) {
        return Some(if trace && actions >= 2 {
            Choice {
                reason: "check_forecast",
                action: "inspect_uses",
                guidance: "You expected an extra check. If a caller still matters, trace its actual behavior. Otherwise answer from the current evidence.",
            }
        } else {
            Choice {
                reason: "check_forecast",
                action: "compare_sources",
                guidance: "Reconsider whether a further check would change the conclusion. Check only a specific missing fact or state the limit.",
            }
        });
    }
    None
}

impl ActiveTurn {
    /// Recover a literal only from this task's own current question.
    pub(super) fn method_search_name(&self, owner: TaskId) -> Option<&str> {
        let usage = self.received_method(owner)?.exposure.as_ref()?;
        // Even a supported transfer is about a different question.
        // Keep one way to challenge it after reading the originals.
        let fit = self.pending_fit(owner);
        if usage.check != agent_contracts::GuideMethodCheck::TraceUses
            || (usage.read_first.is_some() && fit.is_none())
            || (usage.purpose.is_some() && !matches!(fit, Some(Fit::Apply | Fit::TraceCallers)))
        {
            return None;
        }
        guide::quoted_names(&self.turn_frame.user_message, true)?
            .into_iter()
            .find(|name| {
                crate::execution::task_notes::guide_outcomes::methods::token(name) == usage.focus
            })
    }
}

impl RuntimeActor {
    /// A reader can start with the known originals instead of searching
    /// first. Keep the optional literal search for that one decision when
    /// the results match the previously offered scope. The actual hint
    /// still requires the priced, visible pages and tool in effort_choice.
    pub(in crate::actor::project_memory) fn pending_method_search(&self) -> Option<()> {
        let owner = self.state.task_id?;
        let turn = self.state.turn.as_ref()?;
        let name = turn.method_search_name(owner)?;
        if turn.autonomous_review_pending || self.trial_room()?.0 < 2 {
            return None;
        }
        let steps = turn
            .turn_frame
            .steps
            .get(turn.project_recall.lesson_start..)?;
        let expected = turn.received_strategy(owner)?.1;
        let mut pages = Vec::new();
        let mut mentions = 0;
        let batch = sources::original_batch(turn, steps, |w, out| {
            if !out.ok || !w.complete || out.model_content.len() > 32 * 1024 {
                return None;
            }
            let body = crate::execution::body_cache::compact_whole_read(w, &out.model_content)?;
            mentions += usize::from(guide::has_word(&body, name));
            pages.push(w.clone());
            Some(())
        })?;
        // A preceding search, lookup, earlier batch or refused call must
        // not extend this first-read opportunity.
        if steps.len() != batch.len() + 1 || mentions < 2 {
            return None;
        }
        (inputs(
            pages
                .iter()
                .map(|w| (w.path.as_str(), w.revision.as_deref().unwrap_or_default())),
        )? == expected)
            .then_some(())
    }
}

impl RuntimeActor {
    /// Only invoked for the first fully visible, current native batch of
    /// originals. Match the exact versions even when a guide was bypassed.
    pub(super) fn effort_choice(
        &self,
        input: &ModelInput,
        batch: &[ToolCall],
        actions: usize,
        research: Option<usize>,
        uncovered: bool,
    ) -> Option<Choice> {
        let turn = self.state.turn.as_ref()?;
        let prior = turn.received_strategy(self.state.task_id?);
        if prior.is_none()
            && (turn.view_usage.pending_plan.is_none()
                || uncovered
                || actions < 3
                || research.is_none_or(|n| n < 2))
        {
            return None;
        }
        let mut windows = Vec::new();
        for call in batch {
            let (output, facts) = unique_file_review_source(&turn.turn_frame, &call.id)?;
            windows.push(admitted_file_window(output, facts?)?);
        }
        // The transport's bound must leave room for both a child read
        // and its report in addition to the parent's own reply/review.
        let independent = research.is_some_and(|n| n >= 2)
            && self
                .services
                .research()
                .is_some_and(|s| windows.iter().all(|w| s.contains_path(&w.path)))
            && input.tool_schemas.iter().any(|tool| {
                tool.name == agent_contracts::RESEARCH_REQUEST_TOOL
                    && tool.input_schema["properties"]["review"]["properties"]["intent"]["enum"]
                        .as_array()
                        .is_some_and(|options| options.iter().any(|v| v == "independent"))
            });
        let Some((strategy, observed, trial)) = prior else {
            if !independent
                || turn.view_usage.selection_revision != Some(turn.execution.directive_revision)
            {
                return None;
            }
            let (_, selected) = crate::actor::read_view::selected_ranges(turn)?;
            turn.quoted_gap(input, &windows, &selected)?;
            return Some(Choice {
                reason: "planned_branch",
                action: "independent_if_needed",
                guidance: "A call recurs beyond the planned lines. Inspect it directly. If its meaning could change the answer and remains unclear, consider a neutral independent review before saving.",
            });
        };
        if inputs(
            windows
                .iter()
                .map(|w| (w.path.as_str(), w.revision.as_deref().unwrap_or_default())),
        )? != observed
        {
            return None;
        }
        let ordinary = decide(strategy, trial, actions, uncovered, independent)?;
        let Some(signal) = turn.received_method(self.state.task_id?) else {
            return Some(ordinary);
        };
        let goal = signal.exposure.as_ref().map(|u| u.check);
        let (fulfilled, available) = if let Some(usage) = signal.exposure.as_ref() {
            let Some(g) = super::methods::grounding(
                turn.turn_frame
                    .steps
                    .get(turn.project_recall.lesson_start..)?,
                input,
                &windows,
                Some(usage.focus),
            ) else {
                return Some(ordinary);
            };
            let Some(term) = g.terms.iter().find(|x| x.digest == usage.focus) else {
                return Some(ordinary);
            };
            if usage.when_quoted.is_some_and(|d| !g.contains(d)) {
                return Some(ordinary);
            }
            if let Some(scope) = usage.scope {
                use crate::execution::task_notes::guide_outcomes::{
                    methods::signature, related::Stage,
                };
                if uncovered || signature(g.terms.iter().map(|t| t.digest)) != scope {
                    return Some(ordinary);
                }
                if usage.purpose.is_some() {
                    if !usage.supports_judgment(&g) {
                        return Some(ordinary);
                    }
                    let fit = turn.pending_fit(self.state.task_id?);
                    let can_trace = !term.traced
                        && actions >= 2
                        && usage.check == agent_contracts::GuideMethodCheck::TraceUses
                        && input.tool_schemas.iter().any(|t| {
                            t.name == "search.grep"
                                && t.risk == ToolRisk::ReadOnly
                                && t.input_schema["properties"].get("literal").is_some()
                        });
                    if fit != Some(Fit::Apply) {
                        return Some(reassess(fit, can_trace, ordinary));
                    }
                    use agent_contracts::GuideMethodPurpose as Purpose;
                    if signal.calibration.is_some() {
                        if usage.purpose == Some(Purpose::Verification) {
                            return Some(reassess(Some(Fit::Verify), false, ordinary));
                        }
                        if usage.purpose == Some(Purpose::Callers) && !term.traced {
                            return Some(reassess(Some(Fit::TraceCallers), can_trace, ordinary));
                        }
                    }
                    let expectation = turn
                        .pending_forecast(self.state.task_id?)
                        .map(|p| p.expected);
                    if matches!(usage.purpose, Some(Purpose::Definition|Purpose::Behavior))
                        && signal.calibration.is_some_and(|c|c.experience.reconsider_check)
                        && signal.state==crate::execution::task_notes::guide_outcomes::methods::State::Supported
                        && usage.check==agent_contracts::GuideMethodCheck::ReadTogether
                        && expectation==Some(agent_contracts::GuideExpectation::Check)
                        && !strategy.about_test() && strategy!=Strategy::RecheckBoth {
                        return Some(Choice{
                            reason:"reconsider_check",action:"answer_if_supported",
                            guidance:"Earlier readers on this setup expected more checks but delivered useful replies from the originals. Verify each requested fact. Stop if supported, or check a decisive gap."
                        });
                    }
                    if let Some(c) = signal.calibration
                        && !term.traced
                        && !strategy.about_test()
                        && let Some(advice) =
                            calibrate(c.experience, expectation, actions, independent, can_trace)
                    {
                        return Some(advice);
                    }
                }
                if let Some(test) = usage.related.as_deref() {
                    if !g.together
                        || term.occurrences_in_files < 2
                        || super::super::outcomes::evidence_digest(&windows) != Some(test.evidence)
                    {
                        return Some(ordinary);
                    }
                    if term.traced || test.stage == Stage::Supported {
                        return Some(Choice {
                            action: "answer_if_supported",
                            reason: if term.traced {
                                "uses_checked"
                            } else {
                                if test.generalized.is_some() {
                                    "supported_principle"
                                } else {
                                    "related_reports"
                                }
                            },
                            guidance: if let Some(g) = test.generalized {
                                guard_hint(g.unless)
                            } else {
                                "Verify the current purpose and exceptions. Answer if supported. Trace actual callers if a difference matters."
                            },
                        });
                    }
                    if actions >= 2
                        && input.tool_schemas.iter().any(|t| {
                            t.name == "search.grep"
                                && t.risk == ToolRisk::ReadOnly
                                && t.input_schema["properties"].get("literal").is_some()
                        })
                    {
                        return Some(Choice {
                            action: "weigh_transfer",
                            reason: if test.generalized.is_some() {
                                "proposed_principle"
                            } else {
                                "related_question"
                            },
                            guidance: if let Some(g) = test.generalized {
                                guard_hint(g.unless)
                            } else {
                                "Do the same facts answer this different question? If yes, answer from the originals. If the purpose or override differs, inspect actual callers."
                            },
                        });
                    }
                    return Some(ordinary);
                }
                if signal.related_problem
                    && ordinary.action == "independent_if_needed"
                    && !term.traced
                {
                    return Some(Choice {
                        action: "independent_if_needed",
                        reason: "related_corrected",
                        guidance: "An earlier reply without search needed correction. Inspect the exception, or seek an independent review if the disagreement still matters.",
                    });
                }
            }
            if let Some(pair) = usage.read_first.as_deref() {
                if !uncovered
                    && g.together
                    && term.occurrences_in_files >= 2
                    && super::super::outcomes::evidence_digest(&windows) == Some(pair.evidence)
                {
                    return Some(Choice {
                        reason: "same_question_fewer_calls",
                        action: "answer_if_supported",
                        guidance: "These originals cover the same ranges as two earlier replies rated useful. One required fewer calls. Check each fact yourself. If supported, answer now. Resolve a decisive gap otherwise.",
                    });
                }
                return Some(ordinary);
            }
            use agent_contracts::GuideMethodCheck as Kind;
            match usage.check {
                Kind::TraceUses => (
                    term.traced,
                    actions >= 2
                        && input.tool_schemas.iter().any(|s| {
                            s.name == "search.grep"
                                && s.risk == ToolRisk::ReadOnly
                                && s.input_schema["properties"].get("literal").is_some()
                        }),
                ),
                Kind::ReadTogether => (g.together, true),
                Kind::RecheckSuite => (
                    false,
                    input.tool_schemas.iter().any(|s| {
                        s.name == "verify.run"
                            && s.input_schema["properties"]["recipe_id"]["enum"]
                                .as_array()
                                .is_some_and(|ids| {
                                    ids.iter().any(|id| {
                                        signal.recipe.as_deref().is_some_and(|recipe| id == recipe)
                                    })
                                })
                    }),
                ),
            }
        } else {
            (false, false)
        };
        Some(adapt(
            ordinary,
            signal.state,
            goal,
            fulfilled,
            available,
            strategy,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guide_cross_task_rule_needs_visible_guard_current_forecast_and_real_review_room() {
        use crate::execution::task_notes::guide_outcomes::methods::calibration::{
            Experience,
            lessons::{Across, Pattern},
        };
        use agent_contracts::{GuideExpectation as E, GuideStrategyGuard as Guard};
        let mut across = Across {
            pairs: 2,
            predicted: E::Originals,
            pattern: Pattern::OriginalsCorrected,
            originals_rounds: 4,
            reviewed_rounds: 10,
            child_rounds: 4,
            unless: None,
            receipt: None,
        };
        let advice = |view, forecast, rounds, available| {
            calibrate(
                Experience {
                    other_guides: Some(view),
                    ..Default::default()
                },
                forecast,
                rounds,
                available,
                true,
            )
        };
        let forecast = Some(E::Originals);
        assert!(advice(across, forecast, 4, true).is_none());
        across.unless = Some(Guard::DifferentConditions);
        assert!(advice(across, None, 4, true).is_none());
        assert_eq!(
            advice(across, Some(E::Check), 4, true).unwrap().reason,
            "check_forecast"
        );
        for (n, allowed) in [(1, true), (2, true), (5, false)] {
            assert_eq!(
                advice(across, forecast, n, allowed).unwrap().action,
                "compare_sources"
            );
        }
        assert_eq!(
            advice(across, forecast, 3, true).unwrap().action,
            "independent_if_needed"
        );
        across.pattern = Pattern::Mixed;
        assert!(advice(across, forecast, 5, true).is_none());
        across.pattern = Pattern::ReviewCorrected;
        assert_eq!(
            advice(across, forecast, 3, true).unwrap().reason,
            "other_guides_review_corrected"
        );
        across.pattern = Pattern::BothWorked;
        across.predicted = E::Independent;
        assert_eq!(
            advice(across, Some(E::Independent), 3, true)
                .unwrap()
                .reason,
            "other_guides_review_cost"
        );
        let caution = Experience {
            other_guides: Some(across),
            independent_corrected: 1,
            ..Default::default()
        };
        assert_eq!(
            calibrate(caution, Some(E::Independent), 5, true, true)
                .unwrap()
                .reason,
            "review_needed_correction"
        );
    }

    #[test]
    fn guide_calibration_reserves_reply_and_challenges_disputed_review() {
        use crate::execution::task_notes::guide_outcomes::methods::calibration::Experience;
        use agent_contracts::GuideExpectation as Expect;
        let mut e = Experience::default();
        assert!(calibrate(e, None, 4, true, true).is_none());
        let expected = Some(Expect::Independent);
        for (actions, allowed) in [(2, true), (5, false)] {
            assert_eq!(
                calibrate(e, expected, actions, allowed, true)
                    .unwrap()
                    .reason,
                "review_limited"
            );
        }
        assert_eq!(
            calibrate(e, expected, 3, true, true).unwrap().action,
            "independent_if_needed"
        );
        e.originals_corrected = 1;
        assert_eq!(
            calibrate(e, expected, 3, true, true).unwrap().action,
            "inspect_uses"
        );
        assert_eq!(
            calibrate(e, Some(Expect::Originals), 1, false, true)
                .unwrap()
                .action,
            "compare_sources"
        );
        e.independent_corrected = 1;
        assert_eq!(
            calibrate(e, expected, 5, true, false).unwrap().reason,
            "review_needed_correction"
        );
        e.checked_corrected = 1;
        assert_ne!(
            calibrate(e, None, 5, true, false).unwrap().action,
            "independent_if_needed"
        );
    }

    #[test]
    fn guide_method_effort_favors_visible_gaps_and_observed_results_over_popularity() {
        use crate::execution::task_notes::guide_outcomes::methods::State as Practice;
        use agent_contracts::GuideMethodCheck as Kind;
        let decide_again = |state, done, allowed, missing| {
            let original = decide(Strategy::RecheckGuide, None, 5, missing, true).unwrap();
            adapt(
                original,
                state,
                Some(Kind::TraceUses),
                done,
                allowed,
                Strategy::RecheckGuide,
            )
            .action
        };
        assert_eq!(
            decide_again(Practice::Proposed, false, true, false),
            "inspect_uses"
        );
        assert_eq!(
            decide_again(Practice::Proposed, false, false, false),
            "independent_if_needed"
        );
        assert_eq!(
            decide_again(Practice::Supported, true, true, true),
            "check_gap"
        );
        assert_eq!(
            decide_again(Practice::Supported, true, true, false),
            "answer_if_supported"
        );
        for state in [Practice::Counterexample, Practice::DifferentPriorities] {
            assert_eq!(
                decide_again(state, true, true, false),
                "independent_if_needed"
            );
            let last = decide(Strategy::RecheckGuide, None, 1, false, false).unwrap();
            assert_eq!(
                adapt(last, state, None, false, false, Strategy::RecheckGuide).action,
                "last_check"
            );
        }
        let check = decide(Strategy::RecheckTest, None, 1, false, false).unwrap();
        assert_eq!(
            adapt(
                check,
                Practice::Observed,
                Some(Kind::RecheckSuite),
                false,
                true,
                Strategy::RecheckTest
            )
            .action,
            "consider_named_check"
        );
    }

    #[test]
    fn guide_effort_preserves_the_reply_and_never_invents_a_child_slot() {
        let strategy = Strategy::RecheckGuide;
        let choice =
            |rounds, gap, child| decide(strategy, None, rounds, gap, child).map(|c| c.action);
        assert_eq!(choice(0, false, true), None);
        assert_eq!(choice(1, false, true), Some("last_check"));
        assert_eq!(choice(2, false, true), Some("compare_sources"));
        assert_eq!(choice(3, false, true), Some("independent_if_needed"));
        assert_eq!(choice(5, false, false), Some("compare_sources"));
        assert_eq!(choice(8, true, true), Some("check_gap"));
        assert_eq!(
            decide(Strategy::TestGuide, None, 8, false, true)
                .unwrap()
                .action,
            "answer_if_supported"
        );
        assert!(decide(Strategy::ReviewTrial, Some(State::Proposed), 8, false, true).is_none());
        assert_eq!(
            decide(Strategy::ReviewTrial, Some(State::Conflict), 5, false, true)
                .unwrap()
                .reason,
            "conflicting_trials"
        );
    }
}
