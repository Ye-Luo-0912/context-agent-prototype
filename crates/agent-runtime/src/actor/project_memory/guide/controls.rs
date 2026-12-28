//! Only a consumed, explicit listing can name samples for a management
//! operation. A token cannot be used to open a publication or edit notes.
use super::*;
use crate::execution::task_notes::guide_learning::{Change, Sample};
use crate::execution::task_notes::guide_outcomes::trials::{self, Menu, Study};
use agent_contracts::GuideLearningAction;

struct TrialOption {
    index: usize,
    menu: Menu,
    withdrawal_only: bool,
}

impl TrialOption {
    fn accepts(&self, index: usize, action: GuideLearningAction) -> bool {
        self.index == index
            && (!self.withdrawal_only || action == GuideLearningAction::WithdrawTrial)
            && self.menu.actions().contains(&action)
    }
}

pub(in crate::actor) struct Offer {
    operation: Option<OperationId>,
    digest: ContentDigest,
    revision: u64,
    through: usize,
    consumed: bool,
    rows: Vec<(String, Sample)>,
    trials: Vec<TrialOption>,
    basic: Option<String>,
    settled: Option<(ToolOperationIdentity, u64)>,
}

impl Offer {
    pub(in crate::actor) fn without_trials(&mut self) -> Option<ModelMessage> {
        let text = self.basic.take()?;
        self.trials.clear();
        self.digest = ContentDigest::sha256_bytes(text.as_bytes());
        let mut msg = ModelMessage::user(text);
        msg.name = Some("guide_learning".into());
        Some(msg)
    }
}

fn includes_trial_actions(spec: &ToolSpec) -> bool {
    enabled(spec)
        && spec.input_schema["properties"]["action"]["enum"]
            .as_array()
            .is_some_and(|values| trials::ACTIONS.iter().all(|a| values.contains(&json!(a))))
}

fn enabled(spec: &ToolSpec) -> bool {
    spec.name == "task.notes"
        && spec.input_schema["properties"]["op"]["enum"]
            .as_array()
            .is_some_and(|ops| ops.iter().any(|op| op == "manage_learning"))
        && spec.input_schema["properties"]["action"]["enum"].is_array()
}

impl RuntimeActor {
    /// Keep all other requests' tool schemas stable. Admission still requires
    /// the exact list and an individually priced, consumed row option.
    pub(in crate::actor) fn offer_trial_actions(&self) -> bool {
        let Some(turn) = self.state.turn.as_ref() else {
            return false;
        };
        let Some(owner) = self.state.task_id else {
            return false;
        };
        let notes = &turn.execution.task_notes;
        management::bare_list(turn).is_some()
            && !turn.autonomous_review_pending
            && turn.project_recall.directive_revision == Some(turn.execution.directive_revision)
            && notes.samples(owner).iter().any(|r| {
                !notes
                    .guide_outcomes
                    .trial_menu(owner, r.key, notes.guide_learning.paused(r.key))
                    .actions()
                    .is_empty()
            })
    }

    // A model can discover the management path on a later related task
    // turn. This is an invitation to inspect local history, not a verdict
    // about current sources. A trial still needs a separate list receipt.
    pub(in crate::actor::project_memory) fn trial_invitation(
        &self,
        owner: TaskId,
        key: crate::execution::task_notes::observations::Key,
        input: &ModelInput,
        reviewing: bool,
    ) -> Option<serde_json::Value> {
        if !self.services.deliberate_guides()
            || self.checkpoint_store().is_none()
            || !input.tool_schemas.iter().any(|s| {
                enabled(s)
                    && s.input_schema["properties"]["op"]["enum"]
                        .as_array()
                        .is_some_and(|ops| ops.iter().any(|v| v == "list"))
            })
        {
            return None;
        }
        let notes = &self.state.turn.as_ref()?.execution.task_notes;
        let menu = notes.outcomes_for(key).trial_menu(owner, key, false);
        // Avoid encouraging a note detour on a tight delivery. Respect
        // explicit user priorities and any parent review reservation.
        let reason = if reviewing && menu.prior.is_some() {
            "Revisit your earlier route prediction if useful."
        } else if !reviewing && menu.prior.is_none() && menu.basis.is_some_and(|b| b.cost[0] >= 3) {
            "You can propose a route test from an earlier reply."
        } else {
            return None;
        };
        if self.trial_room()?.0 < 4 {
            return None;
        }
        Some(
            json!({"op":"list","tool":self.services.model_transport().model_tool_name("task.notes"),"optional":reason}),
        )
    }

