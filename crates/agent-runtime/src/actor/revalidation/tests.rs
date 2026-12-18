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
        let mut listing = state.task_notes.listing_snapshot(Some("finding"), None);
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
    let mut listing = state.task_notes.listing_snapshot(Some("group-0"), None);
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
    let message = crate::prompt::task_notes_message(Some(&progress), query, None, &[], None)
        .unwrap()
        .message;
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
    let candidates = carried_read_candidates(&state, &["ready.txt".into()]);
    let RevalidatedResources {
        execution,
        bodies,
        file_queries_timed_out,
        ..
    } = revalidate_round(
        state,
        &oracle,
        "continue",
        &[],
        &[],
        deadline,
        Some(CarriedReadDemand {
            workspace: &oracle.workspace,
            candidates,
            retrying: Vec::new(),
            comparison_only: false,
        }),
    )
    .await
    .unwrap();
    assert!(!file_queries_timed_out);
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
async fn blocked_file_lookup_preserves_completed_checks_and_matching_sealed_body() {
    let dir = tempfile::tempdir().unwrap();
    let oracle = CountingOracle {
        workspace: agent_workspace::Workspace::open(dir.path()).await.unwrap(),
        calls: Mutex::new(Vec::new()),
        blocked_path: Some("blocked.txt"),
    };
    let run_id = RunId::new();
    let task_id = TaskId::new();
    let body = "previously verified text";
    let original = ContentDigest::sha256_bytes(body.as_bytes()).to_string();
    let edited = "externally edited text";
    let edited_digest = ContentDigest::sha256_bytes(edited.as_bytes()).to_string();
    let mut state = ExecutionState::default();
    let paths = ["blocked.txt", "ready.txt", "changed.txt", "missing.txt"];
    for path in paths {
        std::fs::write(dir.path().join(path), body).unwrap();
        install_carried_artifact(&mut state, &oracle.workspace, run_id, path, body).await;
        state.checked_files.last_mut().unwrap().freshness = ResourceFreshness::NeedsRevalidation;
        state.task_notes.install(note(
            task_id,
            path.trim_end_matches(".txt"),
            vec![ResourceKey {
                path: path.into(),
                revision: Some(original.clone()),
            }],
        ));
    }
    let ready_window = state.carried_reads[1].window.clone();
    std::fs::write(dir.path().join("changed.txt"), edited).unwrap();
    std::fs::remove_file(dir.path().join("missing.txt")).unwrap();

    let relevant = paths.map(str::to_owned);
    let candidates = carried_read_candidates(&state, &relevant);
    let RevalidatedResources {
        execution,
        bodies,
        file_queries_timed_out,
        ..
    } = revalidate_round(
        state,
        &oracle,
        "Review blocked.txt, ready.txt, changed.txt and missing.txt",
        &[],
        &[],
        Instant::now() + Duration::from_secs(1),
        Some(CarriedReadDemand {
            workspace: &oracle.workspace,
            candidates,
            retrying: Vec::new(),
            comparison_only: false,
        }),
    )
    .await
    .expect("one timed-out path must not discard completed checks");

    assert!(file_queries_timed_out);
    for (path, freshness, digest) in [
        (
            "blocked.txt",
            ResourceFreshness::NeedsRevalidation,
            &original,
        ),
        ("ready.txt", ResourceFreshness::Fresh, &original),
        ("changed.txt", ResourceFreshness::Fresh, &edited_digest),
        ("missing.txt", ResourceFreshness::Missing, &original),
    ] {
        let fact = execution.fact_for(path).unwrap();
        assert_eq!(fact.freshness, freshness, "{path}");
        assert_eq!(&fact.digest, digest, "{path}");
    }
    assert_eq!(bodies, [(ready_window, body.into())]);
    let views = execution.task_notes.views(0);
    for (id, validity) in [
        ("blocked", TaskNoteValidity::NeedsRevalidation),
        ("ready", TaskNoteValidity::SourcesUnchanged),
        ("changed", TaskNoteValidity::SourceChanged),
        ("missing", TaskNoteValidity::SourceMissing),
    ] {
        let view = views.iter().find(|view| view.note.id == id).unwrap();
        assert_eq!(view.validity, validity, "{id}");
    }
    let mut calls = oracle.calls.into_inner().unwrap();
    calls.sort_unstable();
    assert_eq!(
        calls,
        ["blocked.txt", "changed.txt", "missing.txt", "ready.txt"]
    );
}

