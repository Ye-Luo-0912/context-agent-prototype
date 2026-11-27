use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

use agent_contracts::{
    AgentError, AgentResult, AuthorityCheckpointMarker, AuthorityJournalId, AuthorityStateDigest,
    EventJournal, IndexedRunHistory, MAX_AUTHORITY_JOURNAL_ANCESTORS,
    MAX_OPERATION_JOURNAL_RECOVERY_RECORDS, OPERATION_JOURNAL_VERSION, OperationId,
    OperationJournal, OperationJournalRecord, OperationJournalRecovery, OperationJournalTransition,
    OperationSnapshot, OperationState, RunId, RuntimeEvent, RuntimeEventEnvelope, TaskId,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::sync::{mpsc, oneshot};

mod trace_completion;
mod trace_history;

const JOURNAL_BUFFER: usize = 4_096;
const MAX_OPERATION_JOURNAL_FRAME_BYTES: usize = 16 * 1024;
const MAX_OPERATION_JOURNAL_FILE_BYTES: u64 = 256 * 1024 * 1024;
const AUTHORITY_JOURNAL_METADATA_VERSION: u32 = 1;
const AUTHORITY_JOURNAL_GENERATION: u64 = 1;
/// 压缩祖先表需要比原来 4KiB 更宽的元数据上限，仍然远小于一帧 WAL。
const MAX_AUTHORITY_JOURNAL_METADATA_BYTES: u64 = 16 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredOperationFrame {
    record: OperationJournalRecord,
    checksum: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthorityJournalMetadata {
    version: u32,
    journal_id: AuthorityJournalId,
    generation: u64,
    /// 被压缩掉的代际 tip（新的在后）。只证明精确压缩点，不证明旧代际中间 prefix。
    /// `skip_serializing_if` 保持 generation-1 空祖先的 checksum 与旧元数据兼容。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ancestors: Vec<AuthorityCheckpointMarker>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredAuthorityJournalMetadata {
    metadata: AuthorityJournalMetadata,
    checksum: String,
}

#[derive(Debug)]
struct OperationWriterState {
    file: File,
    next_seq: u64,
    recovery: OperationJournalRecovery,
    operation_indexes: HashMap<OperationId, usize>,
    metadata: AuthorityJournalMetadata,
    /// Sticky fence (H4): set ONLY for write-phase failures — bytes may have
    /// reached the WAL and the tail is torn or of unknown durability, so
    /// every later operation on this handle is refused until a fresh open
    /// recovers from disk. Pre-write rejections (frame size, projected byte
    /// capacity) leave the file untouched and never set this.
    failed: Option<String>,
}

impl Drop for OperationWriterState {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// Crash-recoverable authority journal. Unlike `FileEventJournal`, every
/// successful append crosses an OS stable-storage barrier (`sync_all`) before
/// returning. The checksum detects torn/corrupt frames; it is not an
/// authentication mechanism.
///
/// # Concurrency contract (writer identity, G4)
///
/// Writer exclusivity is bound to the journal's identity, not to a WAL
/// generation: `open` acquires an exclusive OS lock on a stable lock file
/// (`<base>.lock`) BEFORE reading any journal truth (metadata, WAL
/// generations, leftover compaction candidates) and holds it until the
/// journal is dropped. The lock file never rotates across compactions and is
/// never unlinked/recreated while held, so a stale opener can never pair a
/// pre-compaction metadata snapshot with a post-compaction lock acquisition
/// and come back as a healthy writer on a superseded generation. Both
/// cross-process openers and independent handles in the same process
/// serialize through this lock (`File::try_lock` is flock per open file
/// description on Unix, LockFileEx per handle on Windows — two handles of
/// the same process conflict on both; the same-process rejection is
/// exercised by tests on Windows in this repository, the Unix mirror is
/// `#[cfg(unix)]`-gated and was not executed in a Windows environment).
///
/// Each WAL generation file is additionally locked while it is the active
/// writer target — defense in depth against non-cooperating writers that
/// open the WAL path directly — and compaction establishes the
/// next-generation candidate with a safe creation flow (create_new, or a
/// non-truncating open plus lock plus explicit reset) so a path that may
/// belong to another writer is never truncated before the lock decides
/// ownership.
pub struct FileOperationJournal {
    path: PathBuf,
    writer: Mutex<OperationWriterState>,
    /// Taken before the first metadata read and released after the writer.
    _journal_lock: JournalOwnershipLock,
}

struct JournalOwnershipLock(File);

impl Drop for JournalOwnershipLock {
    fn drop(&mut self) {
        // Closing alone leaves the lock held by any descriptor temporarily
        // inherited by an unrelated child during fork/exec.
        let _ = self.0.unlock();
    }
}

impl FileOperationJournal {
    pub fn open(path: impl AsRef<Path>) -> AgentResult<(Self, OperationJournalRecovery)> {
        let path = path.as_ref().to_path_buf();
        let metadata_path = path.with_extension("meta.json");
        let lock_path = path.with_extension("lock");

        // The parent directory chain is created up front so the lifecycle
        // lock file can exist next to the metadata it guards. The chain of
        // directories that were missing here is re-synced when a brand-new
        // WAL first appears in them, preserving the original first-creation
        // durability contract.
        let mut directory_sync_chain = Vec::new();
        if let Some(parent) = lock_path.parent()
            && !parent.as_os_str().is_empty()
        {
            directory_sync_chain.push(parent.to_path_buf());
            let mut cursor = parent;
            while !cursor.exists() {
                let Some(ancestor) = cursor.parent() else {
                    break;
                };
                directory_sync_chain.push(ancestor.to_path_buf());
                cursor = ancestor;
            }
            fs::create_dir_all(parent).map_err(|error| {
                AgentError::Storage(format!(
                    "create operation journal directory {}: {error}",
                    parent.display()
                ))
            })?;
        }

        // G4 lifecycle lock: acquired BEFORE any journal truth is read.
        // Everything below — metadata, WAL generations, leftovers — is
        // therefore read under the lock and can never be older than the
        // lock itself; an opener racing a concurrent compaction either
        // fails here (the first journal still lives) or reads the already
        // published generation. The lock is held for the journal's whole
        // lifetime and never rotates with the WAL.
        let journal_lock = open_journal_lock(&lock_path)?;

        let existing_metadata = if metadata_path.exists() {
            Some(read_authority_metadata(&metadata_path)?)
        } else {
            None
        };
        // Missing metadata is only a first-time create when the directory
        // has no WAL generations. Leftover `.gN` (or a gen-1 WAL) means a
        // published journal already existed; minting generation 1 and a new
        // journal id would hide that history. Do not pick the highest `.gN`
        // either: it may be an unpublished, partial compaction.
        if existing_metadata.is_none() {
            let remnants = list_authority_wal_generations(&path)?;
            if !remnants.is_empty() {
                return Err(AgentError::RecoveryRequired(format!(
                    "authority journal metadata {} is missing, but WAL generation(s) {remnants:?} still exist; refusing empty initialization",
                    metadata_path.display()
                )));
            }
        };
        let generation = existing_metadata
            .as_ref()
            .map(|metadata| metadata.generation)
            .unwrap_or(AUTHORITY_JOURNAL_GENERATION);
        let wal_path = authority_wal_path(&path, generation);
        let journal_existed = wal_path.exists();
        if !journal_existed && existing_metadata.is_some() {
            return Err(AgentError::RecoveryRequired(format!(
                "authority journal metadata {} exists but its operation WAL {} is missing",
                metadata_path.display(),
                wal_path.display()
            )));
        }
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&wal_path)
            .map_err(|error| {
                AgentError::Storage(format!(
                    "open operation journal {}: {error}",
                    wal_path.display()
                ))
            })?;
        // Defense in depth on top of the lifecycle lock: the active WAL
        // generation is exclusively locked too, so a writer that bypasses
        // `open` and opens the WAL path directly still contends here.
        file.try_lock().map_err(|error| {
            AgentError::Storage(format!(
                "lock operation journal {} exclusively: {error}",
                wal_path.display()
            ))
        })?;
        if !journal_existed {
            file.sync_all().map_err(|error| {
                AgentError::Storage(format!(
                    "sync new operation journal {}: {error}",
                    wal_path.display()
                ))
            })?;
            for directory in &directory_sync_chain {
                sync_directory(directory)?;
            }
        }
        let recovery = recover_operation_file(&mut file, &wal_path)?;
        let metadata = match existing_metadata {
            Some(metadata) => metadata,
            None => load_or_create_authority_metadata(&metadata_path)?,
        };
        validate_recovered_generation(&metadata, &recovery)?;
        let next_seq = recovery.last_seq.checked_add(1).ok_or_else(|| {
            AgentError::RecoveryRequired("operation journal sequence exhausted".into())
        })?;
        file.seek(SeekFrom::End(0)).map_err(|error| {
            AgentError::Storage(format!(
                "seek operation journal {}: {error}",
                wal_path.display()
            ))
        })?;
        let operation_indexes = recovery
            .operations
            .iter()
            .enumerate()
            .map(|(index, snapshot)| (snapshot.identity.operation_id, index))
            .collect();
        Ok((
            Self {
                path,
                _journal_lock: journal_lock,
                writer: Mutex::new(OperationWriterState {
                    file,
                    next_seq,
                    recovery: recovery.clone(),
                    operation_indexes,
                    metadata,
                    failed: None,
                }),
            },
            recovery,
        ))
    }
}

/// Open (creating on first use) and exclusively lock the journal lifecycle
/// lock file. The file is a plain, never-rotating identity marker next to
/// the journal metadata: it carries no data, is never unlinked or replaced
/// while a journal lives, and a failure to take it means another writer —
/// in this process or another — owns the journal.
fn open_journal_lock(path: &Path) -> AgentResult<JournalOwnershipLock> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
        .map_err(|error| {
            AgentError::Storage(format!(
                "open operation journal lock {}: {error}",
                path.display()
            ))
        })?;
    file.try_lock().map_err(|error| {
        AgentError::Storage(format!(
            "lock operation journal {} exclusively: {error}; \
             another writer already owns this journal — the lifecycle lock is \
             taken before any metadata read and never rotates across WAL generations",
            path.display()
        ))
    })?;
    Ok(JournalOwnershipLock(file))
}

fn authority_wal_path(base: &Path, generation: u64) -> PathBuf {
    if generation <= 1 {
        base.to_path_buf()
    } else {
        let name = base
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "operations.jsonl".into());
        base.with_file_name(format!("{name}.g{generation}"))
    }
}

fn authority_wal_file_name(base: &Path) -> String {
    base.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "operations.jsonl".into())
}

fn authority_wal_generation_of(file_name: &str, journal_name: &str) -> Option<u64> {
    if file_name == journal_name {
        return Some(1);
    }
    let rest = file_name.strip_prefix(journal_name)?.strip_prefix(".g")?;
    if rest.is_empty() || !rest.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok().filter(|&generation| generation >= 1)
}

fn list_authority_wal_generations(base: &Path) -> AgentResult<Vec<u64>> {
    let Some(parent) = base.parent() else {
        return Ok(Vec::new());
    };
    if !parent.exists() {
        return Ok(Vec::new());
    }
    let journal_name = authority_wal_file_name(base);
    let mut generations = Vec::new();
    let entries = fs::read_dir(parent).map_err(|error| {
        AgentError::Storage(format!(
            "list authority journal directory {}: {error}",
            parent.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|error| {
            AgentError::Storage(format!(
                "read authority journal directory {}: {error}",
                parent.display()
            ))
        })?;
        let file_type = entry.file_type().map_err(|error| {
            AgentError::Storage(format!(
                "stat {} in {}: {error}",
                entry.path().display(),
                parent.display()
            ))
        })?;
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if let Some(generation) = authority_wal_generation_of(name, &journal_name) {
            generations.push(generation);
        }
    }
    generations.sort_unstable();
    generations.dedup();
    Ok(generations)
}

fn validate_recovered_generation(
    metadata: &AuthorityJournalMetadata,
    recovery: &OperationJournalRecovery,
) -> AgentResult<()> {
    match (metadata.generation, recovery.compacted_from.as_ref()) {
        (1, None) => Ok(()),
        (1, Some(_)) => Err(AgentError::RecoveryRequired(
            "generation-1 authority WAL unexpectedly starts with a Compacted baseline".into(),
        )),
        (generation, Some(previous)) => {
            if previous.journal_id != metadata.journal_id
                || previous
                    .generation
                    .checked_add(1)
                    .is_none_or(|expected| expected != generation)
            {
                Err(AgentError::RecoveryRequired(format!(
                    "compacted authority WAL lineage does not match metadata (WAL previous generation {}, metadata generation {generation})",
                    previous.generation
                )))
            } else {
                Ok(())
            }
        }
        (generation, None) => Err(AgentError::RecoveryRequired(format!(
            "authority journal generation {generation} is missing its Compacted baseline"
        ))),
    }
}

fn load_or_create_authority_metadata(path: &Path) -> AgentResult<AuthorityJournalMetadata> {
    if path.exists() {
        return read_authority_metadata(path);
    }

    // Caller (`FileOperationJournal::open`) has already refused this path
    // when any WAL generation is present without metadata.
    let metadata = AuthorityJournalMetadata {
        version: AUTHORITY_JOURNAL_METADATA_VERSION,
        journal_id: AuthorityJournalId::new(),
        generation: AUTHORITY_JOURNAL_GENERATION,
        ancestors: Vec::new(),
    };
    persist_authority_metadata(path, &metadata)?;
    Ok(metadata)
}

fn persist_authority_metadata(path: &Path, metadata: &AuthorityJournalMetadata) -> AgentResult<()> {
    let payload = serde_json::to_vec(metadata)
        .map_err(|error| AgentError::Storage(format!("serialize authority metadata: {error}")))?;
    let stored = StoredAuthorityJournalMetadata {
        checksum: checksum_hex(&payload),
        metadata: metadata.clone(),
    };
    let encoded = serde_json::to_vec(&stored)
        .map_err(|error| AgentError::Storage(format!("serialize authority metadata: {error}")))?;
    if encoded.len() as u64 > MAX_AUTHORITY_JOURNAL_METADATA_BYTES {
        return Err(AgentError::Storage(
            "authority journal metadata exceeds its hard limit".into(),
        ));
    }
    let temporary = path.with_extension(format!(
        "meta-{}-{}.tmp",
        metadata.journal_id, metadata.generation
    ));
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&temporary)
        .map_err(|error| {
            AgentError::Storage(format!(
                "create authority metadata temporary file {}: {error}",
                temporary.display()
            ))
        })?;
    if let Err(error) = file
        .write_all(&encoded)
        .and_then(|_| file.flush())
        .and_then(|_| file.sync_all())
    {
        let _ = fs::remove_file(&temporary);
        return Err(AgentError::Storage(format!(
            "persist authority journal metadata {}: {error}",
            path.display()
        )));
    }
    if let Err(error) = replace_file(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(AgentError::Storage(format!(
            "commit authority journal metadata {}: {error}",
            path.display()
        )));
    }
    if let Some(parent) = path.parent() {
        // M17-B2: the rename has already published the new metadata — the
        // point of no return. A directory-sync failure here leaves the
        // publish's durability uncertain, so the error must be typed as
        // RecoveryRequired ("a mutation may have partially landed; stop
        // ordinary mutation and reconcile"), not as a plain storage error
        // that callers could treat as "nothing happened". compact_locked
        // fences the writer on exactly this variant.
        sync_directory(parent).map_err(|error| {
            AgentError::RecoveryRequired(format!(
                "authority journal metadata {} was published, but the directory sync failed: {error}; \
                 whether the new generation is durable is uncertain",
                path.display()
            ))
        })?;
    }
    Ok(())
}

/// Publish a synced temporary file in the same directory as its destination.
/// After the rename, a failed directory barrier leaves durability uncertain.
pub fn publish_synced_file(temporary: &Path, destination: &Path) -> AgentResult<()> {
    let parent = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| AgentError::InvalidRequest("state file needs a parent directory".into()))?;
    if temporary.parent() != Some(parent) {
        return Err(AgentError::InvalidRequest(
            "state file and its temporary file must share a directory".into(),
        ));
    }
    replace_file(temporary, destination)
        .map_err(|error| AgentError::Storage(format!("publish state file: {error}")))?;
    sync_directory(parent).map_err(|error| {
        AgentError::RecoveryRequired(format!(
            "state file was published but its durability is uncertain: {error}"
        ))
    })
}

fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        // Replace in one MoveFileEx call. Deleting `to` first would leave a
        // window where metadata is absent and open() could mint an empty
        // generation-1 journal.
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        };
        fn wide_path(path: &Path) -> std::io::Result<Vec<u16>> {
            let leaf = path.file_name().ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "missing replacement file name",
                )
            })?;
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            // std::fs returns a verbatim Windows path for the directory.
            // Resolve only the parent so MoveFileExW replaces the intended
            // leaf entry without following a file link or needing it to exist.
            let path = fs::canonicalize(parent)?.join(leaf);
            let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
            if wide.contains(&0) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "path contains interior NUL",
                ));
            }
            wide.push(0);
            Ok(wide)
        }
        let from_wide = wide_path(from)?;
        let to_wide = wide_path(to)?;
        // SAFETY: both buffers are NUL-terminated UTF-16 paths.
        let ok = unsafe {
            MoveFileExW(
                from_wide.as_ptr(),
                to_wide.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
    #[cfg(not(windows))]
    {
        fs::rename(from, to)
    }
}

fn read_authority_metadata(path: &Path) -> AgentResult<AuthorityJournalMetadata> {
    let size = fs::metadata(path)
        .map_err(|error| {
            AgentError::Storage(format!(
                "stat authority journal metadata {}: {error}",
                path.display()
            ))
        })?
        .len();
    if size == 0 || size > MAX_AUTHORITY_JOURNAL_METADATA_BYTES {
        return Err(AgentError::RecoveryRequired(format!(
            "authority journal metadata {} has an invalid size",
            path.display()
        )));
    }
    let bytes = fs::read(path).map_err(|error| {
        AgentError::Storage(format!(
            "read authority journal metadata {}: {error}",
            path.display()
        ))
    })?;
    let stored: StoredAuthorityJournalMetadata =
        serde_json::from_slice(&bytes).map_err(|error| {
            AgentError::RecoveryRequired(format!(
                "authority journal metadata {} is corrupt: invalid JSON: {error}",
                path.display()
            ))
        })?;
    let payload = serde_json::to_vec(&stored.metadata).map_err(|error| {
        AgentError::Storage(format!("serialize recovered authority metadata: {error}"))
    })?;
    if stored.checksum != checksum_hex(&payload)
        || stored.metadata.version != AUTHORITY_JOURNAL_METADATA_VERSION
        || stored.metadata.journal_id.0.is_nil()
        || stored.metadata.generation == 0
    {
        return Err(AgentError::RecoveryRequired(format!(
            "authority journal metadata {} is corrupt or unsupported",
            path.display()
        )));
    }
    Ok(stored.metadata)
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> AgentResult<()> {
    injected_sync_directory_failure()?;
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| {
            AgentError::Storage(format!(
                "sync journal directory {}: {error}",
                path.display()
            ))
        })
}

#[cfg(windows)]
fn sync_directory(_path: &Path) -> AgentResult<()> {
    // Windows does not provide a supported FlushFileBuffers barrier for a
    // directory handle. The newly created journal file itself is sync_all'd
    // before Core can publish authority state; the remaining parent-directory
    // power-loss window is documented as a platform limitation rather than
    // turning every first startup into ERROR_ACCESS_DENIED.
    injected_sync_directory_failure()?;
    Ok(())
}

/// M17-B2 test injection: the single fault point whose failure lands AFTER
/// the metadata publish, driving the writer-fence path deterministically.
/// Thread-local so parallel tests never observe each other's fault window.
#[cfg(test)]
fn injected_sync_directory_failure() -> AgentResult<()> {
    if SYNC_DIRECTORY_FAULT.with(std::cell::Cell::get) {
        return Err(AgentError::Storage(
            "injected directory sync failure".into(),
        ));
    }
    Ok(())
}

#[cfg(not(test))]
fn injected_sync_directory_failure() -> AgentResult<()> {
    Ok(())
}

#[cfg(test)]
thread_local! {
    static SYNC_DIRECTORY_FAULT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(not(any(unix, windows)))]
fn sync_directory(path: &Path) -> AgentResult<()> {
    Err(AgentError::Storage(format!(
        "operation journal creation cannot establish a directory durability barrier on this platform: {}",
        path.display()
    )))
}

/// H4 test injection: an alternative byte-capacity quota for the WAL append
/// path. Thread-local so parallel tests never observe each other's quota;
/// the production threshold stays `MAX_OPERATION_JOURNAL_FILE_BYTES` and is
/// never derived from this hook.
#[cfg(test)]
fn operation_journal_byte_capacity() -> u64 {
    INJECTED_WAL_BYTE_CAPACITY
        .with(std::cell::Cell::get)
        .unwrap_or(MAX_OPERATION_JOURNAL_FILE_BYTES)
}

#[cfg(not(test))]
fn operation_journal_byte_capacity() -> u64 {
    MAX_OPERATION_JOURNAL_FILE_BYTES
}

#[cfg(test)]
thread_local! {
    static INJECTED_WAL_BYTE_CAPACITY: std::cell::Cell<Option<u64>> =
        const { std::cell::Cell::new(None) };
    /// Write-phase fault cut point: `Some(false)` fails after the payload
    /// bytes are written but before the trailing newline (a torn tail);
    /// `Some(true)` fails after the complete frame is in the file but before
    /// `sync_all` (durability unknown).
    static WRITE_PHASE_FAULT: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

/// H4 test injection: the write-phase cut points whose failure must keep the
/// sticky fence exactly as before. Thread-local like `SYNC_DIRECTORY_FAULT`.
#[cfg(test)]
fn injected_write_phase_failure(before_sync: bool) -> std::io::Result<()> {
    if WRITE_PHASE_FAULT.with(std::cell::Cell::get) == Some(before_sync) {
        return Err(std::io::Error::other("injected write phase failure"));
    }
    Ok(())
}

#[cfg(not(test))]
fn injected_write_phase_failure(before_sync: bool) -> std::io::Result<()> {
    let _ = before_sync;
    Ok(())
}

impl OperationJournal for FileOperationJournal {
    fn append_and_sync(
        &self,
        transition: &OperationJournalTransition,
    ) -> AgentResult<OperationJournalRecord> {
        transition.validate().map_err(AgentError::InvalidRequest)?;
        if matches!(transition, OperationJournalTransition::Compacted { .. }) {
            return Err(AgentError::InvalidRequest(
                "Compacted baseline can only be written by journal compaction".into(),
            ));
        }
        let mut writer = self.writer.lock().expect("operation journal poisoned");
        if let Some(error) = &writer.failed {
            return Err(AgentError::Storage(error.clone()));
        }
        if writer.next_seq > MAX_OPERATION_JOURNAL_RECOVERY_RECORDS as u64 {
            compact_locked(&self.path, &mut writer)?;
            if writer.next_seq > MAX_OPERATION_JOURNAL_RECOVERY_RECORDS as u64 {
                return Err(AgentError::RecoveryRequired(format!(
                    "operation journal reached its {} record recovery limit after compaction",
                    MAX_OPERATION_JOURNAL_RECOVERY_RECORDS
                )));
            }
        }
        let mut record = OperationJournalRecord {
            version: OPERATION_JOURNAL_VERSION,
            seq: writer.next_seq,
            transition: transition.clone(),
        };
        validate_cached_record(&writer.recovery, &writer.operation_indexes, &record)
            .map_err(AgentError::RecoveryRequired)?;
        let mut next_seq = writer.next_seq.checked_add(1).ok_or_else(|| {
            AgentError::RecoveryRequired("operation journal sequence exhausted".into())
        })?;
        // H4: the failure phase decides the recovery permission. A pre-write
        // rejection (frame size, projected byte capacity) happens before the
        // first WAL byte is touched, so the writer stays healthy — and for
        // the byte-capacity rejection, whose message prescribes
        // compaction, retry exactly once after a successful compaction. A
        // write-phase failure may have left a torn or unsynced tail and
        // still fences the writer for recovery.
        match append_operation_record(&mut writer.file, &record) {
            Ok(()) => {}
            Err(AppendFailure::RejectedBeforeWrite { capacity: true, .. }) => {
                compact_locked(&self.path, &mut writer)?;
                // Compaction restarts the sequence numbering (a fresh WAL
                // begins at its Compacted baseline), so re-stage the record
                // before the single bounded retry. If it still does not fit,
                // reject explicitly — never loop.
                record.seq = writer.next_seq;
                validate_cached_record(&writer.recovery, &writer.operation_indexes, &record)
                    .map_err(AgentError::RecoveryRequired)?;
                next_seq = writer.next_seq.checked_add(1).ok_or_else(|| {
                    AgentError::RecoveryRequired("operation journal sequence exhausted".into())
                })?;
                match append_operation_record(&mut writer.file, &record) {
                    Ok(()) => {}
                    Err(AppendFailure::RejectedBeforeWrite { error, .. }) => {
                        return Err(AgentError::RecoveryRequired(format!(
                            "operation journal still exceeds its byte capacity after compaction: {error}"
                        )));
                    }
                    Err(AppendFailure::WriteFailed { error }) => {
                        return Err(fence_operation_writer(&mut writer, &self.path, error));
                    }
                }
            }
            Err(AppendFailure::RejectedBeforeWrite { error, .. }) => return Err(error),
            Err(AppendFailure::WriteFailed { error }) => {
                return Err(fence_operation_writer(&mut writer, &self.path, error));
            }
        }
        let OperationWriterState {
            recovery,
            operation_indexes,
            ..
        } = &mut *writer;
        apply_cached_record(recovery, operation_indexes, &record);
        writer.next_seq = next_seq;
        Ok(record)
    }

    fn recover(&self) -> AgentResult<OperationJournalRecovery> {
        let writer = self.writer.lock().expect("operation journal poisoned");
        if let Some(error) = &writer.failed {
            return Err(AgentError::Storage(error.clone()));
        }
        Ok(writer.recovery.clone())
    }

    fn authority_journal_id(&self) -> AgentResult<AuthorityJournalId> {
        let writer = self.writer.lock().expect("operation journal poisoned");
        ensure_operation_writer_healthy(&writer)?;
        Ok(writer.metadata.journal_id)
    }

    fn authority_checkpoint_marker(&self) -> AgentResult<AuthorityCheckpointMarker> {
        let writer = self.writer.lock().expect("operation journal poisoned");
        ensure_operation_writer_healthy(&writer)?;
        authority_checkpoint_marker(&writer.metadata, &writer.recovery)
    }

    fn validate_authority_checkpoint_marker(
        &self,
        expected: &AuthorityCheckpointMarker,
    ) -> AgentResult<()> {
        expected.validate().map_err(AgentError::InvalidRequest)?;
        let writer = self.writer.lock().expect("operation journal poisoned");
        ensure_operation_writer_healthy(&writer)?;
        if expected.journal_id != writer.metadata.journal_id {
            return Err(authority_marker_mismatch(expected, &writer)?);
        }
        if expected.generation != writer.metadata.generation {
            if writer
                .metadata
                .ancestors
                .iter()
                .any(|ancestor| ancestor == expected)
            {
                return Ok(());
            }
            return Err(authority_marker_mismatch(expected, &writer)?);
        }
        if expected.last_seq > writer.recovery.last_seq
            || expected.authority_epoch > writer.recovery.authority_epoch
        {
            return Err(authority_marker_mismatch(expected, &writer)?);
        }
        let prefix = recover_operation_prefix(&writer.file, &self.path, expected.last_seq)?;
        let actual = authority_checkpoint_marker(&writer.metadata, &prefix)?;
        if actual == *expected {
            Ok(())
        } else {
            Err(authority_marker_mismatch(expected, &writer)?)
        }
    }

    fn compact(&self) -> AgentResult<AuthorityCheckpointMarker> {
        let mut writer = self.writer.lock().expect("operation journal poisoned");
        compact_locked(&self.path, &mut writer)
    }
}

fn compact_locked(
    base_path: &Path,
    writer: &mut OperationWriterState,
) -> AgentResult<AuthorityCheckpointMarker> {
    ensure_operation_writer_healthy(writer)?;
    if writer.recovery.last_seq == 0 {
        return authority_checkpoint_marker(&writer.metadata, &writer.recovery);
    }
    let previous = authority_checkpoint_marker(&writer.metadata, &writer.recovery)?;
    let next_generation = writer.metadata.generation.checked_add(1).ok_or_else(|| {
        AgentError::RecoveryRequired("authority journal generation exhausted".into())
    })?;
    let new_path = authority_wal_path(base_path, next_generation);
    let mut operations = writer.recovery.operations.clone();
    operations.sort_by_key(|snapshot| snapshot.identity.operation_id.to_string());

    let mut records = Vec::with_capacity(operations.len().saturating_add(1));
    records.push(OperationJournalRecord {
        version: OPERATION_JOURNAL_VERSION,
        seq: 1,
        transition: OperationJournalTransition::Compacted {
            previous: previous.clone(),
        },
    });
    for (index, snapshot) in operations.iter().enumerate() {
        records.push(OperationJournalRecord {
            version: OPERATION_JOURNAL_VERSION,
            seq: index as u64 + 2,
            transition: OperationJournalTransition::OperationUpsert {
                snapshot: Box::new(snapshot.clone()),
            },
        });
    }

    // Reject before touching any file: a compacted WAL at or beyond the
    // recovery record limit is unreadable on the next open, so switching
    // the metadata to it and deleting the old generation would destroy the
    // last readable state for an append that can never succeed. Keep the
    // current generation intact and report the saturated state instead.
    if records.len() > MAX_OPERATION_JOURNAL_RECOVERY_RECORDS {
        return Err(AgentError::RecoveryRequired(format!(
            "operation journal holds {} live operations; compaction would produce {} records, exceeding the {} record recovery limit",
            operations.len(),
            records.len(),
            MAX_OPERATION_JOURNAL_RECOVERY_RECORDS
        )));
    }

    // G4 safe candidate creation: ownership of the next-generation path is
    // decided by the OS file lock BEFORE any pre-existing byte is touched.
    // A path that another writer already owns is rejected without mutating
    // it; an unlocked leftover of a crashed (never-published) compaction is
    // locked first and only then cleared. See open_compaction_candidate.
    let mut new_file = open_compaction_candidate(&new_path)?;
    write_operation_records(&mut new_file, &records)?;

    let mut ancestors = writer.metadata.ancestors.clone();
    ancestors.push(previous.clone());
    if ancestors.len() > MAX_AUTHORITY_JOURNAL_ANCESTORS {
        let overflow = ancestors.len() - MAX_AUTHORITY_JOURNAL_ANCESTORS;
        ancestors.drain(..overflow);
    }
    let new_metadata = AuthorityJournalMetadata {
        version: AUTHORITY_JOURNAL_METADATA_VERSION,
        journal_id: writer.metadata.journal_id,
        generation: next_generation,
        ancestors,
    };
    // Every remaining fallible step runs BEFORE the metadata publish. The
    // publish is the point of no return: once the new generation is durable
    // on disk, this process must never keep appending to the old one, so a
    // failure after it would have to fence the old writer. Reordering makes
    // that fence structural: after the publish only in-memory swaps and a
    // best-effort removal of the old WAL remain, none of which can strand
    // the writer on the old generation.
    new_file.seek(SeekFrom::End(0)).map_err(|error| {
        AgentError::Storage(format!(
            "seek compacted operation journal {}: {error}",
            new_path.display()
        ))
    })?;
    let last_seq = records.last().map(|record| record.seq).unwrap_or(1);
    let next_seq = last_seq.checked_add(1).ok_or_else(|| {
        AgentError::RecoveryRequired("operation journal sequence exhausted".into())
    })?;
    let mut recovery = writer.recovery.clone();
    recovery.last_seq = last_seq;
    recovery.compacted_from = Some(previous);
    recovery.operations = operations;
    let operation_indexes = recovery
        .operations
        .iter()
        .enumerate()
        .map(|(index, snapshot)| (snapshot.identity.operation_id, index))
        .collect();

    if let Err(error) =
        persist_authority_metadata(&base_path.with_extension("meta.json"), &new_metadata)
    {
        // M17-B2: a failure AFTER the metadata rename may already have
        // published the new generation on disk. This writer must never
        // stay healthy on the old generation — fence it exactly like a
        // failed append, so neither the append-triggered nor the explicit
        // compact path can keep committing into a generation the published
        // metadata no longer describes. The next open follows the
        // published metadata.
        if matches!(error, AgentError::RecoveryRequired(_)) {
            writer.failed = Some(error.to_string());
        }
        return Err(error);
    }

    let old_wal = authority_wal_path(base_path, writer.metadata.generation);
    let old_file = std::mem::replace(&mut writer.file, new_file);
    let _ = old_file.unlock();
    drop(old_file);
    writer.next_seq = next_seq;
    writer.recovery = recovery;
    writer.operation_indexes = operation_indexes;
    writer.metadata = new_metadata;
    // Best-effort removal of the superseded WAL. On Windows a foreign
    // handle opened through std (FILE_SHARE_DELETE) turns this into a
    // delete-pending unlink: the name disappears immediately and the stale
    // handle stays usable until closed, but — under the lifecycle lock — no
    // journal writer can hold that handle anymore. A foreign handle without
    // delete sharing makes the removal fail; the leftover is then simply
    // ignored by later opens, which follow the published metadata (see
    // `published_generation_survives_a_crash_before_old_wal_removal`).
    let _ = fs::remove_file(old_wal);
    authority_checkpoint_marker(&writer.metadata, &writer.recovery)
}

/// Establish the next-generation compaction candidate at `path` without ever
/// truncating a path whose ownership the lock has not decided.
///
/// - A fresh candidate is created with `create_new`: a path that did not
///   exist cannot hide another writer's bytes, and it is locked
///   immediately after creation.
/// - An already-existing candidate can only be an unpublished leftover of a
///   crashed compaction — the caller holds the journal lifecycle lock and
///   the still-unpublished metadata, so no second journal could have
///   produced it. It is opened WITHOUT truncation and locked first; a
///   foreign handle that already holds the OS lock wins and the compaction
///   is rejected with the candidate byte-for-byte intact. Only after the
///   lock is granted is the stale leftover cleared and rewritten.
fn open_compaction_candidate(path: &Path) -> AgentResult<File> {
    let fresh = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path);
    let mut file = match fresh {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let mut leftover = OpenOptions::new()
                .read(true)
                .write(true)
                .open(path)
                .map_err(|error| {
                    AgentError::Storage(format!(
                        "open compacted operation journal candidate {}: {error}",
                        path.display()
                    ))
                })?;
            lock_compaction_candidate(&mut leftover, path)?;
            leftover
                .set_len(0)
                .and_then(|_| leftover.seek(SeekFrom::Start(0)))
                .map_err(|error| {
                    AgentError::Storage(format!(
                        "reset compacted operation journal candidate {}: {error}",
                        path.display()
                    ))
                })?;
            return Ok(leftover);
        }
        Err(error) => {
            return Err(AgentError::Storage(format!(
                "create compacted operation journal {}: {error}",
                path.display()
            )));
        }
    };
    lock_compaction_candidate(&mut file, path)?;
    Ok(file)
}

