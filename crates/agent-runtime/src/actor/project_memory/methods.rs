//! A checked failure can justify a small, conditional working practice.
//! Names shown to another task come only from that task's own directive.
//! Private explanations and incident output never travel with the cue.
use super::outcomes::MethodSignal;
use super::*;
use crate::execution::task_notes::guide_outcomes::{
    methods::{State, token},
    results::{Check, Strategy},
};
use agent_contracts::{GuideMethodCheck as Kind, ToolRisk};
use serde_json::json;

pub(super) async fn project_digest(services: &RuntimeServices) -> Option<ContentDigest> {
    let root = services.verification_source_root()?.to_owned();
    tokio::time::timeout(
        std::time::Duration::from_millis(150),
        tokio::task::spawn_blocking(move || {
            agent_workspace::Workspace::verification_source_digest(
                &root,
                agent_contracts::VerificationSourceScope::Project,
            )
        }),
    )
    .await
    .ok()?
    .ok()?
    .ok()
}

pub(super) fn registered(services: &RuntimeServices, receipt: Check) -> bool {
    !receipt.passed
        && services.verification_recipe_probes().is_some_and(|probes| {
            probes
                .iter()
                .any(|p| p.is_valid() && Check::identity(p) == Some(receipt.recipe))
        })
}
pub(in crate::actor) async fn current_check(services: &RuntimeServices, receipt: Check) -> bool {
    registered(services, receipt) && project_digest(services).await == Some(receipt.source)
}

fn has_list(input: &ModelInput) -> bool {
    input.tool_schemas.iter().any(|s| {
        s.name == "task.notes"
            && s.input_schema["properties"]["op"]["enum"]
                .as_array()
                .is_some_and(|ops| {
                    ops.iter().any(|x| x == "list") && ops.iter().any(|x| x == "manage_learning")
                })
    })
}

#[derive(Clone, Copy)]
pub(super) struct Calibration {
    pub profile: ContentDigest,
    pub experience: crate::execution::task_notes::guide_outcomes::methods::calibration::Experience,
    pub mode: agent_contracts::EffortGuidance,
}

const FORECASTS: [&str; 3] = ["originals", "check", "independent"];

pub(super) fn forecast_offered(input: &ModelInput) -> bool {
    input.tool_schemas.iter().any(|s| {
        s.name == "fs.read"
            && s.risk == ToolRisk::ReadOnly
            && s.input_schema["properties"]["method_fit"]["enum"] == json!(FIT_OPTIONS)
            && s.input_schema["properties"]["read_expectation"]["enum"] == json!(FORECASTS)
    })
}

const FIT_OPTIONS: [&str; 6] = [
    "apply",
    "different",
    "trace_callers",
    "check_exception",
    "verify",
    "unsure",
];

pub(super) fn reconsideration_offered(input: &ModelInput) -> bool {
    input.tool_schemas.iter().any(|s| {
        s.name == "search.grep"
            && s.risk == ToolRisk::ReadOnly
            && s.input_schema["properties"]["literal"]["type"] == "boolean"
            && s.input_schema["properties"]["method_exception"]["enum"]
                == json!(["trace_callers", "check_exception"])
    })
}

pub(super) fn fit_offered(input: &ModelInput) -> bool {
    input.tool_schemas.iter().any(|s| {
        s.name == "fs.read"
            && s.risk == ToolRisk::ReadOnly
            && s.input_schema["properties"]["method_fit"]["enum"] == json!(FIT_OPTIONS)
    })
}

