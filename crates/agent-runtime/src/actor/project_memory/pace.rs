//! Advice on the current decision only. Neither the local ceiling nor a
//! transport observation grants a tool call or guarantees a future request.
use super::*;
use agent_contracts::{CumulativeBudgetState, FileBodyWindow, ToolRisk};
use serde_json::json;

mod after_search;
mod coverage;
mod effort;
pub(super) mod methods;
mod preview;
mod sources;
mod status;
pub(super) use coverage::RecalledLines;

struct Room {
    actions: usize,
    basis: &'static str,
}

pub(in crate::actor) fn settled(
    feedback: agent_contracts::CumulativeBudgetFeedback,
) -> Option<Box<agent_contracts::CumulativeBudgetSnapshot>> {
    let f = feedback.sanitized();
    if f.state != CumulativeBudgetState::Current {
        return None;
    }
    let s = f.snapshot?;
    if s.exhausted() || s.unknown_requests != 0 || s.input_reserved != 0 || s.output_reserved != 0 {
        return None;
    }
    Some(s)
}

fn room(local: usize, feedback: Option<agent_contracts::CumulativeBudgetFeedback>) -> Option<Room> {
    let Some(f) = feedback else {
        return Some(Room {
            actions: local,
            basis: "task",
        });
    };
    let actions = usize::try_from(settled(f)?.remaining_forwards().checked_sub(1)?).ok()?;
    Some(Room {
        actions: local.min(actions),
        basis: if actions <= local { "provider" } else { "task" },
    })
}

impl RuntimeActor {
    /// Optional, separately priced context. Only the earlier parent
    /// dispatch has cache measurements. A pack estimate is neither a
    /// provider limit nor a forecast about the next request.
    pub(in crate::actor) fn cost_context(
        &self,
        note: &ModelMessage,
        headroom: usize,
    ) -> Option<ModelMessage> {
        self.services.effort_profile()?;
        let turn = self.state.turn.as_ref()?;
        let rev = turn.execution.directive_revision;
        if turn.project_recall.directive_revision != Some(rev) {
            return None;
        }
        let mut data: serde_json::Value = serde_json::from_str(&note.content).ok()?;
        // Delivery costs matter at a real decision boundary even when a
        // counterexample has suspended the method (and its forecast).
        let cap = match note.name.as_deref()? {
            "evidence_pace"
                if data.get("whole_files_in_last_batch").is_some()
                    || data.get("effort").is_some()
                    || data.get("uncovered_targets").is_some() =>
            {
                768
            }
            "investigation_status" => 640,
            _ => return None,
        };
        let mut cost = json!({"pack_tokens_left_est_before_hint":headroom,"parent_reserve":self.parent_reserve()});
        if let Some((_, total, cached)) = turn
            .project_recall
            .prior_parent_cache
            .filter(|v| v.0 == rev)
        {
            cost["previous_parent_input"] = json!({"total":total,"cached":cached});
        }
        data["space"] = cost;
        if data.to_string().len() > cap {
            data["space"]
                .as_object_mut()?
                .remove("previous_parent_input");
        }
        let content = data.to_string();
        (content.len() <= cap).then(|| ModelMessage {
            content,
            ..note.clone()
        })
    }

    fn available_room(&self) -> Option<Room> {
        let local = self
            .decision_round_limit()
            .saturating_sub(self.research_decisions_used());
        let mut r = room(
            local,
            self.services.model_transport().cumulative_budget_feedback(),
        )?;
        if self.services.effort_profile().is_some() {
            r.actions = r
                .actions
                .saturating_sub(self.parent_reserve().saturating_sub(1));
        }
        Some(r)
    }
    /// The standalone task.notes list is an explicit management request,
    /// outside the read/search transcript accepted by trial_room. Reuse the
    /// same settled budget and parent reserve without widening that transcript.
    pub(in crate::actor::project_memory) fn has_management_room(&self) -> bool {
        self.available_room().is_some_and(|r| r.actions > 0)
    }

