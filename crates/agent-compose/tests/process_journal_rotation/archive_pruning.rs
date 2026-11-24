//! Same-workspace startup comparison and an actual host kill between two
//! archive removals. Historical fixtures write valid on-disk frames; the
//! production composition owns all retirement, validation and cleanup.

use super::*;
use agent_contracts::{
    AuthorityJournalId, OPERATION_JOURNAL_VERSION, OperationJournal, OperationJournalRecord,
    OperationJournalTransition, OperationSnapshot, OperationTerminal, ProcessArchiveAuthority,
};
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt as _;

const RETIRED: &str = "process-effects.retired.json";
const CUT: &str = "process-archive-prune-cut";
const SAMPLE: &str = "archive-startup-ms";
const MODE: &str = "AGENT_TEST_PROCESS_ARCHIVE_MODE";
const DIRECTORY: &str = "AGENT_TEST_PROCESS_ARCHIVE_DIRECTORY";
const EACH: usize = 4096;

#[derive(Serialize)]
struct OperationFrame {
    record: OperationJournalRecord,
    checksum: ContentDigest,
}

fn write_core(
    file: &mut BufWriter<File>,
    seq: &mut u64,
    context: &OperationEffectContext,
    state: OperationState,
) {
    *seq += 1;
    let record = OperationJournalRecord {
        version: OPERATION_JOURNAL_VERSION,
        seq: *seq,
        transition: OperationJournalTransition::OperationUpsert {
            snapshot: Box::new(OperationSnapshot {
                identity: context.identity.clone(),
                state,
            }),
        },
    };
    let checksum = ContentDigest::sha256_bytes(&serde_json::to_vec(&record).unwrap());
    serde_json::to_writer(&mut *file, &OperationFrame { record, checksum }).unwrap();
    file.write_all(b"\n").unwrap();
}

fn segment(root: &Path, number: u64) -> std::path::PathBuf {
    root.join(if number == 0 {
        BASE.into()
    } else {
        format!("process-effects.{number:020}.jsonl")
    })
}

fn file(path: &Path) -> BufWriter<File> {
    BufWriter::new(File::create(path).unwrap())
}

fn finish(mut file: BufWriter<File>) {
    file.flush().unwrap();
    file.get_ref().sync_all().unwrap();
}

struct Seed {
    first_retired: OperationEffectContext,
    protected: OperationEffectContext,
}