fn lock_compaction_candidate(file: &mut File, path: &Path) -> AgentResult<()> {
    file.try_lock().map_err(|error| {
        AgentError::Storage(format!(
            "lock compacted operation journal {} exclusively: {error}; \
             the next-generation candidate is owned by another writer",
            path.display()
        ))
    })
}

fn write_operation_records(file: &mut File, records: &[OperationJournalRecord]) -> AgentResult<()> {
    let mut encoded_all = Vec::new();
    for record in records {
        let payload = serde_json::to_vec(record).map_err(|error| {
            AgentError::Storage(format!("serialize compacted operation record: {error}"))
        })?;
        let frame = StoredOperationFrame {
            checksum: checksum_hex(&payload),
            record: record.clone(),
        };
        let encoded = serde_json::to_vec(&frame).map_err(|error| {
            AgentError::Storage(format!("serialize compacted operation frame: {error}"))
        })?;
        if encoded.len() > MAX_OPERATION_JOURNAL_FRAME_BYTES {
            return Err(AgentError::Storage(format!(
                "operation journal frame exceeds {MAX_OPERATION_JOURNAL_FRAME_BYTES} bytes"
            )));
        }
        encoded_all.extend_from_slice(&encoded);
        encoded_all.push(b'\n');
    }
    if encoded_all.len() as u64 > MAX_OPERATION_JOURNAL_FILE_BYTES {
        return Err(AgentError::RecoveryRequired(format!(
            "compacted operation journal exceeds its {} byte hard limit",
            MAX_OPERATION_JOURNAL_FILE_BYTES
        )));
    }
    file.write_all(&encoded_all)
        .and_then(|_| file.flush())
        .and_then(|_| file.sync_all())
        .map_err(|error| {
            AgentError::Storage(format!("persist compacted operation journal: {error}"))
        })
}

fn ensure_operation_writer_healthy(writer: &OperationWriterState) -> AgentResult<()> {
    match &writer.failed {
        Some(error) => Err(AgentError::Storage(error.clone())),
        None => Ok(()),
    }
}

fn authority_marker_mismatch(
    expected: &AuthorityCheckpointMarker,
    writer: &OperationWriterState,
) -> AgentResult<AgentError> {
    let actual = authority_checkpoint_marker(&writer.metadata, &writer.recovery)?;
    Ok(AgentError::RecoveryRequired(format!(
        "authority checkpoint marker is not a verified ancestor of current durable authority (expected journal {} generation {} epoch {} seq {}, current journal {} generation {} epoch {} seq {})",
        expected.journal_id,
        expected.generation,
        expected.authority_epoch,
        expected.last_seq,
        actual.journal_id,
        actual.generation,
        actual.authority_epoch,
        actual.last_seq,
    )))
}

fn authority_checkpoint_marker(
    metadata: &AuthorityJournalMetadata,
    recovery: &OperationJournalRecovery,
) -> AgentResult<AuthorityCheckpointMarker> {
    let mut operations = recovery.operations.clone();
    operations.sort_by_key(|snapshot| snapshot.identity.operation_id.0);
    #[derive(Serialize)]
    struct DurableAuthorityTruth<'a> {
        format: &'static str,
        last_seq: u64,
        authority_epoch: u64,
        operations: &'a [OperationSnapshot],
    }
    let bytes = serde_json::to_vec(&DurableAuthorityTruth {
        format: "focus-agent-authority-state-v1",
        last_seq: recovery.last_seq,
        authority_epoch: recovery.authority_epoch,
        operations: &operations,
    })
    .map_err(|error| AgentError::Storage(format!("serialize authority state digest: {error}")))?;
    Ok(AuthorityCheckpointMarker {
        journal_id: metadata.journal_id,
        generation: metadata.generation,
        authority_epoch: recovery.authority_epoch,
        last_seq: recovery.last_seq,
        state_digest: AuthorityStateDigest::sha256_bytes(&bytes),
    })
}

fn validate_cached_record(
    recovery: &OperationJournalRecovery,
    operation_indexes: &HashMap<OperationId, usize>,
    record: &OperationJournalRecord,
) -> Result<(), String> {
    let expected = recovery
        .last_seq
        .checked_add(1)
        .ok_or_else(|| "operation journal sequence overflow".to_string())?;
    if record.seq != expected {
        return Err("operation journal sequence is not contiguous".into());
    }
    match &record.transition {
        OperationJournalTransition::EpochAdvanced { from, .. } => {
            if recovery.authority_epoch != *from {
                return Err(format!(
                    "authority epoch gap: current {}, transition starts at {from}",
                    recovery.authority_epoch
                ));
            }
        }
        OperationJournalTransition::OperationUpsert { snapshot } => {
            if let Some(index) = operation_indexes.get(&snapshot.identity.operation_id) {
                let previous = &recovery.operations[*index];
                if previous.identity != snapshot.identity
                    || !valid_recovered_transition(&previous.state, &snapshot.state)
                {
                    return Err(format!(
                        "operation {} identity/state transition is not monotonic",
                        snapshot.identity.operation_id
                    ));
                }
            } else if !matches!(
                snapshot.state,
                OperationState::Accepted
                    | OperationState::Terminal {
                        terminal: agent_contracts::OperationTerminal::CancelledBeforeCommit,
                        ..
                    }
            ) {
                return Err(format!(
                    "operation {} first record is not Accepted or a cancellation reservation",
                    snapshot.identity.operation_id
                ));
            }
        }
        OperationJournalTransition::Compacted { .. } => {
            return Err("Compacted baseline can only be written by journal compaction".into());
        }
    }
    Ok(())
}

fn apply_cached_record(
    recovery: &mut OperationJournalRecovery,
    operation_indexes: &mut HashMap<OperationId, usize>,
    record: &OperationJournalRecord,
) {
    match &record.transition {
        OperationJournalTransition::EpochAdvanced { to, .. } => {
            recovery.authority_epoch = *to;
        }
        OperationJournalTransition::OperationUpsert { snapshot } => {
            let operation_id = snapshot.identity.operation_id;
            if let Some(index) = operation_indexes.get(&operation_id).copied() {
                recovery.operations[index] = snapshot.as_ref().clone();
            } else {
                operation_indexes.insert(operation_id, recovery.operations.len());
                recovery.operations.push(snapshot.as_ref().clone());
            }
        }
        OperationJournalTransition::Compacted { previous } => {
            recovery.authority_epoch = previous.authority_epoch;
            recovery.compacted_from = Some(previous.clone());
        }
    }
    recovery.last_seq = record.seq;
}

/// Failure phase of an operation-journal append (H4). The WAL bytes are only
/// touched from the write phase onward, so the phase decides the recovery
/// permission: a pre-write rejection leaves the file byte-for-byte unchanged
/// and the writer healthy, while a write-phase failure may have left a torn
/// or unsynced tail and must fence the writer.
enum AppendFailure {
    /// Rejected before any byte was written (record serialization, frame
    /// size, projected byte capacity, or a stat needed to project it).
    /// `capacity` marks the byte-capacity rejection — its message prescribes
    /// checkpoint/compaction, so the caller may retry once after a
    /// successful compaction. The writer stays healthy either way.
    RejectedBeforeWrite { capacity: bool, error: AgentError },
    /// The write phase (seek/write/flush/sync) failed: the WAL tail may be
    /// torn or of unknown durability, so the writer must be fenced and the
    /// journal recovered from disk.
    WriteFailed { error: AgentError },
}

impl AppendFailure {
    fn before_write(error: AgentError) -> Self {
        Self::RejectedBeforeWrite {
            capacity: false,
            error,
        }
    }
}

/// The write phase of [`append_operation_record`]: everything from the first
/// call that may move WAL bytes (the seek) through the durability barrier.
/// Any failure here is classified as [`AppendFailure::WriteFailed`].
fn persist_operation_frame(file: &mut File, encoded: &[u8]) -> std::io::Result<()> {
    file.seek(SeekFrom::End(0))?;
    file.write_all(encoded)?;
    // Test-only cut points: `false` tears the tail (payload without the
    // newline), `true` skips only the durability barrier.
    injected_write_phase_failure(false)?;
    file.write_all(b"\n")?;
    file.flush()?;
    injected_write_phase_failure(true)?;
    file.sync_all()
}

/// H4: the write phase failed after bytes may have reached the WAL — the
/// tail is torn or durability is unknown. Fence the writer exactly as
/// before: every later operation on this handle is refused until a fresh
/// open recovers the journal truth from disk.
fn fence_operation_writer(
    writer: &mut OperationWriterState,
    path: &Path,
    error: AgentError,
) -> AgentError {
    let message = format!(
        "operation journal {} failed permanently: {error}",
        path.display()
    );
    writer.failed = Some(message.clone());
    AgentError::Storage(message)
}

fn append_operation_record(
    file: &mut File,
    record: &OperationJournalRecord,
) -> Result<(), AppendFailure> {
    let payload = serde_json::to_vec(record).map_err(|error| {
        AppendFailure::before_write(AgentError::Storage(format!(
            "serialize operation record: {error}"
        )))
    })?;
    let frame = StoredOperationFrame {
        checksum: checksum_hex(&payload),
        record: record.clone(),
    };
    let encoded = serde_json::to_vec(&frame).map_err(|error| {
        AppendFailure::before_write(AgentError::Storage(format!(
            "serialize operation frame: {error}"
        )))
    })?;
    if encoded.len() > MAX_OPERATION_JOURNAL_FRAME_BYTES {
        return Err(AppendFailure::before_write(AgentError::Storage(format!(
            "operation journal frame exceeds {MAX_OPERATION_JOURNAL_FRAME_BYTES} bytes"
        ))));
    }
    let projected = file
        .metadata()
        .map_err(|error| {
            AppendFailure::before_write(AgentError::Storage(format!(
                "stat operation journal: {error}"
            )))
        })?
        .len()
        .checked_add(encoded.len() as u64 + 1)
        .ok_or_else(|| {
            AppendFailure::before_write(AgentError::Storage(
                "operation journal size overflow".into(),
            ))
        })?;
    let capacity = operation_journal_byte_capacity();
    if projected > capacity {
        return Err(AppendFailure::RejectedBeforeWrite {
            capacity: true,
            error: AgentError::RecoveryRequired(format!(
                "operation journal reached its {capacity} byte hard limit; checkpoint/compaction is required"
            )),
        });
    }
    persist_operation_frame(file, &encoded).map_err(|error| AppendFailure::WriteFailed {
        error: AgentError::Storage(format!("persist operation journal: {error}")),
    })
}

fn recover_operation_file(file: &mut File, path: &Path) -> AgentResult<OperationJournalRecovery> {
    recover_operation_file_until(file, path, None, true)
}

fn recover_operation_prefix(
    writer_file: &File,
    path: &Path,
    last_seq: u64,
) -> AgentResult<OperationJournalRecovery> {
    // Duplicate the already exclusively locked writer handle. Opening a
    // second path handle is denied on Windows and would make valid ancestor
    // checks platform-dependent.
    let mut file = writer_file.try_clone().map_err(|error| {
        AgentError::Storage(format!(
            "clone operation journal for prefix validation {}: {error}",
            path.display()
        ))
    })?;
    recover_operation_file_until(&mut file, path, Some(last_seq), false)
}

fn recover_operation_file_until(
    file: &mut File,
    path: &Path,
    stop_after: Option<u64>,
    repair_torn_tail: bool,
) -> AgentResult<OperationJournalRecovery> {
    let size = file
        .metadata()
        .map_err(|error| AgentError::Storage(format!("stat operation journal: {error}")))?
        .len();
    if size > MAX_OPERATION_JOURNAL_FILE_BYTES {
        return Err(AgentError::RecoveryRequired(format!(
            "operation journal {} exceeds its hard limit",
            path.display()
        )));
    }
    file.seek(SeekFrom::Start(0)).map_err(|error| {
        AgentError::Storage(format!(
            "seek operation journal {}: {error}",
            path.display()
        ))
    })?;
    let clone = file.try_clone().map_err(|error| {
        AgentError::Storage(format!(
            "clone operation journal {}: {error}",
            path.display()
        ))
    })?;
    let mut reader = BufReader::new(clone);
    let mut recovery = OperationJournalRecovery::default();
    let mut operations = HashMap::<OperationId, OperationSnapshot>::new();
    let mut offset = 0_u64;
    let mut last_good = 0_u64;
    if stop_after == Some(0) {
        return Ok(recovery);
    }
    loop {
        let mut bytes = Vec::new();
        let read = reader
            .by_ref()
            .take((MAX_OPERATION_JOURNAL_FRAME_BYTES + 2) as u64)
            .read_until(b'\n', &mut bytes)
            .map_err(|error| AgentError::Storage(format!("read operation journal: {error}")))?;
        if read == 0 {
            break;
        }
        offset = offset.checked_add(read as u64).ok_or_else(|| {
            AgentError::RecoveryRequired("operation journal offset overflow".into())
        })?;
        let final_frame = offset == size;
        if !bytes.ends_with(b"\n") {
            if final_frame {
                recovery.truncated_tail = true;
                break;
            }
            return Err(corrupt_operation_journal(path, "partial middle frame"));
        }
        if bytes.len() > MAX_OPERATION_JOURNAL_FRAME_BYTES + 1 {
            return Err(corrupt_operation_journal(path, "oversized complete frame"));
        }
        bytes.pop();
        let parsed = serde_json::from_slice::<StoredOperationFrame>(&bytes)
            .map_err(|error| format!("invalid JSON: {error}"))
            .and_then(|frame| {
                let payload = serde_json::to_vec(&frame.record)
                    .map_err(|error| format!("record serialization failed: {error}"))?;
                if frame.checksum != checksum_hex(&payload) {
                    return Err("checksum mismatch".into());
                }
                Ok(frame.record)
            });
        let record = parsed.map_err(|error| corrupt_operation_journal(path, &error))?;
        record
            .validate()
            .map_err(|error| corrupt_operation_journal(path, &error))?;
        let expected = recovery.last_seq.checked_add(1).ok_or_else(|| {
            AgentError::RecoveryRequired("operation journal sequence overflow".into())
        })?;
        if record.seq != expected {
            return Err(corrupt_operation_journal(path, "non-contiguous sequence"));
        }
        fold_operation_record(&mut recovery, &mut operations, &record)
            .map_err(|error| corrupt_operation_journal(path, &error))?;
        recovery.last_seq = record.seq;
        last_good = offset;
        if recovery.last_seq > MAX_OPERATION_JOURNAL_RECOVERY_RECORDS as u64 {
            return Err(AgentError::RecoveryRequired(format!(
                "operation journal exceeds the {} record recovery limit",
                MAX_OPERATION_JOURNAL_RECOVERY_RECORDS
            )));
        }
        if stop_after == Some(recovery.last_seq) {
            break;
        }
    }
    if let Some(expected) = stop_after
        && recovery.last_seq != expected
    {
        return Err(AgentError::RecoveryRequired(format!(
            "authority checkpoint references future operation journal sequence {expected}; current verified prefix ends at {}",
            recovery.last_seq
        )));
    }
    if recovery.truncated_tail && repair_torn_tail {
        drop(reader);
        file.set_len(last_good).map_err(|error| {
            AgentError::Storage(format!("truncate torn operation journal tail: {error}"))
        })?;
        file.sync_all().map_err(|error| {
            AgentError::Storage(format!("sync repaired operation journal: {error}"))
        })?;
    }
    recovery.operations = operations.into_values().collect();
    recovery
        .operations
        .sort_by_key(|snapshot| snapshot.identity.operation_id.to_string());
    Ok(recovery)
}

