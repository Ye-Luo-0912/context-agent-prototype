//! Reading suggestions for the first parent decision on the original task.
//! The anchor owns the selection. No note text or execution authority is copied.
use super::*;
use agent_contracts::{InputKind, TaskResumeNote};
use serde_json::json;

impl RuntimeActor {
    pub(in crate::actor) fn validate_resume_selection(
        &self,
        output: &ToolOutput,
        proposal: &TaskProgressProposal,
        admitted: Option<&ToolOperationIdentity>,
    ) -> AgentResult<()> {
        let turn = self.state.turn.as_ref();
        let calls = turn
            .and_then(|t| {
                t.turn_frame.steps.iter().rev().find_map(|step| match step {
                    TurnFrameStep::AssistantToolCalls { calls, .. } => Some(calls.as_slice()),
                    _ => None,
                })
            })
            .unwrap_or_default();
        let mut matched = calls.iter().filter(|c| c.id == output.call_id);
        let call = matched.next();
        if proposal.resume_notes.is_none()
            && !call.is_some_and(|c| c.arguments["resume_notes"].is_array())
        {
            return Ok(());
        }
        let invalid = || {
            AgentError::InvalidRequest("resume_notes requires the original admitted task.manage call and an enabled session".into())
        };
        let (Some(turn), Some(identity), Some(call)) = (turn, admitted, call) else {
            return Err(invalid());
        };
        super::super::tools::require_admitted_tool_result("task.manage", output, admitted)?;
        let offered = turn.tool_surface.as_ref().is_some_and(|surface| {
            surface.specs.iter().any(|s| {
                s.name == "task.manage"
                    && s.input_schema["properties"].get("resume_notes").is_some()
            })
        });
        if !self.services.memory_autonomy
            || !offered
            || matched.next().is_some()
            || !output.ok
            || identity.task_id.is_none()
            || identity.task_id != self.state.tasks.active()
            || identity.run_id != self.core.run_id()
            || identity.turn_id != turn.turn_id
            || identity.generation != self.state.generation
            || call.name != "task.manage"
            || identity.argument_digest != ArgumentDigest::from_json(&call.arguments)
            || serde_json::from_value::<TaskProgressProposal>(call.arguments.clone())
                .ok()
                .as_ref()
                != Some(proposal)
        {
            return Err(invalid());
        }
        Ok(())
    }

    pub(in crate::actor) fn resume_note_order(&self) -> Vec<TaskResumeNote> {
        if !self.services.memory_autonomy {
            return Vec::new();
        }
        let Some(turn) = self.state.turn.as_ref() else {
            return Vec::new();
        };
        // The durable model_round counter can start above zero. Only a
        // parent dispatch installs this turn's tool surface, even if empty.
        // Child investigations and budget previews do not consume the offer.
        if !turn
            .applied_input
            .as_ref()
            .is_some_and(|v| v.kind == InputKind::TaskContinuation)
            || !turn.execution.action_matches_directive()
            || turn.tool_surface.is_some()
        {
            return Vec::new();
        }
        self.state
            .task_id
            .and_then(|id| self.state.tasks.get(id))
            .and_then(|task| task.anchor.resume_notes.as_ref())
            .map(|selection| selection.notes.clone())
            .unwrap_or_default()
    }

    pub(super) fn handoff_message(
        &self,
        stats: &crate::prompt::ProtocolBodyAssemblyStats,
    ) -> Option<ModelMessage> {
        let execution = &self.state.turn.as_ref()?.execution;
        let ledger = &execution.task_notes;
        let links = &ledger.resume_order;
        if links.is_empty() || !self.services.memory_autonomy {
            return None;
        }
        let rows = links
            .iter()
            .map(|link| {
                let mut row = json!({"id":link.id,"revision":link.revision});
                match ledger.get(&link.id) {
                    None => row["status"] = json!("unavailable"),
                    Some(note) if note.revision != link.revision => {
                        row["status"] = json!("superseded");
                        row["current_revision"] = json!(note.revision);
                    }
                    Some(note) => {
                        let (status, _) =
                            ledger.revision_assessment(note, execution.directive_revision);
                        row["status"] = json!(status);
                        row["claim_in_task_notes"] = json!(
                            stats
                                .projected_note_revisions
                                .iter()
                                .any(|p| p.id == note.id && p.revision == note.revision)
                        );
                    }
                }
                row
            })
            .collect::<Vec<_>>();
        let card = json!({
            "resume_notes": rows,
            "needs_review": execution.next_action_needs_review() || execution.resume_notes_need_review(links),
            "advisory_only": true,
            "guidance": "Check the proposed next action against current evidence. Replaced notes cannot support it."
        });
        let mut message = ModelMessage::user(card.to_string());
        if message.content.len() > 1024 {
            return None;
        }
        message.name = Some("task_handoff".into());
        Some(message)
    }

    pub(super) fn bind_handoff_status(&self, sources: &mut reply_evidence::ReplySources) {
        let Some(turn) = self.state.turn.as_ref() else {
            return;
        };
        let ledger = &turn.execution.task_notes;
        for link in &ledger.resume_order {
            if let Some(note) = ledger
                .get(&link.id)
                .filter(|note| note.revision == link.revision)
            {
                sources.bind_note_status(ledger.checked_reply_dependency(note));
            }
        }
    }
}
