use super::*;
use crate::execution::{ResourceFact, ResourceFactKind, ResourceProvenance};
use agent_contracts::{
    ContentDigest, ResourceFreshness, ResourceKey, TaskNote, TaskNoteEvidence, TaskNoteKind,
    TaskNoteValidity,
};
use std::sync::Mutex;

struct CountingOracle {
    workspace: agent_workspace::Workspace,
    calls: Mutex<Vec<String>>,
    blocked_path: Option<&'static str>,
}

#[async_trait::async_trait]
impl ResourceVersionOracle for CountingOracle {
    async fn revision(&self, path: &str) -> AgentResult<Option<String>> {
        self.calls.lock().unwrap().push(path.to_owned());
        if self.blocked_path == Some(path) {
            std::future::pending::<()>().await;
        }
        self.workspace.resource_revision(path).await
    }
}

fn note(task_id: TaskId, id: &str, resources: Vec<ResourceKey>) -> TaskNote {
    TaskNote {
        task_id,
        id: id.into(),
        revision: 1,
        kind: TaskNoteKind::Finding,
        text: "Previously observed sources".into(),
        directive_revision: 0,
        basis: None,
        evidence: vec![TaskNoteEvidence {
            run_id: RunId::new(),
            turn_id: TurnId::new(),
            call_id: id.into(),
            tool: "fs.read".into(),
            ok: true,
            failure: None,
            summary: "read sources".into(),
            output_digest: ContentDigest::sha256_bytes(b"fixture observation"),
            artifact_ref: None,
            resources,
            absent_path: None,
            observed_body: None,
            verification: None,
        }],
    }
}

#[tokio::test]
async fn revalidation_checks_shared_execution_and_note_paths_once_per_round() {
    let dir = tempfile::tempdir().unwrap();
    let oracle = CountingOracle {
        workspace: agent_workspace::Workspace::open(dir.path()).await.unwrap(),
        calls: Mutex::new(Vec::new()),
        blocked_path: None,
    };
    let mut state = ExecutionState::default();
    let task_id = TaskId::new();
    let paths = ["changed.txt", "missing.txt", "unchanged.txt"];
    let original = ContentDigest::sha256_bytes(b"original").to_string();
    for path in paths {
        std::fs::write(dir.path().join(path), b"original").unwrap();
        state.checked_files.push(ResourceFact {
            path: path.into(),
            digest: original.clone(),
            freshness: ResourceFreshness::NeedsRevalidation,
            turn: 1,
            provenance: ResourceProvenance::Read,
            kind: ResourceFactKind::FileBody,
        });
        state.task_notes.install(note(
            task_id,
            path.trim_end_matches(".txt"),
            vec![ResourceKey {
                path: path.into(),
                revision: Some(original.clone()),
            }],
        ));
    }
    std::fs::write(dir.path().join("changed.txt"), b"modified").unwrap();
    std::fs::remove_file(dir.path().join("missing.txt")).unwrap();

    let state = revalidate_round(
        state,
        &oracle,
        "review sources",
        &[],
        Instant::now() + REVALIDATION_TIMEOUT,
        None,
    )
    .await
    .unwrap()
    .execution;
    let mut calls = std::mem::take(&mut *oracle.calls.lock().unwrap());
    calls.sort_unstable();
    eprintln!("resource revision queries for three shared paths: {calls:?}");
    assert_eq!(calls, paths);
    assert_ne!(state.fact_for("changed.txt").unwrap().digest, original);
    assert_eq!(
        state.fact_for("missing.txt").unwrap().freshness,
        ResourceFreshness::Missing
    );
    let views = state.task_notes.views(0);
    assert_eq!(views[0].validity, TaskNoteValidity::SourcesUnchanged);
    assert_eq!(views[1].validity, TaskNoteValidity::SourceMissing);
    assert_eq!(views[2].validity, TaskNoteValidity::SourceChanged);

    // Freshness comes from the next round's bytes even if the execution
    // fact that overlapped with this note was already revalidated.
    std::fs::write(dir.path().join("unchanged.txt"), b"external edit").unwrap();
    let state = revalidate_round(
        state,
        &oracle,
        "continue",
        &[],
        Instant::now() + REVALIDATION_TIMEOUT,
        None,
    )
    .await
    .unwrap()
    .execution;
    let mut calls = oracle.calls.into_inner().unwrap();
    calls.sort_unstable();
    assert_eq!(calls, paths);
    assert_eq!(
        state.task_notes.views(0)[0].validity,
        TaskNoteValidity::SourceChanged
    );
}