    pub(in crate::actor) fn trial_room(&self) -> Option<(usize, &'static str)> {
        if !self.inspection_context(true) {
            return None;
        }
        self.available_room().map(|r| (r.actions, r.basis))
    }

    /// A lookup is useful only when a read and a reply can still follow it.
    pub(super) fn can_follow_lookup(&self) -> bool {
        self.available_room()
            .is_some_and(|budget| budget.actions >= 2)
    }

    fn ready_choice(
        &self,
        input: &ModelInput,
        batch: &[agent_contracts::ToolCall],
    ) -> Option<serde_json::Value> {
        let task = self.state.tasks.get(self.state.task_id?)?;
        let turn = self.state.turn.as_ref()?;
        let properties = &input
            .tool_schemas
            .iter()
            .find(|s| s.name == "task.manage")?
            .input_schema["properties"];
        if properties["final_answer"]["type"]!="string"
            || properties["base_anchor_revision"]["type"]!="integer"
            || !properties["execution_disposition"]["properties"]["kind"]["enum"].as_array()?
                .iter().any(|k|k=="ready_for_review")
            || batch.iter().any(|c| c.id.is_empty() || c.id.len()>128 || !c.id.bytes().all(|b|b.is_ascii_alphanumeric()||b"-_.:".contains(&b)))
            || turn.turn_frame.steps.get(turn.project_recall.lesson_start..)?.iter().any(|s|
                 matches!(s,TurnFrameStep::ToolResult{output,..}if !output.ok||output.tool_name==agent_contracts::RESEARCH_REQUEST_TOOL)) {
            return None;
        }
        Some(
            json!({"tool":self.services.model_transport().model_tool_name("task.manage"),
            "base_anchor_revision":task.anchor.revision,
            "available_read_ids":batch.iter().map(|c|&c.id).collect::<Vec<_>>() }),
        )
    }

