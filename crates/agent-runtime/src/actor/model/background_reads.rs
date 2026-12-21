//! Projection of old, recoverable read windows. The authoritative tool
//! transcript, task evidence and Context retention are unchanged.
use super::*;

use crate::execution::body_cache::covers_read_window;
use agent_contracts::path_exactly_in_directive;

const MIN_BODY_BYTES: usize = 1_024;
const RECENT_EXCHANGES: usize = 3;

fn read_descriptor(
    read: &crate::execution::body_cache::CarriedReadBody,
    window: &agent_contracts::FileBodyWindow,
) -> String {
    format!(
        "Earlier read window. Body available with artifact.read. Use a current read if the source changed.\n{}",
        serde_json::json!({
            "path": window.path, "revision": window.revision,
            "start_line": window.start_line, "end_line": window.end_line,
            "reference": read.artifact_ref,
        }),
    )
}

impl RuntimeActor {
    pub(super) fn compact_background_read_history(
        &self,
        turn: &super::super::ActiveTurn,
        frame: &mut TurnFrame,
    ) {
        if !self.services.compact_background_reads
            || !self.services.prompt_layout().protocol_first()
            || frame.steps.iter().any(|step| matches!(step,
                TurnFrameStep::AssistantToolCalls { response_state: Some(state), .. } if !state.items.is_empty()))
            || !self.services.tool_specs().iter().any(|tool| tool.name == "artifact.read")
        {
            return;
        }
        let Some(task) = self.state.task_id.and_then(|id| self.state.tasks.get(id)) else {
            return;
        };
        let (directive, _) = turn.verification_directives(task);
        let protected = turn
            .execution
            .validation_source_paths(&task.anchor.validation_checks, turn.model_round);
        // Leave provider-owned continuation carriers and the paired tool ids
        // intact. Only change the text of complete older native read results.
        let Some((older, _)) = frame
            .steps
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, step)| matches!(step, TurnFrameStep::AssistantToolCalls { .. }))
            .nth(RECENT_EXCHANGES - 1)
        else {
            return;
        };
        let focused = crate::prompt::context_blocks::protected_windows(
            frame,
            &turn.execution,
            self.services.context_blocks && self.services.natural_focus,
            self.services.context_blocks && self.services.read_view,
        );
        for step in &mut frame.steps[..older] {
            let TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                ..
            } = step
            else {
                continue;
            };
            if output.tool_name != "fs.read"
                || !output.ok
                || output.model_content.len() < MIN_BODY_BYTES
                || output.artifact_ref.is_some()
                || facts.may_mutate_workspace() != Some(false)
            {
                continue;
            }
            let [touch] = facts.resource_touches() else {
                continue;
            };
            let Some(window) = agent_contracts::file_read_window_from_output(output, touch) else {
                continue;
            };
            let Some(revision) = &window.revision else {
                continue;
            };
            if !window.complete
                || focused.contains(&window)
                || protected.contains(&window.path)
                || path_exactly_in_directive(directive, &window.path)
                || path_exactly_in_directive(&task.anchor.next_action, &window.path)
                || !turn.execution.fact_for(&window.path).is_some_and(|fact| {
                    fact.freshness == ResourceFreshness::Fresh && fact.digest == *revision
                })
            {
                continue;
            }
            let Some(read) = turn
                .protocol_bodies
                .background_reads()
                .chain(&turn.execution.carried_reads)
                .find(|read| read.validate() && covers_read_window(&read.window, &window))
            else {
                continue;
            };
            let descriptor = read_descriptor(read, &window);
            if descriptor.len() < output.model_content.len() {
                output.model_content = descriptor;
                // An exact identity alone must not satisfy a request for
                // the literal source window on this projected wire.
                output.metadata["window_truncated"] = serde_json::json!(true);
                output.metadata["background_reference_projected"] = serde_json::json!(true);
            }
        }
    }

    pub(super) fn compact_optional_background_context(
        &self,
        frame: &TurnFrame,
        materialized: &mut MaterializedContext,
    ) -> std::collections::HashSet<agent_contracts::ContextItemId> {
        let mut projected = std::collections::HashSet::new();
        let (Some(turn), Some(task)) = (
            self.state.turn.as_ref(),
            self.state.task_id.and_then(|id| self.state.tasks.get(id)),
        ) else {
            return projected;
        };
        let background=frame.steps.iter().any(|step| matches!(step,
            TurnFrameStep::ToolResult { output, .. } if output.metadata["background_reference_projected"] == true
                && output.metadata["range_view_projected"] != true));
        // Recover the original bounds from the admitted observation, never
        // from a path or interval supplied by another tool's metadata.
        let mut range_originals = std::collections::HashSet::new();
        if self.services.context_blocks && self.services.read_view {
            for (step, original) in frame.steps.iter().zip(&turn.turn_frame.steps) {
                if let TurnFrameStep::ToolResult { output, .. } = step
                    && output.metadata["range_view_projected"] == true
                    && let TurnFrameStep::ToolResult {
                        output: old,
                        facts: Some(facts),
                        ..
                    } = original
                    && output.call_id == old.call_id
                    && old.metadata.get("range_view_projected").is_none()
                    && let Some(w) = crate::actor::evidence_review::admitted_file_window(old, facts)
                    && let (Some(revision), Some(first), Some(last)) =
                        (w.revision, w.start_line, w.end_line)
                {
                    range_originals.insert((w.path, revision, first, last));
                }
            }
        }
        let (directive, _) = turn.verification_directives(task);
        let during_investigation = self.services.verified_file_context
            && self.services.handoff_reserve
            && self.services.independent_handoff
            && self.offer_pair_choice()
            && self.autonomous_enabled()
            && self
                .decision_round_limit()
                .saturating_sub(self.handoff_decisions_used(turn))
                > 3;
        let prior = self.prior_read_activity().filter(|_| {
            self.services
                .tool_specs()
                .iter()
                .any(|t| t.name == "fs.read")
        });
        let views = self.services.view_evidence() && !turn.investigation_only.is_empty();
        if !background
            && !during_investigation
            && prior.is_none()
            && !views
            && range_originals.is_empty()
        {
            return projected;
        }
        let protected = turn
            .execution
            .validation_source_paths(&task.anchor.validation_checks, turn.model_round);
        for item in &mut materialized.items {
            if item.retention == agent_contracts::ContextRetention::Pinned
                || materialized.required_item_ids.contains(&item.item_id)
                || item.partial_body
                || item.source.as_deref() != Some("tool:fs.read")
            {
                continue;
            }
            let (Some(path), Some(revision), Some(first), Some(last)) = (
                &item.file_path,
                &item.file_revision,
                item.file_start_line,
                item.file_end_line,
            ) else {
                continue;
            };
            let named = path_exactly_in_directive(directive, path);
            // Context may also have selected the original whole page. Only
            // fold an exact optional copy of a projected native result. The
            // normal descriptor path excludes its ID from the consumption ack.
            let range_copy = !range_originals.is_empty()
                && !named
                && !materialized
                    .foreground
                    .iter()
                    .any(|v| v.item_id == item.item_id)
                && range_originals.contains(&(path.clone(), revision.clone(), first, last));
            // A prior response permits a smaller representation only for
            // optional matching history. Never shrink current-turn evidence.
            let optional = (views || prior.is_some())
                && !materialized.foreground.iter().any(|v|v.item_id==item.item_id)
                && !turn.execution.task_notes.entries.iter().any(|n| {
                    crate::execution::task_notes::source_paths(n).any(|source|source==path)
                })
                && !turn.turn_frame.steps.iter().any(|step| matches!(step,
                    TurnFrameStep::ToolResult {facts:Some(facts),..}
                    if facts.resource_touches().iter().any(|touch| touch.path == *path)
                        || facts.note_dependencies().iter().any(|record|
                            record.files.iter().any(|w|w.path==*path) || record.absent_paths.contains(path))
                ));
            let earlier = optional && prior.as_ref().is_some_and(|p| p.optional(path, revision));
            if protected.contains(path) || path_exactly_in_directive(&task.anchor.next_action, path)
            {
                continue;
            }
            let window = agent_contracts::FileBodyWindow {
                path: path.clone(),
                revision: Some(revision.clone()),
                start_line: Some(first),
                end_line: Some(last),
                covers_file: false,
                complete: true,
            };
            // Shrinking a restored window can free room for the context
            // engine's duplicate of the *same* old whole read. Never claim
            // consumption of the body when only its locator is rendered.
            let view_reference = if views && optional && !named {
                crate::actor::read_view::selections(turn)
                    .iter()
                    .find_map(|v| {
                        crate::actor::view_evidence::reference(turn, v, &window, &item.content)
                    })
            } else {
                None
            };
            let descriptor = if range_copy {
                r#"{"range_view":true,"body_in_this_entry":false}"#.to_owned()
            } else if let Some(reference) = view_reference {
                reference
            } else if (named && !during_investigation)
                || (!named && ((!background && !earlier) || item.content.len() < MIN_BODY_BYTES))
                || !turn.execution.fact_for(path).is_some_and(|fact| {
                    fact.freshness == ResourceFreshness::Fresh && fact.digest == *revision
                })
            {
                continue;
            } else if earlier && !background {
                // Body-cache rotation does not erase a successful historical
                // read. Keep the original Context locator and file version
                // in the header. Never invent an artifact or a current read.
                let whole = agent_contracts::FileBodyWindow {
                    covers_file: true,
                    ..window
                };
                if crate::execution::body_cache::compact_whole_read(&whole, &item.content).is_none()
                {
                    continue;
                }
                serde_json::json!({"earlier_full_read":true,"body_in_this_entry":false}).to_string()
            } else {
                let Some(read) = turn
                    .protocol_bodies
                    .background_reads()
                    .chain(&turn.execution.carried_reads)
                    .find(|read| read.validate() && covers_read_window(&read.window, &window))
                else {
                    continue;
                };
                if named {
                    // Only compact optional history after the exact verified
                    // draft has actually been seen and left the body cache.
                    if !crate::execution::references_document(&frame.user_message, path)
                        || !turn
                            .reply_evidence
                            .previously_shown(turn.execution.directive_revision, &read.window)
                        || turn.protocol_bodies.has_carried_window(&read.window)
                        || !turn.execution.carried_reads.contains(read)
                        || crate::execution::body_cache::compact_whole_read(
                            &read.window,
                            &item.content,
                        )
                        .is_none()
                    {
                        continue;
                    }
                    serde_json::json!({"earlier_full_read":true,"artifact_ref":read.artifact_ref})
                        .to_string()
                } else {
                    read_descriptor(read, &window)
                }
            };
            let body_tokens = agent_contracts::tokens::approx_tokens(&descriptor);
            if descriptor.len() >= item.content.len() {
                continue;
            }
            item.content = descriptor;
            item.partial_body = true;
            projected.insert(item.item_id);
            if let Some(selected) = materialized
                .selected
                .iter_mut()
                .find(|row| row.item_id == item.item_id)
            {
                let priced = selected.approx_tokens.min(body_tokens);
                materialized.approx_tokens = materialized
                    .approx_tokens
                    .saturating_sub(selected.approx_tokens - priced);
                selected.approx_tokens = priced;
                selected.reason = "Recoverable background read projected as a reference".into();
            }
        }
        projected
    }
}
