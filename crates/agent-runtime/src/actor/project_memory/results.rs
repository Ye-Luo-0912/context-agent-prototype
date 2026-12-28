//! Keep human judgments and observed costs distinct. The only writer of
//! a reply result is the local operator lane. A model can react to a trend
//! or limit its own contribution, but cannot mark its own answer correct.
use super::*;
use crate::execution::task_notes::{
    TaskNotes,
    guide_outcomes::results::{Check, Results, Strategy},
    observations::Key,
};
use agent_contracts::{GuideResultView, ReplyResult};
use serde_json::{Value, json};

pub(super) struct Offer {
    owner: TaskId,
    key: Key,
    results: Results,
    recipe: Option<String>,
}

pub(in crate::actor) struct Advice {
    pub strategy: Strategy,
    pub original: String,
}

impl Offer {
    pub(super) fn present(
        &self,
        owner: TaskId,
        key: Key,
        input: &ModelInput,
        body: &mut Value,
    ) -> Option<Advice> {
        if owner != self.owner || key != self.key || body["task_preference"] == "defer" {
            return None;
        }
        let r = &self.results;
        let strategy = r.strategy?;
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
        Some(Advice { strategy, original })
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
        Ok(notes.guide_outcomes.views(owner, &notes.guide_learning))
    }

    pub(in crate::actor) async fn report_guide_result(
        &mut self,
        owner: TaskId,
        turn_id: TurnId,
        expected: u64,
        result: ReplyResult,
    ) -> AgentResult<u64> {
        let notes = self.result_notes(owner)?;
        let (next, revision) =
            notes
                .guide_outcomes
                .report(owner, turn_id, expected, result, &notes.guide_learning)?;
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
            })
            .await?;
        self.state
            .tasks
            .get_mut(owner)
            .expect("validated retained task")
            .resume
            .task_notes
            .guide_outcomes = next;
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
            .any(|h| h.has_results(key))
        {
            return None;
        }
        let observed = guide::management::confirmed_inputs(&self.services, key).await?;
        let registered = self
            .services
            .verification_recipe_probes()
            .unwrap_or_default();
        let text = &self.state.turn.as_ref()?.turn_frame.user_message;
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
            && let Some(root) = self
                .services
                .verification_source_root()
                .map(std::path::Path::to_owned)
            && let Ok(Ok(Ok(digest))) = tokio::time::timeout(
                std::time::Duration::from_millis(150),
                tokio::task::spawn_blocking(move || {
                    agent_workspace::Workspace::verification_source_digest(
                        &root,
                        agent_contracts::VerificationSourceScope::Project,
                    )
                }),
            )
            .await
        {
            recipe = Some(p.recipe_id.clone());
            verifier = Some((identity, digest));
        }
        let results = current.results(owner, key, observed, verifier, previous)?;
        Some(Box::new(Offer {
            owner,
            key,
            results,
            recipe,
        }))
    }
}
