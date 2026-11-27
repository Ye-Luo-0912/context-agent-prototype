use std::{
    collections::HashSet,
    fs::{self, OpenOptions},
    io::Write as _,
    path::{Path, PathBuf},
    time::Instant,
};

use agent_compose::sessions::{NamedSession, SessionHistoryGapKind, SessionSearchPage};
use agent_contracts::{
    RunId, RuntimeCommitKind, RuntimeEvent, RuntimeEventEnvelope, RuntimeInputEnvelope,
};
use agent_runtime::CheckpointStore;
use agent_runtime::checkpoint::{
    RUNTIME_CHECKPOINT_VERSION, RunMetadata, RuntimeCheckpoint, TaskManagerSnapshot,
};

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    traces: PathBuf,
    checkpoint_run: RunId,
}

impl Fixture {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        let home = temp.path().join("sessions");
        fs::create_dir(&root).unwrap();
        let session = NamedSession::open(&root, &home, "history").await.unwrap();
        let state = session.state_dir();
        let traces = state.join("traces");
        fs::create_dir(&traces).unwrap();
        let checkpoint_run = RunId::new();
        let checkpoint = RuntimeCheckpoint {
            version: RUNTIME_CHECKPOINT_VERSION,
            run_metadata: RunMetadata {
                run_id: checkpoint_run,
                created_at_ms: 1,
                provider_profile_digest: String::new(),
                system_policy_pin: None,
                task_workspace_binding: None,
            },
            tasks: TaskManagerSnapshot {
                tasks: Vec::new(),
                active: None,
                completed: Vec::new(),
            },
            current_task_id: None,
            focus_revision: 0,
            last_surface_revision: 0,
            context: serde_json::json!({}),
            capabilities: Vec::new(),
            authority: None,
            snapshot_sequence: 1,
            capability_generation: 0,
            unresolved_ack_debts: Vec::new(),
            event_cover_seq: 1,
            terminal_commit: false,
        };
        CheckpointStore::new(state.join("checkpoints"))
            .write_runtime_checkpoint(&checkpoint)
            .await
            .unwrap();
        write_rows(
            &traces,
            checkpoint_run,
            1,
            [barrier(RuntimeCommitKind::RunStart)],
        );
        Self {
            _temp: temp,
            root,
            home,
            traces,
            checkpoint_run,
        }
    }

    async fn search(&self, term: &str, cursor: Option<&str>) -> SessionSearchPage {
        NamedSession::search(&self.root, &self.home, term, cursor)
            .await
            .unwrap()
    }

    async fn drain(&self, term: &str) -> Vec<SessionSearchPage> {
        let mut result = Vec::new();
        let mut next = None;
        let mut cursors = HashSet::new();
        loop {
            let page = self.search(term, next.as_deref()).await;
            next = page.next_after.clone();
            result.push(page);
            let Some(cursor) = &next else { return result };
            assert!(cursors.insert(cursor.clone()), "cursor repeated");
            assert!(cursors.len() < 100, "bounded fixture did not complete");
        }
    }
}

fn run(value: u64) -> RunId {
    format!("00000000-0000-4000-8000-{value:012x}")
        .parse()
        .unwrap()
}

fn user(text: &str) -> RuntimeEvent {
    RuntimeEvent::UserMessageAccepted {
        input: RuntimeInputEnvelope::from_preview(text),
    }
}

fn assistant(text: &str) -> RuntimeEvent {
    RuntimeEvent::AssistantMessage {
        content: text.to_owned(),
    }
}

fn barrier(kind: RuntimeCommitKind) -> RuntimeEvent {
    RuntimeEvent::RuntimeCommitBarrier {
        kind,
        checkpoint_sequence: None,
        turn: None,
    }
}

fn trace_path(directory: &Path, run: RunId) -> PathBuf {
    directory.join(format!("{run}.jsonl"))
}

fn row_bytes(run: RunId, seq: u64, event: RuntimeEvent) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(&RuntimeEventEnvelope {
        run_id: run,
        seq,
        timestamp_ms: 1,
        event,
    })
    .unwrap();
    bytes.push(b'\n');
    bytes
}

fn write_rows(
    directory: &Path,
    run: RunId,
    start: u64,
    rows: impl IntoIterator<Item = RuntimeEvent>,
) {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(trace_path(directory, run))
        .unwrap();
    let mut writer = std::io::BufWriter::new(file);
    for (index, event) in rows.into_iter().enumerate() {
        writer
            .write_all(&row_bytes(run, start + index as u64, event))
            .unwrap();
    }
    writer.flush().unwrap();
}

fn hits(page: &SessionSearchPage) -> Vec<(RunId, u64, &'static str)> {
    page.matches
        .iter()
        .flat_map(|item| item.messages.iter().map(|m| (m.run_id, m.sequence, m.role)))
        .collect()
}