#[tokio::test]
async fn focused_note_lookup_rechecks_sources_after_the_model_request() {
    let dir = tempfile::tempdir().unwrap();
    let oracle = CountingOracle {
        workspace: agent_workspace::Workspace::open(dir.path()).await.unwrap(),
        calls: Mutex::new(Vec::new()),
        blocked_path: None,
    };
    let path = "source.rs";
    std::fs::write(dir.path().join(path), b"original").unwrap();
    let mut state = ExecutionState::default();
    state.task_notes.install(note(
        TaskId::new(),
        "finding",
        vec![ResourceKey {
            path: path.into(),
            revision: Some(ContentDigest::sha256_bytes(b"original").to_string()),
        }],
    ));
    let state = revalidate_round(
        state,
        &oracle,
        "review finding",
        &[],
        Instant::now() + REVALIDATION_TIMEOUT,
        None,
    )
    .await
    .unwrap()
    .execution;
    assert_eq!(
        state.task_notes.views(0)[0].validity,
        TaskNoteValidity::SourcesUnchanged
    );

    // A second session edits the source after the request went to the model.
    let lookup = async |deadline| {
        let mut listing = state.task_notes.listing_snapshot(Some("finding"));
        listing
            .check_sources(&oracle, Default::default(), "", 0, deadline)
            .await;
        listing.views(0)[0].validity
    };
    std::fs::write(dir.path().join(path), b"modified").unwrap();
    assert_eq!(
        lookup(Instant::now() + REVALIDATION_TIMEOUT).await,
        TaskNoteValidity::SourceChanged
    );
    std::fs::remove_file(dir.path().join(path)).unwrap();
    assert_eq!(
        lookup(Instant::now() + REVALIDATION_TIMEOUT).await,
        TaskNoteValidity::SourceMissing
    );
    assert_eq!(
        lookup(Instant::now()).await,
        TaskNoteValidity::NeedsRevalidation
    );
    assert_eq!(oracle.calls.into_inner().unwrap(), [path, path, path]);
}

#[tokio::test]
async fn note_source_budget_prioritizes_recent_notes_and_allows_a_focused_lookup() {
    let dir = tempfile::tempdir().unwrap();
    let oracle = CountingOracle {
        workspace: agent_workspace::Workspace::open(dir.path()).await.unwrap(),
        calls: Mutex::new(Vec::new()),
        blocked_path: None,
    };
    let mut state = ExecutionState::default();
    let task_id = TaskId::new();
    let original = ContentDigest::sha256_bytes(b"original").to_string();
    for group in 0..5 {
        let resources = (0..8)
            .map(|index| {
                let path = format!("group-{group}-{index}.txt");
                std::fs::write(dir.path().join(&path), b"original").unwrap();
                ResourceKey {
                    path,
                    revision: Some(original.clone()),
                }
            })
            .collect();
        state
            .task_notes
            .install(note(task_id, &format!("group-{group}"), resources));
    }

    let state = revalidate_round(
        state,
        &oracle,
        "continue",
        &[],
        Instant::now() + REVALIDATION_TIMEOUT,
        None,
    )
    .await
    .unwrap()
    .execution;
    let calls = std::mem::take(&mut *oracle.calls.lock().unwrap());
    assert_eq!(calls.len(), 32, "automatic note lookups are bounded");
    assert!(calls.iter().all(|path| !path.starts_with("group-0-")));
    let notes = state.task_notes.views(0);
    assert!(
        notes[..4]
            .iter()
            .all(|row| row.validity == TaskNoteValidity::SourcesUnchanged)
    );
    assert_eq!(notes[4].validity, TaskNoteValidity::NeedsRevalidation);

    std::fs::write(dir.path().join("group-0-3.txt"), b"updated").unwrap();
    let mut listing = state.task_notes.listing_snapshot(Some("group-0"));
    listing
        .check_sources(
            &oracle,
            Default::default(),
            "",
            0,
            Instant::now() + REVALIDATION_TIMEOUT,
        )
        .await;
    let calls = oracle.calls.into_inner().unwrap();
    assert_eq!(calls.len(), 8);
    assert!(calls.iter().all(|path| path.starts_with("group-0-")));
    let views = listing.views(0);
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].validity, TaskNoteValidity::SourceChanged);
    assert_eq!(views[0].changed_resources, ["group-0-3.txt"]);
    assert_eq!(
        state.task_notes.views(0)[4].validity,
        TaskNoteValidity::NeedsRevalidation
    );
}