    fn trial_listing(
        &self,
        rows: &[(String, Sample)],
        listing: &mut serde_json::Value,
    ) -> Vec<TrialOption> {
        let Some(turn) = &self.state.turn else {
            return vec![];
        };
        let notes = &turn.execution.task_notes;
        let mut options = Vec::new();
        let mut menus = Vec::new();
        let mut offered = Vec::new();
        for (i, (_, r)) in rows.iter().enumerate() {
            let menu =
                notes
                    .guide_outcomes
                    .trial_menu(r.owner, r.key, notes.guide_learning.paused(r.key));
            if menu.prior.is_some() || menu.basis.is_some() {
                menus.push((i, r, menu));
            }
        }
        // Existing predictions get priority so their owner can retract them.
        menus.sort_by_key(|(_, _, m)| m.prior.is_none());
        // Keep a route for withdrawing even the last pinned trial when
        // not every detailed comparison fits. It grants no other action.
        let active = menus
            .iter()
            .filter(|(_, _, m)| m.prior.is_some())
            .map(|(i, _, _)| *i)
            .collect::<Vec<_>>();
        if !active.is_empty() {
            let mut compact = listing.clone();
            compact["withdraw_trial"] = json!({"row_indices":active});
            if compact.to_string().len() > 3072 {
                compact
                    .as_object_mut()
                    .expect("listing")
                    .remove("local_results");
            }
            if compact.to_string().len() <= 3072 {
                for &(index, _, menu) in &menus {
                    if menu.prior.is_some() {
                        offered.push(TrialOption {
                            index,
                            menu,
                            withdrawal_only: true,
                        });
                    }
                }
                *listing = compact;
            }
        }
        for (index, r, menu) in menus {
            let mut item = json!({"row_index":index,"actions":menu.actions()});
            if let Some(basis) = menu.basis {
                item["baseline"] = json!({"via":basis.route,"batches":basis.cost[0],
                    "decisions":basis.cost[1],"tools":basis.cost[2]});
            }
            if let Some(p) = menu.prior {
                item["current"] = json!(p.action);
                item["trial_revision"] = json!(p.edit.revision);
                let study = Study::new(
                    r.owner,
                    r.key,
                    notes.outcomes_for(r.key),
                    self.state
                        .tasks
                        .list_records()
                        .iter()
                        .rev()
                        .filter(|t| t.id != r.owner)
                        .map(|t| (t.id, t.resume.task_notes.shared_outcomes(r.key))),
                );
                if let Some(review) = study.for_owner(r.owner) {
                    item["state"] = json!(review.state);
                    item["observations"] = json!(review.stats);
                    if menu.basis.is_none_or(|b| b.turn != p.edit.basis_turn) {
                        let [batches, decisions, tools] = review.cost;
                        item["current_baseline"] =
                            json!({"batches":batches,"decisions":decisions,"tools":tools});
                    }
                    if let Some([same, different]) = study.overlaps(r.owner) {
                        item["overlap"] = json!({"compatible":same,"conflicting":different});
                    }
                }
            }
            options.push(item);
            let mut extra = listing.clone();
            extra["route_trials"] = json!({
                "optional":"Use the row candidate with one listed action to propose, revise or withdraw a trial. Same repeats the question. Related tests other questions on this guide version. Predict fewer batches and decisions on identical final pages with no more tools. A faster route does not grade the answer.",
                "options":options,
            });
            if extra.to_string().len() <= 3072 {
                offered.retain(|entry| entry.index != index);
                offered.push(TrialOption {
                    index,
                    menu,
                    withdrawal_only: false,
                });
                *listing = extra;
            } else {
                options.pop();
            }
        }
        offered
    }

