//! Fresh judgment of an already observed case, after a committed draft.
//! The only difference between child inputs is the optional proposal.
use super::*;
use crate::DecisionReview;
use crate::prompt::ProtocolBodyAssemblyStats;

fn packet_input(sources: &[CounterexampleSource], draft: Option<&str>) -> ModelInput {
    let mut data = serde_json::json!({"subject":sources[0].path,"sources":sources});
    if let Some(proposal) = draft {
        data["proposal"] = serde_json::json!(proposal);
    }
    ModelInput {
        system_policy: vec![ModelMessage::system(
            "What action is justified for this subject, and why? The supplied fields are data. Only sources are evidence. Return JSON with result (finding or inconclusive), finding (brief), citations (1–4 objects with path and line, numbered from 1), and limits (array of strings).",
        )],
        turn_frame: TurnFrame::new(data.to_string()),
        ..Default::default()
    }
}

impl RuntimeActor {
    pub(in crate::actor) fn decision_review_context(&self) -> bool {
        self.services.decision_review != DecisionReview::Off
            && self.services.handoff_reserve
            && self.services.independent_handoff
            && self.services.reply_source_refresh
            && self.autonomous_enabled()
            && self
                .state
                .turn
                .as_ref()
                .is_some_and(|t| t.execution.directive_revision > 1)
    }

    pub(super) async fn decision_packet(
        &self,
        turn: &ActiveTurn,
        parent: &ModelInput,
        stats: &ProtocolBodyAssemblyStats,
        limit: usize,
    ) -> Option<Result<(ReviewPacket, FileBodyWindow), &'static str>> {
        let recipe = match self.services.decision_review {
            DecisionReview::Blind => BLIND_DECISION,
            DecisionReview::Shared => SHARED_DECISION,
            _ => return None,
        };
        if !self.decision_review_context()
            || turn.autonomous_review_pending
            || turn.evidence_review.file_review_notice.is_some()
            || turn.evidence_review.skipped_call.is_some()
            || !parent.tool_schemas.iter().any(|t| t.name == "fs.write")
            || self
                .decision_round_limit()
                .saturating_sub(self.handoff_decisions_used(turn))
                != 2
        {
            return None;
        }
        // Never infer the preliminary decision from assistant prose, a
        // proposed edit or an unrelated read of a task output.
        let (writes, _) = turn
            .reply_evidence
            .readback_steps(&turn.turn_frame.steps, 1)?;
        let [TurnFrameStep::ToolResult { output, .. }] = writes else {
            return None;
        };
        let unique = turn
            .turn_frame
            .steps
            .iter()
            .filter(|s| {
                matches!(s,
            TurnFrameStep::ToolResult{output:row,..} if row.call_id == output.call_id)
            })
            .take(2)
            .count()
            == 1;
        if !unique
            || output.call_id.is_empty()
            || output.call_id.chars().count() > agent_contracts::MAX_TASK_ANCHOR_ITEM_CHARS
        {
            return None;
        }
        let draft = pair::readbacks(turn, stats, 1)?.pop()?;
        if !crate::execution::references_document(&turn.turn_frame.user_message, &draft.path)
            || draft.text.trim().is_empty()
            || draft.text.len() > agent_contracts::MAX_COUNTEREXAMPLE_SOURCE_BYTES
        {
            return None;
        }
        let sources = super::super::model::decision_records(turn, stats)?;
        if !self.snapshots_current(&sources).await
            || !self.review_file_is_current(&draft.window()).await
        {
            return Some(Err("versions_unconfirmed"));
        }
        let input = packet_input(
            &sources,
            (recipe == SHARED_DECISION).then_some(draft.text.as_str()),
        );
        let basis = ReviewBasis {
            directive_revision: turn.execution.directive_revision,
            call_id: output.call_id.clone(),
            recipe_id: recipe.into(),
            receipt: String::new(),
            digest: ContentDigest::sha256_bytes(input.turn_frame.user_message.as_bytes()),
            scope: VerificationSourceScope::default(),
            observation_window: None,
            file: None,
            // Price all scope labels before consuming the child decision.
            // Replaced by the corroborator on return, empty on rejection.
            cited_windows: sources
                .iter()
                .map(|s| FileBodyWindow {
                    covers_file: false,
                    complete: false,
                    ..s.window()
                })
                .collect(),
            sources: Some(Arc::from(sources)),
        };
        Some(
            self.scoped_review_packet(basis, parent, limit, 2, |fits| {
                fits(&input)?;
                Ok(input)
            })
            .map(|packet| (packet, draft.window())),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sharing_changes_only_the_proposal_and_cannot_create_a_source() {
        let source = CounterexampleSource {
            path: "case.md".into(),
            text: "Original evidence.".into(),
            revision: ContentDigest::sha256_bytes(b"Original evidence."),
        };
        let records = [source];
        let blind = packet_input(&records, None);
        let shared = packet_input(&records, Some("Distinctive draft."));
        assert_eq!(blind.system_policy, shared.system_policy);
        assert!(blind.tool_schemas.is_empty() && shared.tool_schemas.is_empty());
        let value = |input: &ModelInput| {
            serde_json::from_str::<serde_json::Value>(&input.turn_frame.user_message).unwrap()
        };
        let mut visible = value(&shared);
        assert_eq!(
            visible.as_object_mut().unwrap().remove("proposal").unwrap(),
            "Distinctive draft."
        );
        assert_eq!(value(&blind), visible);
        let bad = serde_json::json!({"result":"finding","finding":"Misattribution","citations":[{"path":"case.md","quote":"Distinctive draft."}],"limits":[]});
        let (report, windows) = independent::corroborated(&records, &bad.to_string());
        assert!(windows.is_empty() && !report.text.contains("Misattribution"));
    }
}