fn fold_operation_record(
    recovery: &mut OperationJournalRecovery,
    operations: &mut HashMap<OperationId, OperationSnapshot>,
    record: &OperationJournalRecord,
) -> Result<(), String> {
    match &record.transition {
        OperationJournalTransition::EpochAdvanced { from, to } => {
            if recovery.authority_epoch != *from {
                return Err(format!(
                    "authority epoch gap: current {}, transition {from}->{to}",
                    recovery.authority_epoch
                ));
            }
            recovery.authority_epoch = *to;
        }
        OperationJournalTransition::OperationUpsert { snapshot } => {
            if let Some(previous) = operations.get(&snapshot.identity.operation_id) {
                if previous.identity != snapshot.identity
                    || !valid_recovered_transition(&previous.state, &snapshot.state)
                {
                    return Err(format!(
                        "operation {} identity/state transition is not monotonic",
                        snapshot.identity.operation_id
                    ));
                }
            } else if recovery.compacted_from.is_none()
                && !matches!(
                    snapshot.state,
                    OperationState::Accepted
                        | OperationState::Terminal {
                            terminal: agent_contracts::OperationTerminal::CancelledBeforeCommit,
                            ..
                        }
                )
            {
                return Err(format!(
                    "operation {} first record is not Accepted or a cancellation reservation",
                    snapshot.identity.operation_id
                ));
            }
            operations.insert(snapshot.identity.operation_id, snapshot.as_ref().clone());
        }
        OperationJournalTransition::Compacted { previous } => {
            if recovery.last_seq != 0 || recovery.compacted_from.is_some() {
                return Err(
                    "Compacted baseline must be the first record of a compacted WAL".into(),
                );
            }
            previous.validate()?;
            recovery.authority_epoch = previous.authority_epoch;
            recovery.compacted_from = Some(previous.clone());
        }
    }
    Ok(())
}

fn valid_recovered_transition(previous: &OperationState, next: &OperationState) -> bool {
    let accepted = matches!(
        (previous, next),
        (OperationState::Accepted, OperationState::Executing { .. })
            | (
                OperationState::Accepted,
                OperationState::Terminal {
                    effect_id: None,
                    ..
                }
            )
    );
    let executing_prepared = matches!(
        (previous, next),
        (
            OperationState::Executing {
                effect_id: Some(left),
            },
            OperationState::Prepared { effect_id: right },
        ) if left == right
    );
    // A side-effecting declaration may legitimately return an ordinary
    // value without ever preparing its reserved effect; that path discards
    // the reservation and records a value terminal with no effect id.
    // Every terminal that *does* claim an effect must preserve the exact id
    // already reserved in Executing. This prevents a corrupt recovery row
    // from attaching workspace evidence for one effect to another.
    let executing_terminal = matches!(
        (previous, next),
        (
            OperationState::Executing { effect_id: None },
            OperationState::Terminal {
                effect_id: None,
                ..
            }
        ) | (
            OperationState::Executing { effect_id: Some(_) },
            OperationState::Terminal {
                effect_id: None,
                terminal: agent_contracts::OperationTerminal::CompletedValue,
            }
        )
    ) || matches!(
        (previous, next),
        (
            OperationState::Executing {
                effect_id: Some(left),
            },
            OperationState::Terminal {
                effect_id: Some(right),
                ..
            }
        ) if left == right
    );
    let prepared_commit = matches!(
        (previous, next),
        (OperationState::Prepared { effect_id: left }, OperationState::CommitStarted { effect_id: right }) if left == right
    );
    accepted
        || executing_prepared
        || executing_terminal
        || prepared_commit
        || matches!(
            (previous, next),
            (OperationState::Prepared { effect_id: left }, OperationState::Terminal { effect_id: Some(right), .. }) if left == right
        )
        || matches!(
            (previous, next),
            (OperationState::CommitStarted { effect_id: left }, OperationState::Terminal { effect_id: Some(right), .. }) if left == right
        )
        || previous == next
}

fn checksum_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn corrupt_operation_journal(path: &Path, detail: &str) -> AgentError {
    AgentError::RecoveryRequired(format!(
        "operation journal {} is corrupt: {detail}",
        path.display()
    ))
}

/// EXEC-8: the bounded tail read result — newest rows oldest-first, plus
/// whether the window is complete (the journal holds nothing before it).
pub type ReadTailWindow = (Vec<RuntimeEventEnvelope>, bool);

type HistoryWindow = (TraceWindow, trace_history::HistorySource);

enum JournalCommand {
    Append(Box<RuntimeEventEnvelope>),
    Flush(oneshot::Sender<AgentResult<()>>),
    OpenTail(RunId, oneshot::Sender<AgentResult<Option<TraceWindow>>>),
    OpenHistory(
        RunId,
        TaskId,
        oneshot::Sender<AgentResult<Option<HistoryWindow>>>,
    ),
    FindCompletion(RunId, TaskId, oneshot::Sender<Option<RuntimeEventEnvelope>>),
}

struct TraceWriter {
    bytes: BufWriter<File>,
    completion_index: Option<trace_completion::CompletionIndex>,
}

/// Append-only JSONL trace storage.
///
/// The async hot path only enqueues events. A dedicated blocking writer owns
/// all files. `flush` is the *durability barrier*: because the channel is
/// FIFO, a successful `flush` guarantees every event appended before it has
/// crossed stable storage — the writer drains each `BufWriter` to the OS and
/// then `sync_all`s the file, and a brand-new trace file syncs its directory
/// entry first — which is the turn-commit durability contract. Events
/// buffered in userspace, in the pipe, or in an OS page cache are not
/// durable until the barrier passes.
/// Writer errors are sticky: the first failed write poisons the writer, and
/// every later barrier reports that error instead of pretending the trace
/// is intact.
pub struct FileEventJournal {
    tx: mpsc::Sender<JournalCommand>,
}

impl FileEventJournal {
    /// Inspect an already opened regular trace. The caller pins the trace
    /// beneath its verified session directory. Later appends are outside the
    /// supplied checkpoint boundary.
    pub fn inspect_open_through(
        file: File,
        path: std::path::PathBuf,
        through: u64,
        max: usize,
    ) -> AgentResult<Option<ReadTailWindow>> {
        let metadata = file.metadata().map_err(|error| {
            AgentError::Storage(format!("inspect stored trace {}: {error}", path.display()))
        })?;
        if !metadata.is_file() || max == 0 || through == 0 {
            return Ok(None);
        }
        let window = TraceWindow {
            file,
            path,
            end: metadata.len(),
        };
        let rows = read_trace_window_through(window, max, Some(through))?;
        Ok((rows.0.last().map(|row| row.seq) == Some(through)).then_some(rows))
    }

    /// Inspect an existing trace without creating a journal or taking writer
    /// ownership. The opened file gives the reader a fixed length boundary.
    pub async fn inspect_tail(
        directory: std::path::PathBuf,
        run_id: RunId,
        max: usize,
    ) -> AgentResult<Option<ReadTailWindow>> {
        tokio::task::spawn_blocking(move || {
            open_trace_window(&directory, run_id)?
                .map(|window| read_trace_window(window, max))
                .transpose()
        })
        .await
        .map_err(|error| AgentError::Storage(format!("inspect trace: {error}")))?
    }

    pub async fn open(directory: impl AsRef<Path>) -> AgentResult<Self> {
        let directory = directory.as_ref().to_path_buf();
        tokio::task::spawn_blocking({
            let directory = directory.clone();
            move || {
                fs::create_dir_all(&directory)
                    .map_err(|e| AgentError::Storage(format!("create trace directory: {e}")))
            }
        })
        .await
        .map_err(|e| AgentError::Storage(format!("trace init task: {e}")))??;

        let (tx, mut rx) = mpsc::channel::<JournalCommand>(JOURNAL_BUFFER);
        tokio::task::spawn_blocking(move || {
            let mut writers: HashMap<RunId, TraceWriter> = HashMap::new();
            // Sticky failure: once any write fails, every later barrier
            // reports it and the writer stops touching files — a trace with
            // a gap must never be mistaken for a complete one, and a broken
            // `BufWriter` is not safe to reuse. Appends after the failure
            // are still drained from the channel (the sequence stays
            // consistent) but dropped.
            let mut failed: Option<String> = None;

            while let Some(command) = rx.blocking_recv() {
                match command {
                    JournalCommand::Append(envelope) => {
                        if failed.is_none()
                            && let Err(error) = append_event(&directory, &mut writers, &envelope)
                        {
                            failed = Some(error.to_string());
                        }
                    }
                    JournalCommand::Flush(reply) => {
                        let result = match &failed {
                            Some(error) => Err(AgentError::Storage(error.clone())),
                            None => match flush_all(&directory, &mut writers) {
                                Ok(()) => Ok(()),
                                Err(error) => {
                                    failed = Some(error.to_string());
                                    Err(error)
                                }
                            },
                        };
                        let _ = reply.send(result);
                    }
                    JournalCommand::OpenTail(run_id, reply) => {
                        let result = match &failed {
                            Some(error) => Err(AgentError::Storage(error.clone())),
                            None => match writers
                                .get_mut(&run_id)
                                .map(|writer| flush_trace(&directory, run_id, writer))
                                .transpose()
                            {
                                Ok(_) => open_trace_window(&directory, run_id),
                                Err(error) => {
                                    failed = Some(error.to_string());
                                    Err(error)
                                }
                            },
                        };
                        let _ = reply.send(result);
                    }
                    JournalCommand::FindCompletion(run, task, reply) => {
                        let found = if failed.is_some() {
                            None
                        } else {
                            match writers.get(&run) {
                                Some(writer)
                                    if writer
                                        .completion_index
                                        .as_ref()
                                        .is_some_and(|index| !index.has_pending()) =>
                                {
                                    trace_completion::find(&directory, run, task, true)
                                }
                                Some(_) => None,
                                None => trace_completion::find(&directory, run, task, false),
                            }
                        };
                        let _ = reply.send(found);
                    }
                    JournalCommand::OpenHistory(run, task, reply) => {
                        let result = match &failed {
                            Some(error) => Err(AgentError::Storage(error.clone())),
                            None => open_history_window(&directory, writers.get(&run), run, task),
                        };
                        let _ = reply.send(result);
                    }
                }
            }

            if failed.is_none() {
                let _ = flush_all(&directory, &mut writers);
            }
        });

        Ok(Self { tx })
    }
}

#[async_trait::async_trait]
impl EventJournal for FileEventJournal {
    async fn append(&self, envelope: &RuntimeEventEnvelope) -> AgentResult<()> {
        self.tx
            .send(JournalCommand::Append(Box::new(envelope.clone())))
            .await
            .map_err(|_| AgentError::Storage("event journal writer stopped".into()))
    }

    async fn flush(&self) -> AgentResult<()> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(JournalCommand::Flush(tx))
            .await
            .map_err(|_| AgentError::Storage("event journal writer stopped".into()))?;
        rx.await
            .map_err(|_| AgentError::Storage("event journal flush failed".into()))?
    }

    async fn indexed_task_completion(
        &self,
        run: RunId,
        task: TaskId,
    ) -> AgentResult<Option<RuntimeEventEnvelope>> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(JournalCommand::FindCompletion(run, task, tx))
            .await
            .map_err(|_| AgentError::Storage("event journal writer stopped".into()))?;
        rx.await
            .map_err(|_| AgentError::Storage("event journal index query failed".into()))
    }

    async fn indexed_run_history(
        &self,
        run: RunId,
        task: TaskId,
    ) -> AgentResult<Option<IndexedRunHistory>> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(JournalCommand::OpenHistory(run, task, tx))
            .await
            .map_err(|_| AgentError::Storage("event journal writer stopped".into()))?;
        let Some((window, source)) = rx
            .await
            .map_err(|_| AgentError::Storage("event journal history boundary failed".into()))??
        else {
            return Ok(None);
        };
        tokio::task::spawn_blocking(move || trace_history::read(run, task, window, source))
            .await
            .map_err(|error| {
                AgentError::Storage(format!("event journal history read failed: {error}"))
            })?
    }

    async fn read_tail(&self, run_id: RunId, max: usize) -> AgentResult<Option<ReadTailWindow>> {
        self.read_durable_tail(run_id, max, None).await
    }

    async fn read_tail_through(
        &self,
        run_id: RunId,
        through: u64,
        max: usize,
    ) -> AgentResult<Option<ReadTailWindow>> {
        let rows = self.read_durable_tail(run_id, max, Some(through)).await?;
        Ok(rows.filter(|(rows, _)| rows.last().is_some_and(|row| row.seq == through)))
    }
}

impl FileEventJournal {
    async fn read_durable_tail(
        &self,
        run_id: RunId,
        max: usize,
        through: Option<u64>,
    ) -> AgentResult<Option<ReadTailWindow>> {
        if max == 0 {
            self.flush().await?;
            return Ok(Some((Vec::new(), false)));
        }
        // Capture this run's durable byte boundary in the writer queue.
        // The scan can run off-thread without observing a later partial append.
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(JournalCommand::OpenTail(run_id, tx))
            .await
            .map_err(|_| AgentError::Storage("event journal writer stopped".into()))?;
        let Some(window) = rx
            .await
            .map_err(|_| AgentError::Storage("event journal tail boundary failed".into()))??
        else {
            return Ok(Some((Vec::new(), true)));
        };
        tokio::task::spawn_blocking(move || read_trace_window_through(window, max, through))
            .await
            .map_err(|error| {
                AgentError::Storage(format!("event journal read task failed: {error}"))
            })?
            .map(Some)
    }
}

fn append_event(
    directory: &Path,
    writers: &mut HashMap<RunId, TraceWriter>,
    envelope: &RuntimeEventEnvelope,
) -> AgentResult<()> {
    match writers.entry(envelope.run_id) {
        std::collections::hash_map::Entry::Occupied(_) => {}
        std::collections::hash_map::Entry::Vacant(entry) => {
            let path = trace_path(directory, envelope.run_id);
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .map_err(|e| AgentError::Storage(format!("open trace {}: {e}", path.display())))?;
            // A brand-new trace file needs its directory entry durable
            // before a later barrier can call it stable storage.
            sync_directory(directory)?;
            let completion_index = file
                .metadata()
                .ok()
                .filter(|metadata| metadata.len() == 0)
                .map(|_| trace_completion::CompletionIndex::default());
            entry.insert(TraceWriter {
                bytes: BufWriter::with_capacity(64 * 1024, file),
                completion_index,
            });
        }
    }

    let writer = writers
        .get_mut(&envelope.run_id)
        .ok_or_else(|| AgentError::Storage("trace writer disappeared".into()))?;
    if let Some(index) = writer.completion_index.as_mut() {
        index.advance(envelope.seq);
    }
    if let Some(index) = writer.completion_index.as_mut()
        && matches!(
            &envelope.event,
            RuntimeEvent::TaskCompleted { .. }
                | RuntimeEvent::RuntimeRestored { .. }
                | RuntimeEvent::RunCompleted
        )
    {
        let line = serde_json::to_vec(envelope)
            .map_err(|e| AgentError::Storage(format!("serialize trace event: {e}")))?;
        let offset = writer.bytes.get_ref().metadata().ok().and_then(|metadata| {
            metadata
                .len()
                .checked_add(writer.bytes.buffer().len() as u64)
        });
        if !offset.is_some_and(|offset| index.track(envelope, offset, &line)) {
            writer.completion_index = None;
        }
        writer
            .bytes
            .write_all(&line)
            .map_err(|e| AgentError::Storage(format!("append trace event: {e}")))?;
    } else {
        serde_json::to_writer(&mut writer.bytes, envelope)
            .map_err(|e| AgentError::Storage(format!("serialize trace event: {e}")))?;
    }
    writer
        .bytes
        .write_all(b"\n")
        .map_err(|e| AgentError::Storage(format!("append trace event: {e}")))?;
    Ok(())
}