impl RuntimeActor {
    /// Only after a successful empty index lookup. The directive names
    /// the alternate itself, with the exact fields of the declared case.
    pub(super) async fn alternate_method(
        &self,
        directive: &str,
    ) -> Option<(ProjectMemoryMatch, Box<super::results::Offer>)> {
        use crate::execution::task_notes::guide_outcomes::methods::{Study, signature};
        let owner = self.state.task_id?;
        let turn = self.state.turn.as_ref()?;
        if !self.services.deliberate_guides() || turn.turn_frame.user_message != directive {
            return None;
        }
        let name = guide::subject(directive)?;
        let scope = signature(guide::quoted_names(directive, true)?.into_iter().map(token));
        let key = Study::alternate_key(
            owner,
            &turn.execution.task_notes,
            self.state
                .tasks
                .list_records()
                .iter()
                .rev()
                .filter(|t| t.id != owner)
                .map(|t| (t.id, &t.resume.task_notes)),
            token(name),
            scope,
        )?;
        let entry = guide::management::alternate_entry(&self.services, key, name).await?;
        let offer = self.result_offer(&entry).await?;
        let exposure = offer.method.as_ref()?.exposure()?;
        (exposure.purpose.is_some()
            && exposure.focus == token(name)
            && exposure.scope == Some(scope))
        .then_some((entry, offer))
    }

    /// Only a real search after accepting and reading the whole batch
    /// can carry this correction. It cannot initiate a check.
    pub(in crate::actor) fn offer_method_exception(&self, spec: &mut ToolSpec) {
        use crate::execution::task_notes::guide_outcomes::methods::Fit;
        let Some(turn) = self.state.turn.as_ref() else {
            return;
        };
        if spec.risk == ToolRisk::ReadOnly
            && self.state.task_id.and_then(|id| turn.pending_fit(id)) == Some(Fit::Apply)
            && self.pending_method_search().is_some()
            && let Some(props) = spec.input_schema["properties"].as_object_mut()
        {
            props.insert("method_exception".into(),json!({"type":"string","enum":["trace_callers","check_exception"],
                "description":"Only if the originals changed your mind. Set aside method_fit=apply on a literal search for the focus. Omit otherwise."}));
        }
    }

    pub(in crate::actor) fn opening_method_check(&self) -> Option<Kind> {
        let owner = self.state.task_id?;
        let turn = self.state.turn.as_ref()?;
        let recall = &turn.project_recall;
        if recall.directive_revision != Some(turn.execution.directive_revision)
            || recall.lesson_start != turn.turn_frame.steps.len()
        {
            return None;
        }
        let offer = recall.result_offer.as_ref().filter(|o| o.owner == owner)?;
        let method = offer.method.as_ref()?;
        method.purpose?;
        Some(method.exposure()?.check)
    }

    /// The schema carries no names, counters or task IDs. Keep it stable
    /// on this directive, including a search before the first batch.
    pub(in crate::actor) fn offer_method_fit(&self, spec: &mut ToolSpec) {
        let Some(turn) = self.state.turn.as_ref() else {
            return;
        };
        let Some(owner) = self.state.task_id else {
            return;
        };
        if spec.risk != ToolRisk::ReadOnly
            || turn.project_recall.directive_revision != Some(turn.execution.directive_revision)
        {
            return;
        }
        let offered = self.opening_method_check().is_some_and(|kind| {
            self.trial_room()
                .is_some_and(|(left, _)| left >= if kind == Kind::ReadTogether { 1 } else { 2 })
        });
        let received = turn
            .received_method(owner)
            .and_then(|m| m.exposure.as_ref())
            .is_some_and(|m| m.purpose.is_some());
        if (offered || received)
            && let Some(props) = spec.input_schema["properties"].as_object_mut()
        {
            props.insert("method_fit".into(), json!({
                "type":"string","enum":FIT_OPTIONS,
                "description":"Optional on one read in the first batch. Compare working_method.purpose with this request. Only apply accepts. No grade or action."
            }));
            // A forecast is possible only before the very first tool. Do
            // not pay for it on every later read, search and draft review.
            if offered
                && turn
                    .project_recall
                    .result_offer
                    .as_ref()
                    .is_some_and(|o| o.owner == owner && o.calibration.is_some())
            {
                props.insert("read_expectation".into(), json!({
                    "type":"string","enum":FORECASTS,
                    "description":"Optional with method_fit=apply on that read. Predict sufficient originals, further check or independent review. Reassess later."
                }));
            }
        }
    }

