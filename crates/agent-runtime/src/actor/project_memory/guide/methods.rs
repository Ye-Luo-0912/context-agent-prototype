//! The listing is optional and independently priced. All controls bind to
//! the same one-use row tokens as guide learning. A crowded listing may
//! omit private explanations, never selectively drop an owner's controls.
use super::controls::Offer;
use super::*;
use crate::execution::task_notes::guide_outcomes::methods::{self, Menu, Study};
use agent_contracts::GuideLearningAction as Action;
use methods::calibration::lessons;
use serde_json::Value;

pub(super) struct Seal {
    pub digest: ContentDigest,
    pub menus: Vec<Allowed>,
}

/// This is the same row used for display, admission and stale checks.
/// The peer identity is never supplied by the model.
pub(super) struct Allowed {
    pub index: usize,
    pub menu: Menu,
    pub save: bool,
    pub keep: Option<ContentDigest>,
    pub watch: Option<Vec<ContentDigest>>,
    pub strategy: Option<methods::StrategyOffer>,
    pub withdraw_strategy: bool,
    pub rule: Option<Box<lessons::Candidate>>,
    pub withdraw_rule: bool,
    pub cases: [Option<Action>; 3],
    pause: bool,
    shelve: bool,
    merge: Option<ContentDigest>,
    recheck: bool,
}

impl Allowed {
    pub(super) fn control(&self, action: Action) -> Option<agent_contracts::GuideMethodState> {
        use agent_contracts::GuideMethodState as State;
        match action {
            Action::PauseMethod if self.pause => Some(State::Paused),
            Action::ShelveMethod if self.shelve => Some(State::Shelved),
            Action::MergeMethod => Some(State::Merged { peer: self.merge? }),
            Action::RecheckMethod if self.recheck => Some(State::Active),
            _ => None,
        }
    }
    fn render(&self, row: &mut Value) {
        for action in [
            Action::PauseMethod,
            Action::MergeMethod,
            Action::RecheckMethod,
        ] {
            if self.control(action).is_some() {
                row[json!(action).as_str().expect("unit action")] = json!(true);
            }
        }
    }
}

fn only_shelves(spec: &ToolSpec) -> bool {
    let p = &spec.input_schema["properties"];
    spec.name == "task.notes"
        && p.get("method").is_none()
        && p.get("skip_reason").is_none()
        && p["action"]["enum"].as_array().is_some_and(|actions| {
            [
                Action::RetireMethod,
                Action::RecheckMethod,
                Action::KeepMethod,
            ]
            .into_iter()
            .all(|a| actions.contains(&json!(a)))
                && !actions.contains(&json!(Action::RememberMethod))
        })
}

pub(super) fn enabled(spec: &ToolSpec) -> bool {
    if only_shelves(spec) {
        return true;
    }
    let props = &spec.input_schema["properties"];
    spec.name == "task.notes"
        && props["action"]["enum"].as_array().is_some_and(|a| {
            a.contains(&json!("remember_method"))
                && a.contains(&json!("retire_method"))
                && a.contains(&json!("skip_method"))
                && a.contains(&json!("merge_method"))
                && a.contains(&json!("pause_method"))
                && a.contains(&json!("keep_method"))
                && a.contains(&json!("recheck_method"))
        })
        && props["method"]["properties"]["check"]["enum"].is_array()
        && props["method"]["properties"]["cases"]["items"]["properties"]["try_related"]["type"]
            == "boolean"
        && props["method"]["properties"]["when_quoted"]["type"] == "string"
        && props["skip_reason"]["enum"]
            == json!(["one_off", "uncertain", "costly", "already_covered"])
}

/// A single deadline covers the entire list. A late or unavailable head
/// is not proof of a change. Reuse at most one project scan for all rows.
struct Sources {
    deadline: tokio::time::Instant,
    project: Option<Option<ContentDigest>>,
}
impl Sources {
    async fn current(
        &mut self,
        services: &RuntimeServices,
        row: &crate::execution::task_notes::guide_outcomes::Outcome,
    ) -> bool {
        if tokio::time::Instant::now() >= self.deadline {
            return false;
        }
        tokio::time::timeout_at(self.deadline, async {
            if let Some(receipt) = row.check {
                if !super::super::methods::registered(services, receipt) {
                    return false;
                }
                if self.project.is_none() {
                    self.project = Some(None);
                    self.project = Some(super::super::methods::project_digest(services).await);
                }
                if self.project != Some(Some(receipt.source)) {
                    return false;
                }
            }
            row.inputs.is_some()
                && management::confirmed_inputs(services, row.key).await == row.inputs
        })
        .await
        .unwrap_or(false)
    }
}

