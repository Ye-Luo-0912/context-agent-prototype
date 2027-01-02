use super::*;
use crate::execution::task_notes::reply_dependency;
use agent_contracts::{ResourceKey, RunId, TaskId, TaskNoteBasis, TaskNoteEvidence, TurnId};
use std::path::Path;

fn note(id: &str) -> TaskNote {
    let run = RunId::new();
    let turn = TurnId::new();
    let evidence = ["main.rs", "route.rs"]
        .into_iter()
        .map(|path| {
            let version = ContentDigest::sha256_bytes(path.as_bytes());
            TaskNoteEvidence {
                run_id: run,
                turn_id: turn,
                call_id: path.into(),
                tool: "fs.read".into(),
                ok: true,
                failure: None,
                summary: "file".into(),
                output_digest: version,
                artifact_ref: None,
                absent_path: None,
                verification: None,
                resources: vec![ResourceKey {
                    path: path.into(),
                    revision: Some(version.to_string()),
                }],
                observed_body: Some(FileBodyWindow {
                    path: path.into(),
                    revision: Some(version.to_string()),
                    start_line: Some(1),
                    end_line: Some(1),
                    complete: true,
                    covers_file: true,
                }),
            }
        })
        .collect();
    TaskNote {
        task_id: TaskId::new(),
        id: id.into(),
        revision: 1,
        kind: TaskNoteKind::Finding,
        text: format!("DispatchRoute {id}"),
        directive_revision: 1,
        evidence,
        basis: Some(TaskNoteBasis {
            scope: TaskNoteScope::Sources,
            plan: None,
            directive_id: None,
            directive_digest: None,
        }),
    }
}

async fn session(tmp: &Path, name: &str) -> Workspace {
    let project = tmp.join("project");
    std::fs::create_dir_all(&project).unwrap();
    let project = std::fs::canonicalize(project).unwrap();
    let key = ContentDigest::sha256_bytes(project.as_os_str().as_encoded_bytes());
    let state = tmp.join("sessions").join(key.to_string()).join(name);
    std::fs::create_dir_all(&state).unwrap();
    Workspace::open_with_state_dir(project, state)
        .await
        .unwrap()
        .with_named_project_memory(name)
        .unwrap()
}

async fn published(
    ws: &Workspace,
) -> (
    ProjectMemoryQuery,
    ProjectMemorySearch,
    Vec<NoteReplyDependency>,
) {
    let q = ProjectMemoryQuery {
        query: "DispatchRoute".into(),
        limit: 4,
        cursor: None,
        view: ProjectMemoryView::Summary,
    };
    let rows = ws.search_project_notes_page(q.clone()).await.unwrap();
    assert_eq!(rows.matching, 2);
    let mut checks = ResourceRevisionChecks::new();
    let mut deps = Vec::new();
    let matches = rows
        .matches
        .into_iter()
        .map(|c| {
            let d = reply_dependency(&c.note);
            for w in &d.files {
                checks.insert(w.path.clone(), Ok(w.revision.clone()));
            }
            deps.push(d);
            assess(c, &checks, None, q.view)
        })
        .collect();
    let page = ProjectMemorySearch {
        matches,
        view: q.view,
        page: Some(ProjectMemoryPage {
            shown: 2,
            matching: 2,
            source_current: 2,
            usable: 2,
            invalidated: 0,
            has_more: false,
        }),
        lookahead: None,
        suggested_next_call: None,
        matching: 2,
        truncated: false,
        next_cursor: None,
        advisory_only: true,
    };
    (q, page, deps)
}

#[tokio::test]
async fn publication_review_rechecks_both_public_heads_before_a_private_decision() {
    let temp = tempfile::tempdir().unwrap();
    let a = session(temp.path(), "first").await;
    let b = session(temp.path(), "second").await;
    let reader = session(temp.path(), "reader").await;
    let mut first = note("first");
    let mut second = note("second");
    second.evidence.reverse();
    a.publish_project_note(first.clone()).await.unwrap();
    b.publish_project_note(second.clone()).await.unwrap();
    let (query, page, deps) = published(&reader).await;
    let pair = Pair::from_page(query, &page, &deps).unwrap();
    assert!(pair.same_paths(&["route.rs".into(), "main.rs".into()]));
    assert!(!pair.same_paths(&["main.rs".into(), "main.rs".into()]));
    let private = note("local");
    pair.confirm(Some(&reader), &private).await.unwrap();
    assert!(pair.confirm(None, &private).await.is_err());
    let mut partial = private.clone();
    partial.evidence.pop();
    assert!(pair.confirm(Some(&reader), &partial).await.is_err());
    first.revision += 1;
    a.publish_project_note(first).await.unwrap();
    assert!(pair.confirm(Some(&reader), &private).await.is_err());
    let (query, page, deps) = published(&reader).await;
    let next = Pair::from_page(query, &page, &deps).unwrap();
    next.confirm(Some(&reader), &private).await.unwrap();
    second.revision += 1;
    b.publish_project_note(second).await.unwrap();
    assert!(next.confirm(Some(&reader), &private).await.is_err());
}

#[tokio::test]
async fn publication_review_rejects_unconfirmed_scope_missing_rows_and_ambiguous_pages() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = session(tmp.path(), "both").await;
    ws.publish_project_note(note("a")).await.unwrap();
    ws.publish_project_note(note("b")).await.unwrap();
    let (q, page, dependencies) = published(&ws).await;
    for i in 0..15 {
        let mut p = page.clone();
        let mut query = q.clone();
        let mut d = dependencies.clone();
        match i {
            0 => p.matches[1].superseded_by_revision = Some(2),
            1 => p.matches[0].coverage.unconfirmed = 1,
            2 => p.matches[1].status = ProjectMemoryStatus::EvidenceMissing,
            3 => p.matches[1].applicability = TaskNoteApplicability::OriginalTaskOnly,
            4 => p.matches[0].note_revision += 1,
            5 => d[1].files[1].covers_file = false,
            6 => d[1].files[0].start_line = None,
            7 => d[0].files[0].revision = None,
            8 => d[1].absent_paths.push("hidden".into()),
            9 => p.truncated = true,
            10 => query.cursor = Some("stale".into()),
            11 => p.page.as_mut().unwrap().has_more = true,
            12 => d[1].files[0] = d[1].files[1].clone(),
            13 => p.matches[1].memory_id = p.matches[0].memory_id,
            _ => p.matches[0].kind = TaskNoteKind::Hypothesis,
        }
        assert!(
            Pair::from_page(query, &p, &d).is_none(),
            "admitted invalid case {i}"
        );
    }
}