async fn seed(root: &Path, pending_pid: Option<u32>) -> Seed {
    let authority = root.join(".focus-agent/authority");
    std::fs::create_dir_all(&authority).unwrap();
    let operation_path = authority.join("operations.jsonl");
    // Use the real authority journal to establish its durable lineage ID.
    drop(agent_storage::FileOperationJournal::open(&operation_path).unwrap());
    let mut core = file(&operation_path);
    let mut core_seq = 0;
    let mut process_seq = 0;
    let run = RunId::new();
    let turn = TurnId::new();
    let mut nonce = None;
    let mut first = None;
    const OLD_PID: u32 = 4_000_000_000;
    for i in 0..2 {
        let mut archive = file(&segment(&authority, i));
        if let Some(nonce) = nonce {
            write_legacy(
                &mut archive,
                &mut process_seq,
                LegacyTransition::SegmentStarted { nonce },
            );
        }
        for _ in 0..EACH {
            let effect = context(run, turn, "settled-process");
            first.get_or_insert_with(|| effect.clone());
            write_legacy(
                &mut archive,
                &mut process_seq,
                LegacyTransition::Spawned {
                    context: &effect,
                    pid: OLD_PID,
                    identity_token: "1",
                },
            );
            write_legacy(
                &mut archive,
                &mut process_seq,
                LegacyTransition::ExitedBound {
                    context: &effect,
                    pid: OLD_PID,
                    identity_token: "1",
                    exit_code: Some(0),
                },
            );
            write_core(&mut core, &mut core_seq, &effect, OperationState::Accepted);
            write_core(
                &mut core,
                &mut core_seq,
                &effect,
                OperationState::Executing {
                    effect_id: Some(effect.effect_id),
                },
            );
            write_core(
                &mut core,
                &mut core_seq,
                &effect,
                OperationState::Terminal {
                    effect_id: Some(effect.effect_id),
                    terminal: OperationTerminal::CompletedValue,
                },
            );
        }
        let successor = RunId::new();
        write_legacy(
            &mut archive,
            &mut process_seq,
            LegacyTransition::SegmentSealed { successor },
        );
        finish(archive);
        nonce = Some(successor);
    }

    let protected = context(run, turn, "protected-process");
    write_core(
        &mut core,
        &mut core_seq,
        &protected,
        OperationState::Accepted,
    );
    write_core(
        &mut core,
        &mut core_seq,
        &protected,
        OperationState::Executing {
            effect_id: Some(protected.effect_id),
        },
    );
    let protected_path = segment(&authority, 2);
    let mut archive = file(&protected_path);
    write_legacy(
        &mut archive,
        &mut process_seq,
        LegacyTransition::SegmentStarted {
            nonce: nonce.unwrap(),
        },
    );
    if let Some(pid) = pending_pid {
        finish(archive);
        let workspace = Workspace::open(root).await.unwrap();
        workspace.record_process_spawn(&protected, pid).unwrap();
        drop(workspace);
        process_seq += 1;
        archive = BufWriter::new(File::options().append(true).open(&protected_path).unwrap());
    } else {
        // An old terminal lost the effect ID. Its otherwise valid bound
        // wait record is insufficient to retire this third archive.
        write_legacy(
            &mut archive,
            &mut process_seq,
            LegacyTransition::Spawned {
                context: &protected,
                pid: OLD_PID,
                identity_token: "1",
            },
        );
        write_legacy(
            &mut archive,
            &mut process_seq,
            LegacyTransition::ExitedBound {
                context: &protected,
                pid: OLD_PID,
                identity_token: "1",
                exit_code: Some(0),
            },
        );
        write_core(
            &mut core,
            &mut core_seq,
            &protected,
            OperationState::Terminal {
                effect_id: None,
                terminal: OperationTerminal::CompletedValue,
            },
        );
    }
    let successor = RunId::new();
    write_legacy(
        &mut archive,
        &mut process_seq,
        LegacyTransition::SegmentSealed { successor },
    );
    finish(archive);
    let mut active = file(&segment(&authority, 3));
    write_legacy(
        &mut active,
        &mut process_seq,
        LegacyTransition::SegmentStarted { nonce: successor },
    );
    finish(active);
    finish(core);
    Seed {
        first_retired: first.unwrap(),
        protected,
    }
}

fn host(root: &Path, mode: &str) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "archive_pruning::prune_host_fixture",
            "--ignored",
            "--nocapture",
        ])
        .env(HOST_ROOT, root)
        .env(MODE, mode)
        .env(DIRECTORY, root.join(".focus-agent/authority"))
        .kill_on_drop(true);
    command
}

#[tokio::test]
#[ignore = "subprocess fixture for archive retirement"]
async fn prune_host_fixture() {
    let root = std::path::PathBuf::from(std::env::var_os(HOST_ROOT).unwrap());
    let started = std::time::Instant::now();
    let runtime = runtime(&root, Vec::new()).await;
    let elapsed = started.elapsed();
    assert_ne!(
        std::env::var(MODE).as_deref(),
        Ok("pause"),
        "missed the requested prune cut"
    );
    let status = runtime.handle().status_snapshot().await.unwrap();
    assert_eq!(status.authority_recovery, AuthorityRecoveryStatus::Ready);
    runtime.shutdown().await.unwrap();
    std::fs::write(root.join(SAMPLE), elapsed.as_millis().to_string()).unwrap();
}