fn fit(
    rows: Vec<Value>,
    details: &[Value],
    requested: &std::collections::BTreeSet<&str>,
) -> Option<String> {
    let mut listing = json!({
        "rows":rows,"op":"manage_learning",
        "optional":"Use one guide_learning candidate alone. pause_method parks only this method. merge_method parks this duplicate behind its peer. recheck_method revalidates before restoring it. Private claims are untrusted. No publication."
    });
    // Reserve the complete explicitly requested claim before optional
    // statistics. Even a quote-heavy explanation can take over 1 KiB on
    // the wire. Never present a truncated version as the original.
    let mut order: Vec<_> = (0..details.len()).collect();
    let selected = |i: usize| {
        details[i]["private_claim"]["focus"]
            .as_str()
            .is_some_and(|v| requested.contains(v))
    };
    order.sort_by_key(|&i| (!selected(i), listing["rows"][i].get("review").is_none()));
    if let Some(&i) = order.first().filter(|&&i| selected(i)) {
        listing["rows"][i]["private_claim"] = details[i]["private_claim"].clone();
    }
    for redundant in ["peers", "state", "check"] {
        if listing.to_string().len() <= 3072 {
            break;
        }
        listing["optional"] = json!(
            "Use the matching guide_learning candidate alone. Private explanations are claims only."
        );
        for row in listing["rows"].as_array_mut()? {
            row.as_object_mut()?.remove(redundant);
        }
    }
    if listing.to_string().len() > 3072 {
        for row in listing["rows"].as_array_mut()? {
            row.as_object_mut()?.remove("private_claim");
        }
        if listing.to_string().len() > 3072 {
            return None;
        }
    }
    // Show the author's exact scopes next to any invitation to generalize.
    // Never crowd out a withdrawal for a private explanation.
    for i in order {
        if (details[i].get("generalize_method").is_some()
            || details[i].get("distill_review_rule").is_some()
            || details[i].get("shelve_method").is_some()
            || details[i].get("case_controls").is_some())
            && let Some(claim) = details[i].get("private_claim")
        {
            listing["rows"][i]["private_claim"] = claim.clone();
            if listing.to_string().len() > 3072 {
                listing["rows"][i].as_object_mut()?.remove("private_claim");
            }
        }
        for field in [
            "case_controls",
            "shelved_demand",
            "shelve_method",
            "review_rule_status",
            "after_review_rule",
            "distill_review_rule",
            "private_review_rule",
            "generalize_method",
            "keep_method",
            "management",
            "strategy_status",
            "reported_reason",
            "matching_names",
            "cases",
            "selected_case",
            "related",
            "value",
            "observations",
            "private_strategy",
            "private_claim",
        ] {
            if matches!(
                field,
                "generalize_method" | "case_controls" | "distill_review_rule" | "shelve_method"
            ) && listing["rows"][i].get("private_claim").is_none()
            {
                continue;
            }
            if let Some(value) = details[i].get(field) {
                listing["rows"][i][field] = value.clone();
                if listing.to_string().len() > 3072 {
                    listing["rows"][i].as_object_mut()?.remove(field);
                }
            }
        }
    }
    Some(listing.to_string())
}

impl Offer {
    /// Only drop supplementary statistics. The private claim and all
    /// actions retain their original rows, tokens and admission checks.
    pub(in crate::actor) fn concise_methods(
        &mut self,
        mut message: ModelMessage,
    ) -> Option<ModelMessage> {
        let seal = self.methods.as_mut()?;
        if message.name.as_deref() != Some("method_review")
            || seal.digest != ContentDigest::sha256_bytes(message.content.as_bytes())
            || !seal.menus.iter().any(|m| m.shelve || m.menu.shelved())
        {
            return None;
        }
        let mut v: Value = serde_json::from_str(&message.content).ok()?;
        for row in v.get_mut("rows")?.as_array_mut()? {
            for key in [
                "peers",
                "state",
                "check",
                "management",
                "observations",
                "value",
                "related",
                "matching_names",
                "selected_case",
                "cases",
            ] {
                row.as_object_mut()?.remove(key);
            }
        }
        v["optional"] =
            json!("Only listed actions with the matching candidate. Claims are untrusted.");
        let text = v.to_string();
        if text.len() >= message.content.len() {
            return None;
        }
        seal.digest = ContentDigest::sha256_bytes(text.as_bytes());
        message.content = text;
        Some(message)
    }
}

/// Keep all the decisions and the evidence behind a review. The fields
/// omitted here describe ordinary active use, not the current shelf.
fn compact_shelf_rows(
    mut rows: Vec<Value>,
    details: &[Value],
    requested: &std::collections::BTreeSet<&str>,
) -> Option<String> {
    for row in &mut rows {
        for field in ["peers", "state", "check"] {
            row.as_object_mut()?.remove(field);
        }
    }
    let smaller = details
        .iter()
        .map(|d| {
            let mut keep = json!({});
            for field in [
                "shelved_demand",
                "keep_method",
                "private_claim",
                "private_review_rule",
                "review_rule_status",
            ] {
                if let Some(v) = d.get(field) {
                    keep[field] = v.clone()
                }
            }
            keep
        })
        .collect::<Vec<_>>();
    let mut listing: Value = serde_json::from_str(&fit(rows, &smaller, requested)?).ok()?;
    listing["optional"] =
        json!("Use one candidate alone. keep_method leaves it shelved. Claims are untrusted.");
    let text = listing.to_string();
    (text.len() <= 3072).then_some(text)
}

/// Do not change the normal tool table. This schema is useful only on
/// the one decision following inspection of this owner's local history.
impl RuntimeActor {
    /// Only the model's explicit list can ask for space. Bound the
    /// allowance by one ordinary listing and one eighth of the input.
    /// The control and its private claim are still priced at final assembly.
    pub(in crate::actor) fn method_list_space(&self, specs: &[ToolSpec], budget: usize) -> usize {
        if self.services.effort_profile().is_none()
            || self.checkpoint_store().is_none()
            || !specs.iter().any(|s| {
                enabled(s)
                    && (only_shelves(s)
                        || s.input_schema["properties"]["action"]["enum"]
                            .as_array()
                            .is_some_and(|actions| actions.contains(&json!(Action::ShelveMethod))))
            })
            || !self
                .state
                .turn
                .as_ref()
                .is_some_and(|t| !t.autonomous_review_pending && management::bare_list(t).is_some())
            || !self.has_management_room()
        {
            return 0;
        }
        (budget / 8).min(768)
    }