    /// An owner may review a change without first guessing a symbol.
    /// No model call or edit is initiated here. Reserve two evidence
    /// rounds in addition to listing, acting on one row and replying.
    pub(in crate::actor) fn method_attention(&self, input: &ModelInput) -> Option<ModelMessage> {
        let owner = self.state.task_id?;
        let turn = self.state.turn.as_ref()?;
        if turn.autonomous_review_pending
            || self.checkpoint_store().is_none()
            || turn.turn_frame.user_message != input.turn_frame.user_message
            || turn.project_recall.lesson_start != turn.turn_frame.steps.len()
            || !has_list(input)
        {
            return None;
        }
        let (rounds, basis) = self.trial_room()?;
        if rounds < 4 {
            return None;
        }
        let notes = &turn.execution.task_notes;
        // A report after an acknowledged comparison may warrant revisiting
        // the author's rule. It does not indict the underlying practice.
        let mut comparisons = None;
        for sample in notes
            .samples(owner)
            .into_iter()
            .filter(|v| v.state.is_none())
        {
            let history = notes.shared_outcomes(sample.key);
            let Some(menu) = history.menu(owner, sample.key, false) else {
                continue;
            };
            if menu.parked() {
                continue;
            }
            let Some(method) = menu
                .existing
                .and_then(|m| history.row(owner, sample.key, m.edit.basis_turn))
                .and_then(|r| r.method.as_deref())
                .filter(|m| m.review_principle().is_some())
            else {
                continue;
            };
            let Some(book) = comparisons
                .get_or_insert_with(|| self.review_catalog(owner))
                .as_ref()
            else {
                break;
            };
            let status = book.owner(method);
            if status.later.corrected > 0 {
                let content=json!({
                    "reason":"later_review_rule_correction","counts":status.later,
                    "tool":self.services.model_transport().model_tool_name("task.notes"),
                    "op":"list","tool_rounds_at_most":rounds,"budget_basis":basis,
                    "optional":"A later answer after seeing the comparison needed correction. Cause unknown. The rule is suspended. List to examine or withdraw it."
                }).to_string();
                if content.len() <= 512 {
                    let mut message = ModelMessage::user(content);
                    message.name = Some("method_attention".into());
                    return Some(message);
                }
            }
        }
        let (attention, work, shelved) = notes
            .samples(owner)
            .iter()
            .filter_map(|s| {
                let menu = notes.outcomes_for(s.key).menu(owner, s.key, false)?;
                menu.existing?;
                if menu.parked() && (!menu.shelved() || s.state.is_some()) {
                    return None;
                }
                let catalog = self.owner_method_review(owner, s.key)?;
                Some((catalog.attention?, catalog.accounting, menu.shelved()))
            })
            .min_by_key(|(a, _, _)| a.reason)?;
        let mut details = json!({
            "reason":attention.reason,"counts":attention.counts,
            "min_management_rounds":work.min_management_rounds,
            "later_decisions_saved":work.later_decisions_saved,"later_tasks_faster":work.later_tasks_faster,
            "tool":self.services.model_transport().model_tool_name("task.notes"),
            "op":"list","tool_rounds_at_most":rounds, "budget_basis":basis,
            "optional":"Later differences exclude control runs. Weigh errors and future reuse against upkeep. List only if worth reviewing now."
        });
        if self.services.effort_profile().is_some()
            && let Some(i) = attention.case_index
        {
            details["case_index"] = json!(i);
            details["optional"] = json!(
                "Check the affected case against the current evidence. List to revise, hold a case or keep the method if useful. Other cases may still apply."
            );
        }
        if shelved {
            details["optional"] = json!(
                "This method stayed shelved. New tasks on these pages did not see it. List to keep it shelved, retire it or recheck before enabling."
            );
        }
        let content = details.to_string();
        if content.len() > 512 {
            return None;
        }
        let mut message = ModelMessage::user(content);
        message.name = Some("method_attention".into());
        Some(message)
    }

