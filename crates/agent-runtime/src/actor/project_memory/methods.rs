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

impl RuntimeActor {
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
            && owner_menu.is_some_and(|m| m.existing.is_some() || m.can_skip());
        let mut body = json!({"budget_basis":basis,"tool_rounds_at_most":rounds});
        let mut active = None;
        if let Some(review) = &offer.method {
            body["state"] = json!(review.state);
            body["sources"] = json!(review.contributors);
            body["observations"] = json!(review.outcomes);
            let mut exposure = review.exposure();
            if let Some(usage) = &mut exposure
                && !matches!(strategy, Strategy::RecheckDirect | Strategy::RecheckGuide)
            {
                usage.read_first = None;
                usage.related = None;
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
                                if related.stage == Stage::Supported {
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
            body["optional"] = json!(hint);
            if body.get("limited").is_none() {
                active = Some((exposure, review.state));
            }
        } else if can_manage
            && owner_menu?.can_skip()
            && let Some([others, worked, problems]) = offer.invitation
        {
            body["same_pages_and_names"] =
                json!({"others":others,"worked":worked,"problems":problems});
            body["optional"] = json!(
                "If reuse warrants two tool calls, list then save or decline. Otherwise just answer. Counts cover other retained tasks."
            );
        } else {
            return None;
        }
        if can_manage {
            body["review"] = json!({"tool":self.services.model_transport().model_tool_name("task.notes"),"op":"list"});
        }
        if body.to_string().len() > 768 {
            body.as_object_mut()?.remove("review");
        }
        let content = body.to_string();
        if content.len() > 768 {
            return None;
        }
        let signal = active.map(|(exposure, state)| {
            Box::new(MethodSignal {
                exposure,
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
