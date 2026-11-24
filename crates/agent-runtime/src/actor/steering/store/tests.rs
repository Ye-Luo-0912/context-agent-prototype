use super::*;
use std::{fs, io::Write as _, path::Path, time::Instant};

fn row(task: TaskId, sequence: u64, state: InputDelivery) -> Record {
    Record {
        id: RuntimeInputId::new(),
        task,
        sequence,
        state,
        digest: ContentDigest::sha256_bytes(&sequence.to_le_bytes()),
        body: (state == InputDelivery::Queued).then(|| "preserve this input".into()),
        expected_revision: None,
        parent: None,
        revision: (state == InputDelivery::Applied).then_some(1),
        turn: (state == InputDelivery::Applied).then(TurnId::new),
        prepared_operation: None,
        target_closed: false,
    }
}

fn legacy_bytes(journal: AuthorityJournalId, rows: &[Record]) -> Vec<u8> {
    #[derive(Serialize)]
    struct Legacy<'a> {
        journal: AuthorityJournalId,
        checksum: ContentDigest,
        records: &'a [Record],
    }
    serde_json::to_vec(&Legacy {
        journal,
        checksum: ContentDigest::sha256_bytes(&serde_json::to_vec(&(journal, rows)).unwrap()),
        records: rows,
    })
    .unwrap()
}

fn write_legacy(dir: &Path, journal: AuthorityJournalId, rows: &[Record]) -> usize {
    let bytes = legacy_bytes(journal, rows);
    let mut temp = tempfile::NamedTempFile::new_in(dir).unwrap();
    temp.write_all(&bytes).unwrap();
    temp.as_file().sync_all().unwrap();
    agent_storage::publish_synced_file(&temp.into_temp_path(), &dir.join(LEGACY_FILE)).unwrap();
    bytes.len()
}

fn open(dir: &Path, journal: AuthorityJournalId) -> Inbox {
    Inbox::open(dir.to_owned(), journal, agent_storage::publish_synced_file).unwrap()
}

fn update(inbox: &mut Inbox, changes: Vec<Record>) {
    let disk = inbox.prepare(&changes).unwrap().unwrap().commit().unwrap();
    inbox.install(changes, Some(disk));
}

fn pages(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "page"))
        .collect();
    files.sort();
    files
}

#[test]
fn migrate_at_capacity_and_keep_live_and_terminal_receipts_across_page_rotation() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let journal = AuthorityJournalId::new();
    let task = TaskId::new();
    let mut rows: Vec<_> = (1..=8192)
        .map(|seq| row(task, seq, InputDelivery::Withdrawn))
        .collect();
    rows[0] = row(task, 1, InputDelivery::Applied);
    rows[0].prepared_operation = Some(OperationId::new());
    rows[1] = row(task, 2, InputDelivery::Paused);
    rows[2] = row(task, 3, InputDelivery::Queued);
    let size = write_legacy(dir, journal, &rows);
    assert!(size < 4 * 1024 * 1024);
    let mut inbox = open(dir, journal);
    assert_eq!(inbox.records().len(), 8192);
    assert_eq!(inbox.pending(task).unwrap().id, rows[2].id);
    assert_eq!(inbox.pause(task).unwrap().id, rows[1].id);
    let original = pages(dir);
    assert_eq!(original.len(), 64);

    for seq in 8193..=8450 {
        assert_eq!(inbox.next_sequence().unwrap(), seq);
        update(&mut inbox, vec![row(task, seq, InputDelivery::Rejected)]);
    }
    let mut long_inputs = Vec::new();
    for seq in 8451..=8458 {
        let mut queued = row(task, seq, InputDelivery::Queued);
        queued.body = Some("a".repeat(USER_INPUT_MAX_BYTES));
        long_inputs.push(queued.id);
        update(&mut inbox, vec![queued]);
    }
    assert!(
        original.iter().all(|p| p.exists()),
        "older pages were rewritten"
    );
    assert_eq!(pages(dir).len(), 67);
    let mut withdrawn = rows[2].clone();
    withdrawn.state = InputDelivery::Withdrawn;
    withdrawn.body = None;
    update(&mut inbox, vec![withdrawn.clone()]);
    assert!(!original[0].exists(), "replaced page was not reclaimed");
    drop(inbox);

    let mut reopened = open(dir, journal);
    assert_eq!(reopened.task_count(task), 8458);
    assert_eq!(reopened.next_sequence().unwrap(), 8459);
    assert_eq!(
        reopened.get(rows[2].id).unwrap().state,
        InputDelivery::Withdrawn
    );
    assert_eq!(
        reopened.get(rows[0].id).unwrap().prepared_operation,
        rows[0].prepared_operation
    );
    assert_eq!(reopened.pause(task).unwrap().id, rows[1].id);
    assert_eq!(
        reopened.get(rows[1025].id).unwrap().digest,
        rows[1025].digest
    );
    assert_eq!(reopened.for_task(task).next_back().unwrap().sequence, 8458);

    let used = || {
        pages(dir)
            .iter()
            .map(|page| fs::metadata(page).unwrap().len())
            .sum::<u64>()
    };
    let with_bodies = used();
    assert!(with_bodies > 4 * 1024 * 1024);
    let mut settled = Vec::new();
    let mut removed_bytes = 0;
    for id in &long_inputs {
        let mut next = reopened.get(*id).unwrap().clone();
        assert_eq!(next.body.as_ref().unwrap().len(), USER_INPUT_MAX_BYTES);
        let before = serde_json::to_vec(&next).unwrap().len();
        next.state = InputDelivery::Withdrawn;
        next.body = None;
        removed_bytes += before - serde_json::to_vec(&next).unwrap().len();
        settled.push(next);
    }
    update(&mut reopened, settled);
    let without_bodies = used();
    assert_eq!(with_bodies - without_bodies, removed_bytes as u64);
    assert_eq!(pages(dir).len(), 67);
    eprintln!("8,458 receipts: {with_bodies} page bytes before withdrawal, {without_bodies} after");
}