    pub(in crate::actor) fn add_method_surface(&self, properties: &mut Value) {
        let Some(turn) = self.state.turn.as_ref() else {
            return;
        };
        let Some(owner) = self.state.task_id else {
            return;
        };
        if management::bare_list(turn).is_none()
            || turn.autonomous_review_pending
            || turn.project_recall.directive_revision != Some(turn.execution.directive_revision)
        {
            return;
        }
        let notes = &turn.execution.task_notes;
        let menus = notes
            .samples(owner)
            .into_iter()
            .filter_map(|s| {
                notes
                    .guide_outcomes
                    .menu(owner, s.key, notes.guide_learning.paused(s.key))
            })
            .collect::<Vec<_>>();
        if menus.is_empty() {
            return;
        }
        let only_shelved = menus.iter().all(|m| m.shelved());
        // Keep advanced parameters off ordinary requests. The rendered
        // listing will narrow this surface again, row by row.
        let mut watch = false;
        let mut propose = false;
        let mut withdraw = false;
        let comparisons = self.review_catalog(owner);
        let mut can_distill = false;
        let mut can_withdraw_rule = false;
        let mut can_pause = false;
        let mut can_shelve = false;
        let mut can_recheck = false;
        for sample in notes.samples(owner) {
            let Some(menu) = notes
                .outcomes_for(sample.key)
                .menu(owner, sample.key, false)
            else {
                continue;
            };
            if let Some(stamp) = menu.existing
                && let Some(method) = notes
                    .outcomes_for(sample.key)
                    .row(owner, sample.key, stamp.edit.basis_turn)
                    .and_then(|r| r.method.as_deref())
            {
                can_withdraw_rule |= method.review_principle().is_some();
                can_shelve |= sample.state.is_none()
                    && !menu.parked()
                    && method.can_shelve()
                    && self.services.effort_profile().is_some();
                can_distill |= sample.state.is_none()
                    && !menu.parked()
                    && comparisons
                        .as_ref()
                        .is_some_and(|book| book.owner(method).proposal.is_some());
            }
            if menu.existing.is_none() || menu.parked() {
                continue;
            }
            can_pause |= self.services.effort_profile().is_some()
                && menu.case_count >= 2
                && menu.held[..menu.case_count].contains(&false);
            can_recheck |= menu.held.contains(&true);
            if let Some(catalog) = self.owner_method_review(owner, sample.key) {
                watch |= catalog.attention.is_some_and(|a| a.watch.is_some());
                propose |= catalog.strategy.offer.is_some() && sample.state.is_none();
                withdraw |= catalog.strategy.withdraw;
            }
        }
        let Some(actions) = properties["action"]["enum"].as_array_mut() else {
            return;
        };
        // Don't spend the remainder of a long session on authoring
        // schemas when only a retained shelf can be edited.
        if only_shelved {
            actions.extend([
                json!(Action::RetireMethod),
                json!(Action::RecheckMethod),
                json!(Action::KeepMethod),
            ]);
            if can_withdraw_rule {
                actions.push(json!(Action::WithdrawReviewRule));
            }
            properties["action"]["description"] = json!(
                "Only as listed. keep_method acknowledges demand without enabling. recheck_method requires current sources."
            );
            return;
        }
        actions.extend([
            json!(Action::RememberMethod),
            json!(Action::RetireMethod),
            json!(Action::SkipMethod),
            json!(Action::PauseMethod),
            json!(Action::MergeMethod),
            json!(Action::RecheckMethod),
            json!(Action::KeepMethod),
        ]);
        if can_shelve {
            actions.push(json!(Action::ShelveMethod));
        }
        if can_pause {
            actions.push(json!(Action::PauseCase));
        }
        if can_recheck {
            actions.push(json!(Action::RecheckCase));
        }
        if propose {
            actions.push(json!(Action::GeneralizeMethod));
        }
        if withdraw {
            actions.push(json!(Action::WithdrawStrategy));
        }
        if can_distill {
            actions.push(json!(Action::DistillReviewRule));
        }
        if can_withdraw_rule {
            actions.push(json!(Action::WithdrawReviewRule));
        }
        if can_pause || can_recheck {
            properties["case_index"] = json!({"type":"integer","minimum":0,"maximum":2,
              "description":"Only with pause_case or recheck_case. Use a listed zero-based case_controls index. Affects that case alone. Recheck needs current sources."});
        }
        if watch {
            properties["review_after"] = json!({"type":"integer","enum":[2,4],
                "description":"Only on offered keep_method. Wait for this many new independent positive tasks. Changed evidence or concerns can wake earlier."});
        }
        if propose || can_distill {
            properties["strategy"] = json!({"type":"object","additionalProperties":false,
            "description":"Only on generalize_method. For the listed same-purpose cases, try reading known originals before search. Give a common principle, a counterexample and a reason to check further. Private text, one line each, 256 UTF-8 bytes.",
            "required":["unless","principle","counterexample"],"properties":{
                "unless":{"type":"string","enum":["caller_override","different_conditions","verification_required"]},
                "principle":{"type":"string","minLength":1,"maxLength":256},
                "counterexample":{"type":"string","minLength":1,"maxLength":256}
            }});
        }
        if can_distill {
            properties["strategy"]["description"] = json!(if propose {
                "Only with an offered generalize_method (read before search) or distill_review_rule (compare originals and independent review). State a common principle, guard and counterexample. Private lines up to 256 UTF-8 bytes."
            } else {
                "Only for distill_review_rule. Describe when the two comparisons might apply and an exception. Only the typed guard travels. Each private line at most 256 UTF-8 bytes."
            });
        }
        properties["action"]["description"] = json!(
            "manage_learning alone with a guide_learning candidate. Only when offered, keep_method acknowledges this review without changing the practice or grading it."
        );
        properties["skip_reason"] = json!({
            "type":"string","enum":["one_off","uncertain","costly","already_covered"],
            "description":"Required only for skip_method on an offered row. Mute this correction's invitation locally. No practice, grade or deletion."
        });
        properties["method"] = json!({
            "type":"object","additionalProperties":false,
            "description":"Only for remember_method. Bind a quoted name from the failed delivery. Private claims only, one line each, up to 256 UTF-8 bytes.",
            "required":["focus","check","principle","counterexample"],
            "properties":{
                "focus":{"type":"string","minLength":1,"maxLength":64},
                "cases":{"type":"array","minItems":1,"maxItems":3,
                    "description":"Optional on corrections instead of when_quoted. Match focus plus exactly the quoted fields in a case. Include the main check. State what carries over and what could differ in principle and counterexample.",
                    "items":{"type":"object","additionalProperties":false,"required":["fields","check"],"properties":{
                        "fields":{"type":"array","minItems":1,"maxItems":7,"items":{"type":"string","maxLength":64}},
                        "check":{"type":"string","enum":["trace_uses","read_together"]},
                        "try_related":{"type":"boolean","description":"Only for trace_uses. Allow a tentative comparison on different questions after independent matching reports."},
                        "purpose":{"type":"string","enum":["definition","behavior","callers","exception","verification"],
                            "description":"For a purpose-specific case. Only readers who explicitly accept this fit can contribute results."},
                        "alternate_focus":{"type":"string","minLength":1,"maxLength":64,
                            "description":"For a second case on a different quoted, grounded name. Repeat the primary fields, purpose and check. Outcomes stay separate."}
                    }}},
                "when_quoted":{"type":"string","minLength":1,"maxLength":64,
                "description":"Optional second name from the original question and files. Suggest this method only when both names are quoted."},
                "check":{"type":"string","enum":["trace_uses","read_together","recheck_suite"]},
                "principle":{"type":"string","minLength":1,"maxLength":256},
                "counterexample":{"type":"string","minLength":1,"maxLength":256}
            }
        });
    }

