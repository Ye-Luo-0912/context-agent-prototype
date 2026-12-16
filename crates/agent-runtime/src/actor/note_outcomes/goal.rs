//! Link the current user's words to named observations. No inference of
//! authorization, mandatory work, semantic correctness, or task completion.
use super::{ActiveTurn, TurnFrameStep, note_id, recent_steps};
use crate::{
    execution::task_notes::{TaskNotePriority, mentions_note_id, task_note_priority},
    prompt::ProtocolBodyAssemblyStats,
};
use agent_contracts::{ModelMessage, PROJECT_MEMORY_TOOL, ResourceFreshness, TaskProgressView};
use serde_json::{Value, json};

pub(in crate::actor) fn observed_revision(turn: &ActiveTurn, id: &str) -> Option<u64> {
    // An earlier tool in this batch may have run, but its result could not
    // have informed the model's decision to revise.
    let steps = &turn.turn_frame.steps;
    let batch = steps
        .iter()
        .rposition(|s| matches!(s, TurnFrameStep::AssistantToolCalls { .. }))?;
    let observed = shared_observation(&steps[..batch], id)?;
    if observed["receipt"] == "withdrawn" {
        return None;
    }
    observed["lookup"]["revision"]
        .as_u64()
        .or_else(|| observed["revision"].as_u64())
}

fn shared_observation(steps: &[TurnFrameStep], id: &str) -> Option<Value> {
    for (call, out) in recent_steps(steps) {
        if call.name != PROJECT_MEMORY_TOOL || !out.ok || out.native_execution_facts().is_none() {
            continue;
        }
        if call.arguments["op"] == "search" {
            if let Some(hit) = out.metadata["observed_project_notes"]
                .as_array()
                .and_then(|rows| rows.iter().find(|row| row["note_id"] == id))
            {
                return Some(json!({"lookup":hit}));
            }
        } else if note_id(call) == Some(id)
            && let Some(rev) = out.metadata["note_revision"].as_u64()
            && (call.arguments["expected_revision"] == rev
                || (call.arguments["op"] == "revise"
                    && out.metadata["replaces_revision"]
                        .as_u64()
                        .and_then(|r| r.checked_add(1))
                        == Some(rev)))
            && out.metadata["memory_id"]
                .as_str()
                .is_some_and(|x| !x.is_empty())
        {
            let action = match (
                call.arguments["op"].as_str(),
                out.metadata["state"].as_str(),
            ) {
                (Some("publish" | "revise"), Some("published")) => "published",
                (Some("withdraw"), Some("withdrawn")) => "withdrawn",
                _ => continue,
            };
            return Some(json!({"receipt":action,"revision":rev}));
        }
    }
    None
}

pub(in crate::actor) fn project(
    turn: &ActiveTurn,
    progress: &TaskProgressView,
    stats: &ProtocolBodyAssemblyStats,
    input: &agent_contracts::ModelInput,
) -> Option<ModelMessage> {
    let user = &turn.turn_frame.user_message;
    if input.turn_frame.user_message != *user || progress.task_notes.is_empty() {
        return None;
    }
    let mut rows = Vec::new();
    for row in &progress.task_notes {
        let note = &row.note;
        if !mentions_note_id(user, &note.id)
            || !stats
                .projected_note_revisions
                .iter()
                .any(|r| r.id == note.id && r.revision == note.revision)
        {
            continue;
        }
        let shared = shared_observation(&turn.turn_frame.steps, &note.id);
        let observed_revision = shared.as_ref().and_then(|v| {
            v["lookup"]["revision"]
                .as_u64()
                .or_else(|| v["revision"].as_u64())
        });
        let linked = progress
            .task_notes
            .iter()
            .filter(|other| {
                other.note.task_id == note.task_id
                    && stats
                        .projected_note_revisions
                        .iter()
                        .any(|r| r.id == other.note.id && r.revision == other.note.revision)
                    && task_note_priority(&other.note, &[note]) == TaskNotePriority::Related
            })
            .take(2)
            .map(|other| json!({"id":other.note.id,"sources":other.validity}))
            .collect::<Vec<_>>();
        let changed_bodies = row
            .changed_resources
            .iter()
            .filter(|path| {
                turn.execution.fact_for(path).is_some_and(|f| {
                    f.freshness == ResourceFreshness::Fresh
                        && stats.file_body_windows.iter().any(|w| {
                            w.path == **path
                                && w.complete
                                && w.covers_file
                                && w.revision.as_ref() == Some(&f.digest)
                        })
                })
            })
            .count();
        let mut item = json!({"id":note.id,"task_revision":note.revision,"task_sources":row.validity,
            "changed_or_missing":row.changed_resources.len(),"current_full_bodies_for_changes":changed_bodies,
            "linked_observations":linked,"last_project_observation_this_turn":shared});
        if observed_revision.is_some_and(|v| note.revision > v) {
            item["task_revision_newer_than_observed_project_revision"] = json!(true);
        }
        rows.push(item);
        if rows.len() > 2 {
            return None;
        }
    }
    if rows.is_empty() {
        return None;
    }
    // The request already has an immutable user message. Repeating an
    // imperative here can suggest a new operation on a text-only round.
    let text = json!({"named_in":"current_user_message","observations":rows,
        "text_only":input.tool_schemas.is_empty()})
    .to_string();
    if text.len() > 1280 {
        return None;
    }
    let mut msg = ModelMessage::user(text);
    msg.name = Some("goal_outcomes".into());
    Some(msg)
}