fn flush_all(directory: &Path, writers: &mut HashMap<RunId, TraceWriter>) -> AgentResult<()> {
    for (&run, writer) in writers {
        flush_trace(directory, run, writer)?;
    }
    Ok(())
}

fn flush_trace(directory: &Path, run: RunId, writer: &mut TraceWriter) -> AgentResult<()> {
    flush_writer(&mut writer.bytes)?;
    if let Some(index) = writer.completion_index.as_mut()
        && index
            .publish(directory, run, writer.bytes.get_ref())
            .is_err()
    {
        writer.completion_index = None;
    }
    Ok(())
}

fn flush_writer(writer: &mut BufWriter<File>) -> AgentResult<()> {
    writer
        .flush()
        .map_err(|e| AgentError::Storage(format!("flush trace: {e}")))?;
    writer
        .get_ref()
        .sync_all()
        .map_err(|e| AgentError::Storage(format!("sync trace: {e}")))
}

fn trace_path(directory: &Path, run_id: RunId) -> PathBuf {
    directory.join(format!("{run_id}.jsonl"))
}

/// EXEC-8 (R2-09): the last `max` envelopes of one run's trace, oldest
/// first, plus whether the file holds MORE rows before that window. The
/// read streams the file line by line and keeps only a ring of `max`
/// decoded rows, so memory stays bounded whatever the journal size. A
/// malformed line fails closed (typed error) instead of silently shortening
/// history; a missing trace is an empty complete window.
/// EXEC-8 残余 (R3-11): hard bounds for one cold-completion tail read —
/// the scan never touches more than this many bytes of the journal no
/// matter how long the run grew, and a single row larger than the line cap
/// fails the read closed (a row that big is itself the typed answer).
pub const MAX_TAIL_SCAN_BYTES: u64 = 8 * 1024 * 1024;
pub const MAX_TAIL_LINE_BYTES: usize = 1024 * 1024;

struct TraceWindow {
    file: File,
    path: PathBuf,
    end: u64,
}

fn open_history_window(
    directory: &Path,
    writer: Option<&TraceWriter>,
    run: RunId,
    task: TaskId,
) -> AgentResult<Option<HistoryWindow>> {
    use trace_history::HistorySource;
    let source = match writer {
        Some(writer) => match writer
            .completion_index
            .as_ref()
            .and_then(|index| index.history(task))
        {
            Some(history) => HistorySource::Live(history),
            None => return Ok(None),
        },
        None => HistorySource::Archived,
    };
    Ok(open_trace_window(directory, run)?.map(|window| (window, source)))
}

fn open_trace_window(directory: &Path, run_id: RunId) -> AgentResult<Option<TraceWindow>> {
    let path = trace_path(directory, run_id);
    let file = match File::open(&path) {
        Ok(file) => file,
        // No trace for this run yet: nothing is journaled, and the window
        // (the whole file) is complete.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let metadata = std::fs::metadata(directory).map_err(|error| {
                AgentError::Storage(format!(
                    "inspect trace directory {}: {error}",
                    directory.display()
                ))
            })?;
            if !metadata.is_dir() {
                return Err(AgentError::Storage(format!(
                    "trace directory {} is not a directory",
                    directory.display()
                )));
            }
            return Ok(None);
        }
        Err(error) => {
            return Err(AgentError::Storage(format!(
                "open trace {}: {error}",
                path.display()
            )));
        }
    };
    let end = file
        .metadata()
        .map_err(|error| AgentError::Storage(format!("stat trace {}: {error}", path.display())))?
        .len();
    Ok(Some(TraceWindow { file, path, end }))
}

fn read_trace_window(window: TraceWindow, max: usize) -> AgentResult<ReadTailWindow> {
    read_trace_window_through(window, max, None)
}

