//! Task-local attribution for an already packed handoff. These are labels,
//! never a source window, a verification result, or an instruction.
use super::*;
use crate::prompt::ProtocolBodyAssemblyStats;
use agent_contracts::ResourceFreshness;

pub(super) fn project(
    turn: &ActiveTurn,
    stats: &ProtocolBodyAssemblyStats,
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
    let claims = stats
        .projected_note_revisions
        .iter()
        .filter_map(|entry| {
            let notes = &execution.task_notes;
            let note = notes
                .get(&entry.id)
                .into_iter()
                .chain(notes.earlier_revisions(&entry.id))
                .find(|n| n.revision == entry.revision)?;
            let mut claim =
                serde_json::json!({"id":note.id,"revision":note.revision,"kind":note.kind});
            if entry.status_shown {
                let (_, check) = notes.revision_assessment(note, execution.directive_revision);
                // These are dependency changes, not a verdict on the claim.
                // Distinguish a changed input that is visible again from a
                // hash-only warning. No generated file can corroborate itself.
                if !check.changed.is_empty() || !check.missing.is_empty() {
                    claim["changed_inputs"] = serde_json::Value::Array(
                        check
                            .changed
                            .iter()
                            .chain(&check.missing)
                            .take(3)
                            .map(|path| {
                                let state = if check.missing.contains(path) {
                                    "missing"
                                } else if observed.contains(&path.as_str()) {
                                    "new_version_in_request"
                                } else {
                                    "changed"
                                };
                                serde_json::json!({"path":path,"state":state})
                            })
                            .collect(),
                    );
                }
            }
            Some(claim)
        })
        .take(4)
        .collect::<Vec<_>>();
    let prior_inputs = turn
        .prior_user_directives
        .iter()
        .rev()
        .take(3)
        .map(|u| u.input_id)
        .collect::<Vec<_>>();
    let mut content = serde_json::json!({
        "written_in_this_task": documents,
        "other_whole_file_observations": observed,
        "model_claims": claims,
        "prior_user_inputs": prior_inputs,
        "plans_and_handoff_advice": {
            "origin": "model",
            "role": "proposals",
            "authority_from_being_written": "none"
        },
    })
    .to_string();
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