#[tokio::test]
async fn expired_file_check_budget_leaves_facts_pending_without_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let oracle = CountingOracle {
        workspace: agent_workspace::Workspace::open(dir.path()).await.unwrap(),
        calls: Mutex::new(Vec::new()),
        blocked_path: None,
    };
    let path = "ready.txt";
    std::fs::write(dir.path().join(path), b"edited").unwrap();
    let original = ContentDigest::sha256_bytes(b"original").to_string();
    let mut state = ExecutionState::default();
    state.checked_files.push(ResourceFact {
        path: path.into(),
        digest: original.clone(),
        freshness: ResourceFreshness::NeedsRevalidation,
        turn: 1,
        provenance: ResourceProvenance::Read,
        kind: ResourceFactKind::FileBody,
    });

    let result = revalidate_round(
        state,
        &oracle,
        "Continue reviewing ready.txt",
        &[],
        &[],
        Instant::now() - Duration::from_millis(1),
        None,
    )
    .await
    .unwrap();
    assert!(result.file_queries_timed_out);
    assert!(result.bodies.is_empty());
    let fact = result.execution.fact_for(path).unwrap();
    assert_eq!(fact.freshness, ResourceFreshness::NeedsRevalidation);
    assert_eq!(fact.digest, original);
    assert!(oracle.calls.into_inner().unwrap().is_empty());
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

#[tokio::test]
async fn bounded_file_lookups_give_a_healthy_fifth_file_a_slot() {
    struct Oracle;
    #[async_trait::async_trait]
    impl ResourceVersionOracle for Oracle {
        async fn revision(&self, path: &str) -> AgentResult<Option<String>> {
            if path == "healthy.txt" {
                return Ok(Some("digest".into()));
            }
            std::future::pending().await
        }
    }
    let paths = ["a.txt", "b.txt", "c.txt", "d.txt", "healthy.txt"];
    let state = ExecutionState {
        checked_files: paths
            .into_iter()
            .map(|path| ResourceFact {
                path: path.into(),
                digest: "digest".into(),
                freshness: ResourceFreshness::NeedsRevalidation,
                turn: 1,
                provenance: ResourceProvenance::Read,
                kind: ResourceFactKind::FileBody,
            })
            .collect(),
        ..Default::default()
    };
    let result = revalidate_round(
        state,
        &Oracle,
        &paths.join(" "),
        &[],
        &[],
        Instant::now() + Duration::from_millis(180),
        None,
    )
    .await
    .unwrap();
    assert!(result.file_queries_timed_out);
    assert_eq!(
        result.execution.fact_for("healthy.txt").unwrap().freshness,
        ResourceFreshness::Fresh,
    );
    for path in &paths[..4] {
        assert_eq!(
            result.execution.fact_for(path).unwrap().freshness,
            ResourceFreshness::NeedsRevalidation,
        );
    }
}

