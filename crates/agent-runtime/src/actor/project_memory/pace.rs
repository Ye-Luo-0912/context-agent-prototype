//! Advice on the current decision only. Neither the local ceiling nor a
//! transport observation grants a tool call or guarantees a future request.
use super::*;
use agent_contracts::{CumulativeBudgetState, FileBodyWindow, ToolRisk};
use serde_json::json;

const MAX_OPTIONS: usize = 4;

struct Room {
    actions: usize,
    basis: &'static str,
}

pub(super) fn settled(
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

// The final visible native listing is the only source of file candidates.
// Do not expand an artifact, read the directory again or trust a display
// fragment, an earlier question, or similarly named files elsewhere.
fn listed(turn: &ActiveTurn, input: &ModelInput, folder: &str) -> Option<Vec<String>> {
    let steps = turn
        .turn_frame
        .steps
        .get(turn.project_recall.lesson_start..)?;
    let [
        ..,
        TurnFrameStep::AssistantToolCalls {
            calls,
            response_state: None,
            ..
        },
        TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            disposition: ToolResultDisposition::PersistObservation,
            ..
        },
    ] = steps
    else {
        return None;
    };
    let [call] = calls.as_slice() else {
        return None;
    };
    if call.name != "fs.list"
        || call.id.is_empty()
        || call.id != output.call_id
        || output.tool_name != call.name
        || !output.ok
        || output.artifact_ref.is_some()
        || call.arguments["path"] != folder
        || output.metadata["path"] != folder
        || output.native_execution_facts().is_none()
        || facts.may_mutate_workspace() != Some(false)
        || facts.failure_diagnosis().is_some()
        || facts.approval_refusal().is_some()
        || output.metadata["scan_incomplete"] != false
        || output.metadata["has_more"] != false
        || output.metadata["truncated"] == true
        || output.metadata["window_truncated"] == true
        || !matches!(input.turn_frame.steps.last(),Some(TurnFrameStep::ToolResult{output:o,..})if
            o.call_id==call.id && o.tool_name==call.name && o.model_content==output.model_content)
    {
        return None;
    }
    let count = output.metadata["returned"].as_u64()?;
    let [touch] = facts.resource_touches() else {
        return None;
    };
    let revision = ContentDigest::sha256_bytes(output.model_content.as_bytes()).to_string();
    if !(1..=MAX_OPTIONS as u64).contains(&count)
        || output.metadata["entry_count"] != count
        || touch.path != folder
        || touch.revision.as_ref() != Some(&revision)
        || output.metadata["revision"] != revision
    {
        return None;
    }
    let paths = output
        .model_content
        .split('\n')
        .map(|s| {
            let leaf = s.strip_prefix("file\t")?;
            if leaf.starts_with('.')
                || leaf.is_empty()
                || !leaf
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            {
                return None;
            }
            let p = format!("{folder}/{leaf}");
            (p.len() <= 180
                && agent_contracts::canonical_workspace_relative_path(&p).as_deref() == Some(&p))
            .then_some(p)
        })
        .collect::<Option<Vec<_>>>()?;
    (paths.len() == count as usize).then_some(paths)
}

impl RuntimeActor {
    pub(in crate::actor) fn evidence_pace(
        &self,
        input: &ModelInput,
        visible: &[FileBodyWindow],
    ) -> Option<ModelMessage> {
        if !self.inspection_context(true) || input.tool_schemas.is_empty() {
            return None;
        }
        let turn = self.state.turn.as_ref()?;
        if turn.turn_frame.user_message != input.turn_frame.user_message
            || turn.autonomous_review_pending
        {
            return None;
        }
        let room = room(
            self.decision_round_limit()
                .saturating_sub(self.research_decisions_used()),
            self.services.model_transport().cumulative_budget_feedback(),
        )?;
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
        let options = self
            .named_directory()
            .and_then(|folder| listed(turn, input, folder));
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
        let gaps = if input
            .current_state_frame
            .iter()
            .any(|s| s.name.as_deref() == Some("research_check"))
            && let Some((goal, coverage)) = turn.research.parent_targets()
        {
            coverage.missing_for_parent(goal, visible, |path| {
                turn.execution
                    .fact_for(path)
                    .filter(|f| f.freshness == agent_contracts::ResourceFreshness::Fresh)
                    .map(|f| f.digest.clone())
            })
        } else {
            Vec::new()
        };
        // No recurring general checklist. Offer help at a concrete branch,
        // on a small complete directory, or just before losing the last read.
        if options.is_none()
            && gaps.is_empty()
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
        if !gaps.is_empty() {
            data["tool"] = json!(transport.model_tool_name("fs.read"));
            data["uncovered_targets"] = json!(gaps);
            data["guidance"] = json!(
                "Uncovered child targets. Read relevant gaps together now or state limitations. Check interpretations independently."
            );
        } else if let Some(paths) = options {
            data["tool"] = json!(transport.model_tool_name("fs.read"));
            data["choose"] = json!(
                paths
                    .into_iter()
                    .map(|path| json!({"path":path}))
                    .collect::<Vec<_>>()
            );
        } else if room.actions == 1 {
            data["read_tool"] = json!(transport.model_tool_name("fs.read"));
        }
        if let Some(slots) = research {
            data["research"] = json!({"tool":transport.model_tool_name(agent_contracts::RESEARCH_REQUEST_TOOL),
                "child_ceiling":slots,"collect_only":slots==1});
        }
        let content = data.to_string();
        if content.len() > 768 {
            return None;
        }
        let mut note = ModelMessage::user(content);
        note.name = Some("evidence_pace".into());
        Some(note)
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