    pub(in crate::actor) fn working_method(
        &self,
        input: &ModelInput,
        strategy: Strategy,
    ) -> Option<(ModelMessage, Option<Box<MethodSignal>>)> {
        let turn = self.state.turn.as_ref()?;
        let owner = self.state.task_id?;
        let offer = turn.project_recall.result_offer.as_ref()?;
        if offer.owner != owner
            || Some(strategy) != offer.results.strategy
            || turn.turn_frame.user_message != input.turn_frame.user_message
            || turn.project_recall.lesson_start != turn.turn_frame.steps.len()
            || !strategy.offers_methods()
        {
            return None;
        }
        let (rounds, basis) = self.trial_room()?;
        if rounds == 0 {
            return None;
        }
        let notes = &turn.execution.task_notes;
        let local = notes.outcomes_for(offer.key);
        let names = guide::quoted_names(&turn.turn_frame.user_message, true)?;
        let owner_menu = local.menu(owner, offer.key, false);
        let can_manage = rounds >= 4
            && has_list(input)
            && self.checkpoint_store().is_some()
            // The separate attention card can wake a delayed review on
            // changed evidence. Do not invite the same upkeep here as well.
            && owner_menu.is_some_and(|m| (m.existing.is_some() && !m.delayed && !m.shelved()) || m.can_skip());
        let mut body = json!({"budget_basis":basis,"tool_rounds_at_most":rounds});
        let mut active = None;
        let mut calibration = None;
        if let Some(review) = &offer.method {
            body["state"] = json!(review.state);
            body["sources"] = json!(review.contributors);
            body["observations"] = json!(review.outcomes);
            let mut exposure = review.exposure();
            if let Some(usage) = &mut exposure
                && (!matches!(strategy, Strategy::RecheckDirect | Strategy::RecheckGuide)
                    || review
                        .required_strategy
                        .is_some_and(|required| required != strategy))
            {
                usage.read_first = None;
                usage.related = None;
            }
            let caution = offer
                .calibration
                .filter(|c| c.experience.needs_caution() && forecast_offered(input));
            if let Some(m) = exposure.as_mut()
                && caution.is_some()
            {
                // A scoped exception suppresses a shortcut for this profile.
                // Do not mutate the shared practice or erase its exception.
                if let Some(shared) = m.related.as_deref().and_then(|r| r.generalized) {
                    body["unless"] = json!(shared.unless);
                }
                m.read_first = None;
                m.related = None;
            }
            let mut hint = match review.state {
                State::DifferentPriorities => {
                    "Past methods prioritize different checks. Decide from current evidence. Do not resolve by vote."
                }
                State::Counterexample => {
                    "A later delivery had contrary evidence. Reassess using current originals instead of repeating the method."
                }
                State::Unused => {
                    "Repeated opportunities without the named check. Review relevance before using it again."
                }
                _ => "A method is optional. Acquiring evidence does not establish correctness.",
            };
            if let Some(usage) = &exposure {
                let focus = names
                    .iter()
                    .copied()
                    .find(|name| token(name) == usage.focus)?;
                let available = input
                    .tool_schemas
                    .iter()
                    .any(|s| s.name == "fs.read" && s.risk == ToolRisk::ReadOnly);
                let enough = rounds
                    >= if usage.check == Kind::ReadTogether {
                        1
                    } else {
                        2
                    };
                if !available || !enough {
                    body["limited"] = json!(true);
                    hint = "Preserve the reply. Check only a decisive gap or state the limit.";
                    exposure = None;
                } else {
                    if let Some(purpose) = usage.purpose {
                        if !fit_offered(input) {
                            return None;
                        }
                        body["purpose"] = json!(purpose);
                        body["decide_on_read"] = json!("method_fit");
                    }
                    body["focus"] = json!(focus);
                    if let Some(d) = usage.when_quoted {
                        body["when_quoted"] = json!(names.iter().copied().find(|s| token(s) == d)?);
                    }
                    body["check"] = json!(usage.check);
                    if usage.scope.is_some() {
                        body["matched_fields"] = json!(names.len() - 1);
                    }
                    let transport = self.services.model_transport();
                    match usage.check {
                        Kind::TraceUses => {
                            if !input.tool_schemas.iter().any(|s| {
                                s.name == "search.grep"
                                    && s.risk == ToolRisk::ReadOnly
                                    && s.input_schema["properties"].get("literal").is_some()
                            }) {
                                return None;
                            }
                            if let Some(related) = usage.related.as_deref() {
                                use crate::execution::task_notes::guide_outcomes::related::Stage;
                                let stats = review.value.related.stats()?;
                                body["related"] = json!({"stage":related.stage,"prior_pairs":stats.pairs,
                                    "worked":stats.worked,"searched":stats.searched});
                                if let Some(shared) = related.generalized {
                                    body["across_cases"] =
                                        json!({"unless":shared.unless, "cases":stats.pairs});
                                    if related.stage == Stage::Supported {
                                        body["start_with"] = json!("originals");
                                    }
                                    hint = "Different field sets shared a purpose. Consider known originals first only if the purpose fits and the exception is absent. Verify gaps.";
                                } else if related.stage == Stage::Supported {
                                    body["start_with"] = json!("originals");
                                    hint = "Other questions about these fields favored direct reading. Check how this one differs. Trace callers if an override or new requirement matters.";
                                } else {
                                    body["tool"] = json!(transport.model_tool_name("search.grep"));
                                    body["arguments"] = json!({"literal":true,"pattern":focus});
                                    hint = "Same named fields, different question. Compare purpose and exceptions. Try known pages first only if relevant. Trace callers if needed.";
                                }
                            } else if usage.read_first.is_some() {
                                body["start_with"] = json!("originals");
                                hint = "Two replies to this question were rated useful on the same pages. One took fewer calls without search. Read known originals together first if still relevant. Check any decisive gap.";
                            } else {
                                body["tool"] = json!(transport.model_tool_name("search.grep"));
                                body["arguments"] = json!({"literal":true,"pattern":focus});
                                if review.state == State::CompareOnly {
                                    body["reason"] = json!("unpaired_repeat");
                                    hint = "The method is idle. A direct reply to this question was rated useful. Compare a search only if callers might matter. Otherwise just answer.";
                                } else if review.expanded > 0 {
                                    body["reason"] = json!("broader_evidence");
                                    hint = "A later investigation followed a verified hit beyond these pages. Check the actual consumer before assuming the defaults cover this request.";
                                } else if review.value.related.has_correction() {
                                    body["reason"] = json!("related_corrected");
                                    hint = "An answer without search on this field set needed correction. Recheck actual uses if relevant.";
                                } else if review.value.related.prefer_search {
                                    body["reason"] = json!("search_retained");
                                    hint = "Independent readers continued to search this field set and received favorable reports. Check whether a caller matters here.";
                                } else if review.value.current_read_corrected {
                                    body["reason"] = json!("corrected_without_search");
                                    hint = "A reply to this question without the search needed correction. If a caller could affect this answer, trace the actual uses. Decide from current evidence.";
                                } else {
                                    hint = "If relevant, locate this name, then inspect the complete originals together. Distinguish actual callers from comments or definitions.";
                                }
                            }
                        }
                        Kind::ReadTogether => {
                            body["tool"] = json!(transport.model_tool_name("fs.read"));
                            hint = "Compare complete originals in one batch. Trace how the named behavior changes across a default, a caller or an override. Check the actual branch.";
                        }
                        Kind::RecheckSuite => {
                            let recipe = offer.recipe.as_ref()?;
                            if !input.tool_schemas.iter().any(|s| {
                                s.name == "verify.run"
                                    && s.input_schema["properties"]["recipe_id"]["enum"]
                                        .as_array()
                                        .is_some_and(|a| a.iter().any(|x| x == recipe))
                            }) {
                                return None;
                            }
                            body["recipe"] = json!(recipe);
                            hint = "Compare the test expectation with current sources. Use a fresh authorized check only if needed. An earlier exit is not current proof.";
                        }
                    }
                }
            }
            if let Some(c) = caution
                && exposure.is_some()
                && review.expanded == 0
            {
                let e = c.experience;
                body["reason"] = json!("prior_gap");
                hint = if e.independent_corrected > 0 {
                    "An answer with independent review still needed correction. Verify the interpretation against the current originals."
                } else if e.checked_corrected > 0 {
                    "An extra check did not settle a prior answer. Separate a missing fact from a disputed interpretation before choosing a review."
                } else {
                    "A reply on this setup needed correction or wider evidence. Check the actual conditions before stopping."
                };
            }
            // A prior correction alone does not prove a missing caller.
            // Require a rated wider read on this profile and exact case.
            // Do not copy the old path or manufacture an extra tool.
            if let Some(c) = caution
                && c.experience.expanded > 0
                && exposure.as_ref().is_some_and(|m| {
                    m.check == Kind::TraceUses
                        && matches!(
                            m.purpose,
                            Some(
                                agent_contracts::GuideMethodPurpose::Behavior
                                    | agent_contracts::GuideMethodPurpose::Callers
                                    | agent_contracts::GuideMethodPurpose::Exception
                            )
                        )
                })
                && body.get("arguments").is_some()
                && rounds >= 2
            {
                body["start_with"] = json!("search");
                hint = "A past search reached a caller outside the known pages. If an override matters, search first, then read relevant matches together. Confirm current behavior.";
            }
            body["optional"] = json!(hint);
            if body.get("limited").is_none()
                && let Some(c) = offer.calibration
                && (exposure.is_none() || forecast_offered(input))
            {
                let e = c.experience;
                if exposure.is_some() {
                    body["forecast"] = json!("read_expectation");
                }
                if e != Default::default() {
                    body["same_profile"] = json!(e);
                }
                if e.other_guides.is_some() {
                    body["optional"] = json!(
                        "Two pairs on other guides. Reviewed rounds include child work. Check the guard and current evidence. No grades transfer."
                    );
                }
                if e.same_question.is_some() && exposure.is_some() && review.expanded == 0 {
                    body["optional"] = json!(
                        "Same question and originals, two tasks. Reviewed rounds include the child. Decide from current evidence."
                    );
                }
                if let Some(reports) = e.reported_reasons
                    && (reports.missed_condition > 0 || reports.premature_answer > 0)
                    && e.expanded == 0
                    && e.same_question.is_none()
                {
                    body["optional"] = json!(if reports.missed_condition > 0
                        && reports.premature_answer > 0
                    {
                        "The operator flagged missed conditions and early answers. Check exceptions and account for every requested conclusion."
                    } else if reports.missed_condition > 0 {
                        "The operator flagged a missed condition. Check the actual caller and exceptions before relying on defaults."
                    } else {
                        "The operator flagged an early answer. Check each requested conclusion against evidence and state remaining gaps."
                    });
                }
                let familiar = exposure.as_ref().is_some_and(|m| {
                    use crate::execution::task_notes::guide_outcomes::related::Stage;
                    m.check == Kind::ReadTogether
                        || m.read_first.is_some()
                        || m.related
                            .as_deref()
                            .is_some_and(|r| r.stage == Stage::Supported)
                });
                use agent_contracts::GuideMethodPurpose as Purpose;
                if e.can_shorten
                    && matches!(
                        review.purpose,
                        Some(Purpose::Definition | Purpose::Behavior)
                    )
                    && familiar
                    && c.mode == agent_contracts::EffortGuidance::Adaptive
                    && review.expanded == 0
                    && !review.value.related.has_correction()
                    && !review.value.current_read_corrected
                    && !review.value.related.prefer_search
                    && strategy != Strategy::RecheckBoth
                {
                    body.as_object_mut()?.remove("observations");
                    body.as_object_mut()?.remove("sources");
                    body["optional"] = json!(
                        "Check the purpose, actual branch and exceptions. Stop if supported."
                    );
                }
                calibration = Some(c);
            }
            if body.get("limited").is_none() {
                active = Some((exposure, review.state));
            }
        } else if can_manage
            && owner_menu?.can_skip()
            && let Some(demand) = offer.invitation
        {
            let [others, worked, problems] = demand.counts;
            let prior = demand.without_method;
            if prior.tasks > 0 {
                body["without_method"] = json!(prior);
            }
            body["same_pages_and_names"] =
                json!({"others":others,"worked":worked,"problems":problems});
            body["min_new_management_rounds"] = json!(2);
            body["optional"] = json!(if problems > 0 {
                "Another task had trouble on these pages. Compare the cause before saving a method. List only if reuse warrants the cost."
            } else if prior.one_batch_worked >= 2 && prior.one_batch_worked == others {
                "These tasks already succeeded in one batch without a recorded method. Consider skipping upkeep unless a recurring risk warrants it."
            } else if worked >= 2 {
                "Independent tasks revisited these pages. If there is a reusable check, list to compare the evidence. Ratings alone do not prove a saving."
            } else {
                "Little rated reuse so far. You can answer without saving or listing. If the correction matters, weigh its recurrence and cost."
            });
        } else {
            return None;
        }
        if can_manage {
            body["review"] = json!({"tool":self.services.model_transport().model_tool_name("task.notes"),"op":"list"});
        }
        if (body.get("purpose").is_some() || calibration.is_some()) && body.to_string().len() > 768
        {
            body.as_object_mut()?.remove("observations");
        }
        if body.to_string().len() > 768 {
            body.as_object_mut()?.remove("review");
        }
        if body.to_string().len() > 768
            && let Some(c) = calibration
            && let Some(pair) = c.experience.same_question
        {
            body["same_profile"] = json!({"same_question":pair});
            if c.experience.needs_caution() {
                body["prior_gap"] = json!(true);
            }
        }
        if body.to_string().len() > 768
            && let Some(c) = calibration
        {
            // Never evict the underlying practice to make room for statistics.
            body.as_object_mut()?.remove("same_profile");
            if c.experience.needs_caution() {
                body["prior_gap"] = json!(true);
            }
        }
        // A crowded first packet cannot silently steer a later choice.
        if let Some(c) = calibration.as_mut()
            && body
                .get("same_profile")
                .and_then(|p| p.get("reported_reasons"))
                .is_none()
            && c.experience.reported_reasons.take().is_some()
        {
            body["optional"] = json!("Check the current evidence for gaps.");
        }
        if let Some(c) = calibration.as_mut()
            && body
                .get("same_profile")
                .and_then(|s| s.get("other_guides"))
                .is_none()
            && c.experience.other_guides.take().is_some()
        {
            body["optional"] = json!("Check the purpose and current evidence.");
        }
        let content = body.to_string();
        if content.len() > 768 {
            return None;
        }
        let signal = active.map(|(exposure, state)| {
            Box::new(MethodSignal {
                exposure,
                calibration,
                related_problem: offer
                    .method
                    .as_ref()
                    .is_some_and(|r| r.value.related.has_correction()),
                state,
                digest: ContentDigest::sha256_bytes(content.as_bytes()),
                recipe: offer.recipe.clone(),
            })
        });
        let mut msg = ModelMessage::user(content);
        msg.name = Some("working_method".into());
        Some((msg, signal))
    }
}