#[test]
fn interrupted_upgrade_keeps_legacy_until_the_selector_is_durable() {
    fn refuse_marker(temp: &Path, destination: &Path) -> AgentResult<()> {
        if destination
            .file_name()
            .is_some_and(|name| name == LEGACY_FILE)
        {
            return Err(storage("injected marker failure"));
        }
        agent_storage::publish_synced_file(temp, destination)
    }

    let tmp = tempfile::tempdir().unwrap();
    let journal = AuthorityJournalId::new();
    let rows = [row(TaskId::new(), 1, InputDelivery::Queued)];
    write_legacy(tmp.path(), journal, &rows);
    let before = fs::read(tmp.path().join(LEGACY_FILE)).unwrap();
    assert!(Inbox::open(tmp.path().to_owned(), journal, refuse_marker).is_err());
    assert_eq!(fs::read(tmp.path().join(LEGACY_FILE)).unwrap(), before);
    assert!(tmp.path().join(HEAD_FILE).exists());
    let resumed = open(tmp.path(), journal);
    assert_eq!(resumed.get(rows[0].id).unwrap().body, rows[0].body);
    assert_ne!(fs::read(tmp.path().join(LEGACY_FILE)).unwrap(), before);
    assert!(
        Inbox::open(
            tmp.path().to_owned(),
            AuthorityJournalId::new(),
            refuse_marker
        )
        .is_err()
    );
    fs::remove_file(tmp.path().join(HEAD_FILE)).unwrap();
    assert!(Inbox::open(tmp.path().to_owned(), journal, refuse_marker).is_err());
}

#[test]
fn selected_page_integrity_is_required_before_retirement() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let journal = AuthorityJournalId::new();
    let task = TaskId::new();
    let mut inbox = open(dir, journal);
    let queued = row(task, 1, InputDelivery::Queued);
    update(&mut inbox, vec![queued.clone()]);
    let page = pages(dir).pop().unwrap();
    let before = fs::read(&page).unwrap();
    fs::write(&page, before.repeat(2)).unwrap();
    assert!(Inbox::open(dir.to_owned(), journal, agent_storage::publish_synced_file).is_err());
    fs::remove_file(&page).unwrap();
    assert!(Inbox::open(dir.to_owned(), journal, agent_storage::publish_synced_file).is_err());
    fs::write(&page, before).unwrap();
    let reopened = open(dir, journal);
    assert_eq!(
        reopened.get(queued.id).unwrap().state,
        InputDelivery::Queued
    );
}

#[test]
#[ignore = "local storage comparison with synced files"]
fn measure_near_legacy_capacity() {
    let v1 = tempfile::tempdir().unwrap();
    let v2 = tempfile::tempdir().unwrap();
    let journal = AuthorityJournalId::new();
    let task = TaskId::new();
    let mut rows: Vec<_> = (1..=8192)
        .map(|seq| row(task, seq, InputDelivery::Applied))
        .collect();
    write_legacy(v2.path(), journal, &rows);
    let started = Instant::now();
    let mut inbox = open(v2.path(), journal);
    eprintln!(
        "migration_ms={:.2}",
        started.elapsed().as_secs_f64() * 1000.0
    );
    let mut old_ms = Vec::new();
    let mut new_ms = Vec::new();
    let mut v1_bytes = 0;
    for i in 0..20 {
        rows[i].prepared_operation = Some(OperationId::new());
        let started = Instant::now();
        if i % 2 != 0 {
            update(&mut inbox, vec![rows[i].clone()]);
            new_ms.push(started.elapsed().as_secs_f64() * 1000.0);
            let started = Instant::now();
            v1_bytes = write_legacy(v1.path(), journal, &rows.clone());
            old_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        } else {
            v1_bytes = write_legacy(v1.path(), journal, &rows.clone());
            old_ms.push(started.elapsed().as_secs_f64() * 1000.0);
            let started = Instant::now();
            update(&mut inbox, vec![rows[i].clone()]);
            new_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        }
    }
    let page_bytes = fs::metadata(&pages(v2.path())[0]).unwrap().len();
    let selector_bytes = fs::metadata(v2.path().join(HEAD_FILE)).unwrap().len();
    for (name, mut samples, bytes) in [
        ("legacy", old_ms, v1_bytes as u64),
        ("paged", new_ms, page_bytes + selector_bytes),
    ] {
        samples.sort_by(f64::total_cmp);
        eprintln!(
            "{name} n=20 bytes={bytes} p50_ms={:.2} p95_ms={:.2}",
            samples[9], samples[18]
        );
    }
    drop(inbox);
    let started = Instant::now();
    let old = fs::read(v1.path().join(LEGACY_FILE)).unwrap();
    assert_eq!(disk::load_legacy(&old, journal).unwrap().len(), 8192);
    eprintln!(
        "legacy_cold_open_ms={:.2}",
        started.elapsed().as_secs_f64() * 1000.0
    );
    let started = Instant::now();
    assert_eq!(open(v2.path(), journal).records().len(), 8192);
    eprintln!(
        "paged_cold_open_ms={:.2}",
        started.elapsed().as_secs_f64() * 1000.0
    );
}