    pub(in crate::actor) fn guide_controls(
        &self,
        input: &ModelInput,
    ) -> Option<(ModelMessage, Box<Offer>)> {
        let turn = self.state.turn.as_ref()?;
        let rev = turn.execution.directive_revision;
        if !self.services.deliberate_guides()
            || self.checkpoint_store().is_none()
            || turn.project_recall.directive_revision != Some(rev)
            || turn.turn_frame.user_message != input.turn_frame.user_message
            || turn.autonomous_review_pending
            || !input.tool_schemas.iter().any(enabled)
        {
            return None;
        }
        management::checked_list(turn, input)?;
        let samples = turn.execution.task_notes.samples(self.state.task_id?);
        if samples.is_empty() {
            return None;
        }
        let mut rows = Vec::new();
        let mut offered = Vec::new();
        let mut results = Vec::new();
        for sample in samples {
            let candidate = management::fresh_token();
            let key = sample.key;
            let state = sample
                .state
                .map(|s| json!(s))
                .unwrap_or_else(|| json!("active"));
            if sample.results != [0; 4] {
                let [worked, correction, passed, failed] = sample.results;
                results.push([
                    rows.len(),
                    worked as usize,
                    correction as usize,
                    passed as usize,
                    failed as usize,
                ]);
            }
            rows.push(json!([
                &key.memory_id.to_string()[..16],
                key.revision,
                state,
                sample.visits,
                sample.guide,
                sample.direct,
                candidate
            ]));
            offered.push((candidate, sample));
        }
        // Include every hold even after its samples age out. Tokens bind
        // full identities, never the abbreviated ID displayed for orientation.
        let mut listing = json!({
            "columns":["memory_prefix","revision","learning","visits","via_guide","direct","candidate"],
            "rows":rows, "tool":self.services.model_transport().model_tool_name("task.notes"),
            "op":"manage_learning",
            "optional":"Use one action and candidate alone now. Local limits these statistics to this task. Pause hides them and stops recording. Forget drops them and stays paused. Resume lets this session use retained and future samples. Notes, publications and audit history stay intact."
        });
        // Do not lose a management action to make room for statistics.
        if !results.is_empty() {
            listing["local_results"] = json!({
                "columns":["row_index","reported_worked","reported_needs_correction","prior_check_passed","prior_check_failed"],
                "rows":results,
                "optional":"Review these past replies before sharing their influence. A check exit does not grade a reply."
            });
            if listing.to_string().len() > 3072 {
                listing.as_object_mut()?.remove("local_results");
            }
        }
        let base = listing.to_string();
        let trials = if input.tool_schemas.iter().any(includes_trial_actions) {
            self.trial_listing(&offered, &mut listing)
        } else {
            vec![]
        };
        let basic = (!trials.is_empty()).then_some(base);
        let body = listing.to_string();
        if body.len() > 3072 {
            return None;
        }
        let digest = ContentDigest::sha256_bytes(body.as_bytes());
        let mut msg = ModelMessage::user(body);
        msg.name = Some("guide_learning".into());
        Some((
            msg,
            Box::new(Offer {
                operation: None,
                digest,
                revision: rev,
                through: turn.turn_frame.steps.len(),
                consumed: false,
                rows: offered,
                trials,
                basic,
                settled: None,
            }),
        ))
    }
}