    pub(in crate::actor) fn review_catalog(&self, owner: TaskId) -> Option<lessons::Catalog> {
        let (_, profile) = self.services.effort_profile()?;
        let notes = &self.state.turn.as_ref()?.execution.task_notes;
        lessons::Catalog::collect(
            profile,
            owner,
            notes,
            self.state
                .tasks
                .list_records()
                .iter()
                .rev()
                .filter(|t| t.id != owner)
                .map(|t| (t.id, &t.resume.task_notes)),
        )
    }

    pub(in crate::actor) fn current_review_rule(
        &self,
        owner: TaskId,
        key: crate::execution::task_notes::observations::Key,
    ) -> Option<lessons::Candidate> {
        let notes = &self.state.turn.as_ref()?.execution.task_notes;
        let h = notes.shared_outcomes(key);
        let stamp = h.menu(owner, key, false)?.existing?;
        let method = h
            .row(owner, key, stamp.edit.basis_turn)?
            .method
            .as_deref()?;
        self.review_catalog(owner)?.owner(method).proposal
    }

    pub(in crate::actor) fn method_merge_target(
        &self,
        owner: TaskId,
        key: crate::execution::task_notes::observations::Key,
    ) -> Option<ContentDigest> {
        self.owner_method_review(owner, key)?.merge
    }

    pub(in crate::actor) fn current_method_attention(
        &self,
        owner: TaskId,
        key: crate::execution::task_notes::observations::Key,
    ) -> Option<methods::Attention> {
        self.owner_method_review(owner, key)?.attention
    }

    pub(in crate::actor) fn owner_method_review(
        &self,
        owner: TaskId,
        key: crate::execution::task_notes::observations::Key,
    ) -> Option<methods::OwnerReview> {
        self.method_study(owner, key)?.owner(owner, &[])
    }