async fn sample(root: &Path, mode: &str) -> u128 {
    let output = tokio::time::timeout(Duration::from_secs(30), host(root, mode).output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    std::fs::read_to_string(root.join(SAMPLE))
        .unwrap()
        .parse()
        .unwrap()
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ArchiveFootprint {
    logical_bytes: u64,
    #[cfg(target_os = "linux")]
    allocated_bytes: u64,
}

fn archive_footprint(authority: &Path) -> ArchiveFootprint {
    let mut footprint = ArchiveFootprint::default();
    for entry in std::fs::read_dir(authority).unwrap() {
        let entry = entry.unwrap();
        if !entry
            .file_name()
            .to_string_lossy()
            .starts_with("process-effects")
        {
            continue;
        }
        let metadata = entry.metadata().unwrap();
        footprint.logical_bytes += metadata.len();
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt as _;
            // Linux st_blocks counts allocated 512-byte units.
            footprint.allocated_bytes += metadata.blocks() * 512;
        }
    }
    footprint
}

#[tokio::test]
async fn archive_retirement_reduces_bytes_and_fresh_process_startup_work() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let authority = root.join(".focus-agent/authority");
    let seeded = seed(root, None).await;
    let protected_path = segment(&authority, 2);
    let protected_bytes = std::fs::read(&protected_path).unwrap();
    let before_footprint = archive_footprint(&authority);
    let mut before = Vec::new();
    for _ in 0..5 {
        before.push(sample(root, "skip").await);
    }
    assert!(!authority.join(RETIRED).exists());
    assert_eq!(archive_footprint(&authority), before_footprint);
    let retirement_ms = sample(root, "apply").await;
    let after_footprint = archive_footprint(&authority);
    let before_bytes = before_footprint.logical_bytes;
    let after_bytes = after_footprint.logical_bytes;
    assert!(after_bytes * 5 < before_bytes);
    assert_eq!(std::fs::read(&protected_path).unwrap(), protected_bytes);
    assert!(!segment(&authority, 1).exists());
    let mut after = Vec::new();
    for _ in 0..5 {
        after.push(sample(root, "apply").await);
    }
    eprintln!(
        "process journal bytes {before_bytes} -> {after_bytes}; full Runtime startup ms {before:?} -> {after:?}; first pruning startup {retirement_ms} ms"
    );
    #[cfg(target_os = "linux")]
    eprintln!(
        "Linux allocated process journal bytes {} -> {}",
        before_footprint.allocated_bytes, after_footprint.allocated_bytes
    );

    let workspace = Workspace::open(root).await.unwrap();
    assert!(matches!(
        workspace.reconcile(&seeded.first_retired),
        Err(AgentError::RecoveryRequired(_))
    ));
    assert!(matches!(
        workspace.prepare_process_archives(Some(&ProcessArchiveAuthority {
            journal_id: AuthorityJournalId::new(),
            completed: Vec::new(),
        })),
        Err(AgentError::RecoveryRequired(_))
    ));
    drop(workspace);
    // Retirement proofs must still validate after Core folds its WAL into
    // a later generation and discards the old upsert history.
    let (journal, _) =
        agent_storage::FileOperationJournal::open(authority.join("operations.jsonl")).unwrap();
    assert_eq!(journal.compact().unwrap().generation, 2);
    drop(journal);
    let python = tool_runtime::resolve_python_interpreter(&[]).unwrap();
    let runtime = runtime(root, python.command_argv(["-B", "-c", "pass"])).await;
    assert!(matches!(
        runtime.workspace.reconcile(&seeded.first_retired).unwrap(),
        EffectReconciliation::Ambiguous { .. }
    ));
    assert!(matches!(
        runtime.workspace.reconcile(&seeded.protected).unwrap(),
        EffectReconciliation::CompletedValue { .. }
    ));
    let mut events = runtime.subscribe();
    runtime
        .handle()
        .set_focus("process after retirement".into())
        .await
        .unwrap();
    runtime
        .handle()
        .user_message("Run the new process fixture".into())
        .await
        .unwrap();
    let operation = tokio::time::timeout(Duration::from_secs(12), async {
        let mut operation = None;
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::OperationAccepted { snapshot }
                    if snapshot.identity.tool_name == "process.run" =>
                {
                    operation = Some(snapshot.identity.operation_id);
                }
                RuntimeEvent::TurnCompleted => {
                    break operation.expect("post-retirement process was admitted");
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let OperationQueryResult::Found { snapshot } =
        runtime.handle().query_operation(operation).await.unwrap()
    else {
        panic!("post-retirement process lost its Core terminal");
    };
    let OperationState::Terminal {
        effect_id: Some(effect_id),
        terminal: OperationTerminal::CompletedValue,
    } = snapshot.state
    else {
        panic!("unexpected post-retirement terminal: {snapshot:?}");
    };
    assert!(matches!(
        runtime
            .workspace
            .reconcile(&OperationEffectContext {
                identity: snapshot.identity,
                effect_id
            })
            .unwrap(),
        EffectReconciliation::CompletedValue { .. }
    ));
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn kill_between_archive_removals_preserves_unsettled_archive_and_fence() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let authority = root.join(".focus-agent/authority");
    let python = tool_runtime::resolve_python_interpreter(&[]).unwrap();
    let argv = python.command_argv(["-B", "-c", "import time; time.sleep(60)"]);
    let mut command = tokio::process::Command::new(&argv[0]);
    command.args(&argv[1..]).kill_on_drop(true);
    agent_process::configure_process_group(command.as_std_mut());
    let mut process = command.spawn().unwrap();
    let pid = process.id().unwrap();
    let seeded = seed(root, Some(pid)).await;
    let protected_path = segment(&authority, 2);
    let protected_bytes = std::fs::read(&protected_path).unwrap();
    let mut owner = host(root, "pause").spawn().unwrap();
    let marker = authority.join(CUT);
    tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            if std::fs::read_to_string(&marker).is_ok_and(|value| value == "0") {
                break;
            }
            assert!(
                owner.try_wait().unwrap().is_none(),
                "host exited before the first archive removal"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "0");
    assert!(authority.join(RETIRED).is_file());
    assert!(std::fs::metadata(segment(&authority, 0)).unwrap().len() < 100);
    assert!(
        segment(&authority, 1).is_file(),
        "the second archive has not been removed yet"
    );
    assert!(agent_process::process_is_running(pid));
    owner.kill().await.unwrap();
    let killed = owner.wait().await.unwrap();
    assert!(!killed.success());
    #[cfg(unix)]
    assert_eq!(killed.signal(), Some(9));

    for _ in 0..2 {
        let runtime = runtime(root, Vec::new()).await;
        assert!(
            !segment(&authority, 1).exists(),
            "the admitted manifest resumes remaining cleanup"
        );
        assert_eq!(std::fs::read(&protected_path).unwrap(), protected_bytes);
        let status = runtime.handle().status_snapshot().await.unwrap();
        let AuthorityRecoveryStatus::RecoveryRequired { reason } = status.authority_recovery else {
            panic!("pruning cleared the recovery fence");
        };
        assert!(
            reason.contains(&seeded.protected.effect_id.to_string())
                && reason.contains("ambiguous"),
            "{reason}"
        );
        assert!(status.authority_recovery_operations.iter().any(|snapshot| {
            snapshot.identity == seeded.protected.identity && matches!(snapshot.state,
                OperationState::Executing { effect_id: Some(id) } if id == seeded.protected.effect_id)
        }));
        assert!(matches!(
            runtime.handle().set_focus("must stay fenced".into()).await,
            Err(AgentError::RecoveryRequired(_))
        ));
        runtime.shutdown().await.unwrap();
    }
    let recovered_exit = tokio::time::timeout(Duration::from_secs(5), process.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(!recovered_exit.success());
    #[cfg(unix)]
    assert_eq!(recovered_exit.signal(), Some(9));
    eprintln!(
        "host killed after first of two removals; protected segment stayed byte-identical and Core kept the exact fence across two restarts"
    );
}
