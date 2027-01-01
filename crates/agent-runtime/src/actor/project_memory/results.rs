//! Keep human judgments and observed costs distinct. The only writer of
//! a reply result is the local operator lane. A model can react to a trend
//! or limit its own contribution, but cannot mark its own answer correct.
use super::*;
use crate::execution::task_notes::{
    TaskNotes,
    guide_outcomes::results::{Check, Results, Strategy},
    guide_outcomes::trials::{Review, State, Study},
    observations::Key,
};
use agent_contracts::{GuideResultView, ReplyResult};
use serde_json::{Value, json};

pub(super) struct Offer {
    pub(super) owner: TaskId,
    pub(super) key: Key,
    pub(super) results: Results,
    pub(super) calibration: Option<super::methods::Calibration>,
    pub(super) method: Option<crate::execution::task_notes::guide_outcomes::methods::Review>,
    pub(super) trial: Option<Review>,
    pub(super) inputs: ContentDigest,
    pub(super) shelf:
        Option<Box<crate::execution::task_notes::guide_outcomes::methods::ShelfObservation>>,
    pub(super) recipe: Option<String>,
    pub(super) invitation: Option<crate::execution::task_notes::guide_outcomes::methods::Demand>,
}

pub(in crate::actor) struct Advice {
    pub strategy: Option<Strategy>,
    pub original: String,
}

impl Offer {
    pub(super) fn trial_ids(
        &self,
        owner: TaskId,
        key: Key,
        strategy: Option<Strategy>,
    ) -> Vec<OperationId> {
        self.trial
            .as_ref()
            .filter(|r| {
                owner == self.owner
                    && key == self.key
                    && strategy == Some(r.strategy())
                    && matches!(strategy, Some(Strategy::TestGuide | Strategy::TestDirect))
            })
            .map(|r| r.ids.clone())
            .unwrap_or_default()
    }

