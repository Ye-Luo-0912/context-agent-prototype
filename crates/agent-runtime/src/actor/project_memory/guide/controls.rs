//! Only a consumed, explicit listing can name samples for a management
//! operation. A token cannot be used to open a publication or edit notes.
use super::*;
use crate::execution::task_notes::guide_learning::{Change, Sample};
use crate::execution::task_notes::guide_outcomes::trials::{self, Menu, Study};
use agent_contracts::GuideLearningAction;
mod delivery;
pub(in crate::actor::project_memory) use delivery::Delivery;

struct TrialOption {
    index: usize,
    batch: bool,
    reply_with: Option<GuideLearningAction>,
    menu: Menu,
}

impl TrialOption {
    fn accepts(&self, index: usize, action: GuideLearningAction) -> bool {
        self.index == index
            && (self.batch || trials::ACTIONS.contains(&action))
            && self.menu.actions().contains(&action)
    }
}

/// Only the displayed prefix is abbreviated. Keep every full candidate
/// and every distinction the old sixteen-digit prefixes made.
fn fit_identifiers(listing: &mut serde_json::Value) -> Option<()> {
    if listing.to_string().len() > 3072 {
        let rows = listing.get_mut("rows")?.as_array_mut()?;
        let prefixes = rows
            .iter()
            .map(|r| r[0].as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()?;
        for (row, old) in rows.iter_mut().zip(&prefixes) {
            if let Some(short) = old.get(..8)
                && prefixes
                    .iter()
                    .all(|id| id == old || !id.starts_with(short))
            {
                row[0] = json!(short);
            }
        }
    }
    if listing.to_string().len() > 3072 {
        listing["optional"] = json!("One listed action.");
    }
    if listing.to_string().len() > 3072 {
        // Colliding prefixes must still be distinguishable. Use short,
        // explicitly local labels only as a last resort. A label never
        // substitutes for the original opaque candidate.
        let mut labels = std::collections::BTreeMap::new();
        for row in listing.get_mut("rows")?.as_array_mut()? {
            let id = row[0].as_str()?.to_owned();
            let next = labels.len() + 1;
            let number = labels.entry(id.clone()).or_insert(next);
            row[0] = json!(format!("{}~{number}", id.get(..4)?));
        }
        listing["columns"][0] = json!("memory_label");
    }
    (listing.to_string().len() <= 3072).then_some(())
}

fn original_retained(
    turn: &ActiveTurn,
    owner: TaskId,
    key: crate::execution::task_notes::observations::Key,
    menu: Menu,
) -> bool {
    if !menu.named() {
        return true;
    }
    menu.basis
        .and_then(|b| {
            turn.execution
                .task_notes
                .guide_outcomes
                .row(owner, key, b.turn)
        })
        .and_then(|r| r.scan_stamp())
        .and_then(|stamp| management::retained_scan(&turn.execution, stamp))
        .is_some()
}

/// Pack all applicable actions before spending any space on per-row
/// detail. Otherwise six older trials can starve a newly recorded reply.
/// The same typed menu determines both the display and later admission.
fn fit_trials(
    base: &serde_json::Value,
    details: &[serde_json::Value],
) -> Option<serde_json::Value> {
    if details.is_empty() {
        return None;
    }
    let mut next = base.clone();
    let mut indices = std::collections::BTreeMap::<&str, Vec<usize>>::new();
    let mut options = Vec::new();
    for item in details {
        let row = usize::try_from(item["row_index"].as_u64()?).ok()?;
        for a in item["actions"].as_array()? {
            indices.entry(a.as_str()?).or_default().push(row);
        }
        options.push(json!({"row_index":row,"actions":item["actions"]}));
    }
    if let Some(rows) = indices.get("withdraw_trial") {
        next["withdraw_trial"] = json!({"row_indices":rows});
    }
    next["route_trials"] = json!({
        "optional":"Use the row candidate with one listed action to propose, revise or withdraw a trial. Same repeats the question. Related tests other questions on this guide version. Predict fewer batches and decisions on identical final pages with no more tools. A faster route does not grade the answer.",
        "options":options
    });
    if next.to_string().len() > 3072 {
        next.as_object_mut()?.remove("local_results");
    }
    if next.to_string().len() > 3072 {
        // Up to 28 rows, including two independent reviews and two reserves. List
        // each action name once with its exact zero-based row indices.
        next["optional"] = json!(
            "Use one action alone with the row candidate. Local, pause, forget and resume affect only this task's contributions."
        );
        next["route_trials"] = json!({
            "rows_by_action":indices,
            "optional":"Rows from zero. Same repeats the question. Related tests other questions. Predict fewer batches and decisions for the same evidence with no more tools."
        });
        if next.to_string().len() > 3072 {
            next.as_object_mut()?.remove("withdraw_trial");
        }
        if next.to_string().len() > 3072 {
            // Keep every address, review count and action even when
            // revision numbers occupy all twenty decimal digits.
            next["optional"] = json!("One action with the row candidate.");
            next["route_trials"].as_object_mut()?.remove("optional");
        }
        fit_identifiers(&mut next)?;
        return Some(next);
    }
    // Prioritize a comparable baseline for every candidate over a
    // detailed account of a single earlier attempt.
    for field in [
        "baseline",
        "current",
        "hypothesis",
        "state",
        "trial_revision",
        "current_baseline",
        "reply_with",
        "decision_balance",
        "overlap",
        "observations",
        "batch_effort",
    ] {
        for (i, detail) in details.iter().enumerate() {
            if let Some(value) = detail.get(field) {
                next["route_trials"]["options"][i][field] = value.clone();
                if next.to_string().len() > 3072 {
                    next["route_trials"]["options"][i]
                        .as_object_mut()?
                        .remove(field);
                }
            }
        }
    }
    Some(next)
}

pub(in crate::actor) struct Offer {
    operation: Option<OperationId>,
    digest: ContentDigest,
    revision: u64,
    through: usize,
    consumed: bool,
    pub(super) rows: Vec<(String, Sample)>,
    pub(super) methods: Option<super::methods::Seal>,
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

fn includes_batch_actions(spec: &ToolSpec, named: bool) -> bool {
    includes_trial_actions(spec)
        && spec.input_schema["properties"]["action"]["enum"]
            .as_array()
            .is_some_and(|a| {
                trials::read_actions(named)
                    .iter()
                    .all(|v| a.contains(&json!(v)))
            })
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

    /// Only after a bare list and only on the profile which observed
    /// separated complete reads. Recheck per row after final pricing.
    pub(in crate::actor) fn read_trial_actions(&self) -> Vec<GuideLearningAction> {
        let (Some((_, profile)), Some(turn), Some(owner)) = (
            self.services.effort_profile(),
            self.state.turn.as_ref(),
            self.state.task_id,
        ) else {
            return vec![];
        };
        let notes = &turn.execution.task_notes;
        let mut enabled = [false; 2];
        for row in notes
            .samples(owner)
            .into_iter()
            .filter(|r| r.state.is_none())
        {
            let menu = notes.guide_outcomes.trial_menu(owner, row.key, false);
            if menu.offers_batch(profile) && original_retained(turn, owner, row.key, menu) {
                enabled[usize::from(menu.named())] = true;
            }
        }
        [false, true]
            .into_iter()
            .filter(|&named| enabled[usize::from(named)])
            .flat_map(trials::read_actions)
            .collect()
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
        let reason = if menu.prior.is_some_and(|p| {
            matches!(
                p.action,
                GuideLearningAction::TestBatchRelated | GuideLearningAction::TestNamedFirst
            )
        }) {
            let anchor = notes
                .shared_outcomes(key)
                .row(owner, key, menu.prior?.edit.basis_turn)?;
            if anchor.split_profile()? != self.services.effort_profile()?.1 {
                return None;
            }
            let study = Study::new(
                owner,
                key,
                notes.outcomes_for(key),
                self.state
                    .tasks
                    .list_records()
                    .iter()
                    .rev()
                    .filter(|t| t.id != owner)
                    .map(|t| (t.id, t.resume.task_notes.shared_outcomes(key))),
            );
            let result = study.for_owner(owner)?;
            if self.services.learning_review()
                && matches!(
                    result.state,
                    trials::State::Supported | trials::State::Counterexample
                )
                && self.trial_room()?.0 >= 4
                && let Some(balance) =
                    study.decision_balance(owner, self.services.effort_profile()?.1)
                && let Some(delta) = balance.saved_after_edits
            {
                // Show the owner a result without requiring a detour through
                // another list. A favourable price never vetoes a correction.
                let mut progress = json!({
                    "read_trial":result.state,
                    "decisions_saved_after_edits":delta,
                    "optional":"Comparable retained attempts only. No quality or billing inference."
                });
                if result.state == trials::State::Counterexample {
                    progress["op"] = json!("list");
                    progress["tool"] = json!(
                        self.services
                            .model_transport()
                            .model_tool_name("task.notes")
                    );
                    progress["optional"] =
                        json!("Counterevidence paused this trial. List to inspect or withdraw.");
                }
                return Some(progress);
            }
            if !matches!(
                result.state,
                trials::State::Counterexample | trials::State::BasisCorrected
            ) {
                return None;
            }
            if menu.prior?.action == GuideLearningAction::TestNamedFirst {
                "Your supplied-path prediction has contrary evidence. List to inspect or withdraw."
            } else {
                "Your co-read prediction has contrary evidence. List to inspect or withdraw."
            }
        } else if reviewing && menu.prior.is_some() {
            "Revisit your earlier route prediction if useful."
        } else if !reviewing
            && self
                .services
                .effort_profile()
                .is_some_and(|(_, p)| menu.offers_batch(p))
            && notes.shared_outcomes(key).trial_menu(owner, key, false) == menu
            && original_retained(self.state.turn.as_ref()?, owner, key, menu)
        {
            if menu.named() {
                "The search found only files the request named. Consider testing whether reading them first helps."
            } else {
                "You read whole files separately. If independent, consider testing a single batch on another question."
            }
        } else if !reviewing
            && menu.prior.is_none()
            && menu
                .basis
                .is_some_and(|b| b.cost[0] >= 3 && b.split.is_none() && !b.declined)
        {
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
        specs: &[ToolSpec],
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
        for (index, r, menu) in menus {
            let batch = specs
                .iter()
                .any(|s| includes_batch_actions(s, menu.named()))
                && r.state.is_none()
                && original_retained(turn, r.owner, r.key, menu)
                && self
                    .services
                    .effort_profile()
                    .is_some_and(|(_, p)| menu.offers_batch(p));
            let mut actions = menu.actions();
            if !batch {
                actions.retain(|a| trials::ACTIONS.contains(a));
            }
            let mut item = json!({"row_index":index,"actions":actions});
            if let Some(basis) = menu.basis {
                item["baseline"] = json!({"via":basis.route,"batches":basis.cost[0],
                    "decisions":basis.cost[1],"tools":basis.cost[2]});
            }
            if batch && menu.named() {
                item["baseline"]["named_files_located"] = json!(menu.basis.map(|b| b.cost[2] - 1));
                item["hypothesis"] = json!(
                    "A complete literal search matched only supplied paths. test_named_first tries reading those files first on a new question. Keep necessary searches. skip_named_first mutes this idea."
                );
            } else if batch {
                item["baseline"]["whole_files_read_apart"] = json!(menu.basis.map(|b| b.cost[2]));
                item["hypothesis"] = json!(
                    "test_batch_related predicts one batch on other questions with these fields. Only if independent. skip_batch mutes this prompt."
                );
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
                    if matches!(
                        p.action,
                        GuideLearningAction::TestBatchRelated | GuideLearningAction::TestNamedFirst
                    ) && let Some(cost) = study.batch_effort(r.owner)
                    {
                        item["batch_effort"] = json!(cost);
                    }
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
            offered.push(TrialOption {
                index,
                menu,
                batch,
                reply_with: None,
            });
        }
        if self.services.learning_review() {
            self.add_trial_review(rows, specs, &mut offered, &mut options);
        }
        let Some(complete) = fit_trials(listing, &options) else {
            return vec![];
        };
        for (i, entry) in offered.iter_mut().enumerate() {
            if let Some(action) = entry.reply_with
                && complete["route_trials"]["options"][i]["reply_with"] != json!(action)
            {
                entry.reply_with = None;
            }
        }
        *listing = complete;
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
        let mut independent = Vec::new();
        for sample in samples {
            if sample.independent > 0 {
                independent.push((rows.len(), sample.independent));
            }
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
        if !independent.is_empty() {
            listing["independent_replies"] =
                json!({"columns":["row_index","count"],"rows":independent});
        }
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
        if listing.to_string().len() > 3072 {
            listing["optional"] = json!(
                "One action with the row candidate. Forget drops this task's contribution and pauses learning."
            );
            fit_identifiers(&mut listing)?;
        }
        let base = listing.to_string();
        let trials = if input.tool_schemas.iter().any(includes_trial_actions) {
            self.trial_listing(&offered, &mut listing, &input.tool_schemas)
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
                methods: None,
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
    pub(in crate::actor) fn after_learning_control(&self) -> bool {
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
        self.stage_trial_closeout(operation);
        self.project_recall.learning_controls = option
            .filter(|offer| {
                input.current_state_frame.iter().any(|m| {
                    m.name.as_deref() == Some("guide_learning")
                        && ContentDigest::sha256_bytes(m.content.as_bytes()) == offer.digest
                })
            })
            .map(|mut offer| {
                offer.methods = offer.methods.filter(|s| {
                    input.current_state_frame.iter().any(|m| {
                        m.name.as_deref() == Some("method_review")
                            && ContentDigest::sha256_bytes(m.content.as_bytes()) == s.digest
                    })
                });
                offer.operation = Some(operation);
                offer
            });
    }

    pub(in crate::actor) fn consume_controls(&mut self, operation: OperationId) {
        self.acknowledge_trial_closeout(operation);
        if let Some(offer) = self.project_recall.learning_controls.as_mut() {
            offer.consumed = offer.operation == Some(operation)
                && offer.through == self.turn_frame.steps.len()
                && offer.revision == self.execution.directive_revision;
        }
    }

    pub(in crate::actor) fn prepare_learning_control(
        &self,
        owner: TaskId,
        request: &agent_contracts::TaskNoteRequest,
        operation_id: OperationId,
    ) -> AgentResult<Change> {
        let missing = || {
            AgentError::InvalidRequest(
                "manage_learning needs one current guide_learning candidate from your latest list"
                    .into(),
            )
        };
        let agent_contracts::TaskNoteRequest::ManageLearning {
            candidate,
            action,
            method,
            skip_reason,
            review_after,
            strategy,
            case_index,
            reply,
        } = request
        else {
            return Err(missing());
        };
        request.validate().map_err(AgentError::InvalidRequest)?;
        let (candidate, action, method, skip_reason) =
            (candidate.as_str(), *action, method.as_deref(), *skip_reason);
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
        if matches!(
            action,
            GuideLearningAction::RememberMethod
                | GuideLearningAction::RetireMethod
                | GuideLearningAction::SkipMethod
                | GuideLearningAction::KeepMethod
                | GuideLearningAction::GeneralizeMethod
                | GuideLearningAction::WithdrawStrategy
                | GuideLearningAction::DistillReviewRule
                | GuideLearningAction::WithdrawReviewRule
                | GuideLearningAction::PauseMethod
                | GuideLearningAction::ShelveMethod
                | GuideLearningAction::PauseCase
                | GuideLearningAction::RecheckCase
                | GuideLearningAction::MergeMethod
                | GuideLearningAction::RecheckMethod
        ) {
            let allowed = offer
                .methods
                .as_ref()
                .and_then(|s| s.menus.iter().find(|entry| entry.index == index))
                .ok_or_else(missing)?;
            let menu = &allowed.menu;
            let allow_save = allowed.save;
            if !self.tool_surface.as_ref().is_some_and(|s| {
                s.specs.iter().any(|spec| {
                    super::methods::enabled(spec)
                        && spec.input_schema["properties"]["action"]["enum"]
                            .as_array()
                            .is_some_and(|actions| actions.contains(&json!(action)))
                })
            }) {
                return Err(missing());
            }
            if let Some(index) = case_index {
                let index = usize::from(*index);
                if allowed.cases.get(index) != Some(&Some(action)) {
                    return Err(missing());
                }
                let state = match action {
                    GuideLearningAction::PauseCase => agent_contracts::GuideMethodState::Paused,
                    GuideLearningAction::RecheckCase => agent_contracts::GuideMethodState::Active,
                    _ => return Err(missing()),
                };
                return self
                    .execution
                    .task_notes
                    .prepare_scoped_control(*sample, *menu, operation_id, state, Some(index))
                    .ok_or_else(missing);
            }
            if matches!(
                action,
                GuideLearningAction::PauseMethod
                    | GuideLearningAction::ShelveMethod
                    | GuideLearningAction::MergeMethod
                    | GuideLearningAction::RecheckMethod
            ) {
                let state = allowed.control(action).ok_or_else(missing)?;
                if method.is_some() || skip_reason.is_some() {
                    return Err(missing());
                }
                return self
                    .execution
                    .task_notes
                    .prepare_method_control(*sample, *menu, operation_id, state)
                    .ok_or_else(missing);
            }
            if matches!(
                action,
                GuideLearningAction::DistillReviewRule | GuideLearningAction::WithdrawReviewRule
            ) {
                let proposal = if action == GuideLearningAction::DistillReviewRule {
                    Some((
                        *allowed.rule.as_deref().ok_or_else(missing)?,
                        strategy.as_deref().ok_or_else(missing)?,
                    ))
                } else if allowed.withdraw_rule {
                    None
                } else {
                    return Err(missing());
                };
                return self
                    .execution
                    .task_notes
                    .prepare_review_rule(*sample, *menu, operation_id, proposal)
                    .ok_or_else(missing);
            }
            if matches!(
                action,
                GuideLearningAction::GeneralizeMethod | GuideLearningAction::WithdrawStrategy
            ) {
                let proposal = if action == GuideLearningAction::GeneralizeMethod {
                    Some((
                        allowed.strategy.ok_or_else(missing)?,
                        strategy.as_deref().ok_or_else(missing)?,
                    ))
                } else if allowed.withdraw_strategy {
                    None
                } else {
                    return Err(missing());
                };
                return self
                    .execution
                    .task_notes
                    .prepare_strategy(*sample, *menu, operation_id, proposal)
                    .ok_or_else(missing);
            }
            if action == GuideLearningAction::KeepMethod {
                if method.is_some() || skip_reason.is_some() {
                    return Err(missing());
                }
                return self
                    .execution
                    .task_notes
                    .prepare_keep_method(
                        *sample,
                        *menu,
                        operation_id,
                        allowed.keep.ok_or_else(missing)?,
                        match review_after {
                            Some(n) => Some((*n, allowed.watch.clone().ok_or_else(missing)?)),
                            None => None,
                        },
                    )
                    .ok_or_else(missing);
            }
            if action == GuideLearningAction::SkipMethod {
                if !allow_save || !menu.can_skip() || method.is_some() {
                    return Err(missing());
                }
                return self
                    .execution
                    .task_notes
                    .prepare_skip(
                        *sample,
                        *menu,
                        operation_id,
                        skip_reason.ok_or_else(missing)?,
                    )
                    .ok_or_else(missing);
            }
            if action == GuideLearningAction::RememberMethod && !allow_save {
                return Err(missing());
            }
            return self.execution.task_notes.prepare_method(*sample,action,*menu,operation_id,method)
                .ok_or_else(||AgentError::InvalidRequest("Choose an available method and a name from the failed delivery. A revision must change the evidence, focus or check.".into()));
        }
        if trials::is_action(action) {
            let entry = offer
                .trials
                .iter()
                .find(|entry| {
                    entry.accepts(index, action)
                        && (reply.is_none() || entry.reply_with == Some(action))
                })
                .ok_or_else(missing)?;
            if !self.tool_surface.as_ref().is_some_and(|s| {
                s.specs.iter().any(|spec| {
                    if trials::ACTIONS.contains(&action) {
                        includes_trial_actions(spec)
                    } else {
                        includes_batch_actions(spec, entry.menu.named())
                    }
                })
            }) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guide_trial_pressure_keeps_distinct_addresses_when_display_prefixes_collide() {
        let rows: Vec<_> = (0..28)
            .map(|i| {
                json!([
                    format!("ffffffff{:08x}", i / 2),
                    u64::MAX,
                    "forgotten",
                    1,
                    3,
                    5,
                    format!("{i:032x}")
                ])
            })
            .collect();
        let mut listing = json!({"columns":["memory_prefix","revision","learning","visits","via_guide","direct","candidate"],
             "rows":rows,"tool":"task_notes","op":"manage_learning","route_trials":{"padding":"x".repeat(420)}});
        fit_identifiers(&mut listing).unwrap();
        assert_eq!(listing["columns"][0], "memory_label");
        for (i, v) in rows.iter().enumerate() {
            assert_eq!(listing["rows"][i][6], v[6]);
            for j in 0..i {
                assert_eq!(
                    listing["rows"][i][0] == listing["rows"][j][0],
                    i / 2 == j / 2
                );
            }
        }
        assert!(listing.to_string().len() <= 3072);
    }

    #[test]
    fn guide_trial_listing_never_hides_the_last_candidate_or_adds_an_action() {
        for total in [8usize, 16, 24, 26, 28] {
            let rows: Vec<_> = (0..total)
                .map(|i| {
                    json!([
                        "0123456789abcdef",
                        u64::MAX,
                        "forgotten",
                        1,
                        3,
                        5,
                        format!("{i:032x}")
                    ])
                })
                .collect();
            let mut basic = json!({
                "columns":["memory_prefix","revision","learning","visits","via_guide","direct","candidate"],
                "rows":rows,"tool":"task_notes","op":"manage_learning","optional":"x".repeat(280),
                "local_results": {"columns":"x".repeat(140),"rows":[[1,0,1,0,0]]}
            });
            if total >= 26 {
                basic["independent_replies"] =
                    json!({"columns":["row_index","count"],"rows":[[16,1],[17,1]]});
            }
            let details:Vec<_>=(total-8..total).map(|i| {
                let mut actions=trials::ACTIONS.to_vec();
                if total==28{actions.extend(trials::read_actions(i%2==0));}
                actions.remove(i%4);
                json!({"row_index":i,"actions":actions,"current":"test_direct_related","trial_revision":u64::MAX,
                    "baseline":{"via":"guide","batches":3,"decisions":5,"tools":3},
                    "state":"counterexample","observations":{"no_gain":1,"other_pages":2,"other_route":3,"saved":4,"corrected":1}})
            }).collect();
            let shown = fit_trials(&basic, &details).unwrap();
            assert!(shown.to_string().len() <= 3072);
            if total <= 26 {
                assert_eq!(shown["rows"], basic["rows"]);
            }
            for (index, row) in shown["rows"].as_array().unwrap().iter().enumerate() {
                let original = &basic["rows"][index];
                assert!(
                    original[0]
                        .as_str()
                        .unwrap()
                        .starts_with(row[0].as_str().unwrap())
                );
                assert_eq!(
                    &row.as_array().unwrap()[1..],
                    &original.as_array().unwrap()[1..]
                );
            }
            let trials = &shown["route_trials"];
            for detail in &details {
                let index = &detail["row_index"];
                for action in trials::ACTIONS
                    .into_iter()
                    .chain(trials::BATCH_ACTIONS)
                    .chain(trials::NAMED_ACTIONS)
                {
                    let action = json!(action);
                    let offered = if let Some(items) = trials["options"].as_array() {
                        items.iter().find(|o| o["row_index"] == *index).unwrap()["actions"]
                            .as_array()
                            .unwrap()
                            .contains(&action)
                    } else {
                        trials["rows_by_action"][action.as_str().unwrap()]
                            .as_array()
                            .is_some_and(|rows| rows.contains(index))
                    };
                    assert_eq!(
                        offered,
                        detail["actions"].as_array().unwrap().contains(&action)
                    );
                }
            }
            assert_eq!(shown["independent_replies"], basic["independent_replies"]);
            if total >= 24 {
                assert!(trials["rows_by_action"].is_object());
            }
        }
    }
}