fn read_trace_window_through(
    window: TraceWindow,
    max: usize,
    through: Option<u64>,
) -> AgentResult<ReadTailWindow> {
    let TraceWindow {
        mut file,
        path,
        end,
    } = window;
    let read_error = |error| AgentError::Storage(format!("read trace {}: {error}", path.display()));
    let start = end.saturating_sub(MAX_TAIL_SCAN_BYTES);
    let mut previous = *b"\n";
    if start > 0 {
        file.seek(SeekFrom::Start(start - 1)).map_err(read_error)?;
        file.read_exact(&mut previous).map_err(read_error)?;
    }
    let mut reader = BufReader::new(file.take(end - start));
    if previous[0] != b'\n' {
        // The first suffix may begin in the middle of a UTF-8 character.
        reader.skip_until(b'\n').map_err(read_error)?;
    }
    let mut ring: std::collections::VecDeque<RuntimeEventEnvelope> =
        std::collections::VecDeque::with_capacity(max.min(256));
    let mut overflow = false;
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        let limit = (MAX_TAIL_LINE_BYTES + 2) as u64; // Allow LF or CRLF framing.
        let len = (&mut reader)
            .take(limit)
            .read_until(b'\n', &mut bytes)
            .map_err(read_error)?;
        if len == 0 {
            break;
        }
        let line = match bytes.strip_suffix(b"\n") {
            Some(row) => row.strip_suffix(b"\r").unwrap_or(row),
            None if through.is_some() => {
                return Err(AgentError::Storage(format!(
                    "trace {} ends in a partial row before its checkpoint boundary",
                    path.display()
                )));
            }
            None => bytes.as_slice(),
        };
        if line.len() > MAX_TAIL_LINE_BYTES {
            return Err(AgentError::Storage(format!(
                "trace {} holds a row above the {}-byte single-row cap",
                path.display(),
                MAX_TAIL_LINE_BYTES
            )));
        }
        let line = std::str::from_utf8(line).map_err(|error| {
            AgentError::Storage(format!(
                "trace {} holds an undecodable row: {error}",
                path.display()
            ))
        })?;
        if line.trim().is_empty() {
            continue;
        }
        let envelope: RuntimeEventEnvelope = serde_json::from_str(line).map_err(|error| {
            AgentError::Storage(format!(
                "trace {} holds an undecodable row; the journal read fails closed: {error}",
                path.display()
            ))
        })?;
        if through.is_some_and(|seq| envelope.seq > seq) {
            break;
        }
        if ring.len() == max {
            ring.pop_front();
            overflow = true;
        }
        let reached_boundary = through == Some(envelope.seq);
        ring.push_back(envelope);
        if reached_boundary {
            return Ok((ring.into_iter().collect(), start == 0 && !overflow));
        }
    }
    if through.is_none() && reader.into_inner().limit() != 0 {
        return Err(AgentError::Storage(format!(
            "trace {} shrank during its tail read",
            path.display()
        )));
    }
    Ok((ring.into_iter().collect(), start == 0 && !overflow))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{
        ArgumentDigest, EffectId, OperationJournal, OperationJournalTransition, OperationState,
        OperationTerminal, RunId, RuntimeEvent, ToolOperationIdentity, TurnId,
    };

    fn operation_snapshot(operation_id: OperationId, state: OperationState) -> OperationSnapshot {
        OperationSnapshot {
            identity: ToolOperationIdentity {
                run_id: RunId::new(),
                task_id: None,
                turn_id: TurnId::new(),
                scope_id: None,
                operation_id,
                generation: 1,
                call_id: "call-1".into(),
                tool_name: "fs.read".into(),
                argument_digest: ArgumentDigest::sha256_bytes(b"args"),
            },
            state,
        }
    }

    fn upsert(snapshot: OperationSnapshot) -> OperationJournalTransition {
        OperationJournalTransition::OperationUpsert {
            snapshot: Box::new(snapshot),
        }
    }

    #[test]
    fn operation_journal_round_trips_and_rejects_a_second_writer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, recovery) = FileOperationJournal::open(&path).unwrap();
        assert_eq!(recovery, OperationJournalRecovery::default());
        let operation_id = OperationId::new();
        let accepted = operation_snapshot(operation_id, OperationState::Accepted);
        journal.append_and_sync(&upsert(accepted.clone())).unwrap();
        journal
            .append_and_sync(&OperationJournalTransition::EpochAdvanced { from: 1, to: 2 })
            .unwrap();
        let cached = journal.recover().unwrap();
        assert_eq!(cached.last_seq, 2);
        assert_eq!(cached.authority_epoch, 2);
        assert_eq!(cached.operations, vec![accepted.clone()]);
        assert!(FileOperationJournal::open(&path).is_err());
        drop(journal);

        let (_journal, recovery) = FileOperationJournal::open(&path).unwrap();
        assert_eq!(recovery.last_seq, 2);
        assert_eq!(recovery.authority_epoch, 2);
        assert_eq!(recovery.operations, vec![accepted]);
        assert!(!recovery.truncated_tail);
    }

    #[test]
    fn operation_journal_owner_releases_both_locks_with_live_descriptor_copies() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        let lifecycle_copy = journal._journal_lock.0.try_clone().unwrap();
        let wal_copy = journal.writer.lock().unwrap().file.try_clone().unwrap();
        assert!(FileOperationJournal::open(&path).is_err());
        drop(journal);

        let (_reopened, _) = FileOperationJournal::open(&path).unwrap();
        drop((lifecycle_copy, wal_copy));
    }

    #[test]
    fn authority_marker_is_stable_and_verified_as_an_ancestor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        let initial = journal.authority_checkpoint_marker().unwrap();
        assert_eq!(initial.generation, 1);
        assert_eq!(initial.last_seq, 0);
        assert_eq!(initial.authority_epoch, 1);

        journal
            .append_and_sync(&OperationJournalTransition::EpochAdvanced { from: 1, to: 2 })
            .unwrap();
        let ancestor = journal.authority_checkpoint_marker().unwrap();
        journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        journal
            .validate_authority_checkpoint_marker(&ancestor)
            .unwrap();

        let mut tampered = ancestor.clone();
        tampered.state_digest = AuthorityStateDigest::sha256_bytes(b"tampered");
        assert!(matches!(
            journal.validate_authority_checkpoint_marker(&tampered),
            Err(AgentError::RecoveryRequired(_))
        ));
        let mut future = ancestor.clone();
        future.last_seq = 99;
        assert!(matches!(
            journal.validate_authority_checkpoint_marker(&future),
            Err(AgentError::RecoveryRequired(_))
        ));
        let stable_id = ancestor.journal_id;
        drop(journal);

        let (reopened, _) = FileOperationJournal::open(&path).unwrap();
        assert_eq!(
            reopened.authority_checkpoint_marker().unwrap().journal_id,
            stable_id
        );
        reopened
            .validate_authority_checkpoint_marker(&ancestor)
            .unwrap();
    }

    #[test]
    fn compaction_folds_history_bumps_generation_and_preserves_exact_tip_ancestors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        let empty = journal.compact().unwrap();
        assert_eq!(empty.generation, 1);
        assert_eq!(empty.last_seq, 0);

        let operation_id = OperationId::new();
        let effect_id = EffectId::new();
        let mut snapshot = operation_snapshot(operation_id, OperationState::Accepted);
        journal.append_and_sync(&upsert(snapshot.clone())).unwrap();
        let mid_prefix = journal.authority_checkpoint_marker().unwrap();
        snapshot.state = OperationState::Executing {
            effect_id: Some(effect_id),
        };
        journal.append_and_sync(&upsert(snapshot.clone())).unwrap();
        snapshot.state = OperationState::Terminal {
            effect_id: Some(effect_id),
            terminal: OperationTerminal::Applied {
                durability: agent_contracts::EffectDurability::Durable,
                evidence: None,
            },
        };
        journal.append_and_sync(&upsert(snapshot.clone())).unwrap();
        journal
            .append_and_sync(&OperationJournalTransition::EpochAdvanced { from: 1, to: 2 })
            .unwrap();
        journal
            .append_and_sync(&OperationJournalTransition::EpochAdvanced { from: 2, to: 3 })
            .unwrap();
        assert_eq!(journal.recover().unwrap().last_seq, 5);
        let tip = journal.authority_checkpoint_marker().unwrap();
        assert_eq!(tip.generation, 1);
        assert_eq!(tip.authority_epoch, 3);

        let compacted = journal.compact().unwrap();
        assert_eq!(compacted.generation, 2);
        assert_eq!(compacted.authority_epoch, 3);
        assert_eq!(compacted.last_seq, 2, "Compacted + one folded snapshot");
        assert_eq!(compacted.journal_id, tip.journal_id);
        let recovered = journal.recover().unwrap();
        assert_eq!(recovered.authority_epoch, 3);
        assert_eq!(recovered.operations.len(), 1);
        assert!(matches!(
            recovered.operations[0].state,
            OperationState::Terminal {
                effect_id: Some(id),
                terminal: OperationTerminal::Applied { .. },
            } if id == effect_id
        ));
        journal.validate_authority_checkpoint_marker(&tip).unwrap();
        journal
            .validate_authority_checkpoint_marker(&compacted)
            .unwrap();
        assert!(
            matches!(
                journal.validate_authority_checkpoint_marker(&mid_prefix),
                Err(AgentError::RecoveryRequired(_))
            ),
            "旧代际中间 prefix 在压缩后必须 fail-closed"
        );
        assert!(
            matches!(
                journal.append_and_sync(&OperationJournalTransition::Compacted {
                    previous: compacted.clone(),
                }),
                Err(AgentError::InvalidRequest(_))
            ),
            "Compacted 不能经 append_and_sync 写入"
        );

        drop(journal);
        assert!(!path.exists(), "generation-1 WAL 压缩后应删除");
        let gen2 = path.with_file_name("operations.jsonl.g2");
        assert!(gen2.exists(), "generation-2 WAL 必须存在");

        let (reopened, recovery) = FileOperationJournal::open(&path).unwrap();
        assert_eq!(recovery.last_seq, 2);
        assert_eq!(recovery.authority_epoch, 3);
        assert_eq!(recovery.operations.len(), 1);
        assert!(recovery.compacted_from.is_some());
        reopened.validate_authority_checkpoint_marker(&tip).unwrap();
        reopened
            .validate_authority_checkpoint_marker(&compacted)
            .unwrap();
        let fresh = OperationId::new();
        reopened
            .append_and_sync(&upsert(operation_snapshot(fresh, OperationState::Accepted)))
            .unwrap();
        let after = reopened.recover().unwrap();
        assert_eq!(after.last_seq, 3);
        assert_eq!(after.operations.len(), 2);
        assert_eq!(after.authority_epoch, 3);
    }

    #[test]
    fn authority_marker_rejects_foreign_lineage_and_corrupt_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let path_a = dir.path().join("a.jsonl");
        let path_b = dir.path().join("b.jsonl");
        let (journal_a, _) = FileOperationJournal::open(&path_a).unwrap();
        let marker_a = journal_a.authority_checkpoint_marker().unwrap();
        let (journal_b, _) = FileOperationJournal::open(&path_b).unwrap();
        assert!(matches!(
            journal_b.validate_authority_checkpoint_marker(&marker_a),
            Err(AgentError::RecoveryRequired(_))
        ));
        drop(journal_a);
        fs::write(path_a.with_extension("meta.json"), b"{}").unwrap();
        assert!(matches!(
            FileOperationJournal::open(&path_a),
            Err(AgentError::RecoveryRequired(_))
        ));
    }

    #[test]
    fn authority_journal_never_reuses_metadata_when_the_wal_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        drop(journal);
        fs::remove_file(&path).unwrap();

        assert!(matches!(
            FileOperationJournal::open(&path),
            Err(AgentError::RecoveryRequired(_))
        ));
    }

    #[test]
    fn wal_generation_names_are_exact_and_do_not_treat_suffixes_as_generations() {
        assert_eq!(
            authority_wal_generation_of("operations.jsonl", "operations.jsonl"),
            Some(1)
        );
        assert_eq!(
            authority_wal_generation_of("operations.jsonl.g2", "operations.jsonl"),
            Some(2)
        );
        assert_eq!(
            authority_wal_generation_of("operations.jsonl.g2.bak", "operations.jsonl"),
            None
        );
        assert_eq!(
            authority_wal_generation_of("other.jsonl", "operations.jsonl"),
            None
        );
    }

    #[test]
    fn missing_metadata_with_an_existing_wal_refuses_empty_initialization() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        drop(journal);
        let wal_len = fs::metadata(&path).unwrap().len();
        let meta_path = path.with_extension("meta.json");
        fs::remove_file(&meta_path).unwrap();

        let error = match FileOperationJournal::open(&path) {
            Err(error) => error,
            Ok(_) => panic!("expected RecoveryRequired, opened a new journal"),
        };
        assert!(
            matches!(error, AgentError::RecoveryRequired(ref message) if message.contains("refusing empty initialization")),
            "{error:?}"
        );
        assert_eq!(fs::metadata(&path).unwrap().len(), wal_len);
        assert!(!meta_path.exists(), "must not mint a new journal identity");
    }

    #[test]
    fn missing_metadata_after_compaction_does_not_mint_generation_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        journal.compact().unwrap();
        drop(journal);

        let gen2 = path.with_file_name("operations.jsonl.g2");
        assert!(gen2.exists());
        assert!(!path.exists(), "generation-1 WAL is removed after compact");
        let meta_path = path.with_extension("meta.json");
        fs::remove_file(&meta_path).unwrap();
        // An unpublished next generation must not become the recovery source.
        fs::copy(&gen2, path.with_file_name("operations.jsonl.g3")).unwrap();

        let error = match FileOperationJournal::open(&path) {
            Err(error) => error,
            Ok(_) => panic!("expected RecoveryRequired, opened a new journal"),
        };
        assert!(
            matches!(error, AgentError::RecoveryRequired(ref message) if message.contains("refusing empty initialization")),
            "{error:?}"
        );
        assert!(
            !path.exists(),
            "must not create an empty generation-1 WAL over compacted remnants"
        );
        assert!(!meta_path.exists(), "must not mint a new journal identity");
        assert!(gen2.exists());
    }

    #[test]
    fn replace_file_overwrites_without_leaving_the_destination_absent() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("target.txt");
        let first = dir.path().join("first.txt");
        let second = dir.path().join("second.txt");
        fs::write(&dest, b"old").unwrap();
        fs::write(&first, b"one").unwrap();
        replace_file(&first, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"one");
        assert!(!first.exists());
        fs::write(&second, b"two").unwrap();
        replace_file(&second, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"two");
        assert!(dest.exists());
    }

    #[cfg(windows)]
    #[test]
    fn authority_metadata_publishes_and_compacts_at_a_long_windows_path() {
        use std::os::windows::ffi::OsStrExt;
        let fixture = tempfile::tempdir().unwrap();
        let directory = fixture.path().join("a".repeat(115)).join("b".repeat(115));
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("operations.jsonl");
        assert!(path.as_os_str().encode_wide().count() > 260);
        let operation_id = OperationId::new();
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        journal
            .append_and_sync(&upsert(operation_snapshot(
                operation_id,
                OperationState::Accepted,
            )))
            .unwrap();
        journal.compact().unwrap();
        drop(journal);
        let (_, recovery) = FileOperationJournal::open(&path).unwrap();
        assert!(
            recovery
                .operations
                .iter()
                .any(|operation| operation.identity.operation_id == operation_id)
        );
    }

    #[test]
    fn operation_journal_repairs_only_a_torn_final_frame() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let operation_id = OperationId::new();
        {
            let (journal, _) = FileOperationJournal::open(&path).unwrap();
            journal
                .append_and_sync(&upsert(operation_snapshot(
                    operation_id,
                    OperationState::Accepted,
                )))
                .unwrap();
        }
        let good_len = fs::metadata(&path).unwrap().len();
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(br#"{"record":{"version":1"#)
            .unwrap();
        let (journal, recovery) = FileOperationJournal::open(&path).unwrap();
        assert!(recovery.truncated_tail);
        assert_eq!(recovery.last_seq, 1);
        assert_eq!(fs::metadata(&path).unwrap().len(), good_len);
        drop(journal);

        let (_, second) = FileOperationJournal::open(&path).unwrap();
        assert!(!second.truncated_tail);
        assert_eq!(second.last_seq, 1);
    }

    #[test]
    fn operation_journal_fails_closed_on_middle_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        {
            let (journal, _) = FileOperationJournal::open(&path).unwrap();
            let operation_id = OperationId::new();
            let accepted = operation_snapshot(operation_id, OperationState::Accepted);
            journal.append_and_sync(&upsert(accepted.clone())).unwrap();
            journal
                .append_and_sync(&upsert(OperationSnapshot {
                    identity: accepted.identity,
                    state: OperationState::Terminal {
                        effect_id: None,
                        terminal: OperationTerminal::CancelledBeforeCommit,
                    },
                }))
                .unwrap();
        }
        let mut bytes = fs::read(&path).unwrap();
        let first_newline = bytes.iter().position(|byte| *byte == b'\n').unwrap();
        bytes[first_newline / 2] ^= 1;
        fs::write(&path, bytes).unwrap();
        assert!(matches!(
            FileOperationJournal::open(&path),
            Err(AgentError::RecoveryRequired(_))
        ));
    }

    #[test]
    fn operation_journal_rejects_a_corrupt_complete_final_frame() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        {
            let (journal, _) = FileOperationJournal::open(&path).unwrap();
            journal
                .append_and_sync(&upsert(operation_snapshot(
                    OperationId::new(),
                    OperationState::Accepted,
                )))
                .unwrap();
        }
        let mut bytes = fs::read(&path).unwrap();
        assert_eq!(bytes.last(), Some(&b'\n'));
        let checksum = bytes
            .windows(b"checksum".len())
            .position(|window| window == b"checksum")
            .expect("stored frame includes checksum");
        bytes[checksum + b"checksum".len() + 3] ^= 1;
        fs::write(&path, bytes).unwrap();

        assert!(matches!(
            FileOperationJournal::open(&path),
            Err(AgentError::RecoveryRequired(_))
        ));
    }

    #[test]
    fn operation_journal_never_writes_past_the_recovery_record_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        journal.writer.lock().unwrap().next_seq = MAX_OPERATION_JOURNAL_RECOVERY_RECORDS as u64 + 1;
        let before = fs::metadata(&path).unwrap().len();

        assert!(matches!(
            journal.append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            ))),
            Err(AgentError::RecoveryRequired(_))
        ));
        assert_eq!(fs::metadata(&path).unwrap().len(), before);
    }

    /// G4: an opener that has already snapshotted the generation-1 metadata
    /// (the read the pre-fix open() performed before taking any lock) and
    /// then watches another instance compact and publish generation 2 must
    /// NOT come back as a healthy writer on its stale view: it is rejected
    /// through the lifecycle lock for as long as the first journal lives,
    /// and once that journal is gone the next open follows the PUBLISHED
    /// metadata, never the stale snapshot. Deterministic ordering via
    /// channels; no timing dependence.
    #[test]
    fn a_stale_metadata_opener_is_serialized_by_the_journal_lifecycle_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();

        // The second opener snapshots the metadata BEFORE taking any lock —
        // the deterministic equivalent of the pre-fix read-metadata-first
        // ordering — and stalls on a barrier while the first instance
        // compacts and publishes.
        let (stale_tx, stale_rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let (published_tx, published_rx) = std::sync::mpsc::channel::<()>();
        let (attempt_tx, attempt_rx) = std::sync::mpsc::channel::<Result<(), AgentError>>();
        let opener = std::thread::spawn({
            let path = path.clone();
            move || {
                let stale = fs::read(path.with_extension("meta.json")).unwrap();
                stale_tx.send(stale).unwrap();
                published_rx
                    .recv_timeout(std::time::Duration::from_secs(30))
                    .unwrap();
                let attempt =
                    FileOperationJournal::open(&path).map(|_: (FileOperationJournal, _)| ());
                attempt_tx.send(attempt).unwrap();
            }
        });

        let stale = stale_rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .unwrap();
        let stale_json: serde_json::Value = serde_json::from_slice(&stale).unwrap();
        assert_eq!(
            stale_json["metadata"]["generation"], 1,
            "the barrier must hold the second opener on a pre-compaction snapshot"
        );

        // The first instance compacts and publishes generation 2 while the
        // second opener holds the stale snapshot — and stays alive.
        journal.compact().unwrap();
        published_tx.send(()).unwrap();

        let attempt = attempt_rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .unwrap()
            .unwrap_err();
        assert!(
            matches!(&attempt, AgentError::Storage(message) if message.contains("operations.lock")),
            "the stale opener must be rejected through the lifecycle lock: {attempt}"
        );

        // The first instance stays the sole healthy writer on the published
        // generation; the rejected attempt mutated nothing.
        assert_eq!(journal.authority_checkpoint_marker().unwrap().generation, 2);
        journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        opener.join().unwrap();

        // After the first journal (and its lifecycle lock) is gone, the
        // next open follows the PUBLISHED metadata, not the stale snapshot.
        drop(journal);
        let (reopened, recovery) = FileOperationJournal::open(&path).unwrap();
        assert_eq!(
            reopened.authority_checkpoint_marker().unwrap().generation,
            2
        );
        assert_eq!(recovery.last_seq, 3);
        assert_eq!(recovery.operations.len(), 2);
    }

    /// G4: a foreign writer already owns (holds the OS lock on) the
    /// next-generation candidate path. Compaction must reject with a typed
    /// error and leave the candidate byte-for-byte unchanged — never
    /// truncate/write it before the lock decides ownership.
    #[test]
    fn competing_compaction_is_rejected_without_touching_the_locked_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();

        let candidate_path = path.with_file_name("operations.jsonl.g2");
        let mut candidate = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&candidate_path)
            .unwrap();
        candidate.write_all(b"sentinel-candidate-bytes").unwrap();
        candidate.flush().unwrap();
        candidate.sync_all().unwrap();
        candidate.seek(SeekFrom::Start(0)).unwrap();
        candidate.try_lock().unwrap();
        let sentinel_len = b"sentinel-candidate-bytes".len() as u64;

        let meta_before = fs::read(path.with_extension("meta.json")).unwrap();
        let error = match journal.compact() {
            Ok(_) => panic!("a competed candidate must reject the compaction"),
            Err(error) => error,
        };
        assert!(
            matches!(&error, AgentError::Storage(_)),
            "a competed candidate must surface as a typed storage error: {error}"
        );

        // Byte-for-byte unchanged content and length, read through the
        // owning handle (a second path handle may be fenced by the OS lock).
        let mut content = Vec::new();
        candidate.seek(SeekFrom::Start(0)).unwrap();
        candidate.read_to_end(&mut content).unwrap();
        assert_eq!(content, b"sentinel-candidate-bytes");
        assert_eq!(fs::metadata(&candidate_path).unwrap().len(), sentinel_len);
        assert!(
            matches!(&error, AgentError::Storage(message) if message.contains("lock")),
            "the rejection must name the candidate lock: {error}"
        );
        assert_eq!(
            fs::read(path.with_extension("meta.json")).unwrap(),
            meta_before,
            "a rejected compaction must not publish anything"
        );

        // The writer stays healthy on the current generation.
        assert_eq!(journal.authority_checkpoint_marker().unwrap().generation, 1);
        journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        assert_eq!(journal.recover().unwrap().last_seq, 2);

        // Once the foreign owner releases the candidate, compaction
        // proceeds normally through the same candidate path.
        drop(candidate);
        let marker = journal.compact().unwrap();
        assert_eq!(marker.generation, 2);
        drop(journal);
        let (reopened, recovery) = FileOperationJournal::open(&path).unwrap();
        assert_eq!(
            reopened.authority_checkpoint_marker().unwrap().generation,
            2
        );
        assert_eq!(recovery.operations.len(), 2);
        assert_eq!(recovery.last_seq, 3);
    }

    /// G4: journal writer identity is the stable lifecycle lock file, not
    /// the rotating WAL generation. It exists from first open, survives
    /// compaction, is never unlinked/recreated, and rejects a same-process
    /// second open with the lock named in the error.
    #[test]
    fn journal_lifecycle_lock_is_stable_across_generations_and_double_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let lock_path = path.with_extension("lock");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        assert!(lock_path.exists(), "first open establishes the lock file");
        journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        journal.compact().unwrap();
        assert!(
            lock_path.exists(),
            "the lifecycle lock must not rotate or be unlinked across generations"
        );

        let second = match FileOperationJournal::open(&path) {
            Ok(_) => panic!("a second same-process open must be rejected"),
            Err(error) => error,
        };
        assert!(
            matches!(&second, AgentError::Storage(message) if message.contains("operations.lock")),
            "a second same-process open must be rejected through the lifecycle lock: {second}"
        );
        assert!(
            lock_path.exists(),
            "a rejected open must not remove or recreate the lock file"
        );

        drop(journal);
        let (reopened, _) = FileOperationJournal::open(&path).unwrap();
        assert!(lock_path.exists());
        drop(reopened);
    }

    /// G4: an unlocked next-generation candidate is a leftover of a crashed
    /// (never-published) compaction. The next compaction still succeeds —
    /// the candidate is locked first and only then cleared and rewritten —
    /// and the resulting generation-2 WAL is a valid, recoverable journal.
    #[test]
    fn compaction_reuses_an_unlocked_leftover_candidate_after_locking_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        {
            let (journal, _) = FileOperationJournal::open(&path).unwrap();
            journal
                .append_and_sync(&upsert(operation_snapshot(
                    OperationId::new(),
                    OperationState::Accepted,
                )))
                .unwrap();
        }
        let candidate = path.with_file_name("operations.jsonl.g2");
        fs::write(&candidate, b"partial crashed compaction output").unwrap();

        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        let marker = journal.compact().unwrap();
        assert_eq!(marker.generation, 2);
        drop(journal);

        let (reopened, recovery) = FileOperationJournal::open(&path).unwrap();
        assert_eq!(
            reopened.authority_checkpoint_marker().unwrap().generation,
            2
        );
        assert_eq!(recovery.last_seq, 2);
        assert_eq!(recovery.operations.len(), 1);
        reopened
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        assert_eq!(reopened.recover().unwrap().last_seq, 3);
    }

    /// Unix mirror of the same-process double-open rejection: flock locks
    /// are per open file description, so two independent handles in one
    /// process conflict exactly like cross-process openers. The Windows
    /// (LockFileEx) branch is exercised by
    /// `journal_lifecycle_lock_is_stable_across_generations_and_double_open`;
    /// this `#[cfg(unix)]` mirror was NOT executed in this (Windows)
    /// environment.
    #[cfg(unix)]
    #[test]
    fn unix_same_process_double_open_is_rejected_by_the_lifecycle_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        let second = match FileOperationJournal::open(&path) {
            Ok(_) => panic!("a second same-process open must be rejected"),
            Err(error) => error,
        };
        assert!(
            matches!(&second, AgentError::Storage(message) if message.contains("operations.lock")),
            "{second}"
        );
        drop(journal);
        let _ = FileOperationJournal::open(&path).unwrap();
    }

    /// STORAGE-02: a compaction whose new-WAL creation fails (before the
    /// metadata publish) keeps the writer on the old generation — appends
    /// stay consistent with what the published metadata describes. The
    /// directory squat makes the generation-2 WAL open fail.
    #[test]
    fn compaction_new_wal_failure_keeps_the_old_generation_appendable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        let meta_before = fs::read(path.with_extension("meta.json")).unwrap();

        let new_wal = path.with_file_name("operations.jsonl.g2");
        fs::create_dir(&new_wal).unwrap();
        assert!(
            matches!(journal.compact(), Err(AgentError::Storage(_))),
            "a failed new-WAL creation must surface as a storage error"
        );

        // Nothing was published and the writer never switched: the old
        // generation stays authoritative and remains appendable, exactly
        // like the refused-compaction and metadata-failure paths.
        assert_eq!(
            fs::read(path.with_extension("meta.json")).unwrap(),
            meta_before,
            "a pre-publish failure must not touch the published metadata"
        );
        assert_eq!(journal.authority_checkpoint_marker().unwrap().generation, 1);
        journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        assert_eq!(journal.recover().unwrap().last_seq, 2);

        fs::remove_dir(&new_wal).unwrap();
        drop(journal);
        let (_, recovery) = FileOperationJournal::open(&path).unwrap();
        assert_eq!(recovery.last_seq, 2);
        assert_eq!(recovery.operations.len(), 2);
    }

    /// STORAGE-02 crash window: the metadata publish landed for generation
    /// 2 but the process died before the old WAL was removed. Reopening
    /// follows the published metadata (generation 2), appends go there,
    /// and the leftover generation-1 file is never appended through again.
    #[test]
    fn published_generation_survives_a_crash_before_old_wal_removal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        // Snapshot the generation-1 WAL (the journal holds an exclusive
        // OS lock, so read after dropping it), compact normally (publishes
        // generation 2), then recreate the leftover by hand to model the
        // crash between publish and old-WAL removal.
        drop(journal);
        let g1_bytes = fs::read(&path).unwrap();
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        journal.compact().unwrap();
        drop(journal);
        fs::write(&path, &g1_bytes).unwrap();

        let (reopened, recovery) = FileOperationJournal::open(&path).unwrap();
        assert_eq!(
            reopened.authority_checkpoint_marker().unwrap().generation,
            2,
            "the published metadata must win over the leftover old WAL"
        );
        assert_eq!(recovery.operations.len(), 1);
        reopened
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        // The journal holds an exclusive OS lock on its WAL; read the
        // files only after dropping it.
        drop(reopened);
        let g2_path = path.with_file_name("operations.jsonl.g2");
        let g2_bytes = fs::read(&g2_path).unwrap();
        assert!(
            g2_bytes.len() > fs::read(&path).unwrap().len(),
            "the append must land in the published generation, not the leftover"
        );
        let (_, final_recovery) = FileOperationJournal::open(&path).unwrap();
        // The compacted WAL's baseline is seq 2 (Compacted + one upsert);
        // the append made through the leftover crash state is seq 3.
        assert_eq!(final_recovery.last_seq, 3);
        assert_eq!(final_recovery.operations.len(), 2);
    }

    #[test]
    fn saturated_compaction_is_refused_and_preserves_the_readable_generation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();

        // Saturate the in-memory recovery with the maximum number of
        // distinct live operations: the Compacted baseline raises the
        // output one record past the recovery limit.
        {
            let mut writer = journal.writer.lock().unwrap();
            writer.recovery.operations = (0..MAX_OPERATION_JOURNAL_RECOVERY_RECORDS)
                .map(|_| operation_snapshot(OperationId::new(), OperationState::Accepted))
                .collect();
        }

        assert!(
            matches!(journal.compact(), Err(AgentError::RecoveryRequired(_))),
            "a compaction that would exceed the recovery record limit must be refused"
        );

        // The refusal touched nothing: the old WAL and metadata survive,
        // no switched-generation file claims exist, and the writer still
        // describes generation 1.
        assert!(
            path.exists(),
            "the last readable generation WAL must survive a refused compaction"
        );
        assert!(
            !path.with_file_name("operations.jsonl.g2").exists(),
            "a refused compaction must not leave a switched-generation file"
        );
        assert_eq!(journal.authority_checkpoint_marker().unwrap().generation, 1);
        assert_eq!(journal.recover().unwrap().last_seq, 1);

        // Reopening the journal still describes only the disk truth.
        drop(journal);
        let (reopened, recovery) = FileOperationJournal::open(&path).unwrap();
        assert_eq!(recovery.last_seq, 1);
        assert_eq!(recovery.operations.len(), 1);
        reopened
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        assert_eq!(reopened.recover().unwrap().last_seq, 2);
    }

    #[test]
    fn compaction_metadata_failure_preserves_the_last_readable_generation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        let meta_path = path.with_extension("meta.json");
        let meta_backup = fs::read(&meta_path).unwrap();

        // Squat a directory on the metadata path so the compaction's
        // metadata commit fails after its new WAL was written.
        fs::remove_file(&meta_path).unwrap();
        fs::create_dir(&meta_path).unwrap();

        assert!(
            matches!(journal.compact(), Err(AgentError::Storage(_))),
            "a failed metadata commit must surface as a storage error"
        );

        // The writer never switched: generation 1 stays authoritative and
        // the in-memory recovery still describes the pre-compaction state.
        assert_eq!(journal.authority_checkpoint_marker().unwrap().generation, 1);
        assert_eq!(journal.recover().unwrap().last_seq, 1);

        // Restore the metadata and reopen: the old WAL is intact and
        // writable, so the runtime recovers rather than fencing.
        fs::remove_dir(&meta_path).unwrap();
        fs::write(&meta_path, &meta_backup).unwrap();
        drop(journal);
        let (reopened, recovery) = FileOperationJournal::open(&path).unwrap();
        assert_eq!(recovery.last_seq, 1);
        assert_eq!(recovery.operations.len(), 1);
        reopened
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        assert_eq!(reopened.recover().unwrap().last_seq, 2);
    }

    /// M17-B2: the metadata rename landed but the directory sync failed —
    /// the publish is durably uncertain, so the compaction surfaces
    /// RecoveryRequired and FENCES the writer (no further appends through
    /// the old generation). A fresh open follows the published generation
    /// and keeps appending there; the last readable generation is never
    /// silently abandoned by in-memory state.
    #[test]
    fn compaction_publish_uncertain_failure_fences_the_writer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();

        let _fault = InjectedSyncDirectoryFault::enable();
        let error = journal.compact().unwrap_err();
        assert!(
            matches!(error, AgentError::RecoveryRequired(_)),
            "a post-publish sync failure must be typed as an uncertain publish: {error}"
        );
        drop(_fault);

        // The writer is fenced: an append after the uncertain publish is
        // refused instead of quietly continuing on the old generation.
        assert!(matches!(
            journal.append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            ))),
            Err(AgentError::Storage(_))
        ));

        // The published metadata is the durable truth: a fresh open follows
        // the new generation and appends there.
        drop(journal);
        let (reopened, recovery) = FileOperationJournal::open(&path).unwrap();
        assert_eq!(
            reopened.authority_checkpoint_marker().unwrap().generation,
            2,
            "the published generation must win"
        );
        assert_eq!(recovery.operations.len(), 1);
        reopened
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        assert_eq!(reopened.recover().unwrap().last_seq, 3);
        drop(reopened);
        let g2 = path.with_file_name("operations.jsonl.g2");
        assert!(
            fs::metadata(&g2)
                .map(|metadata| metadata.len() > 0)
                .unwrap_or(false),
            "the post-recovery append must land in the published generation"
        );
    }

    /// Test-scoped fault for the directory-sync cut point (the only failure
    /// that lands after the metadata publish).
    struct InjectedSyncDirectoryFault;
    impl InjectedSyncDirectoryFault {
        fn enable() -> Self {
            SYNC_DIRECTORY_FAULT.with(|cell| cell.set(true));
            Self
        }
    }
    impl Drop for InjectedSyncDirectoryFault {
        fn drop(&mut self) {
            SYNC_DIRECTORY_FAULT.with(|cell| cell.set(false));
        }
    }

    /// H4 test-scoped byte-capacity quota for the WAL append path. Dropping
    /// the guard restores the production threshold.
    struct InjectedWalCapacity;
    impl InjectedWalCapacity {
        fn enable(capacity: u64) -> Self {
            INJECTED_WAL_BYTE_CAPACITY.with(|cell| cell.set(Some(capacity)));
            Self
        }
    }
    impl Drop for InjectedWalCapacity {
        fn drop(&mut self) {
            INJECTED_WAL_BYTE_CAPACITY.with(|cell| cell.set(None));
        }
    }

    /// H4 test-scoped write-phase fault. `torn_tail` fails after the payload
    /// bytes are written but before the trailing newline; `before_sync`
    /// fails after the complete frame is in the file but before `sync_all`.
    struct InjectedWritePhaseFault;
    impl InjectedWritePhaseFault {
        fn torn_tail() -> Self {
            Self::enable(false)
        }
        fn before_sync() -> Self {
            Self::enable(true)
        }
        fn enable(before_sync: bool) -> Self {
            WRITE_PHASE_FAULT.with(|cell| cell.set(Some(before_sync)));
            Self
        }
    }
    impl Drop for InjectedWritePhaseFault {
        fn drop(&mut self) {
            WRITE_PHASE_FAULT.with(|cell| cell.set(None));
        }
    }

    #[test]
    fn operation_journal_rejects_effect_identity_drift() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        let operation_id = OperationId::new();
        let accepted = operation_snapshot(operation_id, OperationState::Accepted);
        journal.append_and_sync(&upsert(accepted.clone())).unwrap();
        let reserved = agent_contracts::EffectId::new();
        journal
            .append_and_sync(&upsert(OperationSnapshot {
                identity: accepted.identity.clone(),
                state: OperationState::Executing {
                    effect_id: Some(reserved),
                },
            }))
            .unwrap();

        let before = fs::metadata(&path).unwrap().len();
        let error = journal
            .append_and_sync(&upsert(OperationSnapshot {
                identity: accepted.identity,
                state: OperationState::Terminal {
                    effect_id: Some(agent_contracts::EffectId::new()),
                    terminal: OperationTerminal::Applied {
                        durability: agent_contracts::EffectDurability::Durable,
                        evidence: None,
                    },
                },
            }))
            .unwrap_err();

        assert!(matches!(error, AgentError::RecoveryRequired(_)));
        assert_eq!(fs::metadata(&path).unwrap().len(), before);
    }

    /// H4 main case: a byte-capacity rejection is decided before any byte is
    /// written, so the WAL is byte-for-byte unchanged and the writer stays
    /// healthy — marker, recovery query and compaction all keep working on
    /// the same handle, and a small frame appends normally once the quota
    /// allows. Only write-phase failures earn the sticky fence.
    #[test]
    fn capacity_rejection_leaves_the_wal_untouched_and_the_writer_healthy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        let marker_before = journal.authority_checkpoint_marker().unwrap();

        // A quota smaller than any frame: the append is rejected pre-write,
        // and the in-call bounded retry finds an empty journal (compaction
        // is a no-op there) and rejects again — explicitly, never looping.
        let _capacity = InjectedWalCapacity::enable(64);
        let error = journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap_err();
        assert!(
            matches!(&error, AgentError::RecoveryRequired(message) if message.contains("hard limit")),
            "the capacity rejection must surface as RecoveryRequired: {error}"
        );
        drop(_capacity);

        // The rejection touched nothing: the WAL is byte-for-byte unchanged
        // (still the empty file open created) and the pre-rejection marker
        // is still valid.
        assert_eq!(
            fs::metadata(&path).unwrap().len(),
            0,
            "a pre-write capacity rejection must not write any WAL byte"
        );
        journal
            .validate_authority_checkpoint_marker(&marker_before)
            .unwrap();

        // The writer is NOT fenced: recovery queries, the marker and
        // compaction all work on the same handle.
        assert_eq!(journal.recover().unwrap().last_seq, 0);
        assert_eq!(journal.authority_checkpoint_marker().unwrap().generation, 1);
        let marker = journal.compact().unwrap();
        assert_eq!(marker.generation, 1, "an empty journal compacts as a no-op");

        // With the quota lifted, the same handle appends normally.
        journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        assert_eq!(journal.recover().unwrap().last_seq, 1);
    }

    /// H4: when compaction actually makes the record fit, the bounded retry
    /// succeeds inside the same append — exactly one compaction, never a
    /// loop — and the retried frame is durable in the published generation.
    #[test]
    fn capacity_rejection_compacts_once_and_the_bounded_retry_appends() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();

        // Nine frames describing ONE live operation (Accepted -> Executing,
        // then idempotent re-upserts): a large WAL that compaction shrinks
        // to a single snapshot.
        let operation_id = OperationId::new();
        let effect_id = EffectId::new();
        let mut snapshot = operation_snapshot(operation_id, OperationState::Accepted);
        journal.append_and_sync(&upsert(snapshot.clone())).unwrap();
        snapshot.state = OperationState::Executing {
            effect_id: Some(effect_id),
        };
        for _ in 0..8 {
            journal.append_and_sync(&upsert(snapshot.clone())).unwrap();
        }
        let generation_len = fs::metadata(&path).unwrap().len();

        // A quota the very next frame would exceed, but the compacted WAL
        // (Compacted baseline + one snapshot) plus that frame fits under.
        let _capacity = InjectedWalCapacity::enable(generation_len);
        let record = journal
            .append_and_sync(&upsert(snapshot.clone()))
            .expect("the bounded compaction retry must make the frame fit");

        assert_eq!(
            record.seq, 3,
            "the retry re-stages the record on the compacted baseline"
        );
        let recovered = journal.recover().unwrap();
        assert_eq!(recovered.last_seq, 3);
        assert_eq!(recovered.operations.len(), 1);
        assert_eq!(recovered.operations[0].identity.operation_id, operation_id);
        assert_eq!(
            journal.authority_checkpoint_marker().unwrap().generation,
            2,
            "exactly one compaction may run inside the rejected append"
        );
        assert!(
            !path.exists(),
            "the compaction superseded generation 1 before the retry"
        );
        let generation2 = path.with_file_name("operations.jsonl.g2");
        assert!(fs::metadata(&generation2).unwrap().len() <= generation_len);

        drop(_capacity);
        drop(journal);
        let (_, recovery) = FileOperationJournal::open(&path).unwrap();
        assert_eq!(recovery.last_seq, 3);
        assert_eq!(recovery.operations.len(), 1);
        assert!(matches!(
            &recovery.operations[0].state,
            OperationState::Executing { effect_id: Some(id) } if *id == effect_id
        ));
    }

    /// H4: when even compaction cannot make the record fit, the append is
    /// refused explicitly — and the writer STAYS healthy: the compaction
    /// that ran inside the rejected append published the new generation,
    /// the old marker remains a verified ancestor, and later compaction and
    /// appends work. The sticky fence is never involved.
    #[test]
    fn capacity_rejection_after_a_futile_compaction_stays_a_healthy_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        let marker_before = journal.authority_checkpoint_marker().unwrap();

        let _capacity = InjectedWalCapacity::enable(64);
        let error = journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap_err();
        assert!(
            matches!(&error, AgentError::RecoveryRequired(message) if message.contains("after compaction")),
            "a still-oversized journal must be refused explicitly after the bounded retry: {error}"
        );
        drop(_capacity);

        // The bounded compaction inside the rejected append DID run and
        // publish generation 2; the old marker is still a verified ancestor
        // of that state.
        assert_eq!(journal.authority_checkpoint_marker().unwrap().generation, 2);
        journal
            .validate_authority_checkpoint_marker(&marker_before)
            .unwrap();

        // The writer was never fenced.
        assert_eq!(journal.recover().unwrap().last_seq, 2);
        let marker = journal.compact().unwrap();
        assert_eq!(marker.generation, 3);

        // With the quota lifted, the same handle appends normally on top of
        // the twice-compacted journal.
        journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        assert_eq!(journal.recover().unwrap().last_seq, 3);
    }

    /// H4 negative control: a torn write (payload bytes landed, newline did
    /// not) still fences the writer strictly — every operation on the
    /// handle is refused — and only a fresh open repairs the tail and
    /// restores service.
    #[test]
    fn partial_write_failure_still_fences_the_writer_until_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        let good_len = fs::metadata(&path).unwrap().len();

        let _fault = InjectedWritePhaseFault::torn_tail();
        let error = journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap_err();
        assert!(
            matches!(&error, AgentError::Storage(message) if message.contains("failed permanently")),
            "a torn write must fence the writer: {error}"
        );
        drop(_fault);

        // The payload bytes reached the WAL without the newline: the tail
        // is torn, so the file is longer than the last good frame.
        assert!(fs::metadata(&path).unwrap().len() > good_len);

        // The fence is sticky: appends, compaction, the marker and recovery
        // queries are all refused on this handle.
        assert!(matches!(
            journal.append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            ))),
            Err(AgentError::Storage(_))
        ));
        assert!(
            matches!(journal.compact(), Err(AgentError::Storage(_))),
            "compaction must stay refused behind the write-phase fence"
        );
        assert!(matches!(journal.recover(), Err(AgentError::Storage(_))));
        assert!(matches!(
            journal.authority_checkpoint_marker(),
            Err(AgentError::Storage(_))
        ));

        // A fresh open repairs the torn tail: the journal serves the last
        // good prefix and appends work again.
        drop(journal);
        let (reopened, recovery) = FileOperationJournal::open(&path).unwrap();
        assert!(recovery.truncated_tail);
        assert_eq!(recovery.last_seq, 1);
        assert_eq!(fs::metadata(&path).unwrap().len(), good_len);
        reopened
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        assert_eq!(reopened.recover().unwrap().last_seq, 2);
    }

    /// H4 negative control: a durability-barrier failure (complete frame in
    /// the file, `sync_all` failed) still fences the writer strictly —
    /// compaction is refused — and a fresh open reconciles from disk truth,
    /// which may already contain the unsynced frame.
    #[test]
    fn sync_failure_still_fences_the_writer_until_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.jsonl");
        let (journal, _) = FileOperationJournal::open(&path).unwrap();
        journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();

        let _fault = InjectedWritePhaseFault::before_sync();
        let error = journal
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap_err();
        assert!(
            matches!(&error, AgentError::Storage(message) if message.contains("failed permanently")),
            "an unsynced frame must fence the writer: {error}"
        );
        drop(_fault);

        // Compaction is refused on the fenced handle — the fence did not
        // get looser because the bytes happened to be complete.
        assert!(
            matches!(journal.compact(), Err(AgentError::Storage(_))),
            "compaction must stay refused behind the write-phase fence"
        );
        assert!(matches!(
            journal.append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            ))),
            Err(AgentError::Storage(_))
        ));

        // Recovery owns the truth: the complete, checksummed frame is
        // served by a fresh open even though sync_all never returned.
        drop(journal);
        let (reopened, recovery) = FileOperationJournal::open(&path).unwrap();
        assert!(!recovery.truncated_tail);
        assert_eq!(recovery.last_seq, 2);
        reopened
            .append_and_sync(&upsert(operation_snapshot(
                OperationId::new(),
                OperationState::Accepted,
            )))
            .unwrap();
        assert_eq!(reopened.recover().unwrap().last_seq, 3);
    }

    fn envelope(run_id: RunId) -> RuntimeEventEnvelope {
        RuntimeEventEnvelope {
            run_id,
            seq: 1,
            timestamp_ms: 0,
            event: RuntimeEvent::RunStarted,
        }
    }

    fn trace_lines(dir: &Path, run_id: RunId) -> usize {
        std::fs::read_to_string(trace_path(dir, run_id))
            .map(|text| text.lines().count())
            .unwrap_or(0)
    }

    /// `flush` is the durability barrier: because the command channel is
    /// FIFO, a successful flush guarantees every append sent before it has
    /// left the process (drained and flushed out of the `BufWriter`s), and
    /// the trace file reflects them.
    #[tokio::test]
    async fn flush_is_a_durability_barrier_over_prior_appends() {
        let dir = std::env::temp_dir().join(format!("journal-barrier-{}", RunId::new()));
        let journal = FileEventJournal::open(&dir).await.unwrap();
        let run = RunId::new();

        for _ in 0..8 {
            journal.append(&envelope(run)).await.unwrap();
        }
        // Nothing durable until the barrier: the file may not exist yet.
        assert!(trace_lines(&dir, run) <= 8);

        journal.flush().await.expect("barrier must succeed");
        assert_eq!(
            trace_lines(&dir, run),
            8,
            "the barrier must have written every prior append"
        );

        // Appends after the barrier are covered by the next one (FIFO).
        journal.append(&envelope(run)).await.unwrap();
        journal.flush().await.unwrap();
        assert_eq!(trace_lines(&dir, run), 9);

        drop(journal);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Writer errors are sticky: once a write fails, every later barrier
    /// reports that failure (never cleared, never mistaken for a complete
    /// trace). A directory squatting on a trace path makes the writer's
    /// open fail on every platform (is-a-directory on unix,
    /// access-denied on windows).
    #[tokio::test]
    async fn writer_errors_are_sticky_at_the_next_barrier() {
        let dir = std::env::temp_dir().join(format!("journal-sticky-{}", RunId::new()));
        fs::create_dir_all(&dir).unwrap();
        let journal = FileEventJournal::open(&dir).await.unwrap();

        let good_run = RunId::new();
        journal.append(&envelope(good_run)).await.unwrap();

        // The next trace path is a directory: the writer cannot open it.
        let bad_run = RunId::new();
        fs::create_dir(trace_path(&dir, bad_run)).unwrap();
        journal.append(&envelope(bad_run)).await.unwrap();

        let first = journal
            .flush()
            .await
            .expect_err("the barrier must surface the write failure");
        assert!(
            first.to_string().contains("open trace"),
            "the failure must name the trace open, got: {first}"
        );
        let second = journal
            .flush()
            .await
            .expect_err("the error is sticky, not cleared");
        assert_eq!(
            second.to_string(),
            first.to_string(),
            "a later barrier must report the same sticky failure"
        );

        drop(journal);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Crash-immediately-after-commit shape: the barrier (flush) is the
    /// crash point. Events past the last barrier live only in the writer's
    /// userspace `BufWriter` and are invisible on disk — a process killed
    /// between barriers loses exactly that tail, never the flushed prefix.
    #[tokio::test]
    async fn events_are_not_durable_until_the_barrier() {
        let dir = std::env::temp_dir().join(format!("journal-crash-{}", RunId::new()));
        fs::create_dir_all(&dir).unwrap();
        let run = RunId::new();

        let journal = FileEventJournal::open(&dir).await.unwrap();
        journal.append(&envelope(run)).await.unwrap();
        journal.append(&envelope(run)).await.unwrap();
        // Barrier 1: two events are durable and visible on disk.
        journal.flush().await.unwrap();
        assert_eq!(trace_lines(&dir, run), 2);

        // Two more events ride the writer's buffer only: until the next
        // barrier they are not on disk, so a crash loses them while the
        // flushed prefix survives.
        journal.append(&envelope(run)).await.unwrap();
        journal.append(&envelope(run)).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(
            trace_lines(&dir, run),
            2,
            "the buffered tail must be invisible on disk until the barrier"
        );

        // The next barrier makes them durable.
        journal.flush().await.unwrap();
        assert_eq!(trace_lines(&dir, run), 4);

        drop(journal);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod exec8_read_tail_tests {
    use super::*;

    fn completion_envelope(run_id: RunId, seq: u64, summary: &str) -> RuntimeEventEnvelope {
        use agent_contracts::{RuntimeEvent, RuntimeEventEnvelope};
        RuntimeEventEnvelope {
            run_id,
            seq,
            timestamp_ms: seq,
            event: RuntimeEvent::TaskCompleted {
                task_id: agent_contracts::TaskId::new(),
                anchor_revision: seq,
                summary: summary.to_string(),
                artifacts: Vec::new(),
                final_output_digest: None,
            },
        }
    }

    /// EXEC-8 (R2-09): the bounded tail read keeps the newest `max` rows
    /// oldest-first, reports window incompleteness honestly, and a malformed
    /// row fails closed instead of silently shortening history.
    #[test]
    fn read_tail_keeps_the_newest_rows_and_reports_window_completeness() {
        let dir = tempfile::tempdir().unwrap();
        let run = RunId::new();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let journal = FileEventJournal::open(dir.path()).await.unwrap();
            for seq in 1..=10u64 {
                journal
                    .append(&completion_envelope(run, seq, &format!("done {seq}")))
                    .await
                    .unwrap();
            }
            journal.flush().await.unwrap();

            // A window smaller than the journal: newest rows, incompleteness
            // reported, order preserved.
            let (rows, complete) = journal.read_tail(run, 4).await.unwrap().unwrap();
            assert!(!complete, "the journal holds rows before this window");
            assert_eq!(rows.len(), 4);
            let seqs: Vec<u64> = rows.iter().map(|row| row.seq).collect();
            assert_eq!(seqs, vec![7, 8, 9, 10], "oldest of the window first");

            // A window at least as large as the journal: everything, and
            // the window is complete.
            let (rows, complete) = journal.read_tail(run, 10).await.unwrap().unwrap();
            assert!(complete);
            assert_eq!(rows.len(), 10);

            // An unknown run: an empty, complete window.
            let (rows, complete) = journal.read_tail(RunId::new(), 4).await.unwrap().unwrap();
            assert!(rows.is_empty() && complete);
        });
    }

    #[test]
    fn read_tail_fails_closed_on_a_corrupted_row() {
        let dir = tempfile::tempdir().unwrap();
        let run = RunId::new();
        let trace = dir.path().join(format!("{run}.jsonl"));
        std::fs::write(&trace, "{\"seq\":1}\n{ not json }\n").unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let journal = FileEventJournal::open(dir.path()).await.unwrap();
            let error = journal.read_tail(run, 8).await.unwrap_err();
            assert!(error.to_string().contains("undecodable"), "{error}");
        });
    }

    #[tokio::test]
    async fn historical_tail_stops_at_exact_watermark_beyond_the_live_tail() {
        let dir = tempfile::tempdir().unwrap();
        let run = RunId::new();
        let journal = FileEventJournal::open(dir.path()).await.unwrap();
        for seq in (1..=320).filter(|&seq| seq != 8) {
            journal
                .append(&completion_envelope(run, seq, "test"))
                .await
                .unwrap();
        }
        assert_eq!(
            journal.read_tail(run, 4).await.unwrap().unwrap().0[0].seq,
            317
        );
        let (rows, complete) = journal.read_tail_through(run, 6, 4).await.unwrap().unwrap();
        assert!(!complete);
        assert_eq!(
            rows.iter().map(|row| row.seq).collect::<Vec<_>>(),
            [3, 4, 5, 6]
        );
        assert!(
            journal
                .read_tail_through(run, 8, 4)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            journal
                .read_tail_through(run, 321, 4)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn read_tail_skips_a_partial_unicode_row_at_the_byte_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let run = RunId::new();
        let first = serde_json::to_string(&completion_envelope(run, 1, "语义验证")).unwrap();
        let last = serde_json::to_string(&completion_envelope(run, 2, "最后一行")).unwrap();
        let split = first.find('语').unwrap() + 1;
        let mut file = File::create(trace_path(dir.path(), run)).unwrap();
        writeln!(file, "{first}").unwrap();
        let padding = MAX_TAIL_SCAN_BYTES as usize + split - first.len() - last.len() - 2;
        write_blank_rows(&mut file, padding);
        writeln!(file, "{last}").unwrap();
        drop(file);

        let window = open_trace_window(dir.path(), run).unwrap().unwrap();
        let (rows, complete) = read_trace_window(window, 2).unwrap();
        assert!(!complete);
        assert_eq!(rows.iter().map(|row| row.seq).collect::<Vec<_>>(), [2]);
    }

    fn write_blank_rows(file: &mut File, padding: usize) {
        let mut blank = [b' '; 4096];
        blank[4095] = b'\n';
        for _ in 0..(padding / blank.len()) {
            file.write_all(&blank).unwrap();
        }
        let remainder = padding % blank.len();
        if remainder != 0 {
            writeln!(file, "{}", " ".repeat(remainder - 1)).unwrap();
        }
    }

    #[test]
    fn read_tail_keeps_a_full_row_at_the_byte_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let run = RunId::new();
        let mut file = File::create(trace_path(dir.path(), run)).unwrap();
        let first = serde_json::to_string(&completion_envelope(run, 1, "boundary")).unwrap();
        write_blank_rows(&mut file, 4096);
        writeln!(file, "{first}").unwrap();
        write_blank_rows(&mut file, MAX_TAIL_SCAN_BYTES as usize - first.len() - 1);
        drop(file);
        let window = open_trace_window(dir.path(), run).unwrap().unwrap();
        let (rows, complete) = read_trace_window(window, 2).unwrap();
        assert!(!complete);
        assert_eq!(rows.iter().map(|row| row.seq).collect::<Vec<_>>(), [1]);
    }

    #[tokio::test]
    async fn read_tail_does_not_observe_writes_after_its_durable_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let run = RunId::new();
        let journal = FileEventJournal::open(dir.path()).await.unwrap();
        journal
            .append(&completion_envelope(run, 1, "durable"))
            .await
            .unwrap();
        let (tx, rx) = oneshot::channel();
        journal
            .tx
            .send(JournalCommand::OpenTail(run, tx))
            .await
            .unwrap();
        let window = rx.await.unwrap().unwrap().unwrap();
        journal
            .append(&completion_envelope(run, 2, "later"))
            .await
            .unwrap();
        journal.flush().await.unwrap();

        let (rows, complete) = read_trace_window(window, 2).unwrap();
        assert!(complete);
        assert_eq!(rows.iter().map(|row| row.seq).collect::<Vec<_>>(), [1]);
        let (rows, complete) = journal.read_tail(run, 2).await.unwrap().unwrap();
        assert!(complete);
        assert_eq!(rows.iter().map(|row| row.seq).collect::<Vec<_>>(), [1, 2]);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn review_existing_locked_trace_is_a_storage_error() {
        use std::os::windows::fs::OpenOptionsExt;
        let temp = tempfile::tempdir().unwrap();
        let journal = FileEventJournal::open(temp.path()).await.unwrap();
        let run = RunId::new();
        let locked = OpenOptions::new()
            .create_new(true)
            .write(true)
            .share_mode(0)
            .open(trace_path(temp.path(), run))
            .unwrap();
        assert!(matches!(
            journal.read_tail(run, 32).await,
            Err(AgentError::Storage(_))
        ));
        drop(locked);
    }

    #[tokio::test]
    async fn review_invalid_trace_parent_does_not_become_empty_history() {
        let temp = tempfile::tempdir().unwrap();
        let non_directory = temp.path().join("not-a-directory");
        std::fs::write(&non_directory, b"exists").unwrap();
        assert!(matches!(
            open_trace_window(&non_directory, RunId::new()),
            Err(AgentError::Storage(_))
        ));
    }
}

