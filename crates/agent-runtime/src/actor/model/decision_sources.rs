//! Task-local attribution for an already packed handoff. These are labels,
//! never a source window, a verification result, or an instruction.
use super::*;
use crate::actor::evidence_review::admitted_file_window;
use crate::execution::body_cache::compact_whole_read;
use crate::prompt::ProtocolBodyAssemblyStats;
use agent_contracts::ResourceFreshness;
use agent_contracts::{ResourceKey, TaskNote};
use std::collections::{BTreeMap, BTreeSet};

/// Line location and literal first sentence only. Matching words are not
/// a semantic verdict: a different rule can still lead to the same decision.
fn opening(body: &str) -> Option<(usize, &str)> {
    let (line, text) = body.lines().take(12).enumerate().find_map(|(i, line)| {
        let text = line.trim();
        (!text.is_empty() && !text.starts_with('#')).then_some((i + 1, text))
    })?;
    let first = text.split_inclusive(['。', '！', '？', '!', '?']).next()?;
    let first = first
        .split_once(". ")
        .map_or(first, |(s, _)| &first[..=s.len()]);
    (first.len() >= 12).then_some((line, first))
}

/// Put one short, already exposed record next to the location of the
/// authored opening. Never truncate conditions or synthesize a judgment.
fn comparison(
    turn: &ActiveTurn,
    stats: &ProtocolBodyAssemblyStats,
    document: &ResourceKey,
    last_tool_round: bool,
) -> Option<serde_json::Value> {
    let state = &turn.execution;
    let reads = || {
        turn.turn_frame.steps.iter().filter_map(|step| {
            let TurnFrameStep::ToolResult {
                output,
                facts: Some(facts),
                ..
            } = step
            else {
                return None;
            };
            let w = admitted_file_window(output, facts)?;
            w.covers_file.then_some((w, output))
        })
    };
    let (prior, prior_output) = reads().find(|(w, _)| w.path == document.path)?;
    let sources = state.document_sources(&ResourceKey {
        path: prior.path.clone(),
        revision: prior.revision.clone(),
    })?;
    let mut changed = sources.iter().filter_map(|k| {
        let fact = state.fact_for(&k.path)?;
        (fact.freshness == ResourceFreshness::Fresh
            && Some(fact.digest.as_str()) != k.revision.as_deref()
            && !state.task_written_versions.iter().any(|d| d.path == k.path))
        .then_some(fact)
    });
    let source = changed.next()?;
    if changed.next().is_some() {
        return None;
    }
    // Only surface this pair on a new observation or at the last editing
    // opportunity. Ordinary follow-ups keep the compact provenance labels.
    if !last_tool_round
        && !turn
            .turn_frame
            .steps
            .iter()
            .rev()
            .take_while(|s| matches!(s, TurnFrameStep::ToolResult { .. }))
            .any(|step| {
                matches!(step, TurnFrameStep::ToolResult { output, facts: Some(facts), .. }
            if admitted_file_window(output, facts).is_some_and(|w| w.covers_file &&
                (w.path == source.path || w.path == document.path)))
            })
    {
        return None;
    }
    let (input, output) = reads().rev().find(|(w, _)| {
        w.path == source.path
            && w.revision.as_deref() == Some(source.digest.as_str())
            && stats.file_body_windows.contains(w)
    })?;
    let text = compact_whole_read(&input, &output.model_content)?;
    if text.trim().is_empty() || text.len() > 320 {
        return None;
    }
    let (latest, current_output) = reads().rev().find(|(w, _)| {
        w.path == document.path
            && w.revision == document.revision
            && stats.file_body_windows.contains(w)
    })?;
    let body = compact_whole_read(&latest, &current_output.model_content)?;
    let (line, lead) = opening(&body)?;
    let mut item = serde_json::json!({
        "current_record":source.path, "text":text,
        "task_document":document.path, "opening_line":line,
    });
    if prior.revision != latest.revision
        && let Some(old) = compact_whole_read(&prior, &prior_output.model_content)
        && let Some((_, before)) = opening(&old)
    {
        item["same_first_sentence_as_before_edit"] = serde_json::json!(lead == before);
    }
    Some(item)
}

