//! Model-facing continuation from existing task observations.
use super::*;
use crate::execution::body_cache::covers_read_window;
use agent_contracts::InputKind;

impl RuntimeActor {
    pub(super) fn continuation_evidence_note(
        &self,
        frame: &TurnFrame,
        stats: &crate::prompt::ProtocolBodyAssemblyStats,
    ) -> Option<(ModelMessage, Option<String>)> {
        let turn = self.state.turn.as_ref()?;
        // Only the initial decision needs the handoff. Subsequent rounds
        // have the model's actual decisions and the resulting observations.
        if !turn.turn_frame.steps.is_empty() || turn.autonomous_review_pending {
            return None;
        }
        let continuing = turn
            .applied_input
            .as_ref()
            .is_some_and(|input| input.kind == InputKind::TaskContinuation);
        let directive = frame.user_message.as_str();
        if !continuing && !super::reply_evidence::uses_prior_file(&directive.to_ascii_lowercase()) {
            return None;
        }
        let execution = &turn.execution;
        let recall = super::reply_evidence::continuation_file_paths(execution, directive);
        let mut seen = std::collections::BTreeSet::new();
        let files = execution
            .carried_reads
            .iter()
            .filter(|read| recall.paths.contains(&read.window.path) && read.validate())
            .filter_map(|read| {
                let w = &read.window;
                if !seen.insert((&w.path, w.start_line, w.end_line)) {
                    return None;
                }
                let (state, revision) = match execution.fact_for(&w.path) {
                    Some(fact) if fact.freshness == ResourceFreshness::Missing => ("missing", None),
                    Some(fact)
                        if fact.freshness == ResourceFreshness::Fresh
                            && w.revision.as_deref() != Some(fact.digest.as_str()) =>
                    {
                        ("changed", Some(fact.digest.as_str()))
                    }
                    Some(fact) if fact.freshness == ResourceFreshness::Fresh => {
                        let status = if stats
                            .file_body_windows
                            .iter()
                            .any(|visible| covers_read_window(visible, w))
                        {
                            "included"
                        } else if turn.protocol_bodies.has_carried_window(w) {
                            "available_by_reference"
                        } else {
                            "body_unconfirmed"
                        };
                        (status, Some(fact.digest.as_str()))
                    }
                    _ => ("version_unconfirmed", None),
                };
                Some(serde_json::json!({
                    "path": w.path, "lines": [w.start_line, w.end_line],
                    "observed_revision": w.revision, "current_revision": revision, "state": state,
                    "reference": read.artifact_ref,
                }))
            })
            .take(3)
            .collect::<Vec<_>>();
        let last_check = execution.verifications.iter().rev().find_map(|fact| {
            let row = fact.recipe_observation.as_deref()?;
            let receipt = fact.evidence_ref.as_ref()?;
            ArtifactLocator::parse_sealed(receipt).ok()?;
            let status = if row.source_changed {
                "source_changed"
            } else if row.source_inputs_unconfirmed() {
                "source_unconfirmed"
            } else if execution.verification_fact_basis_is_current(fact)
                && row.source_read_only
                && row.exited
            {
                "current_observation"
            } else {
                "earlier_observation"
            };
            Some((serde_json::json!({
                "recipe": row.probe.recipe_id, "state": status,
                "observed_success": fact.ok, "counts": row.reported_counts, "reference": receipt,
            }), (status == "current_observation").then(|| receipt.clone())))
        });
        let failed = execution.failed_commands.iter().rev().take(2).map(|failure| {
            let reference = failure.evidence_ref.as_ref().filter(|r| ArtifactLocator::parse_sealed(r).is_ok());
            serde_json::json!({
                "tool": failure.tool_name, "class": failure.failure_class, "target": failure.target,
                "attempts": failure.attempts, "reference": reference,
            })
        }).collect::<Vec<_>>();
        if files.is_empty()
            && recall.alternatives.is_empty()
            && last_check.is_none()
            && failed.is_empty()
        {
            return None;
        }
        let (last_check, receipt) =
            last_check.map_or((None, None), |(row, reference)| (Some(row), reference));
        Some((
            ModelMessage::user(format!(
                "TASK CONTINUATION EVIDENCE. Apply the current instruction. Use included windows when sufficient. To inspect a window marked available_by_reference, use its sealed reference. Recheck changed, missing or unconfirmed sources only where needed. Candidate paths are unresolved. Earlier check outcomes and failures describe their recorded attempts. Check applicability before reusing a result or repeating an operation.\n{}",
                serde_json::json!({
                    "files": files, "candidate_paths": recall.alternatives,
                    "last_check": last_check, "unresolved_attempts": failed,
                }),
            )),
            receipt,
        ))
    }
}