#[cfg(test)]
mod exec8_r311_bounds_tests {
    use super::*;
    use agent_contracts::{RuntimeEvent, RuntimeEventEnvelope};

    fn gc_envelope(run: RunId, seq: u64) -> String {
        let envelope = RuntimeEventEnvelope {
            run_id: run,
            seq,
            timestamp_ms: seq,
            event: RuntimeEvent::StorageGc {
                report: Default::default(),
            },
        };
        serde_json::to_string(&envelope).unwrap()
    }

    /// EXEC-8 残余 (R3-11): the tail read is byte-bounded — a journal far
    /// larger than the row ring reports its newest window with
    /// `complete == false` instead of walking the whole file. Rows are
    /// real serialized envelopes.
    #[tokio::test]
    async fn indexed_completion_is_readable_beyond_the_tail_after_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let journal = FileEventJournal::open(dir.path()).await.unwrap();
        let run = RunId::new();
        let task = TaskId::new();
        let event = |seq, event| RuntimeEventEnvelope {
            run_id: run,
            seq,
            timestamp_ms: seq,
            event,
        };
        journal
            .append(&event(
                1,
                RuntimeEvent::TaskCompleted {
                    task_id: task,
                    anchor_revision: 1,
                    summary: "verified old completion".into(),
                    artifacts: Vec::new(),
                    final_output_digest: None,
                },
            ))
            .await
            .unwrap();
        journal.flush().await.unwrap();
        assert!(
            journal
                .indexed_task_completion(run, task)
                .await
                .unwrap()
                .is_some()
        );
        let filler = "x".repeat(512 * 1024);
        for seq in 2..20 {
            journal
                .append(&event(
                    seq,
                    RuntimeEvent::ContextFrameShadow {
                        manifest: filler.clone(),
                    },
                ))
                .await
                .unwrap();
        }
        journal
            .append(&event(20, RuntimeEvent::RunCompleted))
            .await
            .unwrap();
        journal.flush().await.unwrap();
        drop(journal);