impl RuntimeActor {
    /// The setting can be confirmed after its durable receipt. Only the
    /// immediate list -> change sequence may reserve the last text reply.
    pub(in crate::actor::project_memory) fn after_learning_control(&self) -> bool {
        if !self.guide_reply_available()
            || self.state.checkpoint_write_failed
            || self.state.pending_task_note.is_some()
        {
            return false;
        }
        let Some(turn) = &self.state.turn else {
            return false;
        };
        let Some(offer) = &turn.project_recall.learning_controls else {
            return false;
        };
        let Some((identity, sequence)) = &offer.settled else {
            return false;
        };
        if !offer.consumed
            || offer.revision != turn.execution.directive_revision
            || turn.project_recall.directive_revision != Some(offer.revision)
            || turn.project_recall.lesson_start.checked_add(2) != Some(offer.through)
            || identity.turn_id != turn.turn_id
            || identity.task_id != self.state.task_id
            || identity.run_id != self.core.run_id()
            || identity.generation != self.state.generation
            || self.state.durable_sequence.is_none_or(|s| s < *sequence)
        {
            return false;
        }
        let Some(
            [
                TurnFrameStep::AssistantToolCalls { calls, .. },
                TurnFrameStep::ToolResult { output, .. },
            ],
        ) = turn.turn_frame.steps.get(offer.through..)
        else {
            return false;
        };
        matches!(calls.as_slice(),[call] if call.id==identity.call_id && call.name=="task.notes"
            && ArgumentDigest::from_json(&call.arguments)==identity.argument_digest
            && output.ok && output.tool_name==call.name && output.call_id==call.id)
    }
}

impl ActiveTurn {
    pub(in crate::actor) fn confirm_learning_control(
        &mut self,
        identity: &ToolOperationIdentity,
        sequence: u64,
    ) {
        if let Some(offer) = self.project_recall.learning_controls.as_mut() {
            offer.settled = Some((identity.clone(), sequence));
        }
    }

    pub(in crate::actor) fn stage_controls(
        &mut self,
        input: &ModelInput,
        operation: OperationId,
        option: Option<Box<Offer>>,
    ) {
        self.project_recall.learning_controls = option
            .filter(|offer| {
                input.current_state_frame.iter().any(|m| {
                    m.name.as_deref() == Some("guide_learning")
                        && ContentDigest::sha256_bytes(m.content.as_bytes()) == offer.digest
                })
            })
            .map(|mut offer| {
                offer.operation = Some(operation);
                offer
            });
    }

    pub(in crate::actor) fn consume_controls(&mut self, operation: OperationId) {
        if let Some(offer) = self.project_recall.learning_controls.as_mut() {
            offer.consumed = offer.operation == Some(operation)
                && offer.through == self.turn_frame.steps.len()
                && offer.revision == self.execution.directive_revision;
        }
    }

    pub(in crate::actor) fn prepare_learning_control(
        &self,
        owner: TaskId,
        candidate: &str,
        action: GuideLearningAction,
        operation_id: OperationId,
    ) -> AgentResult<Change> {
        let missing = || {
            AgentError::InvalidRequest(
                "manage_learning needs one current guide_learning candidate from your latest list"
                    .into(),
            )
        };
        let offer = self
            .project_recall
            .learning_controls
            .as_ref()
            .ok_or_else(missing)?;
        if !offer.consumed
            || offer.revision != self.execution.directive_revision
            || self.project_recall.directive_revision != Some(offer.revision)
            || !self
                .tool_surface
                .as_ref()
                .is_some_and(|s| s.specs.iter().any(enabled))
            || !matches!(self.turn_frame.steps.get(offer.through..),
                Some([TurnFrameStep::AssistantToolCalls { calls, .. }]) if calls.len()==1)
        {
            return Err(missing());
        }
        let mut matches = offer
            .rows
            .iter()
            .enumerate()
            .filter(|(_, (token, row))| token == candidate && row.owner == owner);
        let (index, (_, sample)) = matches.next().ok_or_else(missing)?;
        if matches.next().is_some() {
            return Err(missing());
        }
        if trials::ACTIONS.contains(&action) {
            let entry = offer
                .trials
                .iter()
                .find(|entry| entry.accepts(index, action))
                .ok_or_else(missing)?;
            if !self
                .tool_surface
                .as_ref()
                .is_some_and(|s| s.specs.iter().any(includes_trial_actions))
            {
                return Err(missing());
            }
            return self
                .execution
                .task_notes
                .prepare_trial(*sample, action, entry.menu, operation_id)
                .ok_or_else(missing);
        }
        self.execution.task_notes.prepare_learning(*sample, action).ok_or_else(|| AgentError::InvalidRequest(
            "Inapplicable action, changed samples or eight held guides. List again to inspect the current task.".into()))
    }
}