#[tokio::test]
async fn request_projection_keeps_the_relevant_older_note_after_source_changes() {
    let dir = tempfile::tempdir().unwrap();
    let oracle = CountingOracle {
        workspace: agent_workspace::Workspace::open(dir.path()).await.unwrap(),
        calls: Mutex::new(Vec::new()),
        blocked_path: None,
    };
    let mut state = ExecutionState::default();
    let task_id = TaskId::new();
    let original = ContentDigest::sha256_bytes(b"original").to_string();
    for group in 0..5 {
        let resources = (0..8)
            .map(|index| {
                let path = format!("group-{group}-{index}.txt");
                let body: &[u8] = if group == 0 { b"original" } else { b"modified" };
                std::fs::write(dir.path().join(&path), body).unwrap();
                ResourceKey {
                    path,
                    revision: Some(original.clone()),
                }
            })
            .collect();
        state
            .task_notes
            .install(note(task_id, &format!("group-{group}"), resources));
    }
    let query = "Continue using the finding from group-0-3.txt";
    let state = revalidate_round(
        state,
        &oracle,
        query,
        &[],
        Instant::now() + REVALIDATION_TIMEOUT,
        None,
    )
    .await
    .unwrap()
    .execution;
    let progress = agent_contracts::TaskProgressView {
        task_notes: state.task_notes.views(0),
        ..Default::default()
    };
    let message = crate::prompt::task_notes_message(Some(&progress), query).unwrap();
    let body: serde_json::Value = serde_json::from_str(&message.content).unwrap();
    assert_eq!(body["task_notes"][0]["id"], "group-0");
    assert_eq!(
        body["task_notes"][0]["source_validity"],
        "sources_unchanged"
    );
    assert_eq!(body["omitted"], 1);
    assert_eq!(oracle.calls.into_inner().unwrap().len(), 32);
}

#[tokio::test]
async fn pending_advisory_check_keeps_completed_execution_revalidation() {
    let dir = tempfile::tempdir().unwrap();
    let oracle = CountingOracle {
        workspace: agent_workspace::Workspace::open(dir.path()).await.unwrap(),
        calls: Mutex::new(Vec::new()),
        blocked_path: Some("slow.txt"),
    };
    std::fs::write(dir.path().join("ready.txt"), b"original").unwrap();
    let original = ContentDigest::sha256_bytes(b"original").to_string();
    let task_id = TaskId::new();
    let mut state = ExecutionState::default();
    let window = FileBodyWindow {
        path: "ready.txt".into(),
        revision: Some(original.clone()),
        start_line: Some(1),
        end_line: Some(1),
        covers_file: true,
        complete: true,
    };
    let artifact_ref = oracle
        .workspace
        .write_artifact(RunId::new(), CARRIED_READ_OWNER, "txt", b"original")
        .await
        .unwrap();
    state.carried_reads.push(CarriedReadBody {
        window: window.clone(),
        artifact_ref,
    });
    state.checked_files.push(ResourceFact {
        path: "ready.txt".into(),
        digest: original.clone(),
        freshness: ResourceFreshness::NeedsRevalidation,
        turn: 1,
        provenance: ResourceProvenance::Read,
        kind: ResourceFactKind::FileBody,
    });
    for id in ["ready", "slow"] {
        state.task_notes.install(note(
            task_id,
            id,
            vec![ResourceKey {
                path: format!("{id}.txt"),
                revision: Some(original.clone()),
            }],
        ));
    }
    let deadline = Instant::now() + Duration::from_millis(250);
    let RevalidatedResources { execution, bodies } = revalidate_round(
        state,
        &oracle,
        "continue",
        &[],
        deadline,
        Some((&oracle.workspace, &["ready.txt".into()])),
    )
    .await
    .unwrap();
    assert_eq!(bodies, [(window, "original".into())]);
    assert_eq!(
        oracle.calls.into_inner().unwrap(),
        ["ready.txt", "slow.txt"]
    );
    assert_eq!(
        execution.fact_for("ready.txt").unwrap().freshness,
        ResourceFreshness::Fresh
    );
    let views = execution.task_notes.views(0);
    assert_eq!(views[0].validity, TaskNoteValidity::NeedsRevalidation);
    assert_eq!(views[1].validity, TaskNoteValidity::SourcesUnchanged);
}