        let journal = FileEventJournal::open(dir.path()).await.unwrap();
        let start = std::time::Instant::now();
        let (tail, complete) = journal.read_tail(run, 4096).await.unwrap().unwrap();
        let tail_ms = start.elapsed();
        assert!(!complete && tail.iter().all(|row| row.seq != 1));
        let start = std::time::Instant::now();
        for _ in 0..32 {
            assert_eq!(
                journal
                    .indexed_task_completion(run, task)
                    .await
                    .unwrap()
                    .unwrap()
                    .seq,
                1
            );
        }
        eprintln!(
            "one bounded tail scan: {:?}; 32 indexed reads: {:?}",
            tail_ms,
            start.elapsed()
        );

        // A sealed index is an accelerator. A truncated or moved trace
        // cannot turn the old pointer into a completion receipt.
        File::options()
            .write(true)
            .open(trace_path(dir.path(), run))
            .unwrap()
            .set_len(0)
            .unwrap();
        assert!(
            journal
                .indexed_task_completion(run, task)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn read_tail_reports_an_incomplete_window_when_history_outgrows_the_ring() {
        let dir = tempfile::tempdir().unwrap();
        let run = RunId::new();
        let trace = dir.path().join(format!("{run}.jsonl"));
        let mut body = String::new();
        for seq in 1..=200u64 {
            body.push_str(&gc_envelope(run, seq));
            body.push('\n');
        }
        std::fs::write(&trace, body).unwrap();

        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let journal = FileEventJournal::open(dir.path()).await.unwrap();
            let (rows, complete) = journal
                .read_tail(run, 50)
                .await
                .unwrap()
                .expect("a real journal serves reads");
            assert_eq!(rows.len(), 50, "the ring keeps exactly the newest rows");
            assert!(!complete, "history before the window must be reported");
            assert_eq!(rows.last().unwrap().seq, 200, "newest row is last");
            assert_eq!(rows.first().unwrap().seq, 151, "oldest of the window");
        });
    }

    /// EXEC-8 残余 (R3-11): a single row over the line cap fails the read
    /// closed with a typed error — never served, never silently skipped.
    #[test]
    fn read_tail_fails_closed_on_an_oversized_row() {
        let dir = tempfile::tempdir().unwrap();
        let run = RunId::new();
        let trace = dir.path().join(format!("{run}.jsonl"));
        let mut body = gc_envelope(run, 1);
        body.push('\n');
        body.push_str(&"x".repeat(crate::MAX_TAIL_LINE_BYTES + 1));
        body.push('\n');
        std::fs::write(&trace, body).unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let journal = FileEventJournal::open(dir.path()).await.unwrap();
            let error = journal.read_tail(run, 8).await.unwrap_err();
            assert!(error.to_string().contains("single-row cap"), "{error}");
        });
    }
}