fn gaps(page: &SessionSearchPage) -> Vec<(RunId, SessionHistoryGapKind)> {
    page.coverage
        .iter()
        .flat_map(|item| item.gaps.iter().map(|g| (g.run_id, g.kind)))
        .collect()
}

#[tokio::test]
async fn old_messages_and_exact_commit_boundaries_survive_paging() {
    let f = Fixture::new().await;
    for n in 1..=17 {
        write_rows(
            &f.traces,
            run(n),
            1,
            (0..5).flat_map(|_| {
                [
                    user("历史 Straße"),
                    assistant("历史 Straße"),
                    RuntimeEvent::TurnCompleted,
                ]
            }),
        );
    }
    let modern = f.checkpoint_run;
    write_rows(
        &f.traces,
        modern,
        2,
        [
            assistant("uncommitted 历史 Straße"),
            RuntimeEvent::TurnCompleted,
        ],
    );
    let pages = f.drain("历史 STRAẞE").await;
    let messages: Vec<_> = pages.iter().flat_map(hits).collect();
    assert_eq!(messages.len(), 170);
    assert_eq!(
        messages.iter().collect::<HashSet<_>>().len(),
        messages.len()
    );
    assert!(!messages.iter().any(|row| row.0 == modern));
    assert!(pages.len() > 1 && pages.last().unwrap().complete);
    let cursor = pages[0].next_after.as_deref().unwrap();
    assert!(
        NamedSession::search(&f.root, &f.home, "separate query", Some(cursor))
            .await
            .is_err()
    );
    let other = f.root.with_file_name("another-project");
    fs::create_dir(&other).unwrap();
    assert!(
        NamedSession::search(&other, &f.home, "历史 STRAẞE", Some(cursor))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn later_shards_are_reachable_and_known_deletions_remain_visible() {
    let f = Fixture::new().await;
    for n in 1..=4100 {
        let path = trace_path(&f.traces, run(n));
        fs::File::create(path).unwrap();
    }
    let last = run(4100);
    write_rows(&f.traces, last, 1, [user("deep-directory-tail")]);
    let pages = f.drain("deep-directory-tail").await;
    assert!(pages.len() > 1 && pages.last().unwrap().complete);
    assert_eq!(
        pages.iter().flat_map(hits).collect::<Vec<_>>(),
        [(last, 1, "user")]
    );
    fs::rename(trace_path(&f.traces, last), f.traces.join("removed-last")).unwrap();
    let again = f.drain("deep-directory-tail").await;
    assert!(
        again
            .iter()
            .flat_map(gaps)
            .any(|gap| gap == (last, SessionHistoryGapKind::MissingRun))
    );
    assert!(!again.last().unwrap().complete);
}

#[tokio::test]
async fn appends_resume_at_the_issued_position_and_replacements_report_loss() {
    let f = Fixture::new().await;
    let early = run(5);
    let later = run(6);
    write_rows(&f.traces, early, 1, (0..65).map(|_| user("partition-hit")));
    write_rows(&f.traces, later, 1, [user("partition-hit")]);
    let first = f.search("partition-hit", None).await;
    assert_eq!(hits(&first).len(), 64);
    let cursor = first.next_after.as_deref().unwrap();
    write_rows(&f.traces, early, 66, [user("partition-hit")]);
    let resumed = f.search("partition-hit", Some(cursor)).await;
    assert_eq!(
        hits(&resumed),
        [(early, 65, "user"), (early, 66, "user"), (later, 1, "user")]
    );
    let replaced_first = f.search("partition-hit", None).await;
    let cursor = replaced_first.next_after.as_deref().unwrap();
    let old = trace_path(&f.traces, early);
    let len = fs::metadata(&old).unwrap().len();
    fs::rename(&old, f.traces.join("previous-generation")).unwrap();
    write_rows(&f.traces, early, 1, (0..66).map(|_| user("partition-cut")));
    assert_eq!(fs::metadata(&old).unwrap().len(), len);
    let replaced = f.search("partition-hit", Some(cursor)).await;
    assert_eq!(hits(&replaced), [(later, 1, "user")]);
    assert!(gaps(&replaced).contains(&(early, SessionHistoryGapKind::SourceChanged)));
    assert!(!replaced.complete);
}

#[tokio::test]
async fn partial_append_and_corruption_do_not_mint_committed_assistant_messages() {
    let f = Fixture::new().await;
    let id = f.checkpoint_run;
    write_rows(&f.traces, id, 2, [assistant("unsafe-to-claim")]);
    let path = trace_path(&f.traces, id);
    let mut writer = OpenOptions::new().append(true).open(path).unwrap();
    let partial = row_bytes(id, 3, barrier(RuntimeCommitKind::Turn));
    writer.write_all(&partial[..partial.len() - 1]).unwrap();
    let incomplete = f.search("unsafe-to-claim", None).await;
    assert!(hits(&incomplete).is_empty() && !incomplete.complete);
    assert!(gaps(&incomplete).contains(&(id, SessionHistoryGapKind::PartialRow)));
    writer.write_all(b"\n").unwrap();
    assert_eq!(
        hits(&f.search("unsafe-to-claim", None).await),
        [(id, 2, "assistant")]
    );
    write_rows(&f.traces, id, 4, [assistant("damaged-turn")]);
    writer.write_all(b"{damaged\n").unwrap();
    write_rows(
        &f.traces,
        id,
        6,
        [barrier(RuntimeCommitKind::Turn), user("damaged-turn")],
    );
    let damaged = f.search("damaged-turn", None).await;
    assert_eq!(hits(&damaged), [(id, 7, "user")]);
    assert!(!damaged.complete);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn append_while_other_queries_scan_the_same_run() {
    let f = Fixture::new().await;
    let id = f.checkpoint_run;
    write_rows(&f.traces, id, 2, [user("live-append")]);
    let path = trace_path(&f.traces, id);
    let (first, started) = tokio::sync::oneshot::channel();
    let write = tokio::task::spawn_blocking(move || {
        let mut file = OpenOptions::new().append(true).open(path).unwrap();
        first.send(()).unwrap();
        for seq in 3..=33 {
            let row = row_bytes(id, seq, user("live-append"));
            file.write_all(&row[..row.len() - 1]).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(2));
            file.write_all(b"\n").unwrap();
        }
    });
    started.await.unwrap();
    for _ in 0..8 {
        let page = f.search("live-append", None).await;
        let seen = hits(&page);
        assert!(seen.windows(2).all(|rows| rows[1].1 == rows[0].1 + 1));
        assert!(seen.iter().all(|row| row.0 == id));
    }
    write.await.unwrap();
    let after = f.search("live-append", None).await;
    assert_eq!(hits(&after).len(), 32);
    assert!(after.complete);
}

#[tokio::test]
async fn cursor_rebuilds_its_prefix_after_disposable_index_loss() {
    let f = Fixture::new().await;
    let id = f.checkpoint_run;
    let filler = "unmatched log payload ".repeat(80);
    write_rows(
        &f.traces,
        id,
        2,
        (0..240)
            .map(|_| assistant(&filler))
            .chain(std::iter::once(barrier(RuntimeCommitKind::Turn)))
            .chain((0..65).map(|_| user("rebuild-hit"))),
    );
    let first = f.search("rebuild-hit", None).await;
    assert_eq!(hits(&first).len(), 64);
    let cursor = first.next_after.as_deref().unwrap();
    let cache = f.traces.parent().unwrap().join(".dialogue-search-v1");
    fs::rename(&cache, cache.with_file_name(".withdrawn-index")).unwrap();
    write_rows(&f.traces, id, 308, [user("rebuild-hit")]);
    let second = f.search("rebuild-hit", Some(cursor)).await;
    assert_eq!(hits(&second), [(id, 307, "user"), (id, 308, "user")]);
    assert!(second.complete);
}

#[tokio::test]
async fn warm_search_reuses_validated_chunks_and_indexes_only_the_append() {
    let f = Fixture::new().await;
    let id = f.checkpoint_run;
    let filler = "unrelated payload ".repeat(86);
    write_rows(
        &f.traces,
        id,
        2,
        (0..1300).map(|_| assistant(&filler)).chain([
            barrier(RuntimeCommitKind::Turn),
            user("searchable after a long log"),
        ]),
    );
    let first = Instant::now();
    let cold = f.search("searchable", None).await;
    let cold_ms = first.elapsed().as_millis();
    let repeated = Instant::now();
    let warm = f.search("searchable", None).await;
    let warm_ms = repeated.elapsed().as_millis();
    let cold = &cold.coverage[0];
    let warm_stats = &warm.coverage[0];
    assert_eq!(hits(&warm), [(id, 1303, "user")]);
    assert!(cold.indexed_chunks > 2 && warm_stats.reused_chunks == cold.indexed_chunks);
    assert!(warm_stats.source_bytes * 20 < cold.source_bytes);
    assert!(warm_stats.bytes * 10 < cold.bytes);
    write_rows(&f.traces, id, 1304, [user("searchable append")]);
    let appended = f.search("searchable", None).await;
    assert_eq!(hits(&appended), [(id, 1303, "user"), (id, 1304, "user")]);
    assert_eq!(appended.coverage[0].indexed_chunks, 1);
    assert_eq!(appended.coverage[0].reused_chunks, cold.indexed_chunks);
    println!(
        "history initial_ms={cold_ms} repeat_ms={warm_ms} source_bytes={} repeat_source_bytes={} repeat_index_bytes={}",
        cold.source_bytes, warm_stats.source_bytes, warm_stats.index_bytes
    );
}
