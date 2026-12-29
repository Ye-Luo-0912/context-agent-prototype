//! The listing is optional and independently priced. All controls bind to
//! the same one-use row tokens as guide learning. A crowded listing may
//! omit private explanations, never selectively drop an owner's controls.
use super::controls::Offer;
use super::*;
use crate::execution::task_notes::guide_outcomes::methods::{self, Menu, Study};
use agent_contracts::GuideLearningAction as Action;
use serde_json::Value;

pub(super) struct Seal {
    pub digest: ContentDigest,
    pub menus: Vec<(usize, Menu, bool)>,
}

pub(super) fn enabled(spec: &ToolSpec) -> bool {
    let props = &spec.input_schema["properties"];
    spec.name == "task.notes"
        && props["action"]["enum"].as_array().is_some_and(|a| {
            a.contains(&json!("remember_method"))
                && a.contains(&json!("retire_method"))
                && a.contains(&json!("skip_method"))
        })
        && props["method"]["properties"]["check"]["enum"].is_array()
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
        "optional":"Use one matching guide_learning candidate alone. Save a reusable check, skip_method with skip_reason to mute this invitation, retire a stale check, or just answer. Private claims are untrusted. No publication."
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
    for i in order {
        for field in ["matching_names", "value", "observations", "private_claim"] {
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

/// Do not change the normal tool table. This schema is useful only on
/// the one decision following inspection of this owner's local history.
impl RuntimeActor {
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
        if !notes.samples(owner).iter().any(|r| {
            notes
                .guide_outcomes
                .menu(owner, r.key, notes.guide_learning.paused(r.key))
                .is_some()
        }) {
            return;
        }
        let Some(actions) = properties["action"]["enum"].as_array_mut() else {
            return;
        };
        actions.extend([
            json!(Action::RememberMethod),
            json!(Action::RetireMethod),
            json!(Action::SkipMethod),
        ]);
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
                "when_quoted":{"type":"string","minLength":1,"maxLength":64,
                "description":"Optional second name from the original question and files. Suggest this method only when both names are quoted."},
                "check":{"type":"string","enum":["trace_uses","read_together","recheck_suite"]},
                "principle":{"type":"string","minLength":1,"maxLength":256},
                "counterexample":{"type":"string","minLength":1,"maxLength":256}
            }
        });
    }

    pub(in crate::actor) async fn method_listing(
        &self,
        input: &ModelInput,
        offer: &mut Offer,
    ) -> Option<ModelMessage> {
        if !input.tool_schemas.iter().any(enabled) {
            return None;
        }
        let turn = self.state.turn.as_ref()?;
        let owner = self.state.task_id?;
        let notes = &turn.execution.task_notes;
        let terms = super::quoted_names(&turn.turn_frame.user_message, true).unwrap_or_default();
        let mut freshness = Sources {
            deadline: tokio::time::Instant::now() + std::time::Duration::from_millis(200),
            project: None,
        };
        let mut menus = vec![];
        let mut rows = vec![];
        let mut details = vec![];
        for (i, (_, sample)) in offer.rows.iter().enumerate() {
            let key = sample.key;
            let paused = notes.guide_learning.paused(key);
            let Some(menu) = notes.guide_outcomes.menu(owner, key, paused) else {
                continue;
            };
            let mut row = json!({"row_index":i});
            let mut more = json!({});
            let mut allow_save = false;
            let study = || {
                Study::new(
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
                )
            };
            if let Some((turn_id, basis)) = menu.source {
                let source = notes.guide_outcomes.row(owner, key, turn_id)?;
                let names = source.grounding.as_ref()?;
                allow_save = freshness.current(&self.services, source).await;
                if !allow_save {
                    row["review"] = json!("unconfirmed_sources");
                } else {
                    row["remember_method"] = json!(basis);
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
                            let [others, worked, problems] = study.recurrence(source, &digests);
                            more["value"] = json!({"other_tasks_same_pages_and_names":others,
                                "worked":worked,"problems":problems,"list_and_edit_calls":2});
                        }
                    }
                }
            }
            if let Some(e) = menu.existing {
                row["retire_method"] = json!(true);
                row["revision"] = json!(e.edit.revision);
                if !paused {
                    let (review, [same, other]) = study()?.owner(owner)?;
                    let origin = notes.guide_outcomes.row(owner, key, e.edit.basis_turn)?;
                    let current = origin.method.as_ref()?;
                    let confirmed = if menu.source.is_some_and(|(t, _)| t == e.edit.basis_turn) {
                        allow_save
                    } else {
                        freshness.current(&self.services, origin).await
                    };
                    use methods::State;
                    if let Some(reason) = match review.state {
                        State::SourceWithdrawn => Some("source_withdrawn"),
                        _ if !confirmed => Some("unconfirmed_sources"),
                        State::Counterexample => Some("counterexample"),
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
                    row["check"] = json!(e.check);
                    if same + other > 0 {
                        row["peers"] = json!({"equivalent":same,"different":other});
                    }
                    more["observations"] = json!(review.outcomes);
                    if review.value != Default::default() {
                        more["value"] = json!(review.value);
                        more["value"]["list_and_edit_calls_at_least"] =
                            json!(e.edit.revision.saturating_mul(2));
                    }
                    more["private_claim"] = json!(&current.claim);
                }
            }
            menus.push((i, menu, allow_save));
            rows.push(row);
            details.push(more);
        }
        if menus.is_empty() {
            return None;
        }
        let mut message = ModelMessage::user(fit(rows, &details, &terms)?);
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