#[tokio::test]
async fn blocked_newest_seal_keeps_fresh_sibling_and_rejects_corrupt_body() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = agent_workspace::Workspace::open(dir.path()).await.unwrap();
    let run_id = RunId::new();
    let mut state = ExecutionState::default();
    let mut relevant = Vec::new();
    for (path, body) in [
        ("blocked.txt", "blocked load"),
        ("corrupt.txt", "original body"),
        ("ready.txt", "verified body"),
        ("changed.txt", "previous version"),
    ] {
        install_carried_artifact(&mut state, &workspace, run_id, path, body).await;
        if path == "corrupt.txt" {
            let reference = &state.carried_reads.last().unwrap().artifact_ref;
            let relative = workspace
                .artifact_relative_path_for_run(reference, run_id)
                .unwrap();
            tokio::fs::write(workspace.root().join(relative), b"tampered body")
                .await
                .unwrap();
        }
        if path == "changed.txt" {
            state.checked_files.last_mut().unwrap().digest =
                ContentDigest::sha256_bytes(b"new version").to_string();
        }
        relevant.push(path.into());
    }
    let mut started = Vec::new();
    let bodies = load_read_windows(
        &state,
        &relevant,
        Instant::now() + Duration::from_millis(500),
        |read, max_bytes| {
            started.push(read.window.path.clone());
            let workspace = &workspace;
            async move {
                if read.window.path == "blocked.txt" {
                    return std::future::pending().await;
                }
                retained_read_body(workspace, read, max_bytes).await
            }
        },
    )
    .await;

    assert_eq!(started, ["blocked.txt", "corrupt.txt", "ready.txt"]);
    assert_eq!(
        bodies,
        [(
            state.carried_reads[2].window.clone(),
            "verified body".into()
        )]
    );
}

#[tokio::test]
async fn carried_artifact_completion_order_keeps_original_priority_and_byte_cap() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = agent_workspace::Workspace::open(dir.path()).await.unwrap();
    let run_id = RunId::new();
    let mut state = ExecutionState::default();
    let mut relevant = Vec::new();
    for (path, letter) in [
        ("newest.txt", "a"),
        ("middle.txt", "b"),
        ("oldest.txt", "c"),
    ] {
        install_carried_artifact(
            &mut state,
            &workspace,
            run_id,
            path,
            &letter.repeat(MAX_PROTOCOL_BODY_BYTES),
        )
        .await;
        relevant.push(path.into());
    }
    let oldest_opened = tokio::sync::Notify::new();
    let bodies = load_read_windows(
        &state,
        &relevant,
        Instant::now() + Duration::from_secs(1),
        |read, max_bytes| {
            let workspace = &workspace;
            let oldest_opened = &oldest_opened;
            async move {
                let path = read.window.path.as_str();
                if path == "newest.txt" {
                    oldest_opened.notified().await;
                }
                let body = retained_read_body(workspace, read, max_bytes).await;
                if path == "oldest.txt" {
                    oldest_opened.notify_one();
                }
                body
            }
        },
    )
    .await;

    assert_eq!(
        bodies
            .iter()
            .map(|(window, _)| window.path.as_str())
            .collect::<Vec<_>>(),
        ["newest.txt", "middle.txt"]
    );
    assert_eq!(
        bodies.iter().map(|(_, body)| body.len()).sum::<usize>(),
        MAX_PROTOCOL_BODY_TOTAL_BYTES
    );
}

async fn install_carried_artifact(
    state: &mut ExecutionState,
    workspace: &agent_workspace::Workspace,
    run_id: RunId,
    path: &str,
    body: &str,
) {
    let digest = ContentDigest::sha256_bytes(body.as_bytes()).to_string();
    let artifact_ref = workspace
        .write_artifact(run_id, CARRIED_READ_OWNER, "txt", body.as_bytes())
        .await
        .unwrap();
    state.checked_files.push(ResourceFact {
        path: path.into(),
        digest: digest.clone(),
        freshness: ResourceFreshness::Fresh,
        turn: 1,
        provenance: ResourceProvenance::Read,
        kind: ResourceFactKind::FileBody,
    });
    state.carried_reads.push(CarriedReadBody {
        window: FileBodyWindow {
            path: path.into(),
            revision: Some(digest),
            start_line: Some(1),
            end_line: Some(1),
            covers_file: true,
            complete: true,
        },
        artifact_ref,
    });
}
