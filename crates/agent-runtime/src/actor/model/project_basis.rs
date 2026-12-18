//! A description of checks already made, not an assessment of a claim.
//! Operate on the final retained tool exchange. Nothing here loads a body,
//! grants access, changes freshness, or updates the shared record.
use agent_contracts::{
    FileBodyWindow, MAX_TASK_NOTE_SOURCES, ModelMessage, NoteReplyDependency, PROJECT_MEMORY_TOOL,
    ProjectMemorySearch, ProjectMemoryStatus, ProjectMemoryView, TaskId, TaskNoteApplicability,
    TaskNoteKind, TurnFrameStep,
};
use serde_json::json;

fn basis(
    recorded: &NoteReplyDependency,
    checked: &NoteReplyDependency,
    visible: &[FileBodyWindow],
) -> Option<Vec<serde_json::Value>> {
    if recorded.note_id != checked.note_id
        || recorded.revision != checked.revision
        || !recorded.absent_paths.is_empty()
        || !checked.absent_paths.is_empty()
        || !(1..=MAX_TASK_NOTE_SOURCES).contains(&recorded.files.len())
        || recorded.files.len() != checked.files.len()
    {
        return None;
    }
    let mut rows = Vec::new();
    for (source, seen) in recorded.files.iter().zip(&checked.files) {
        if source.path != seen.path
            || source.revision != seen.revision
            || source.revision.as_deref()?.is_empty()
            || !agent_contracts::resource_path_has_exact_identity(&source.path)
        {
            return None;
        }
        // A hash match, clipped body or a partial read alone never counts.
        let full = visible.iter().any(|w| {
            w.path == source.path && w.revision == source.revision && w.complete && w.covers_file
        });
        rows.push(json!({"path":source.path, "full_matching_body_in_request":full}));
    }
    Some(rows)
}

pub(super) fn project(
    active: TaskId,
    steps: &[TurnFrameStep],
    visible: &[FileBodyWindow],
) -> Option<ModelMessage> {
    // Do not fall through a newer refusal, ambiguous page, or historical
    // lookup to an older, more convenient observation.
    let (out, facts) = steps.iter().rev().find_map(|step| match step {
        TurnFrameStep::ToolResult { output, facts, .. }
            if output.tool_name == PROJECT_MEMORY_TOOL =>
        {
            Some((output, facts.as_ref()))
        }
        _ => None,
    })?;
    if !out.ok || out.native_execution_facts().is_none() {
        return None;
    }
    let facts = facts?;
    let [recorded] = facts.note_dependencies() else {
        return None;
    };
    let [checked] = facts.note_status_dependencies()? else {
        return None;
    };
    let search: ProjectMemorySearch = serde_json::from_str(&out.model_content).ok()?;
    let [hit] = search.matches.as_slice() else {
        return None;
    };
    if !search.advisory_only
        || search.view != ProjectMemoryView::Full
        || search.truncated
        || search.matching != 1
        || search.lookahead.is_some()
        || hit.task_id == active
        || hit.kind != TaskNoteKind::Finding
        || hit.applicability != TaskNoteApplicability::SourceBound
        || hit.status != ProjectMemoryStatus::SourcesUnchanged
        || hit.note_id != recorded.note_id
        || hit.note_revision != recorded.revision
        || hit.evidence.len() != recorded.files.len()
        || !hit.evidence.iter().zip(&recorded.files).all(|(e, f)| {
            e.ok && e.tool == "fs.read"
                && e.observed_body.as_ref().is_some_and(|w| {
                    w.complete && w.covers_file && w.path == f.path && w.revision == f.revision
                })
        })
    {
        return None;
    }
    let sources = basis(recorded, checked, visible)?;
    let content = json!({
        "lookup_call":out.call_id, "note_id":hit.note_id, "revision":hit.note_revision,
        "source_versions_at_lookup":"unchanged", "claim_checked_by_runtime":false,
        "sources":sources
    })
    .to_string();
    if content.len() > 768 {
        return None;
    }
    let mut message = ModelMessage::user(content);
    message.name = Some("project_basis".into());
    Some(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dependency() -> NoteReplyDependency {
        NoteReplyDependency {
            note_id: "rule".into(),
            revision: 7,
            absent_paths: vec![],
            files: vec![FileBodyWindow {
                path: "rule.txt".into(),
                revision: Some("rev".into()),
                covers_file: true,
                complete: false,
                ..Default::default()
            }],
        }
    }

    #[test]
    fn matching_versions_do_not_establish_body_coverage() {
        let record = dependency();
        let full = FileBodyWindow {
            complete: true,
            ..record.files[0].clone()
        };
        let visible = |windows: &[FileBodyWindow]| {
            basis(&record, &record, windows).unwrap()[0]["full_matching_body_in_request"] == true
        };
        assert!(visible(std::slice::from_ref(&full)));
        assert!(!visible(&[]));
        assert!(!visible(&record.files));
        assert!(!visible(&[FileBodyWindow {
            covers_file: false,
            ..full.clone()
        }]));
        assert!(!visible(&[FileBodyWindow {
            revision: Some("other".into()),
            ..full.clone()
        }]));
        assert!(!visible(&[FileBodyWindow {
            path: "other.txt".into(),
            ..full
        }]));
    }

    #[test]
    fn missing_or_mismatched_observations_suppress_the_whole_projection() {
        let original = dependency();
        for changed in [
            NoteReplyDependency {
                revision: 6,
                ..dependency()
            },
            NoteReplyDependency {
                note_id: "other".into(),
                ..dependency()
            },
            NoteReplyDependency {
                files: vec![],
                ..dependency()
            },
            NoteReplyDependency {
                absent_paths: vec!["gone".into()],
                ..dependency()
            },
        ] {
            assert!(basis(&original, &changed, &[]).is_none());
        }
        let mut changed = dependency();
        changed.files[0].revision = Some("other".into());
        assert!(basis(&original, &changed, &[]).is_none());
    }
}