#[tokio::test]
async fn admitted_tail_leaves_slow_lookup_the_rest_of_the_round() {
    struct Oracle(tokio::sync::Notify);
    #[async_trait::async_trait]
    impl ResourceVersionOracle for Oracle {
        async fn revision(&self, path: &str) -> AgentResult<Option<String>> {
            match path {
                "slow.txt" => {
                    self.0.notified().await;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                "tail.txt" => self.0.notify_one(),
                _ => {}
            }
            Ok(Some("digest".into()))
        }
    }
    let query = "slow.txt b.txt c.txt d.txt tail.txt";
    let state = ExecutionState {
        checked_files: query
            .split_ascii_whitespace()
            .map(|path| ResourceFact {
                path: path.into(),
                digest: "digest".into(),
                freshness: ResourceFreshness::NeedsRevalidation,
                turn: 1,
                provenance: ResourceProvenance::Read,
                kind: ResourceFactKind::FileBody,
            })
            .collect(),
        ..Default::default()
    };
    let oracle = Oracle(tokio::sync::Notify::new());
    let result = revalidate_round(
        state,
        &oracle,
        query,
        &[],
        &[],
        Instant::now() + Duration::from_millis(450),
        None,
    )
    .await
    .unwrap();
    assert!(!result.file_queries_timed_out);
    assert!(
        result
            .execution
            .checked_files
            .iter()
            .all(|f| f.freshness == ResourceFreshness::Fresh)
    );
}

#[tokio::test]
async fn verification_scopes_finish_independently_without_duplicate_blocked_scans() {
    use agent_contracts::VerificationSourceScope::{CtestBuild, Project};
    use std::sync::{
        Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    let directory = tempfile::tempdir().unwrap();
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let blocked_calls = Arc::new(AtomicUsize::new(0));
    let healthy_calls = Arc::new(AtomicUsize::new(0));
    let scopes = std::collections::HashSet::from([Project, CtestBuild]);
    let project_digest = ContentDigest::sha256_bytes(b"project");
    let build_digest = ContentDigest::sha256_bytes(b"build");
    let read = {
        let gate = gate.clone();
        let blocked_calls = blocked_calls.clone();
        let healthy_calls = healthy_calls.clone();
        move |_: &std::path::Path, scope| {
            if scope == CtestBuild {
                blocked_calls.fetch_add(1, Ordering::SeqCst);
                let released = gate.0.lock().unwrap();
                drop(gate.1.wait_while(released, |released| !*released).unwrap());
                Ok(build_digest)
            } else {
                healthy_calls.fetch_add(1, Ordering::SeqCst);
                Ok(project_digest)
            }
        }
    };
    let mut rounds = Vec::new();
    for _ in 0..2 {
        rounds.push(
            scan_recipe_sources_with(
                Some(directory.path()),
                scopes.clone(),
                Instant::now() + Duration::from_millis(250),
                RecipeScanWait::ReturnPending,
                read.clone(),
            )
            .await
            .into_iter()
            .collect::<std::collections::HashMap<_, _>>(),
        );
    }
    let started_before_release = blocked_calls.load(Ordering::SeqCst);
    {
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
    }
    assert_eq!(started_before_release, 1);
    assert_eq!(healthy_calls.load(Ordering::SeqCst), 2);
    for round in &rounds {
        assert_eq!(round[&Project], Some(project_digest));
        assert_eq!(round[&CtestBuild], None);
    }

    let released = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let round = scan_recipe_sources_with(
                Some(directory.path()),
                [CtestBuild].into(),
                Instant::now() + Duration::from_millis(200),
                RecipeScanWait::ReturnPending,
                read.clone(),
            )
            .await;
            if round[0].1.is_some() {
                break round[0].1;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(released, Some(build_digest));
    assert_eq!(blocked_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn reply_scan_waits_for_busy_scope_then_confirms_its_own_inputs() {
    use agent_contracts::VerificationSourceScope::Project;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().to_owned();
    let source = path.join("probe.py");
    std::fs::write(&source, b"old").unwrap();
    let (first_read, first_ready) = tokio::sync::oneshot::channel();
    let (release_first, keep_first_busy) = tokio::sync::oneshot::channel();
    let started = Arc::new(std::sync::Mutex::new(Some((first_read, keep_first_busy))));
    let read = move |root: &std::path::Path, _| {
        let digest = ContentDigest::sha256_bytes(&std::fs::read(root.join("probe.py")).unwrap());
        let first = started.lock().unwrap().take();
        if let Some((observed, wait)) = first {
            let _ = observed.send(());
            let _ = wait.blocking_recv();
        }
        Ok(digest)
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    let first = tokio::spawn({
        let path = path.clone();
        let read = read.clone();
        async move {
            scan_recipe_sources_with(
                Some(&path),
                [Project].into(),
                deadline,
                RecipeScanWait::ReturnPending,
                read,
            )
            .await
        }
    });
    first_ready.await.unwrap();
    std::fs::write(&source, b"new").unwrap();
    let reply = scan_recipe_sources_with(
        Some(&path),
        [Project].into(),
        deadline,
        RecipeScanWait::UntilDeadline,
        read,
    );
    tokio::pin!(reply);
    let was_waiting = futures_util::poll!(&mut reply).is_pending();
    release_first.send(()).unwrap();
    assert!(was_waiting);
    assert_eq!(
        first.await.unwrap()[0].1,
        Some(ContentDigest::sha256_bytes(b"old"))
    );
    assert_eq!(reply.await[0].1, Some(ContentDigest::sha256_bytes(b"new")));
}

#[tokio::test]
async fn concurrent_sessions_wait_for_in_flight_scope_scan_and_get_fresh_digest() {
    use agent_contracts::VerificationSourceScope::Project;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let directory = tempfile::tempdir().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicUsize::new(0));
    let peak_active = Arc::new(AtomicUsize::new(0));
    let first_entered = Arc::new(tokio::sync::Notify::new());
    let release_first = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));

    let d1 = ContentDigest::sha256_bytes(b"scan-v1");
    let d2 = ContentDigest::sha256_bytes(b"scan-v2");
    let read = {
        let calls = calls.clone();
        let active = active.clone();
        let peak_active = peak_active.clone();
        let first_entered = first_entered.clone();
        let release_first = release_first.clone();
        move |_: &std::path::Path, _scope| {
            let now_active = active.fetch_add(1, Ordering::SeqCst) + 1;
            peak_active.fetch_max(now_active, Ordering::SeqCst);
            let seq = calls.fetch_add(1, Ordering::SeqCst);
            if seq == 0 {
                first_entered.notify_one();
                let guard = release_first.0.lock().unwrap();
                drop(release_first.1.wait_while(guard, |done| !*done).unwrap());
            }
            active.fetch_sub(1, Ordering::SeqCst);
            Ok(if seq == 0 { d1 } else { d2 })
        }
    };

    let path_a = directory.path().to_path_buf();
    let path_b = directory.path().to_path_buf();
    let read_a = read.clone();
    let read_b = read.clone();
    let scan_a = tokio::spawn(async move {
        scan_recipe_sources_with(
            Some(path_a.as_path()),
            [Project].into(),
            Instant::now() + Duration::from_secs(2),
            RecipeScanWait::UntilDeadline,
            read_a,
        )
        .await
    });
    first_entered.notified().await;

    // Session B starts scanning the exact same workspace & scope while Session A
    // is still in flight. It must wait within its deadline rather than failing
    // immediately with None, and then run its own fresh scan without borrowing A's digest.
    let scan_b = tokio::spawn(async move {
        scan_recipe_sources_with(
            Some(path_b.as_path()),
            [Project].into(),
            Instant::now() + Duration::from_secs(2),
            RecipeScanWait::UntilDeadline,
            read_b,
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "concurrent caller must serialize behind the active scan instead of spawning a duplicate worker"
    );
    {
        *release_first.0.lock().unwrap() = true;
        release_first.1.notify_all();
    }

    let res_a = scan_a.await.unwrap();
    let res_b = scan_b.await.unwrap();
    assert_eq!(res_a, vec![(Project, Some(d1))]);
    assert_eq!(res_b, vec![(Project, Some(d2))]);
    assert_eq!(peak_active.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