    pub(in crate::actor) fn evidence_pace(
        &self,
        input: &ModelInput,
        visible: &[FileBodyWindow],
        admitted_quotes: Option<&[agent_contracts::GuideRange]>,
    ) -> Option<coverage::Advice> {
        if input.tool_schemas.is_empty() {
            return None;
        }
        let turn = self.state.turn.as_ref()?;
        let incomplete = admitted_quotes.and_then(|_| turn.research.incomplete_scope());
        if !self.inspection_with_handoff(true, incomplete.is_some()) {
            return None;
        }
        if turn.turn_frame.user_message != input.turn_frame.user_message
            || turn.autonomous_review_pending
            || admitted_quotes.is_some_and(|q| turn.research.fully_quoted_collection(q))
        {
            return None;
        }
        let room = self.available_room()?;
        if room.actions == 0 {
            return None;
        }
        let read = input.tool_schemas.iter().any(|s| {
            s.name == "fs.read"
                && s.risk == ToolRisk::ReadOnly
                && s.input_schema["properties"]["path"]["type"] == "string"
        });
        if !read {
            return None;
        }
        if let Some((paths, coverage)) = incomplete {
            let versions = coverage
                .revisions()
                .collect::<std::collections::BTreeMap<_, _>>();
            let quoted = admitted_quotes?;
            let mut choose = Vec::new();
            for path in paths {
                if quoted.iter().any(|q| q.path == *path) {
                    continue;
                }
                let current = turn
                    .execution
                    .fact_for(path)
                    .filter(|f| f.freshness == agent_contracts::ResourceFreshness::Fresh);
                if let Some(f) = current {
                    if versions.get(path).is_some_and(|rev| rev != &f.digest) {
                        return None;
                    }
                    if visible.iter().any(|w| {
                        w.complete
                            && w.covers_file
                            && w.path == *path
                            && w.revision.as_ref() == Some(&f.digest)
                    }) {
                        continue;
                    }
                }
                choose.push(json!({"path":path}));
            }
            let mut data = json!({
                "basis":room.basis,"tool_rounds_before_reply_at_most":room.actions,
                "independent_findings":false,
                "guidance":"No complete independent findings. Check the visible originals yourself and state what remains uncertain."
            });
            if !choose.is_empty() {
                let tool = self.services.model_transport().model_tool_name("fs.read");
                data["tool"] = json!(tool);
                data["choose"] = json!(choose);
                data["guidance"] = json!(format!(
                    "Independent citations are incomplete. Only these files lack checked excerpts or visible whole pages. Call {tool} once per needed item under choose, in one batch, or state the gap."
                ));
            }
            let body = data.to_string();
            if body.len() > 768 {
                return None;
            }
            let mut msg = ModelMessage::user(body);
            msg.name = Some("evidence_pace".into());
            return Some(coverage::Advice::plain(msg));
        }
        let options = sources::choices(turn, input, visible, self.named_directory());
        let remaining = if options.is_none() {
            after_search::remaining(turn, input, visible)
        } else {
            None
        };
        let research = input
            .current_state_frame
            .iter()
            .any(|s| s.name.as_deref() == Some("research_scope"))
            .then(|| self.research_offer())
            .flatten()
            .filter(|_| {
                input
                    .tool_schemas
                    .iter()
                    .any(|s| s.name == agent_contracts::RESEARCH_REQUEST_TOOL)
            });
        let has_evidence = visible.iter().any(|w| w.complete);
        let gaps = if let Some(quoted) = admitted_quotes
            && let Some((goal, coverage)) = turn.research.parent_targets()
        {
            coverage.missing_for_parent(&goal, quoted, visible, |path| {
                turn.execution
                    .fact_for(path)
                    .filter(|f| f.freshness == agent_contracts::ResourceFreshness::Fresh)
                    .map(|f| f.digest.clone())
            })
        } else {
            Vec::new()
        };
        let checked_batch =
            (options.is_none() && remaining.is_none() && gaps.is_empty() && has_evidence)
                .then(|| sources::recent_batch(turn, input, visible))
                .flatten();
        let terms = checked_batch
            .filter(|_| admitted_quotes.is_none())
            .and_then(|batch| coverage::terms(turn, batch));
        // With spare decisions, speak only on the very first complete
        // source batch and only for an explicit field question.
        let first_read = checked_batch.is_some()
            && admitted_quotes.is_none()
            && turn
                .turn_frame
                .steps
                .get(turn.project_recall.lesson_start..)
                .is_some_and(|steps| {
                    steps
                        .iter()
                        .filter(|s| {
                            matches!(s,TurnFrameStep::AssistantToolCalls{calls,..}
                if calls.iter().any(|c|c.name=="fs.read"))
                        })
                        .count()
                        == 1
                });
        let first_named = first_read && terms.is_some();
        let effort = checked_batch.filter(|_| first_read).and_then(|reads| {
            let unmatched = terms
                .as_ref()
                .and_then(|t| t["unmatched"].as_array())
                .is_some_and(|a| !a.is_empty());
            self.effort_choice(input, reads, room.actions, research, unmatched)
        });
        let batch = checked_batch.filter(|_| room.actions <= 3 || first_named || effort.is_some());
        let repeat = has_evidence
            && options.is_none()
            && gaps.is_empty()
            && batch.is_none()
            && sources::repeated_original(turn, input, visible);
        let narrowed = (room.actions <= 3
            && options.is_none()
            && remaining.is_none()
            && gaps.is_empty()
            && batch.is_none()
            && !repeat
            && admitted_quotes.is_none())
        .then(|| turn.narrowed_pages(visible))
        .flatten();
        // No recurring general checklist. Offer help at a concrete branch,
        // on a small complete directory, or just before losing the last read.
        if options.is_none()
            && remaining.is_none()
            && gaps.is_empty()
            && batch.is_none()
            && !repeat
            && narrowed.is_none()
            && room.actions > 2
            && !(research.is_some() && has_evidence)
        {
            return None;
        }
        let transport = self.services.model_transport();
        let mut data = json!({
            "tool_rounds_before_reply_at_most":room.actions,"basis":room.basis,
            "guidance":if room.actions==1 {
                "Last chance to acquire evidence before replying. Read relevant files in one batch now or answer if supported. Avoid discovery and optional bookkeeping."
            }else if room.actions==2 {
                "Allow one reply. Locate missing evidence now, then batch the necessary reads. Skip work if supported."
            }else if research.is_some_and(|n|n>=2) {
                "Read known gaps directly. Seek an independent challenge only if an unresolved assumption could change the answer."
            }else{"Read relevant files together. Skip further work when the evidence is sufficient."}
        });
        let mut quotes = None;
        if !gaps.is_empty() {
            data["tool"] = json!(transport.model_tool_name("fs.read"));
            data["uncovered_targets"] = json!(gaps);
            data["guidance"] = json!(
                "These lines are missing from the checked excerpts and your visible pages. Read relevant gaps together or state limitations."
            );
        } else if let Some(options) = options {
            data["tool"] = json!(transport.model_tool_name("fs.read"));
            if options.recovery {
                data["guidance"] = json!(format!(
                    "Those tool names were unavailable. {}Call {} once per relevant item under choose, together. Each item gives the complete arguments. Answer now if supported.",
                    if room.actions == 1 {
                        "Last tool round before the reply. "
                    } else {
                        ""
                    },
                    transport.model_tool_name("fs.read")
                ));
            } else if options.search {
                data["guidance"] = json!(
                    "Search matches only. Use this exact tool name with the relevant arguments together to inspect the files. No shell or discovery needed."
                );
            }
            data["choose"] = json!(
                options
                    .paths
                    .into_iter()
                    .map(|path| json!({"path":path}))
                    .collect::<Vec<_>>()
            );
        } else if let Some(paths) = remaining {
            data["tool"] = json!(transport.model_tool_name("fs.read"));
            data["unread_matches"] =
                json!(paths.iter().map(|p| json!({"path":p})).collect::<Vec<_>>());
            data["guidance"] = json!(
                "Some reads succeeded. These other matches come only from the visible search. Use the tool shown for relevant missing files, or answer with the evidence and limits you have."
            );
        } else if let Some(reads) = batch {
            data["whole_files_in_last_batch"] = json!(reads.len());
            data["guidance"] = json!(
                "Check the requested facts against the visible files. Answer now if supported. Only investigate gaps that could change the answer."
            );
        } else if repeat {
            data["same_original_read_again"] = json!(true);
            data["guidance"] = json!(
                "This whole file was already visible at the same version. Answer if supported. Otherwise check a different source or state the gap."
            );
        } else if let Some(pages) = narrowed {
            let mut focused = data.clone();
            focused["narrowed"] = json!(pages.pages);
            focused["guidance"] = json!(
                "Earlier whole reads are now shown in part. Check each requested field. Answer if all are supported. Use a read only for a specific missing fact, or state the gap."
            );
            if !pages.nearby.is_empty() {
                let mut option = focused.clone();
                let tool = transport.model_tool_name("fs.read");
                option["tool"] = json!(tool);
                option["nearby"] = json!(pages.nearby);
                option["guidance"] = json!(format!(
                    "A nearby omitted line mentions a quoted name absent from this excerpt. If a requested field is missing, use {tool} with the relevant nearby arguments now. Verify their meaning. Answer directly if supported."
                ));
                if option.to_string().len() <= 768 {
                    if self.services.resource_version_oracle().is_some() {
                        quotes = coverage::excerpts(turn, &pages.nearby, visible);
                    }
                    focused = option;
                }
            }
            if focused.to_string().len() <= 768 {
                data = focused;
            }
        } else if room.actions == 1 {
            data["read_tool"] = json!(transport.model_tool_name("fs.read"));
        }
        if let Some(slots) = research {
            data["research"] = json!({"tool":transport.model_tool_name(agent_contracts::RESEARCH_REQUEST_TOOL),
                "child_ceiling":slots,"collect_only":slots==1});
        }
        if let Some(reads) = batch
            && let Some(choice) = self.ready_choice(input, reads)
        {
            let mut offer = data.clone();
            offer["if_supported"] = choice;
            offer["guidance"] = json!(
                "Check the requested facts. If supported, answer normally or call the indicated tool alone with final_answer and execution_disposition {kind: ready_for_review, reason, evidence_call_ids}. Cite only relevant reads. Otherwise check the decisive gap."
            );
            if offer.to_string().len() <= 768 {
                data = offer;
            }
        }
        let content = data.to_string();
        if content.len() > 768 {
            return None;
        }
        let mut note = ModelMessage::user(content);
        note.name = Some("evidence_pace".into());
        let base = coverage::Advice::plain(note);
        if let Some((lines, windows)) = quotes {
            data["untrusted_source_lines"] = json!(lines);
            data["guidance"] = json!(
                "These omitted lines were in your earlier whole read. Check their meaning with the visible files. Answer if supported. Only investigate a specific remaining gap."
            );
            return Some(base.augment(data, windows));
        }
        if let Some(choice) = effort {
            let mut option = data.clone();
            option["effort"] = json!({"reason":choice.reason,"choice":choice.action});
            option["guidance"] = json!(choice.guidance);
            if choice.action == "independent_if_needed" {
                option["effort"]["review"] = json!({"intent":"independent"});
            } else if matches!(choice.action, "inspect_uses" | "weigh_transfer")
                && let Some(name) = self
                    .state
                    .task_id
                    .and_then(|id| turn.method_search_name(id))
            {
                // Keep the closing option. A direct search costs fewer
                // decisions than an independent read and report.
                option.as_object_mut()?.remove("research");
                option["effort"]["tool"] = json!(transport.model_tool_name("search.grep"));
                option["effort"]["arguments"] = json!({"literal":true,"pattern":name});
            }
            if let Some(terms) = terms.as_ref() {
                option["quoted_names"] = terms.clone();
            }
            if option.to_string().len() <= 768 {
                return Some(base.augment(option, Vec::new()));
            }
        }
        if let Some(terms) = terms.filter(|_| batch.is_some()) {
            data["quoted_names"] = terms;
            data["guidance"] = json!(
                "Literal mentions by read number (from 1). Derived answers may have no name match. Check every requested field. Answer if supported or read only decisive gaps."
            );
            return Some(base.augment(data, Vec::new()));
        }
        Some(base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::CumulativeBudgetFeedback;

    #[test]
    fn reserve_one_reply_and_avoid_guesses_when_feedback_is_unsettled() {
        let feedback = CumulativeBudgetFeedback {
            state: CumulativeBudgetState::Current,
            snapshot: Some(Box::new(serde_json::from_value(json!({
                "schema":agent_contracts::CUMULATIVE_BUDGET_SCHEMA,"scope":"a".repeat(32),"sequence":1,
                "request_limit":12,"requests_used":4,"forward_ceiling":7,"input_limit":null,"output_limit":null,
                "input_committed":80,"output_committed":2,"input_reserved":0,"output_reserved":0,
                "unknown_input_reserved":0,"unknown_output_reserved":0,"unknown_requests":0,
                "observed_input_reservation_peak":90,"observed_output_reservation_peak":3,"admission_closed":false
            })).unwrap())),
        };
        let r = room(8, Some(feedback.clone())).unwrap();
        assert_eq!((r.actions, r.basis), (2, "provider"));
        let r = room(1, Some(feedback.clone())).unwrap();
        assert_eq!((r.actions, r.basis), (1, "task"));
        assert_eq!(room(0, None).unwrap().actions, 0);
        assert_eq!(room(9, None).unwrap().actions, 9);
        for state in [
            CumulativeBudgetState::Awaiting,
            CumulativeBudgetState::Unavailable,
        ] {
            assert!(
                room(
                    8,
                    Some(CumulativeBudgetFeedback {
                        state,
                        ..feedback.clone()
                    })
                )
                .is_none()
            );
        }
        let mut unconfirmed = feedback;
        unconfirmed.snapshot.as_mut().unwrap().unknown_requests = 1;
        assert!(room(8, Some(unconfirmed)).is_none());
    }
}