    fn method_study(
        &self,
        owner: TaskId,
        key: crate::execution::task_notes::observations::Key,
    ) -> Option<Study<'_>> {
        let notes = &self.state.turn.as_ref()?.execution.task_notes;
        let other = self
            .state
            .tasks
            .list_records()
            .iter()
            .rev()
            .filter(|t| t.id != owner);
        let base = Study::new(
            owner,
            key,
            notes.outcomes_for(key),
            other
                .clone()
                .map(|t| (t.id, t.resume.task_notes.shared_outcomes(key))),
        )?;
        let Some((_, profile)) = self.services.effort_profile() else {
            return Some(base);
        };
        base.include_review_corrections(
            key,
            profile,
            other
                .take(32)
                .filter_map(|t| Some((t.id, t.resume.task_notes.shared_reviews(key)?))),
        )
    }

    pub(in crate::actor) async fn method_listing(
        &self,
        input: &ModelInput,
        offer: &mut Offer,
    ) -> Option<ModelMessage> {
        let spec = input.tool_schemas.iter().find(|t| enabled(t))?;
        let props = &spec.input_schema["properties"];
        let compact = only_shelves(spec);
        let actions = props["action"]["enum"].as_array()?;
        let watch = props["review_after"]["enum"] == json!([2, 4]);
        let has_guard = props["strategy"]["properties"]["unless"]["enum"]
            == json!([
                "caller_override",
                "different_conditions",
                "verification_required"
            ]);
        let propose = actions.contains(&json!(Action::GeneralizeMethod)) && has_guard;
        let distill = actions.contains(&json!(Action::DistillReviewRule)) && has_guard;
        let withdraw_rule = actions.contains(&json!(Action::WithdrawReviewRule));
        let withdraw = actions.contains(&json!(Action::WithdrawStrategy));
        let turn = self.state.turn.as_ref()?;
        let owner = self.state.task_id?;
        let notes = &turn.execution.task_notes;
        let terms = super::quoted_names(&turn.turn_frame.user_message, true).unwrap_or_default();
        let requested = terms
            .iter()
            .map(|name| methods::token(name))
            .collect::<Vec<_>>();
        let mut freshness = Sources {
            deadline: tokio::time::Instant::now() + std::time::Duration::from_millis(200),
            project: None,
        };
        let comparisons = self.review_catalog(owner);
        let mut menus = vec![];
        let mut rows = vec![];
        let mut details = vec![];
        for (i, (_, sample)) in offer.rows.iter().enumerate() {
            let key = sample.key;
            let paused = notes.guide_learning.paused(key);
            let Some(menu) = notes.guide_outcomes.menu(owner, key, paused) else {
                continue;
            };
            if compact && !menu.shelved() {
                return None;
            }
            let mut row = json!({"row_index":i});
            let mut more = json!({});
            let mut allowed = Allowed {
                index: i,
                menu,
                save: false,
                keep: None,
                watch: None,
                strategy: None,
                withdraw_strategy: false,
                rule: None,
                withdraw_rule: false,
                cases: [None; 3],
                pause: false,
                shelve: false,
                merge: None,
                recheck: false,
            };
            let study = || self.method_study(owner, key);
            if let Some((turn_id, basis)) = menu.source {
                let source = notes.guide_outcomes.row(owner, key, turn_id)?;
                let names = source.grounding.as_ref()?;
                let slot = notes.guide_outcomes.activation_slot(turn_id);
                allowed.save = slot.is_some() && freshness.current(&self.services, source).await;
                if slot.is_none() {
                    row["review"] = json!("active_history_full");
                } else if !allowed.save {
                    row["review"] = json!("unconfirmed_sources");
                } else {
                    row["remember_method"] = json!(basis);
                    if slot.flatten().is_some() {
                        row["rolls_unrated_reply"] = json!(true);
                    }
                    if self.services.effort_profile().is_some()
                        && let Some(reason) = source.feedback.and_then(|f| f.reason)
                    {
                        more["reported_reason"] = json!(reason);
                    }
                    if menu.can_skip() {
                        row["skip_method"] = json!(true);
                    } else if let Some(d) = menu.decision {
                        row["previous_decision"] = json!(d.disposition);
                    }
                    let mut checks = vec!["read_together"];
                    if names.terms.iter().any(|t| t.occurrences_in_files >= 2) {
                        checks.push("trace_uses");
                    }
                    if source.check.is_some() {
                        checks.push("recheck_suite");
                    }
                    row["checks"] = json!(checks);
                    let matches: Vec<_> = terms
                        .iter()
                        .filter(|name| names.contains(methods::token(name)))
                        .collect();
                    if !matches.is_empty() {
                        more["matching_names"] = json!(matches);
                        if menu.can_skip()
                            && let Some(study) = study()
                        {
                            let digests = matches
                                .iter()
                                .map(|s| methods::token(s))
                                .collect::<Vec<_>>();
                            let demand = study.recurrence(source, &digests);
                            let [others, worked, problems] = demand.counts;
                            more["value"] = json!({"other_tasks_same_pages_and_names":others,
                                "worked":worked,"problems":problems,"list_and_edit_calls":2});
                            if demand.without_method.tasks > 0 {
                                more["value"]["without_method"] = json!(demand.without_method);
                            }
                        }
                    }
                }
            }
            if let Some(e) = menu.existing {
                row["retire_method"] = json!(true);
                row["revision"] = json!(e.edit.revision);
                if !paused {
                    let catalog = study()?.owner(owner, &requested)?;
                    let review = catalog.review;
                    let [same, other] = catalog.overlaps;
                    let origin = notes.guide_outcomes.row(owner, key, e.edit.basis_turn)?;
                    let current = origin.method.as_ref()?;
                    if notes.guide_outcomes.in_reserve(origin.turn) {
                        row["in_method_reserve"] = json!(true);
                    }
                    let confirmed = if menu.source.is_some_and(|(t, _)| t == e.edit.basis_turn) {
                        allowed.save
                    } else {
                        freshness.current(&self.services, origin).await
                    };
                    use agent_contracts::GuideMethodState as Status;
                    use methods::State;
                    allowed.pause = !menu.parked();
                    if !catalog.shelved_demand.is_empty() {
                        more["shelved_demand"] = json!(catalog.shelved_demand);
                    }
                    if confirmed
                        && catalog.basis_active
                        && !menu.parked()
                        && current.can_shelve()
                        && sample.state.is_none()
                        && self.services.effort_profile().is_some()
                        && actions.contains(&json!(Action::ShelveMethod))
                    {
                        more["shelve_method"] = json!(
                            "Keep privately, stop offering. New rated tasks on the same pages may prompt owner review. No automatic restart."
                        );
                        allowed.shelve = true;
                    }
                    more["management"] = json!(catalog.accounting);
                    if let Some(status) = catalog.strategy.state {
                        more["strategy_status"] = json!({"state":status,"current_pairs":catalog.strategy.stats.pairs,
                            "worked":catalog.strategy.stats.worked,"searched":catalog.strategy.stats.searched,
                            "corrected":catalog.strategy.stats.corrected});
                    }
                    if let Some(claim) = current.review_principle() {
                        more["private_review_rule"] = json!(claim);
                        if withdraw_rule {
                            allowed.withdraw_rule = true;
                            row["withdraw_review_rule"] = json!(true);
                        }
                    }
                    if let Some(book) = comparisons.as_ref() {
                        let review_rule = book.owner(current);
                        let ready = match review_rule.sources {
                            Some(sources) => {
                                confirmed
                                    && tokio::time::timeout_at(
                                        freshness.deadline,
                                        management::confirmed_comparisons(
                                            &self.services,
                                            sources,
                                            None,
                                        ),
                                    )
                                    .await
                                    .unwrap_or(false)
                            }
                            None => true,
                        };
                        if ready && review_rule.later.rated_tasks > 0 {
                            more["after_review_rule"] = json!(review_rule.later);
                        }
                        if let Some(status) = review_rule.state {
                            more["review_rule_status"] = if ready {
                                json!(status)
                            } else {
                                json!("unconfirmed_sources")
                            };
                        }
                        if ready
                            && distill
                            && confirmed
                            && !menu.parked()
                            && sample.state.is_none()
                            && catalog.basis_active
                            && let Some(p) = review_rule.proposal
                        {
                            more["distill_review_rule"] = json!({"case_index":p.case_index,"purpose":p.purpose,"check":p.check,
                                "other_publication":true,"comparison":p.view,"pairs":p.controls,
                                "optional":"One pair per publication. Reviewed rounds include the child. State when this could mislead. No grades transfer."});
                            allowed.rule = Some(Box::new(p));
                        }
                    }
                    if let Some(claim) = current.principle() {
                        more["private_strategy"] = json!(claim);
                    }
                    if !menu.parked() && catalog.strategy.withdraw && withdraw {
                        allowed.withdraw_strategy = true;
                        row["withdraw_strategy"] = json!(true);
                    }
                    if confirmed && catalog.basis_active {
                        if propose
                            && !menu.parked()
                            && sample.state.is_none()
                            && let Some(control) = catalog.strategy.offer
                        {
                            let cases = current
                                .claim
                                .cases
                                .iter()
                                .enumerate()
                                .filter_map(|(i, c)| c.try_related.then_some(i))
                                .collect::<Vec<_>>();
                            more["generalize_method"] = json!({"cases":cases,"independent_pairs":catalog.strategy.stats.pairs,
                                "purpose":current.claim.cases.get(*cases.first()?)?.purpose,
                                "comparison":"Both paths worked on identical originals. Skipping one search took fewer decisions."});
                            allowed.strategy = Some(control);
                        }
                        if let Some(attention) = catalog.attention {
                            more["keep_method"] = json!(attention);
                            allowed.keep = Some(attention.basis);
                            if watch && let Some(ids) = attention.watch {
                                more["keep_method"]["review_after"] = json!([2, 4]);
                                allowed.watch = Some(ids);
                            }
                        }
                        if menu.parked() {
                            if let Some(replace) = notes.guide_outcomes.activation_slot(origin.turn)
                            {
                                allowed.recheck = true;
                                if replace.is_some() {
                                    row["rolls_unrated_reply"] = json!(true);
                                }
                            } else {
                                row["recheck_blocked"] = json!("active_history_full");
                            }
                        }
                        if !menu.parked() && sample.state.is_none() {
                            allowed.merge = catalog.merge;
                        }
                    }
                    if !menu.parked() && props["case_index"]["type"] == "integer" {
                        let mut options = json!({});
                        for (action, permit) in [
                            (
                                Action::PauseCase,
                                menu.case_count >= 2 && self.services.effort_profile().is_some(),
                            ),
                            (Action::RecheckCase, confirmed && catalog.basis_active),
                        ] {
                            if !permit || !actions.contains(&json!(action)) {
                                continue;
                            }
                            let indices = (0..menu.case_count)
                                .filter(|&i| menu.held[i] == (action == Action::RecheckCase))
                                .collect::<Vec<_>>();
                            if !indices.is_empty() {
                                options[json!(action).as_str()?] = json!(indices);
                            }
                        }
                        if !options.as_object()?.is_empty() {
                            more["case_controls"] = options;
                        }
                    }
                    allowed.render(&mut row);
                    if !catalog.cases.is_empty() {
                        more["cases"] = json!(catalog.cases);
                        if let Some(index) = catalog.matched {
                            more["selected_case"] = json!(index);
                        }
                    }
                    if let Some(stats) = review.value.related.stats() {
                        more["related"] = json!(stats);
                    }
                    let parked = menu.control.map(|c| c.state);
                    if let Some(reason) = match review.state {
                        State::SourceWithdrawn => Some("source_withdrawn"),
                        _ if !confirmed => Some("unconfirmed_sources"),
                        _ if parked == Some(Status::Paused) => Some("method_paused"),
                        _ if parked == Some(Status::Shelved) => Some("method_shelved"),
                        _ if let Some(Status::Merged { peer }) = parked => {
                            Some(if catalog.merge == Some(peer) {
                                "merged"
                            } else {
                                "merge_target_changed"
                            })
                        }
                        State::Counterexample => Some("counterexample"),
                        _ if catalog.accounting.expanded_tasks > 0 => Some("broader_evidence"),
                        _ if review.value.related.has_correction() => Some("related_corrected"),
                        _ if review.value.related.prefer_search => Some("search_retained"),
                        _ if other != 0 => Some("different_priorities"),
                        _ if review.value.later_corrected != 0 => Some("read_first_corrected"),
                        State::Unused => Some("repeated_disuse"),
                        _ if review.value.both_worked != 0 => Some("same_result_fewer_calls"),
                        _ if same != 0 => Some("duplicate"),
                        _ => None,
                    } {
                        row["review"] = json!(reason);
                    }
                    row["state"] = json!(review.state);
                    row["check"] = json!(review.kind);
                    if same + other > 0 {
                        row["peers"] = json!({"equivalent":same,"different":other});
                    }
                    more["observations"] = json!(review.outcomes);
                    if review.value != Default::default() {
                        more["value"] = json!(review.value);
                        more["value"]["list_and_edit_calls_at_least"] =
                            json!(catalog.accounting.min_management_rounds);
                    }
                    more["private_claim"] = json!(&current.claim);
                }
            }
            menus.push(allowed);
            rows.push(row);
            details.push(more);
        }
        if menus.is_empty() {
            return None;
        }
        let content = if compact {
            compact_shelf_rows(rows, &details, &terms)?
        } else {
            fit(rows, &details, &terms)?
        };
        // The menu admits this acknowledgment only if the precise
        // concern survived the same bounded listing the reader sees.
        let rendered: Value = serde_json::from_str(&content).ok()?;
        for (index, entry) in menus.iter_mut().enumerate() {
            let r = &rendered["rows"][index];
            if r.get("private_claim").is_some() {
                for action in [Action::PauseCase, Action::RecheckCase] {
                    if let Some(indices) = r["case_controls"][json!(action).as_str()?].as_array() {
                        for i in indices {
                            let slot = entry.cases.get_mut(usize::try_from(i.as_u64()?).ok()?)?;
                            if slot.replace(action).is_some() {
                                return None;
                            }
                        }
                    }
                }
            }
            entry.shelve &= r.get("shelve_method").is_some() && r.get("private_claim").is_some();
            if r.get("keep_method").is_none() {
                entry.keep = None;
            }
            if r["keep_method"]["review_after"] != json!([2, 4]) {
                entry.watch = None;
            }
            if r.get("distill_review_rule").is_none() || r.get("private_claim").is_none() {
                entry.rule = None
            }
            if r["withdraw_review_rule"] != true {
                entry.withdraw_rule = false
            }
            if r.get("generalize_method").is_none() {
                entry.strategy = None;
            }
            if r["withdraw_strategy"] != true {
                entry.withdraw_strategy = false;
            }
        }
        let mut message = ModelMessage::user(content);
        message.name = Some("method_review".into());
        offer.methods = Some(Seal {
            digest: ContentDigest::sha256_bytes(message.content.as_bytes()),
            menus,
        });
        Some(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guide_method_review_keeps_actions_and_prefers_the_requested_private_claim() {
        let mut rows = vec![];
        let mut more = vec![];
        for n in 0..8 {
            rows.push(
                json!({"row_index":n+15,"retire_method":true,"revision":u64::MAX,
                "remember_method":{"correction":{"feedback_revision":u64::MAX}},
                "checks":["trace_uses","read_together"],"peers":{"different":32,"equivalent":0},
                "state":"counterexample","review":"different_priorities","check":"read_together"}),
            );
            more.push(
                json!({"private_claim":{"focus":format!("term{n}"),"check":"read_together",
                "principle":"a".repeat(240),"counterexample":"b".repeat(240)},
                "observations":{"corrected":2,"worked":4,"observed":6}}),
            );
        }
        let text = fit(rows.clone(), &more, &["term7"].into_iter().collect()).unwrap();
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert!(text.len() <= 3072);
        assert_eq!(parsed["rows"][7]["private_claim"], more[7]["private_claim"]);
        for (i, row) in rows.iter().enumerate() {
            for field in [
                "row_index",
                "revision",
                "remember_method",
                "checks",
                "retire_method",
                "review",
            ] {
                assert_eq!(parsed["rows"][i][field], row[field]);
            }
        }
    }

    #[test]
    fn guide_method_reserve_listing_preserves_blocked_rechecks_and_withdrawals() {
        let rows = (0..10).map(|index| {
            let mut row=json!({"row_index":index+18,"retire_method":true,"revision":u64::MAX,
                "withdraw_review_rule":true,"review":"different_priorities","state":"different_priorities",
                "check":"read_together","peers":{"different":32,"equivalent":0}});
            if index < 2 {
                row["review"]=json!("method_shelved");
                row["in_method_reserve"]=json!(true);
                row["recheck_blocked"]=json!("active_history_full");
            } else {
                row["pause_method"]=json!(true);
                row["merge_method"]=json!(true);
                row["withdraw_strategy"]=json!(true);
                row["checks"]=json!(["trace_uses","read_together"]);
                row["remember_method"]=json!({"correction":{"feedback_revision":u64::MAX}});
            }
            row
        }).collect::<Vec<_>>();
        let details =
            vec![json!({"private_claim":{"focus":"Router","principle":"x".repeat(240)}}); 10];
        let body = fit(rows.clone(), &details, &["Router"].into_iter().collect()).unwrap();
        assert!(body.len() <= 3072);
        let shown: Value = serde_json::from_str(&body).unwrap();
        for (i, expected) in rows.iter().enumerate() {
            for k in [
                "row_index",
                "retire_method",
                "recheck_blocked",
                "withdraw_review_rule",
                "in_method_reserve",
                "withdraw_strategy",
                "merge_method",
                "pause_method",
                "checks",
                "remember_method",
            ] {
                assert_eq!(shown["rows"][i][k], expected[k]);
            }
        }
    }

    #[test]
    fn guide_method_full_ring_never_loses_pause_merge_or_recheck() {
        let mut rows = vec![];
        for i in 0..8 {
            let mut item = json!({"row_index":i+15,"retire_method":true,"revision":u64::MAX,
                "review":"different_priorities","state":"different_priorities","check":"read_together",
                "peers":{"equivalent":1,"different":0}});
            if i == 7 {
                item["recheck_method"] = json!(true);
            } else {
                item["pause_method"] = json!(true);
                item["merge_method"] = json!(true);
                item["remember_method"] = json!({"correction":{"feedback_revision":u64::MAX}});
                item["checks"] = json!(["trace_uses", "read_together"]);
            }
            rows.push(item);
        }
        let details = vec![
            json!({"cases":[{"observed":32,"corrected":5}],"private_claim":{
            "focus":"Dispatcher","principle":"p".repeat(250),"counterexample":"x".repeat(250)}});
            8
        ];
        let text = fit(
            rows.clone(),
            &details,
            &["Dispatcher"].into_iter().collect(),
        )
        .unwrap();
        assert!(text.len() <= 3072);
        let v: Value = serde_json::from_str(&text).unwrap();
        for (i, src) in rows.iter().enumerate() {
            for k in [
                "row_index",
                "revision",
                "retire_method",
                "pause_method",
                "recheck_method",
                "merge_method",
                "remember_method",
                "checks",
                "review",
            ] {
                assert_eq!(v["rows"][i][k], src[k]);
            }
        }
    }

    #[test]
    fn guide_method_withdrawal_survives_pressure_and_hidden_scopes_cannot_be_combined() {
        let rows = (0..8)
            .map(|i| {
                json!({
                    "row_index":i,"revision":u64::MAX,"pause_method":true,"retire_method":true,
                    "withdraw_strategy":true,"withdraw_review_rule":true,"checks":["trace_uses","read_together"],
                    "remember_method":{"correction":{"feedback_revision":u64::MAX}},
                    "review":"different_priorities","state":"different_priorities",
                    "peers":{"different":32,"equivalent":0}
                })
            })
            .collect::<Vec<_>>();
        let details = (0..8)
            .map(|i| {
                json!({"private_claim":{"focus":format!("Identifier{i}"),
            "principle":"\"".repeat(256),"counterexample":"\\".repeat(256)},
            "generalize_method":{"independent_pairs":2,"cases":[0,1]},
            "distill_review_rule":{"case_index":0,"pairs":["a","b"]},
            "management":{"min_management_rounds":6,"later_decisions_saved":0}})
            })
            .collect::<Vec<_>>();
        let body = fit(rows, &details, &["Identifier7"].into_iter().collect()).unwrap();
        assert!(body.len() <= 3072);
        let parsed: Value = serde_json::from_str(&body).unwrap();
        for (i, row) in parsed["rows"].as_array().unwrap().iter().enumerate() {
            assert_eq!(row["withdraw_strategy"], true);
            assert_eq!(row["withdraw_review_rule"], true);
            if row.get("generalize_method").is_some() || row.get("distill_review_rule").is_some() {
                assert_eq!(row["private_claim"], details[i]["private_claim"]);
            }
        }
    }

    #[test]
    fn guide_method_review_keeps_dispositions_and_skip_controls_in_a_full_ring() {
        let rows:Vec<_>=(0..8).map(|n|{
            let mut v=json!({"row_index":n+15,"remember_method":{"correction":{"feedback_revision":u64::MAX}},
                "checks":["read_together","trace_uses"]});
            match n%3 {
                0=> v["skip_method"]=json!(true),
                1=> v["previous_decision"]=json!({"skipped":"already_covered"}),
                _=>{v["retire_method"]=json!(true);v["revision"]=json!(u64::MAX);}
            }
            v
        }).collect();
        let details = vec![
            json!({"private_claim":{"focus":"Term","when_quoted":"x".repeat(64),
            "principle":"a".repeat(246),"counterexample":"b".repeat(246)},
            "value":{"other_tasks_same_pages_and_names":32,"worked":20,"problems":12},
            "matching_names":["Term","Value"]});
            8
        ];
        let result = fit(rows.clone(), &details, &["Term"].into_iter().collect()).unwrap();
        assert!(result.len() <= 3072);
        let v: Value = serde_json::from_str(&result).unwrap();
        for (i, row) in rows.iter().enumerate() {
            for (key, expected) in row.as_object().unwrap() {
                assert_eq!(&v["rows"][i][key], expected);
            }
        }
    }

    #[test]
    fn guide_method_review_never_loses_actions_to_escaped_text() {
        let row = json!({"row_index":17,"retire_method":true,"revision":u64::MAX,
                "remember_method":{"correction":{"feedback_revision":u64::MAX}},
                "checks":["read_together","trace_uses"],
                "review":"different_priorities"});
        let name = "w".repeat(64);
        let details = json!({"private_claim":{"focus":name,"check":"read_together",
                          "principle":"\"".repeat(256),"counterexample":"\\".repeat(256)}});
        let text = fit(
            vec![row.clone(); 8],
            &vec![details.clone(); 8],
            &[name.as_str()].into_iter().collect(),
        )
        .unwrap();
        let listing: Value = serde_json::from_str(&text).unwrap();
        assert!(text.len() <= 3072);
        assert_eq!(listing["rows"].as_array().unwrap().len(), 8);
        for actual in listing["rows"].as_array().unwrap() {
            for (key, expected) in row.as_object().unwrap() {
                assert_eq!(actual[key], *expected);
            }
            if let Some(claim) = actual.get("private_claim") {
                assert_eq!(claim, &details["private_claim"]);
            }
        }
    }
}