/// Group mentions of the same input bytes, without equating the associated
/// conclusions or granting body coverage to a reference.
fn shared_sources(
    actor: &RuntimeActor,
    turn: &ActiveTurn,
    stats: &ProtocolBodyAssemblyStats,
    notes: &[&TaskNote],
    documents: &[&ResourceKey],
) -> Vec<serde_json::Value> {
    let state = &turn.execution;
    let mut links = BTreeMap::<(String, String), BTreeSet<String>>::new();
    let mut link = |key: &ResourceKey, label: String| {
        let roots = state
            .document_sources(key)
            .unwrap_or(std::slice::from_ref(key));
        for root in roots {
            if let Some(revision) = &root.revision {
                links
                    .entry((root.path.clone(), revision.clone()))
                    .or_default()
                    .insert(label.clone());
            }
        }
    };
    for note in notes {
        for body in note
            .evidence
            .iter()
            .filter(|e| e.ok && e.tool == "fs.read")
            .filter_map(|e| e.observed_body.as_ref())
            .filter(|w| w.complete && w.covers_file)
        {
            link(
                &ResourceKey {
                    path: body.path.clone(),
                    revision: body.revision.clone(),
                },
                format!("note/{}@{}", note.id, note.revision),
            );
        }
    }
    for doc in documents {
        if state.document_sources(doc).is_some() {
            link(doc, format!("file/{}", doc.path));
        }
    }
    if let Some(basis) = &state.interpretation_basis
        && actor
            .state
            .task_id
            .and_then(|id| actor.state.tasks.get(id))
            .is_some_and(|task| {
                ContentDigest::sha256_bytes(task.anchor.current_interpretation.as_bytes())
                    == basis.proposal_digest
            })
    {
        for w in &basis.windows {
            if w.complete && w.covers_file {
                link(
                    &ResourceKey {
                        path: w.path.clone(),
                        revision: w.revision.clone(),
                    },
                    "interpretation".into(),
                );
            }
        }
    }
    for review in &state.historical_evidence_reviews {
        if review.recipe_id != crate::execution::INDEPENDENT_HANDOFF
            && review.recipe_id != "fs.read"
        {
            continue;
        }
        for w in review.source_windows.iter().flatten() {
            if review.recipe_id == "fs.read" && !w.covers_file {
                continue;
            }
            if let Some(rev) = &w.revision
                && let Some(group) = links.get_mut(&(w.path.clone(), rev.clone()))
            {
                group.insert(format!("review/{}", review.call_id));
            }
        }
    }
    let mut groups = Vec::new();
    for ((path, version), via) in links {
        if via.len() < 2 {
            continue;
        }
        let current = state.fact_for(&path);
        let status = match current.map(|f| f.freshness) {
            Some(ResourceFreshness::Fresh) if current.is_some_and(|f| f.digest == version) => {
                "same"
            }
            Some(ResourceFreshness::Fresh)
                if stats.file_body_windows.iter().any(|w| {
                    w.path == path
                        && w.complete
                        && w.covers_file
                        && current.is_some_and(|f| w.revision.as_deref() == Some(f.digest.as_str()))
                }) =>
            {
                "changed_body_visible"
            }
            Some(ResourceFreshness::Fresh) => "changed",
            Some(ResourceFreshness::Missing) => "missing",
            _ => "unconfirmed",
        };
        let row = serde_json::json!({"path":path,"revision":version,"via":via,"status":status});
        groups.push((matches!(status, "same" | "unconfirmed"), row));
    }
    groups.sort_by_key(|r| r.0);
    groups.into_iter().map(|r| r.1).collect()
}

