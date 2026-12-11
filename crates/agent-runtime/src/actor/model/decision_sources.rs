//! Task-local attribution for an already packed handoff. These are labels,
//! never a source window, a verification result, or an instruction.
use super::*;
use crate::prompt::ProtocolBodyAssemblyStats;
use agent_contracts::ResourceFreshness;

pub(super) fn project(
    actor: &RuntimeActor,
    turn: &ActiveTurn,
    stats: &ProtocolBodyAssemblyStats,
    input: &ModelInput,
) -> Option<ModelMessage> {
    let execution = &turn.execution;
    let documents: Vec<_> = execution
        .task_written_versions
        .iter()
        .filter(|key| {
            execution.fact_for(&key.path).is_some_and(|fact| {
                fact.freshness == ResourceFreshness::Fresh
                    && Some(fact.digest.as_str()) == key.revision.as_deref()
            })
        })
        .take(4)
        .collect();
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
    if actor.services.independent_handoff
        && actor.autonomous_enabled()
        && execution.directive_revision > 1
        && !documents.is_empty()
    {
        let outputs = actor.handoff_outputs(turn, stats);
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
            let progress = serde_json::json!({
                "outputs":outputs,
                "cited_files":cited.len(),
                "current_whole_files_in_request":visible,
                "tool_rounds_including_current":room,
            });
            // Prefer the existing version labels if the additional facts
            // would push the whole observation out of its fixed byte budget.
            if data.to_string().len() + progress.to_string().len() + 16 <= 1536 {
                data["handoff"] = progress;
            }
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