    fn trial_hint(
        &self,
        input: &ModelInput,
        body: &mut Value,
        room: Option<(usize, &'static str)>,
    ) -> Option<Advice> {
        let trial = self.trial.as_ref()?;
        let (room, basis) = room?;
        if room == 0
            || !input
                .tool_schemas
                .iter()
                .any(|s| s.name == "fs.read" && s.risk == agent_contracts::ToolRisk::ReadOnly)
            || body.get("lookup").is_none()
        {
            return None;
        }
        let mut hint = body.clone();
        let mut detail = json!({"state":trial.state,"proposals":trial.proposals,"tool_rounds_at_most":room,"budget_basis":basis});
        let mut strategy = trial.strategy();
        if let Some((target, scope)) = trial.target {
            detail["on"] = json!(scope);
            detail["tested_route"] = json!(target);
            detail["observations"] = json!(trial.stats);
            if strategy != Strategy::ReviewTrial {
                if strategy == Strategy::TestGuide && room < 2 {
                    strategy = Strategy::ReviewTrial;
                    detail["insufficient_rounds"] = json!(true);
                } else {
                    detail["try"] = json!(target);
                    if scope
                        == crate::execution::task_notes::guide_outcomes::trials::Scope::BatchRelated
                    {
                        detail["one_read_batch"] = json!(trial.cost[2]);
                    } else if scope
                        == crate::execution::task_notes::guide_outcomes::trials::Scope::NamedFirst
                    {
                        detail["supplied_paths"] = json!(trial.cost[2] - 1);
                    }
                    detail["below_batches"] = json!(trial.cost[0]);
                    detail["below_decisions"] = json!(trial.cost[1]);
                    detail["at_most_tools"] =
                        json!(trial.cost[2] - u16::from(detail.get("supplied_paths").is_some()));
                }
            }
        }
        hint["optional"] = json!(match trial.state {
            State::Conflict =>
                "The proposals disagree or cannot be combined. Inspect the current originals independently. Do not pick by popularity.",
            State::Counterexample | State::BasisCorrected =>
                "A prior route prediction has contrary evidence. Decide from current sources. Review the originating task before revising it.",
            _ if strategy == Strategy::ReviewTrial =>
                "Too little room for lookup and another read. Preserve the reply. Use known sources if needed.",
            _ if detail.get("supplied_paths").is_some() =>
                "Try the supplied files first if sufficient. Search for other uses and run required checks when needed.",
            _ if detail.get("one_read_batch").is_some() =>
                "Test one batch only for independent originals. Follow new leads and required checks.",
            _ => strategy.guidance(),
        });
        detail["cost_only"] = json!(true);
        hint["route_trial"] = detail;
        if hint.to_string().len() > 768 {
            hint.as_object_mut()?.remove("matched_terms");
        }
        if hint.to_string().len() > 768 {
            return None;
        }
        Some(Advice {
            strategy: Some(strategy),
            original: std::mem::replace(body, hint).to_string(),
        })
    }

    pub(super) fn present(
        &self,
        owner: TaskId,
        key: Key,
        input: &ModelInput,
        body: &mut Value,
        trial_room: impl FnOnce() -> Option<(usize, &'static str)>,
    ) -> Option<Advice> {
        if owner != self.owner || key != self.key || body["task_preference"] == "defer" {
            return None;
        }
        let r = &self.results;
        let Some(strategy) = r.strategy else {
            return self.trial_hint(input, body, trial_room());
        };
        let mut hint = body.clone();
        let mut summary = json!({
            "columns":["worked","needs_correction"],
            "direct_tasks":r.direct,"guide_tasks":r.guide,
        });
        if !strategy.about_test() {
            summary["strategy"] = json!(strategy);
        }
        if r.after != [0, 0] {
            summary["reported_after_following"] = json!(r.after);
        }
        if r.guide != [0, 0] || r.direct != [0, 0] {
            hint["reported_results"] = summary;
        }
        if let Some(recipe) = self.recipe.as_deref() {
            let offered = input.tool_schemas.iter().any(|spec| {
                spec.name == "verify.run"
                    && spec.input_schema["properties"]["recipe_id"]["enum"]
                        .as_array()
                        .is_some_and(|items| items.iter().any(|v| v == recipe))
            });
            if !offered {
                return None;
            }
            if r.checks[1] > 0 {
                hint["prior_check"] = json!({
                    "recipe":recipe,"passed":r.checks[0],"failed":r.checks[1],
                    "rechecked_passed":r.retests[0],"rechecked_failed":r.retests[1],
                    "historical_only":true
                });
                if strategy.about_test() {
                    hint["prior_check"]["strategy"] = json!(strategy);
                }
            }
        }
        hint["optional"] = json!(strategy.guidance());
        // Never drop an actual lookup, search argument or explicit choice
        // to fit a statistic. Prices and outcomes are not interchangeable.
        if hint.to_string().len() > 768 {
            hint.as_object_mut()?.remove("matched_terms");
        }
        if hint.to_string().len() > 768 {
            // A non-driving statistic can go first. Never separate a
            // strategy from the result that actually triggered it.
            hint.as_object_mut()?.remove(if strategy.about_test() {
                "reported_results"
            } else {
                "prior_check"
            });
        }
        if hint.to_string().len() > 768 {
            return None;
        }
        let original = std::mem::replace(body, hint).to_string();
        Some(Advice {
            strategy: Some(strategy),
            original,
        })
    }
}

impl RuntimeActor {
    fn result_notes(&self, owner: TaskId) -> AgentResult<&TaskNotes> {
        self.ensure_idle()?;
        if !self.services.deliberate_guides() || self.checkpoint_store().is_none() {
            return Err(AgentError::InvalidRequest(
                "guide results require a checkpointed deliberate session".into(),
            ));
        }
        self.state
            .tasks
            .get(owner)
            .filter(|t| t.status != crate::task::TaskStatus::Completed)
            .map(|t| &t.resume.task_notes)
            .ok_or_else(|| {
                AgentError::InvalidRequest("guide results need a retained open task".into())
            })
    }

    pub(in crate::actor) fn guide_results(
        &self,
        owner: TaskId,
    ) -> AgentResult<Vec<GuideResultView>> {
        let notes = self.result_notes(owner)?;
        let mut views = notes.guide_outcomes.views(owner, &notes.guide_learning);
        views.extend(
            notes
                .guide_reviews
                .0
                .iter()
                .rev()
                .filter(|r| r.owner == owner)
                .map(|r| r.view(&notes.guide_learning)),
        );
        Ok(views)
    }

    pub(in crate::actor) async fn report_guide_result(
        &mut self,
        owner: TaskId,
        turn_id: TurnId,
        expected: u64,
        result: ReplyResult,
        reason: Option<agent_contracts::GuideFeedbackReason>,
    ) -> AgentResult<u64> {
        let notes = self.result_notes(owner)?;
        let mut reviews = notes.guide_reviews.clone();
        let (next, revision) = if let Some(row) = reviews
            .0
            .iter_mut()
            .find(|r| r.owner == owner && r.turn == turn_id)
        {
            let unavailable = || {
                AgentError::InvalidRequest(
                    "independent result needs the retained reply and its current feedback revision"
                        .into(),
                )
            };
            notes
                .guide_reviews
                .validate(Some(owner), &notes.guide_outcomes)
                .map_err(|_| unavailable())?;
            let feedback =
                crate::execution::task_notes::guide_outcomes::results::Feedback::revised(
                    row.feedback,
                    expected,
                    result,
                    reason,
                    Some(agent_contracts::GuideInvestigation::Independent),
                    notes.guide_learning.paused(row.key),
                )
                .ok_or_else(unavailable)?;
            row.feedback = Some(feedback);
            (notes.guide_outcomes.clone(), feedback.revision)
        } else {
            notes.guide_outcomes.report_with_reason(
                owner,
                turn_id,
                expected,
                result,
                reason,
                &notes.guide_learning,
            )?
        };
        if self.state.checkpoint_write_failed || self.state.pending_task_note.is_some() {
            return Err(AgentError::RecoveryRequired(
                "settle the pending checkpoint first".into(),
            ));
        }
        self.bump_generation()?;
        self.core
            .emit_event_durable(RuntimeEvent::GuideReplyReported {
                task_id: owner,
                turn_id,
                feedback_revision: revision,
                result,
                reason,
            })
            .await?;
        let notes = &mut self
            .state
            .tasks
            .get_mut(owner)
            .expect("validated retained task")
            .resume
            .task_notes;
        notes.guide_outcomes = next;
        notes.guide_reviews = reviews;
        self.accrue_checkpoint_debt(crate::checkpoint::CheckpointDebtReason::TaskNotesChanged);
        Ok(revision)
    }

    /// Only a fresh, unique directive lead can justify an outcome-based
    /// change of route. No raw question or other task's reply crosses over.
    pub(super) async fn result_offer(&self, entry: &ProjectMemoryMatch) -> Option<Box<Offer>> {
        if !self.services.deliberate_guides()
            || entry.related_count != 1
            || entry.guide_files.is_none()
        {
            return None;
        }
        let (revision, binding) = entry.guide_revision?;
        let key = Key {
            memory_id: entry.record.memory_id,
            revision,
            binding,
        };
        let owner = self.state.task_id?;
        let notes = &self.state.turn.as_ref()?.execution.task_notes;
        if matches!(
            notes.guide_preferences.get(owner, key),
            Some(agent_contracts::GuideVerdict::Retire | agent_contracts::GuideVerdict::Defer)
        ) {
            return None;
        }
        let current = notes.outcomes_for(key);
        let previous = self
            .state
            .tasks
            .list_records()
            .iter()
            .rev()
            .filter(|t| t.id != owner)
            .take(32)
            .map(|t| (t.id, t.resume.task_notes.shared_outcomes(key)));
        if !std::iter::once(current)
            .chain(previous.clone().map(|(_, h)| h))
            .any(|h| h.has_results(key) || h.has_trial(key))
        {
            return None;
        }
        let text = &self.state.turn.as_ref()?.turn_frame.user_message;
        let (observed, supplied) =
            guide::management::confirmed_directive_inputs(&self.services, key, Some(text)).await?;
        let registered = self
            .services
            .verification_recipe_probes()
            .unwrap_or_default();
        let mut named = registered.iter().filter(|p| {
            text.split(|c: char| !c.is_alphanumeric() && !"._-".contains(c))
                .any(|word| word.trim_end_matches('.') == p.recipe_id)
        });
        // Only an expressly named, unambiguous current recipe can justify
        // the extra project-scope freshness check. Never launch a process.
        let mut recipe = None;
        let mut verifier = None;
        if let Some(p) = named.next()
            && named.next().is_none()
            && p.is_valid()
            && let Some(identity) = Check::identity(p)
            && std::iter::once(current)
                .chain(previous.clone().map(|(_, h)| h))
                .any(|h| h.has_check(key, observed, identity))
            && let Some(digest) = super::methods::project_digest(&self.services).await
        {
            recipe = Some(p.recipe_id.clone());
            verifier = Some((identity, digest));
        }
        // A reported problem or a matching native failure always has
        // priority over a prediction about cost.
        let results = current.results(owner, key, observed, verifier, previous.clone());
        use crate::execution::task_notes::guide_outcomes::methods;
        let mut invitation = None;
        let mut shelf = None;
        let mut calibration = None;
        let mut method = None;
        if results
            .as_ref()
            .and_then(|r| r.strategy)
            .is_some_and(Strategy::offers_methods)
            && let Some(terms) = guide::quoted_names(text, true)
            && let Some(study) = methods::Study::new(owner, key, current, previous.clone())
        {
            let names = terms.into_iter().map(methods::token).collect::<Vec<_>>();
            method = study.current(
                observed,
                &names,
                verifier,
                ContentDigest::sha256_bytes(text.as_bytes()),
            );
            if let Some(review) = method.as_ref()
                && let Some((mode, profile)) = self.services.effort_profile()
                && self.checkpoint_store().is_some()
                && !notes.guide_learning.paused(key)
                && let Some(mut experience) = study.experience(
                    review,
                    key,
                    profile,
                    verifier,
                    self.state
                        .tasks
                        .list_records()
                        .iter()
                        .rev()
                        .filter(|t| t.id != owner)
                        .take(32)
                        .filter_map(|t| Some((t.id, t.resume.task_notes.shared_reviews(key)?))),
                )
            {
                // Keep exact evidence, specific exceptions, and a committed
                // within-method comparison ahead of any broader hypothesis.
                if experience.same_question.is_none()
                    && experience.reported_reasons.is_none()
                    && !experience.needs_caution()
                    && !experience.can_shorten
                    && !experience.reconsider_check
                    && !experience.other_fields.is_some_and(|s| s.corrected > 0)
                    && review.expanded == 0
                    && review.value.read_first.is_none()
                    && review.value.related.offer.is_none()
                    && review.exposure().is_some()
                    && notes.shared_reviews(key).is_some()
                    && let Some((sources, summary)) = self
                        .review_catalog(owner)
                        .and_then(|c| c.for_reader(&study, key, review))
                    && guide::management::confirmed_comparisons(
                        &self.services,
                        sources,
                        Some((key, observed)),
                    )
                    .await
                {
                    experience.other_guides = Some(summary);
                }
                calibration = Some(super::methods::Calibration {
                    profile,
                    experience,
                    mode,
                });
            }
            if method.is_none() {
                if let Some((_, profile)) = self.services.effort_profile()
                    && self.checkpoint_store().is_some()
                    && notes
                        .shared_reviews(key)
                        .is_some_and(|reviews| !reviews.0.iter().any(|r| r.key == key))
                {
                    shelf = study.shelf_visit(observed, &names, profile).map(Box::new);
                }
                invitation = study.invitation(owner, current, key, observed, &names, verifier);
            }
        }
        let trial = if results.is_none() {
            let study = Study::new(owner, key, current, previous);
            let batch = self.services.effort_profile().and_then(|(_, profile)| {
                let fields = guide::quoted_names(text, true)?;
                Some((
                    profile,
                    methods::signature(fields.into_iter().map(methods::token)),
                ))
            });
            let trial = study.for_reader(
                ContentDigest::sha256_bytes(text.as_bytes()),
                observed,
                batch,
                supplied
                    .then(|| guide::subject(text).map(methods::token))
                    .flatten(),
            )?;
            if matches!(
                trial.target,
                Some((
                    _,
                    crate::execution::task_notes::guide_outcomes::trials::Scope::NamedFirst
                ))
            ) {
                let mut original = None;
                for (owner, digest) in study.scans(&trial)? {
                    let state = &self.state.tasks.get(owner)?.resume;
                    original = Some(guide::management::retained_scan(state, digest)?);
                }
                if !guide::management::confirm_scan(&self.services, original?).await {
                    return None;
                }
            }
            Some(trial)
        } else {
            None
        };
        Some(Box::new(Offer {
            owner,
            key,
            trial,
            method,
            calibration,
            invitation,
            shelf,
            inputs: observed,
            results: results.unwrap_or_default(),
            recipe,
        }))
    }
}