pub(super) fn project(
    actor: &RuntimeActor,
    turn: &ActiveTurn,
    stats: &ProtocolBodyAssemblyStats,
    input: &ModelInput,
    packed_review: Option<&crate::execution::HistoricalEvidenceReview>,
) -> Option<ModelMessage> {
    let execution = &turn.execution;
    let handoff = actor.services.independent_handoff
        && actor.autonomous_enabled()
        && execution.directive_revision > 1;
    let outputs = if handoff {
        actor.handoff_outputs(turn, stats)
    } else {
        Vec::new()
    };
    let mut documents: Vec<_> = execution
        .task_written_versions
        .iter()
        .filter(|key| {
            execution.fact_for(&key.path).is_some_and(|fact| {
                fact.freshness == ResourceFreshness::Fresh
                    && Some(fact.digest.as_str()) == key.revision.as_deref()
            })
        })
        .collect();
    // An explicit user mention ranks ahead of a proposal, then other
    // recent writes. A mention is not an instruction to change the file.
    if !outputs.is_empty() {
        documents.sort_by_key(|k| {
            outputs
                .iter()
                .position(|o| o.path == k.path)
                .unwrap_or(usize::MAX)
        });
    }
    documents.truncate(4);
    if documents.is_empty() && stats.projected_note_revisions.is_empty() {
        return None;
    }
    let mut observed = Vec::new();
    for window in &stats.file_body_windows {
        let Some(revision) = window.revision.as_deref() else {
            continue;
        };
        if window.complete
            && window.covers_file
            && !execution.task_wrote(&window.path, revision)
            && execution.fact_for(&window.path).is_some_and(|fact| {
                fact.freshness == ResourceFreshness::Fresh && fact.digest == revision
            })
            && !observed.contains(&window.path.as_str())
        {
            observed.push(window.path.as_str());
            if observed.len() == 4 {
                break;
            }
        }
    }
    let projected = stats
        .projected_note_revisions
        .iter()
        .filter_map(|entry| {
            let notes = &execution.task_notes;
            notes
                .get(&entry.id)
                .into_iter()
                .chain(notes.earlier_revisions(&entry.id))
                .find(|n| n.revision == entry.revision)
        })
        .take(4)
        .collect::<Vec<_>>();
    let claims = projected
        .iter()
        .map(|note| serde_json::json!({"id":note.id,"revision":note.revision,"kind":note.kind}))
        .collect::<Vec<_>>();
    let prior_inputs = turn
        .prior_user_directives
        .iter()
        .rev()
        .take(3)
        .map(|u| u.input_id)
        .collect::<Vec<_>>();
    let mut data = serde_json::json!({
        "written_in_this_task": documents,
        "other_whole_file_observations": observed,
        "model_claims": claims,
        "prior_user_inputs": prior_inputs,
        "plans_and_handoff_advice": "proposals",
    });
    if !outputs.is_empty() {
        // Report exposure, never infer semantic sufficiency or completion.
        // Only paths bound to the actual projected revision participate.
        let cited = projected
            .iter()
            .flat_map(|note| &note.evidence)
            .filter(|e| e.ok && e.tool == "fs.read")
            .filter_map(|e| e.observed_body.as_ref())
            .filter(|w| w.complete && w.covers_file)
            .map(|w| w.path.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        let visible = cited
            .iter()
            .filter(|path| {
                stats.file_body_windows.iter().any(|w| {
                    w.path == **path
                        && w.complete
                        && w.covers_file
                        && execution.fact_for(&w.path).is_some_and(|f| {
                            f.freshness == ResourceFreshness::Fresh
                                && Some(f.digest.as_str()) == w.revision.as_deref()
                        })
                })
            })
            .count();
        let used = actor
            .state
            .task_id
            .and_then(|id| actor.state.autonomous_budgets.get(&id))
            .map_or(turn.model_round, |budget| {
                turn.model_round.max(budget.decisions_used)
            });
        let room = if input.tool_schemas.is_empty() {
            0
        } else {
            actor.decision_round_limit().saturating_sub(used)
        };
        let mut progress = serde_json::json!({
            "outputs":&outputs[..outputs.len().min(4)],
            "cited_files":cited.len(),
            "current_whole_files_in_request":visible,
            "tool_rounds_including_current":room,
        });
        // Keep the leading mention and the actual remaining opportunity
        // even if there are too many paths for a full progress list.
        let base = data.to_string().len() + 16;
        for count in (1..=outputs.len().min(4)).rev() {
            if count < outputs.len() {
                progress["more_outputs"] = serde_json::json!(outputs.len() - count);
            }
            if base + progress.to_string().len() <= 1536 {
                data["handoff"] = progress;
                break;
            }
            progress["outputs"].as_array_mut()?.pop();
        }
    }
    if handoff {
        let mut groups = shared_sources(actor, turn, stats, &projected, &documents);
        if !groups.is_empty() {
            let remaining = 1536usize.saturating_sub(data.to_string().len() + 64);
            let original = groups.len();
            // Changed versions dominate the exception. Repeating
            // unchanged source lists would bury the one that moved.
            if groups.iter().any(|g| {
                matches!(
                    g["status"].as_str(),
                    Some("changed" | "changed_body_visible" | "missing")
                )
            }) {
                groups.retain(|g| g["status"] != "same");
            }
            while !groups.is_empty()
                && serde_json::to_vec(&groups).map_or(true, |s| s.len() > remaining)
            {
                groups.pop();
            }
            if !groups.is_empty() {
                data["more_shared_versions"] = serde_json::json!(original - groups.len());
                data["shared_source_versions"] = serde_json::Value::Array(groups);
            }
        }
        // Shared inputs alone say nothing about a document's other contents.
        // Attribute a new mention only when the full current input survived
        // final packing. Report the linked window separately from a tool read.
        if let Some((index, source)) = actor.handoff_reference(turn)
            && observed.contains(&source)
        {
            let w = &execution.carried_reads[index].window;
            let mut reference = serde_json::json!({
                "source":source,
                "mentions_prior_document":w.path,
                "whole_body_in_request":stats.file_body_windows.contains(w),
            });
            // An independent interpretation of the original records
            // cannot establish whether a condition in another file holds.
            if let Some(review) = packed_review
                && review.recipe_id == crate::execution::INDEPENDENT_HANDOFF
                && !review.partial
                && let Some(scope) = &review.source_windows
                && scope.iter().any(|s| {
                    s.path == source
                        && execution
                            .fact_for(source)
                            .is_some_and(|f| s.revision.as_deref() == Some(f.digest.as_str()))
                })
                && !scope.iter().any(|s| s.path == w.path)
            {
                reference["document_outside_review"] = serde_json::json!(true);
            }
            if data.to_string().len() + reference.to_string().len() + 32 <= 1536 {
                data["changed_source_reference"] = reference;
            }
        }
        // Use only spare space after all attribution, coverage and handoff
        // facts. In particular, never evict a newly relevant reference.
        if let Some(primary) = outputs.first()
            && let Some(document) = documents.iter().find(|d| d.path == primary.path)
            && let Some(row) = comparison(
                turn,
                stats,
                document,
                data["handoff"]["tool_rounds_including_current"] == 1,
            )
            && data.to_string().len() + row.to_string().len() + 16 <= 1536
        {
            data["comparison"] = row;
        }
    }
    let mut content = data.to_string();
    if content.len() > 1536 {
        // Preserve an exact, bounded version label even with many long paths.
        let first = documents.first()?;
        content =
            serde_json::json!({"written_in_this_task":[first],"additional_origins_omitted":true})
                .to_string();
        if content.len() > 1536 {
            return None;
        }
    }
    let mut message = ModelMessage::user(content);
    message.name = Some("decision_sources".into());
    Some(message)
}

#[cfg(test)]
mod tests {
    use super::opening;

    #[test]
    fn opening_is_a_literal_location_not_a_decision_classifier() {
        assert_eq!(
            opening("# Summary\n\n## Today\n**现在不能发运。** 已签。"),
            Some((4, "**现在不能发运。"))
        );
        assert_eq!(
            opening("Total is 41.5 today. More."),
            Some((1, "Total is 41.5 today."))
        );
        assert_eq!(opening("# Heading only\n"), None);
    }
}
