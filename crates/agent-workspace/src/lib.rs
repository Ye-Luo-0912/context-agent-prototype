use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::task::{Context, Poll};

use agent_contracts::{
    AgentError, AgentResult, ContentDigest, Effect, EffectDurability, EffectReceipt,
    OperationEffectContext, ResourceVersionOracle, RunId, artifact_owner_from_prefix,
    message_looks_like_not_found,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::fs;
use tokio::io::AsyncWrite;
use tokio::sync::OwnedMutexGuard;
use uuid::Uuid;

mod broker;
mod confined;
mod context_checkpoint_files;
#[path = "project_memory/file_revision.rs"]
pub mod file_revision;
mod handles;
mod isolation;
mod journal;
mod process_journal;
mod project_memory;
mod remote_journal;
mod runtime_facts;
mod storage_faults;
pub mod watch;

pub use agent_contracts::{ArtifactLocator, MAX_ARTIFACT_REFERENCE_BYTES};
pub use broker::{
    WINDOW_TRUNCATED_METADATA_KEY, WorkspaceOutputBroker,
    invalidate_file_read_window_after_body_clip,
};
pub use confined::{ConfinedDir, ConfinedFile, ExclusiveFileLock};
pub use context_checkpoint_files::{
    ContextCheckpointBodyGc, ContextCheckpointBodyGcReport, ContextCheckpointFiles,
};
pub use handles::{ArtifactStoreHandle, ConfinedWorkspaceHandle};
pub use isolation::{
    TaskDeliveryCandidate, TaskDeliveryVerification, TaskRuntimeLease, TaskWorkspaceBinding,
    TaskWorkspaceLimits, TaskWorkspaceScope,
};
pub use journal::WorkspaceEffectRecovery;
pub use project_memory::{
    ProjectMemoryCandidate, ProjectMemoryCandidates, ProjectMemoryDiscovery, ProjectMemoryMatch,
    ProjectMemoryProbe, valid_project_session_name,
};
pub use remote_journal::RemoteEffectAck;
pub use runtime_facts::capture_host_runtime_facts;
pub use storage_faults::StorageFaultPlan;

/// One record in the workspace change journal (`.focus-agent/changes.jsonl`).
///
/// Mutations are journaled as a three-phase transaction so a recovery tool
/// can tell exactly what happened. File records track staged/committed/
/// rolled-back content replacement. Directory records track preparation and
/// the stable identity of one committed final component. Kept bounded: old
/// file content is captured only for small files so the journal stays
/// reviewable without duplicating the whole repository.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChangeRecord {
    MutationPrepared {
        tx_id: String,
        timestamp_ms: u64,
        tool: String,
        path: String,
        action: String,
        bytes_before: u64,
        bytes_after: u64,
        before_hash: String,
        after_hash: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        old_content: Option<String>,
    },
    MutationCommitted {
        tx_id: String,
        timestamp_ms: u64,
    },
    MutationRolledBack {
        tx_id: String,
        timestamp_ms: u64,
        reason: String,
    },
    DirectoryPrepared {
        tx_id: String,
        timestamp_ms: u64,
        tool: String,
        path: String,
    },
    DirectoryCommitted {
        tx_id: String,
        timestamp_ms: u64,
        entry_identity: String,
    },
    DirectoryRolledBack {
        tx_id: String,
        timestamp_ms: u64,
        reason: String,
    },
}

impl ChangeRecord {
    /// The journal transaction id shared by every variant — the stable
    /// identity a `work.changes` cursor walks on.
    pub fn tx_id(&self) -> &str {
        match self {
            Self::MutationPrepared { tx_id, .. }
            | Self::MutationCommitted { tx_id, .. }
            | Self::MutationRolledBack { tx_id, .. }
            | Self::DirectoryPrepared { tx_id, .. }
            | Self::DirectoryCommitted { tx_id, .. }
            | Self::DirectoryRolledBack { tx_id, .. } => tx_id,
        }
    }
}

/// Old-content capture limit for `ChangeRecord::MutationPrepared` (bounded
/// journal).
pub const CHANGE_CAPTURE_LIMIT: usize = 256 * 1024;

/// Serialized JSONL frame ceiling. This covers worst-case JSON escaping of
/// the bounded old-content capture while keeping the indivisible append
/// latency and memory use finite.
const MAX_CHANGE_RECORD_BYTES: usize = 2 * 1024 * 1024;
/// Hard ceiling for one ordinary workspace mutation. Large raw results
/// belong in the artifact store; no builtin or capability handle may bypass
/// this boundary by calling `MutationTransaction::prepare` directly.
pub const MAX_MUTATION_BYTES: usize = 4 * 1024 * 1024;

/// 恢复谱系文件名：`.focus-agent/artifacts/<run>/lineage.json`。
const LINEAGE_FILE: &str = "lineage.json";
/// 恢复谱系链上限：最旧的祖先先淘汰。链必须有界。
const MAX_ARTIFACT_RUN_LINEAGE: usize = 32;
/// 谱系文件字节上限；超过按损坏处理（fail closed，不放行任何前代）。
const MAX_ARTIFACT_RUN_LINEAGE_BYTES: usize = 8 * 1024;

/// 恢复谱系记录的持久形状（运行时写、运行时读；模型可写面无法伪造）。
#[derive(Serialize, Deserialize)]
struct ArtifactRunLineage {
    #[serde(default)]
    predecessors: Vec<String>,
}

/// EXEC-3（E07）：一次谱系登记的结果。`unadmitted` 点名没能装入有界文件
/// 的受保护前代——调用方必须以类型化降级呈现，读取保持 fail closed。
pub struct LineageAdmission {
    pub admitted: usize,
    pub unadmitted: Vec<RunId>,
}

/// FNV-1a 64-bit content hash: deterministic across runs and platforms, so
/// a journaled `before_hash`/`after_hash` can be re-derived later without a
/// hash dependency in the workspace crate.
fn content_hash(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{:016x}", hash)
}

/// Hash one already-open regular file without ever reading past the
/// workspace mutation ceiling. The handle, not a path, is the authority.
fn bounded_open_file_revision(
    file: &mut std::fs::File,
    max_bytes: usize,
) -> io::Result<(u64, ContentDigest)> {
    use std::io::{Read, Seek, SeekFrom};

    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "mutation target is not a regular file",
        ));
    }
    if metadata.len() > max_bytes as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "file is {} bytes; workspace mutations are limited to {max_bytes} bytes",
                metadata.len()
            ),
        ));
    }

    file.seek(SeekFrom::Start(0))?;
    let mut hasher = Sha256::new();
    let mut total = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        total = total.saturating_add(read as u64);
        if total > max_bytes as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("file grew beyond the workspace mutation limit of {max_bytes} bytes"),
            ));
        }
        hasher.update(&buffer[..read]);
    }
    Ok((total, ContentDigest::from_bytes(hasher.finalize().into())))
}

/// 身份定位符到仓库内相对路径。URI 本身不再泄露 `.focus-agent` 路径。
fn locator_relative_path(locator: &ArtifactLocator) -> PathBuf {
    let mut path = PathBuf::from(".focus-agent");
    path.push("artifacts");
    path.push(locator.run_id().to_string());
    path.push(locator.owner());
    if let Some(digest) = locator.digest() {
        path.push(digest.to_string());
    } else {
        path.push(format!(
            ".tmp-{}",
            locator
                .staging_id()
                .expect("draft locators always carry a staging id")
        ));
    }
    path
}

/// 流式写入中的暂存制品。`locator()` 是 draft 身份；写完后必须 `seal_artifact`
/// 才得到带内容 digest 的不可变定位符。
pub struct ArtifactDraft {
    file: tokio::fs::File,
    hasher: Sha256,
    run_id: RunId,
    owner: String,
    staging_id: Uuid,
    staging_name: String,
}

impl ArtifactDraft {
    /// 仍在增长的 draft 定位符。完成写入前不得当作 completion 证据。
    pub fn locator(&self) -> ArtifactLocator {
        ArtifactLocator::draft(self.run_id, self.owner.clone(), self.staging_id)
            .expect("draft owner was validated at create")
    }
}

impl AsyncWrite for ArtifactDraft {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        match Pin::new(&mut this.file).poll_write(cx, buf) {
            Poll::Ready(Ok(n)) => {
                this.hasher.update(&buf[..n]);
                Poll::Ready(Ok(n))
            }
            other => other,
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().file).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().file).poll_shutdown(cx)
    }
}

/// 用同一个 pinned handle 流式哈希再 seek 回去，避免 TOCTOU 换文件。
async fn verify_sealed_digest(
    confined: ConfinedFile,
    expected: ContentDigest,
    mut observe: impl FnMut(&[u8]),
) -> AgentResult<ConfinedFile> {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};

    let display = confined.display().to_path_buf();
    let mut file = confined.into_tokio();
    let mut hasher = Sha256::new();
    // This buffer crosses read().await. Keeping it inline inflates every
    // artifact-open/completion future and can overflow default worker stacks
    // while those states are polled. The read bound and pinned handle stay the
    // same; allocate only when a sealed artifact is actually verified.
    let mut buf = vec![0u8; 64 * 1024].into_boxed_slice();
    loop {
        let n = file
            .read(&mut buf)
            .await
            .map_err(|e| AgentError::Io(format!("hash artifact '{}': {e}", display.display())))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        observe(&buf[..n]);
    }
    let actual = ContentDigest::from_bytes(hasher.finalize().into());
    if actual != expected {
        return Err(AgentError::InvalidRequest(format!(
            "artifact content digest mismatch for {}",
            display.display()
        )));
    }
    file.seek(std::io::SeekFrom::Start(0))
        .await
        .map_err(|e| AgentError::Io(format!("rewind artifact '{}': {e}", display.display())))?;
    let std_file = file.try_into_std().map_err(|_| {
        AgentError::Io(format!(
            "artifact handle still busy after digest verify: {}",
            display.display()
        ))
    })?;
    Ok(ConfinedFile::new(std_file, display))
}

/// Open a child directory under a pinned parent, creating it relative to the
/// same handle when absent. A concurrent legitimate creator is harmless; a
/// pre-planted link/reparse point is refused by the subsequent open.
fn open_or_create_child_dir(
    parent: &ConfinedDir,
    name: &std::ffi::OsStr,
    label: &str,
) -> AgentResult<ConfinedDir> {
    match parent.open_child_dir(name) {
        Ok(child) => return Ok(child),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(confined_io_error(
                &format!("open {label} dir"),
                &parent.display().join(name),
                error,
            ));
        }
    }
    match parent.create_child_dir(name) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => {
            return Err(confined_io_error(
                &format!("create {label} dir"),
                &parent.display().join(name),
                error,
            ));
        }
    }
    let child = parent.open_child_dir(name).map_err(|error| {
        confined_io_error(
            &format!("open {label} dir"),
            &parent.display().join(name),
            error,
        )
    })?;
    parent.sync_all().map_err(|error| {
        confined_io_error("sync created runtime directory", parent.display(), error)
    })?;
    Ok(child)
}

/// Convert canonical Windows drive and UNC roots to ordinary absolute
/// spellings. Other verbatim namespaces keep their required prefixes.
fn normalize_canonical(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use std::path::Prefix;

        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return path;
        };
        let (skip, mut normalized) = match prefix.kind() {
            Prefix::VerbatimDisk(_) => (4, Vec::new()),
            Prefix::VerbatimUNC(_, _) => (8, vec![u16::from(b'\\'); 2]),
            _ => return path,
        };
        normalized.extend(path.as_os_str().encode_wide().skip(skip));
        PathBuf::from(std::ffi::OsString::from_wide(&normalized))
    }
    #[cfg(not(windows))]
    {
        path
    }
}

#[derive(Debug, Default)]
struct MutationLockRegistry {
    locks: StdMutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
}

/// Share one in-process mutation lock table per canonical workspace root so
/// multiple sessions inside a single daemon serialize concurrent mutations on
/// the same files while isolated workspaces remain independent.
fn shared_mutation_locks(root: &Path) -> Arc<MutationLockRegistry> {
    use std::sync::OnceLock;

    static REGISTRIES: OnceLock<StdMutex<HashMap<PathBuf, Weak<MutationLockRegistry>>>> =
        OnceLock::new();
    let key = {
        #[cfg(windows)]
        {
            PathBuf::from(root.to_string_lossy().to_lowercase())
        }
        #[cfg(not(windows))]
        {
            root.to_path_buf()
        }
    };
    let table = REGISTRIES.get_or_init(|| StdMutex::new(HashMap::new()));
    let mut guard = table
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.retain(|_, entry| entry.strong_count() > 0);
    if let Some(existing) = guard.get(&key).and_then(Weak::upgrade) {
        return existing;
    }
    let created = Arc::new(MutationLockRegistry::default());
    guard.insert(key, Arc::downgrade(&created));
    created
}

impl MutationLockRegistry {
    async fn acquire_key(&self, key: &str) -> OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self
                .locks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // Weak entries make the registry bounded by active/waiting
            // mutations rather than by every path ever edited.
            locks.retain(|_, lock| lock.strong_count() > 0);
            if let Some(lock) = locks.get(key).and_then(Weak::upgrade) {
                lock
            } else {
                let lock = Arc::new(tokio::sync::Mutex::new(()));
                locks.insert(key.to_string(), Arc::downgrade(&lock));
                lock
            }
        };
        lock.lock_owned().await
    }
}

struct MutationLeaseGroup {
    _guards: Vec<OwnedMutexGuard<()>>,
}

impl std::fmt::Debug for MutationLeaseGroup {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MutationLeaseGroup")
            .field("paths", &self._guards.len())
            .finish()
    }
}

fn mutation_lock_key(relative: &str) -> String {
    let normalized = relative.replace('\\', "/");
    #[cfg(windows)]
    {
        // Windows workspace paths are normally case-insensitive. It is safe
        // to over-serialize a case-sensitive directory; under-serializing
        // aliases could permit two in-process writers to race.
        normalized.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        normalized
    }
}

#[derive(Debug, Clone)]
pub struct Workspace {
    root: PathBuf,
    state_dir: PathBuf,
    /// Trusted host allocation; task truth still belongs to RuntimeActor.
    task_binding: Option<Arc<TaskWorkspaceBinding>>,
    project_memory: Option<Arc<project_memory::ProjectMemoryScope>>,
    retain_project_predecessor: bool,
    project_archive: bool,
    revise_project_note: bool,
    /// Pinned handle for the trusted runtime state tree.  The default state
    /// directory is a child of `root`; benchmark integrations may place it
    /// outside the task tree so artifact collection cannot capture journals,
    /// checkpoints or model-facing runtime artifacts.
    state_handle: Arc<ConfinedDir>,
    effect_journal: Arc<journal::WorkspaceEffectJournal>,
    process_journal: Arc<process_journal::ProcessEffectJournal>,
    remote_journal: Arc<remote_journal::RemoteEffectJournal>,
    mutation_locks: Arc<MutationLockRegistry>,
    change_journal_lock: Arc<StdMutex<()>>,
    /// Inert unless a fixture arms a plan through
    /// [`Self::arm_storage_faults`]; default behavior never reads it.
    storage_faults: storage_faults::SharedFaultPlan,
}

/// One existing-file snapshot and the journal transaction that owns its
/// mutation lease. The exact bytes are read once after every batch lease is
/// acquired; callers transform those bytes and then consume the transaction
/// into `prepare`.
pub struct MutationSnapshot {
    transaction: MutationTransaction,
    bytes: Vec<u8>,
}

/// Result of preparing one explicit directory creation. Existing
/// directories are an idempotent value result; only an absent final
/// component becomes a Core-committed effect.
pub enum DirectoryCreationPreparation {
    AlreadyExists { relative: String },
    Prepared(Box<PreparedDirectoryCreation>),
}

impl DirectoryCreationPreparation {
    pub fn relative_path(&self) -> &str {
        match self {
            Self::AlreadyExists { relative } => relative,
            Self::Prepared(prepared) => &prepared.relative_target,
        }
    }
}

impl MutationSnapshot {
    pub fn relative_path(&self) -> &str {
        &self.transaction.relative
    }

    pub fn revision(&self) -> ContentDigest {
        self.transaction
            .before_revision
            .expect("existing regular-file snapshots always carry a revision")
    }

    pub fn into_parts(self) -> (MutationTransaction, Vec<u8>) {
        (self.transaction, self.bytes)
    }
}

impl Workspace {
    /// Read sealed user dialogue for a host's offline session search. The
    /// caller supplies its verified session state root, not a workspace path
    /// or a path derived from the artifact reference.
    pub fn read_session_input(state_root: &Path, reference: &str) -> AgentResult<String> {
        use std::{ffi::OsStr, io::Read as _};

        let locator = ArtifactLocator::parse_sealed(reference)
            .map_err(|_| AgentError::InvalidRequest("invalid session input reference".into()))?;
        let expected = locator
            .digest()
            .filter(|_| locator.owner() == "user-input")
            .ok_or_else(|| AgentError::InvalidRequest("not a session input reference".into()))?;
        let bytes = (|| -> io::Result<Vec<u8>> {
            let dir = ConfinedDir::open_root(state_root)?
                .open_child_dir(OsStr::new("artifacts"))?
                .open_child_dir(OsStr::new(&locator.run_id().to_string()))?
                .open_child_dir(OsStr::new("user-input"))?;
            let file = dir.open_existing(OsStr::new(&expected.to_string()))?;
            let mut bytes = Vec::new();
            file.take(agent_contracts::USER_INPUT_MAX_BYTES as u64 + 1)
                .read_to_end(&mut bytes)?;
            Ok(bytes)
        })()
        .map_err(|error| AgentError::Io(format!("read session input: {error}")))?;
        if bytes.len() > agent_contracts::USER_INPUT_MAX_BYTES
            || ContentDigest::sha256_bytes(&bytes) != expected
        {
            return Err(AgentError::Storage(
                "invalid session input length or digest".into(),
            ));
        }
        String::from_utf8(bytes)
            .map_err(|_| AgentError::Storage("invalid session input UTF-8".into()))
    }

    pub async fn open(root: impl AsRef<Path>) -> AgentResult<Self> {
        Self::open_impl(root.as_ref(), None).await
    }

    /// Open a workspace with trusted runtime state stored outside the task
    /// tree.  `state_dir` is a Core/composition-root choice; model-facing
    /// paths remain confined to `root`, while journals and artifacts use the
    /// pinned state handle.  An external state directory must not be inside
    /// the workspace, otherwise an official artifact collector could still
    /// capture it.
    pub async fn open_with_state_dir(
        root: impl AsRef<Path>,
        state_dir: impl AsRef<Path>,
    ) -> AgentResult<Self> {
        Self::open_impl(root.as_ref(), Some(state_dir.as_ref())).await
    }

    async fn open_impl(root_path: &Path, external_state_dir: Option<&Path>) -> AgentResult<Self> {
        let root = normalize_canonical(
            fs::canonicalize(root_path)
                .await
                .map_err(|e| AgentError::Io(format!("canonicalize workspace: {e}")))?,
        );
        let requested_state_dir = external_state_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(|| root.join(".focus-agent"));
        match fs::create_dir(&requested_state_dir).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => {
                return Err(AgentError::Io(format!(
                    "create state dir {}: {e}",
                    requested_state_dir.display()
                )));
            }
        }
        let state_dir = normalize_canonical(
            fs::canonicalize(&requested_state_dir)
                .await
                .map_err(|e| AgentError::Io(format!("canonicalize state dir: {e}")))?,
        );
        // Validate the state directory before creating anything beneath it.
        // `create_dir_all(requested_state_dir/artifacts)` would otherwise
        // follow a pre-planted symlink/junction and write outside the
        // workspace before we had a chance to inspect its canonical target.
        // The default path is required to remain inside the workspace; an
        // explicit benchmark state path is required to remain outside it.
        let state_is_inside_workspace = state_dir.starts_with(&root);
        if state_dir == root
            || (external_state_dir.is_none() && !state_is_inside_workspace)
            || (external_state_dir.is_some() && state_is_inside_workspace)
        {
            return Err(AgentError::InvalidRequest(format!(
                "runtime state directory is not isolated from the workspace: {}",
                requested_state_dir.display()
            )));
        }
        let state_metadata = fs::metadata(&state_dir)
            .await
            .map_err(|e| AgentError::Io(format!("inspect state dir: {e}")))?;
        if !state_metadata.is_dir() {
            return Err(AgentError::InvalidRequest(format!(
                "runtime state path is not a directory: {}",
                requested_state_dir.display()
            )));
        }
        // Pin the runtime-state path before creating anything underneath it.
        // A path-based `create_dir_all` could be redirected if the directory
        // or `artifacts` child were swapped for a symlink/junction after the
        // canonicalization above.
        let state_handle = if external_state_dir.is_some() {
            ConfinedDir::open_root(&state_dir)
                .map_err(|e| confined_io_error("open runtime state dir", &state_dir, e))?
        } else {
            let root_dir = ConfinedDir::open_root(&root)
                .map_err(|e| AgentError::Io(format!("open workspace root handle: {e}")))?;
            root_dir
                .open_child_dir(std::ffi::OsStr::new(".focus-agent"))
                .map_err(|e| confined_io_error("open runtime state dir", &state_dir, e))?
        };
        open_or_create_child_dir(
            &state_handle,
            std::ffi::OsStr::new("artifacts"),
            "artifacts",
        )?;
        let authority_existed = state_handle
            .open_child_dir(std::ffi::OsStr::new("authority"))
            .is_ok();
        let authority = open_or_create_child_dir(
            &state_handle,
            std::ffi::OsStr::new("authority"),
            "authority",
        )?;
        if !authority_existed {
            state_handle.sync_all().map_err(|error| {
                AgentError::Storage(format!("sync authority parent directory: {error}"))
            })?;
        }
        let effect_journal = Arc::new(journal::WorkspaceEffectJournal::open(authority)?);
        let process_authority = state_handle
            .open_child_dir(std::ffi::OsStr::new("authority"))
            .map_err(|error| {
                confined_io_error(
                    "reopen authority dir for process journal",
                    &state_dir.join("authority"),
                    error,
                )
            })?;
        let process_journal = Arc::new(process_journal::ProcessEffectJournal::open(
            process_authority,
        )?);
        let remote_authority = state_handle
            .open_child_dir(std::ffi::OsStr::new("authority"))
            .map_err(|error| {
                confined_io_error(
                    "reopen authority dir for remote journal",
                    &state_dir.join("authority"),
                    error,
                )
            })?;
        let remote_journal = Arc::new(remote_journal::RemoteEffectJournal::open(remote_authority)?);
        let mutation_locks = shared_mutation_locks(&root);
        Ok(Self {
            root,
            state_dir,
            task_binding: None,
            project_memory: None,
            retain_project_predecessor: false,
            project_archive: false,
            revise_project_note: false,
            state_handle: Arc::new(state_handle),
            effect_journal,
            process_journal,
            remote_journal,
            mutation_locks,
            change_journal_lock: Arc::new(StdMutex::new(())),
            storage_faults: StorageFaultPlan::shared(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    pub fn task_binding(&self) -> Option<&TaskWorkspaceBinding> {
        self.task_binding.as_deref()
    }

    /// Arm a portable storage-full fault plan on this instance. Only
    /// compiled into test builds (`test-faults`); passing `None` disarms
    /// every point again.
    #[cfg(feature = "test-faults")]
    pub fn arm_storage_faults(&self, plan: Option<StorageFaultPlan>) {
        *self
            .storage_faults
            .lock()
            .expect("storage fault plan poisoned") = plan;
    }

    async fn acquire_mutation_keys(&self, mut keys: Vec<String>) -> Arc<MutationLeaseGroup> {
        keys.sort();
        keys.dedup();
        let mut guards = Vec::with_capacity(keys.len());
        for key in keys {
            guards.push(self.mutation_locks.acquire_key(&key).await);
        }
        Arc::new(MutationLeaseGroup { _guards: guards })
    }

    /// Capture one bounded, exact snapshot for every existing target while
    /// holding their shared in-process mutation lease. All canonical lock
    /// keys are acquired in sorted order before any file is read, so two
    /// reversed multi-file batches cannot deadlock and every successful edit
    /// can transform the same bytes its transaction journaled.
    pub async fn begin_existing_mutations(
        &self,
        tool: &str,
        action: &str,
        relatives: &[String],
        max_snapshot_bytes: usize,
    ) -> AgentResult<Vec<MutationSnapshot>> {
        if relatives.is_empty() {
            return Err(AgentError::InvalidRequest(
                "existing mutation snapshot requires at least one target".into(),
            ));
        }
        if max_snapshot_bytes > MAX_MUTATION_BYTES {
            return Err(AgentError::InvalidRequest(format!(
                "mutation snapshot limit {max_snapshot_bytes} exceeds the workspace limit of {MAX_MUTATION_BYTES} bytes"
            )));
        }

        struct Target {
            target: PathBuf,
            target_name: std::ffi::OsString,
            relative: String,
            key: String,
        }

        let mut targets = Vec::with_capacity(relatives.len());
        let mut unique_keys = HashSet::with_capacity(relatives.len());
        for requested in relatives {
            let target = self.resolve_mutation(requested).await?;
            let target_name = target
                .file_name()
                .ok_or_else(|| {
                    AgentError::InvalidRequest(format!("no file name for {}", target.display()))
                })?
                .to_os_string();
            let relative = display_relative(&self.root, &target);
            let key = mutation_lock_key(&relative);
            if !unique_keys.insert(key.clone()) {
                return Err(AgentError::InvalidRequest(format!(
                    "mutation target appears more than once: {relative}"
                )));
            }
            targets.push(Target {
                target,
                target_name,
                relative,
                key,
            });
        }

        let lease_group = self
            .acquire_mutation_keys(targets.iter().map(|target| target.key.clone()).collect())
            .await;
        let mut snapshots = Vec::with_capacity(targets.len());
        for target in targets {
            let parent_rel = target
                .target
                .parent()
                .and_then(|parent| parent.strip_prefix(&self.root).ok())
                .unwrap_or_else(|| Path::new(""));
            let parent = self.confined_existing_parent(parent_rel).await?;
            let file = parent
                .open_existing(&target.target_name)
                .map_err(|error| confined_io_error("open", &target.target, error))?;
            let metadata = file.metadata().map_err(|error| {
                AgentError::Io(format!("metadata {}: {error}", target.target.display()))
            })?;
            if !metadata.is_file() {
                return Err(AgentError::InvalidRequest(format!(
                    "mutation target is not a regular file: {}",
                    target.relative
                )));
            }
            if metadata.len() > max_snapshot_bytes as u64 {
                return Err(AgentError::InvalidRequest(format!(
                    "file is {} bytes; mutation snapshot is limited to {max_snapshot_bytes} bytes",
                    metadata.len()
                )));
            }
            let original_permissions = Some(metadata.permissions());

            use tokio::io::AsyncReadExt;
            let mut bytes = Vec::with_capacity(metadata.len() as usize);
            tokio::fs::File::from_std(file)
                .take(max_snapshot_bytes as u64 + 1)
                .read_to_end(&mut bytes)
                .await
                .map_err(|error| {
                    AgentError::Io(format!("read {}: {error}", target.target.display()))
                })?;
            if bytes.len() > max_snapshot_bytes {
                return Err(AgentError::InvalidRequest(format!(
                    "file grew beyond the mutation snapshot limit of {max_snapshot_bytes} bytes while it was read"
                )));
            }

            let before_revision = ContentDigest::sha256_bytes(&bytes);
            let old_content = (bytes.len() <= CHANGE_CAPTURE_LIMIT)
                .then(|| std::str::from_utf8(&bytes).ok().map(str::to_owned))
                .flatten();
            snapshots.push(MutationSnapshot {
                transaction: MutationTransaction {
                    workspace: self.clone(),
                    parent,
                    target_name: target.target_name,
                    target: target.target,
                    relative: target.relative,
                    tool: tool.to_string(),
                    action: action.to_string(),
                    bytes_before: bytes.len() as u64,
                    target_existed: true,
                    before_hash: content_hash(&bytes),
                    before_revision: Some(before_revision),
                    old_content,
                    original_permissions,
                    tx_id: Uuid::new_v4().to_string(),
                    lease_group: lease_group.clone(),
                    #[cfg(test)]
                    prepare_crash_point: None,
                },
                bytes,
            });
        }
        Ok(snapshots)
    }

    /// Reconcile one exact Core-issued operation/effect identity against the
    /// strict workspace authority journal and current files.
    pub fn reconcile_effect(
        &self,
        context: &OperationEffectContext,
    ) -> AgentResult<WorkspaceEffectRecovery> {
        journal::reconcile_workspace_effect(self, context)
    }

    /// 在子进程 PID 可用后立刻记下 spawn，作为恢复证据。
    pub fn record_process_spawn(
        &self,
        context: &OperationEffectContext,
        pid: u32,
    ) -> AgentResult<()> {
        self.process_journal.record_spawned(context, pid)
    }

    /// Bind a wait receipt to the original Core operation/effect and captured
    /// process lifetime. A repeated receipt cannot close another use of its PID.
    pub fn record_process_exit(
        &self,
        context: &OperationEffectContext,
        pid: u32,
        exit_code: Option<i32>,
    ) -> AgentResult<()> {
        self.process_journal.record_exited(context, pid, exit_code)
    }

    /// Read-only idempotency check before inspecting a numeric process group.
    /// An old confirmed lifetime never observes a newer use of the same PID.
    pub fn process_exit_is_recorded(
        &self,
        context: &OperationEffectContext,
        pid: u32,
        exit_code: Option<i32>,
    ) -> AgentResult<bool> {
        self.process_journal.exit_recorded(context, pid, exit_code)
    }

    /// 发送前先落下远程预约。带幂等键时，未应答的同一键不得再发。
    pub fn record_remote_reserved(
        &self,
        context: &OperationEffectContext,
        idempotency_key: Option<&str>,
    ) -> AgentResult<()> {
        self.remote_journal
            .record_reserved(context, idempotency_key)
    }

    /// 在字节离开本机之前记下 dispatched。崩溃后只能视为可能已发出。
    pub fn record_remote_dispatched(
        &self,
        effect_id: agent_contracts::EffectId,
    ) -> AgentResult<()> {
        self.remote_journal.record_dispatched(effect_id)
    }

    /// 记下对端应答。没有这条记录的 dispatched 调用恢复为 Ambiguous。
    pub fn record_remote_acked(
        &self,
        effect_id: agent_contracts::EffectId,
        ack: RemoteEffectAck,
    ) -> AgentResult<()> {
        self.remote_journal.record_acked(effect_id, ack)
    }

    /// Resolve a user-provided path without allowing absolute paths or `..`
    /// escape, and without letting symlinks, junctions or reparse points
    /// redirect the result outside the workspace root.
    ///
    /// The candidate is walked component by component from the (already
    /// canonical) root; every existing intermediate is canonicalized and its
    /// target verified to stay under the root, so a link anywhere along the
    /// path cannot smuggle the final result outside. Missing tail components
    /// are appended lexically afterwards, which keeps new-file writes working.
    ///
    /// Resolution returns a path *string*; for reads and mutations the
    /// caller should prefer `confined_open_read` / `begin_mutation`, which
    /// fuse validation and open into a directory-handle-relative descent so
    /// a link swap between validation and use cannot redirect the operation.
    pub async fn resolve_relative(&self, relative: impl AsRef<Path>) -> AgentResult<PathBuf> {
        let relative = relative.as_ref();
        if relative.as_os_str().is_empty() {
            return Ok(self.root.clone());
        }
        let clean = clean_relative(relative)?;
        self.confine(clean).await
    }

    /// Resolve a path for a mutation (write/edit): same confinement as
    /// `resolve_relative`, plus a hard rejection of the runtime state
    /// directory, so ordinary tools cannot overwrite traces, checkpoints,
    /// artifacts or the change journal.
    pub async fn resolve_mutation(&self, relative: impl AsRef<Path>) -> AgentResult<PathBuf> {
        let path = self.resolve_relative(relative).await?;
        if self.is_runtime_state_path(&path) {
            return Err(AgentError::InvalidRequest(format!(
                "mutations inside the runtime state directory are not allowed: {}",
                display_relative(&self.root, &path)
            )));
        }
        Ok(path)
    }

    /// 校验身份定位符并返回仓库内相对路径，且必须属于 `run_id`。
    ///
    /// 最终打开仍走 `confined_open_read`。路径形 `artifact://.focus-agent/...`
    /// 不再被接受；sealed 定位符在打开时核验内容 digest。
    pub fn artifact_relative_path_for_run(
        &self,
        reference: &str,
        run_id: RunId,
    ) -> AgentResult<PathBuf> {
        let locator = ArtifactLocator::parse(reference)?;
        locator.ensure_run(run_id)?;
        Ok(locator_relative_path(&locator))
    }

    /// 打开当前 run 的制品。sealed 定位符会对流式哈希结果与 URI digest
    /// 比对；draft 只确认仍是普通文件。返回的字符串永远是规范身份拼写。
    ///
    /// 恢复谱系（CORE-3）：冷恢复后运行时的 run id 会换新，而模型在
    /// 恢复前捕获的 cursor/引用仍指向旧 run 的快照。恢复提交时运行时
    /// 通过 [`Self::admit_artifact_run_lineage`] 把前代 run 登记进当前
    /// run 的谱系文件；这里在 run 不匹配且前代在谱系内时放行——sealed
    /// digest 校验照旧，快照不可变性不变。读取失败一律拒绝（fail
    /// closed），谱系从不放宽 digest 或 confinement。
    pub async fn open_artifact_for_run(
        &self,
        reference: &str,
        run_id: RunId,
    ) -> AgentResult<(String, ConfinedFile)> {
        let locator = ArtifactLocator::parse(reference)?;
        let file = self.open_owned_artifact_file(&locator, run_id).await?;
        let file = match locator.digest() {
            Some(expected) => verify_sealed_digest(file, expected, |_| {}).await?,
            None => file,
        };
        Ok((locator.to_string(), file))
    }

    /// Return a bounded prefix and the total byte length from the same
    /// digest-checked read. No draft or unverified bytes cross this boundary.
    pub async fn read_sealed_artifact_prefix_for_run(
        &self,
        reference: &str,
        run_id: RunId,
        max_bytes: usize,
    ) -> AgentResult<(Vec<u8>, u64)> {
        let locator = ArtifactLocator::parse_sealed(reference)?;
        let file = self.open_owned_artifact_file(&locator, run_id).await?;
        let digest = locator.digest().expect("sealed locator has a digest");
        let mut prefix = Vec::new();
        let mut total = 0u64;
        verify_sealed_digest(file, digest, |chunk| {
            total += chunk.len() as u64;
            let take = chunk.len().min(max_bytes - prefix.len());
            prefix.extend_from_slice(&chunk[..take]);
        })
        .await?;
        Ok((prefix, total))
    }

    async fn open_owned_artifact_file(
        &self,
        locator: &ArtifactLocator,
        run_id: RunId,
    ) -> AgentResult<ConfinedFile> {
        if locator.run_id() != run_id
            && !self
                .artifact_run_lineage_admits(run_id, locator.run_id())
                .await
        {
            locator.ensure_run(run_id)?;
        }
        let relative = locator_relative_path(locator);
        let confined = self.confined_open_state_read(&relative).await?;
        let metadata = confined.metadata().map_err(|e| {
            AgentError::Io(format!(
                "inspect artifact '{}': {e}",
                confined.display().display()
            ))
        })?;
        if !metadata.is_file() {
            return Err(AgentError::InvalidRequest(format!(
                "artifact reference is not a regular file: {locator}"
            )));
        }
        Ok(confined)
    }

    /// 登记恢复谱系：`predecessor`（及其自身的谱系）成为 `current` 可读
    /// 的前代 run。链有界（[`MAX_ARTIFACT_RUN_LINEAGE`]，最旧者先淘汰），
    /// 文件落在运行时持有的 state 目录内，模型可写面无法伪造。原子写
    /// （temp + rename）保证读者只见完整文件。
    pub async fn admit_artifact_run_lineage(
        &self,
        current: RunId,
        predecessor: RunId,
        protected: &[RunId],
    ) -> AgentResult<LineageAdmission> {
        use tokio::io::AsyncWriteExt;

        if current == predecessor {
            return Ok(LineageAdmission {
                admitted: 0,
                unadmitted: Vec::new(),
            });
        }
        // EXEC-3（E07）：有界链以**活跃引用**为保护依据——`protected` 是
        // 恢复状态的检查点载荷里仍然引用着的前代 run，紧跟直接前代之后
        // 装入，绝不因祖先年龄被淘汰；血统祖先随后按新近度填充剩余容量。
        // 容量不够时装入的受保护 run 进入 `unadmitted` 类型化降级——绝不
        // 静默按年代丢弃仍然被引用的前代。
        let mut lineage = vec![predecessor];
        let mut unadmitted = Vec::new();
        for run in protected {
            if *run == predecessor || lineage.contains(run) {
                continue;
            }
            if lineage.len() >= MAX_ARTIFACT_RUN_LINEAGE {
                unadmitted.push(*run);
                continue;
            }
            lineage.push(*run);
        }
        for ancestor in self.artifact_run_lineage(predecessor).await {
            if lineage.len() >= MAX_ARTIFACT_RUN_LINEAGE {
                break;
            }
            if !lineage.contains(&ancestor) {
                lineage.push(ancestor);
            }
        }
        let admitted = lineage.len();
        let payload = serde_json::to_vec(&ArtifactRunLineage {
            predecessors: lineage.iter().map(|run| run.to_string()).collect(),
        })
        .map_err(|e| AgentError::Storage(format!("serialize artifact run lineage: {e}")))?;

        // 当前 run 目录可能尚不存在；ConfinedDir 的 open-or-create 保证
        // 整个下降过程不跟随符号链接。
        let run_dir = self.artifact_run_dir(current)?;
        let staging = format!(".tmp-lineage-{}", Uuid::new_v4());
        let mut file = tokio::fs::File::from_std(
            run_dir
                .create_new_file(std::ffi::OsStr::new(&staging))
                .map_err(|e| {
                    confined_io_error(
                        "create artifact lineage",
                        &run_dir.display().join(&staging),
                        e,
                    )
                })?,
        );
        file.write_all(&payload)
            .await
            .map_err(|e| AgentError::Io(format!("write artifact lineage: {e}")))?;
        let std_file = file.into_std().await;
        run_dir
            .replace_file(
                &std_file,
                std::ffi::OsStr::new(&staging),
                std::ffi::OsStr::new(LINEAGE_FILE),
            )
            .map_err(|e| {
                confined_io_error(
                    "seal artifact lineage",
                    &run_dir.display().join(LINEAGE_FILE),
                    e,
                )
            })?;
        Ok(LineageAdmission {
            admitted,
            unadmitted,
        })
    }

    /// 读取一个 run 的恢复谱系；文件缺失/损坏/超界一律视为空（读路径
    /// fail closed：不认识的前代绝不放行）。
    async fn artifact_run_lineage(&self, run: RunId) -> Vec<RunId> {
        // EXEC-4 (E08)：同句柄 cap+1 小额有界读——文件是否超界在读入阶段
        // 即可判定（8 KiB＋1 字节的内存上界），不再先整读未知长度的文件。
        let Ok(file) = tokio::fs::File::open(
            self.state_dir
                .join("artifacts")
                .join(run.to_string())
                .join(LINEAGE_FILE),
        )
        .await
        else {
            return Vec::new();
        };
        use tokio::io::AsyncReadExt;
        let mut bytes = Vec::new();
        if file
            .take((MAX_ARTIFACT_RUN_LINEAGE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .await
            .is_err()
        {
            return Vec::new();
        }
        if bytes.len() > MAX_ARTIFACT_RUN_LINEAGE_BYTES {
            return Vec::new();
        }
        let Ok(parsed) = serde_json::from_slice::<ArtifactRunLineage>(&bytes) else {
            return Vec::new();
        };
        parsed
            .predecessors
            .into_iter()
            .take(MAX_ARTIFACT_RUN_LINEAGE)
            .filter_map(|run| run.parse::<RunId>().ok())
            .collect()
    }

    /// 前代授权判定：`predecessor` 是否在 `current` 的恢复谱系内。
    async fn artifact_run_lineage_admits(&self, current: RunId, predecessor: RunId) -> bool {
        predecessor != current
            && self
                .artifact_run_lineage(current)
                .await
                .contains(&predecessor)
    }

    async fn confine(&self, clean: PathBuf) -> AgentResult<PathBuf> {
        let mut base = self.root.clone();
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        let mut missing_prefix = false;
        for part in clean.components() {
            // Once a component is missing, every remaining component belongs
            // to that lexical tail. Probing later names against the old base
            // can alias `missing/file.txt` to an existing root `file.txt`.
            if missing_prefix {
                tail.push(part.as_os_str().to_owned());
                continue;
            }
            let candidate = base.join(part);
            match fs::symlink_metadata(&candidate).await {
                Ok(_) => {
                    let canonical =
                        normalize_canonical(fs::canonicalize(&candidate).await.map_err(|e| {
                            AgentError::Io(format!("canonicalize {}: {e}", candidate.display()))
                        })?);
                    if !canonical.starts_with(&self.root) {
                        return Err(AgentError::InvalidRequest(format!(
                            "path resolves outside the workspace: {}",
                            clean.display()
                        )));
                    }
                    base = canonical;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    tail.push(part.as_os_str().to_owned());
                    missing_prefix = true;
                }
                Err(e) => {
                    return Err(AgentError::Io(format!(
                        "inspect {}: {e}",
                        candidate.display()
                    )));
                }
            }
        }
        for part in tail {
            base.push(part);
        }
        Ok(base)
    }

    /// Open a workspace file for reading with validation and open fused
    /// into one directory-handle-relative descent (`openat` style): each
    /// component is opened relative to the already-open parent handle with
    /// link-following disabled, so a link swap between a validation pass
    /// and the open can never redirect the read outside the workspace.
    /// Metadata and content taken through the returned handle refer to the
    /// opened object even if its path is swapped afterwards.
    pub async fn confined_open_read(
        &self,
        relative: impl AsRef<Path>,
    ) -> AgentResult<ConfinedFile> {
        self.confined_open_read_sync(relative.as_ref())
    }

    /// Synchronous form for callers that already own a blocking I/O worker.
    /// Uses the same directory-handle descent as the async entry point.
    pub fn confined_open_read_sync(&self, relative: &Path) -> AgentResult<ConfinedFile> {
        if relative.as_os_str().is_empty() {
            return Err(AgentError::InvalidRequest(
                "cannot open the workspace root as a file".into(),
            ));
        }
        let clean = clean_relative(relative)?;
        let parts: Vec<std::ffi::OsString> = clean
            .components()
            .map(|c| c.as_os_str().to_owned())
            .collect();
        let (last, parents) = parts.split_last().ok_or_else(|| {
            AgentError::InvalidRequest("cannot open the workspace root as a file".into())
        })?;
        let mut dir = ConfinedDir::open_root(&self.root)
            .map_err(|e| AgentError::Io(format!("open workspace root handle: {e}")))?;
        for part in parents {
            let next_display = dir.display().join(part);
            dir = dir
                .open_child_dir(part)
                .map_err(|e| confined_io_error("open dir", &next_display, e))?;
        }
        let file_display = dir.display().join(last);
        let file = dir
            .open_existing(last)
            .map_err(|e| confined_io_error("open", &file_display, e))?;
        Ok(ConfinedFile::new(file, self.root.join(clean)))
    }

    /// Open a runtime artifact through the pinned state handle.  Artifact
    /// locators retain their stable `.focus-agent/...` logical spelling even
    /// when the physical state directory is mounted outside the task root.
    async fn confined_open_state_read(&self, relative: &Path) -> AgentResult<ConfinedFile> {
        let clean = clean_relative(relative)?;
        let mut components = clean.components();
        match components.next() {
            Some(Component::Normal(name)) if name == ".focus-agent" => {}
            _ => {
                return Err(AgentError::InvalidRequest(format!(
                    "runtime artifact path must start with .focus-agent: {}",
                    relative.display()
                )));
            }
        }
        let mut state_relative = PathBuf::new();
        for component in components {
            state_relative.push(component.as_os_str());
        }
        if state_relative.as_os_str().is_empty() {
            return Err(AgentError::InvalidRequest(
                "cannot open the runtime state directory as a file".into(),
            ));
        }
        let parts: Vec<std::ffi::OsString> = state_relative
            .components()
            .map(|component| component.as_os_str().to_owned())
            .collect();
        let (last, parents) = parts.split_last().ok_or_else(|| {
            AgentError::InvalidRequest("cannot open the runtime state directory as a file".into())
        })?;
        let mut dir = self.state_handle.clone();
        for part in parents {
            let next_display = dir.display().join(part);
            dir = Arc::new(dir.open_child_dir(part).map_err(|error| {
                confined_io_error("open runtime state directory", &next_display, error)
            })?);
        }
        let file_display = dir.display().join(last);
        let file = dir
            .open_existing(last)
            .map_err(|error| confined_io_error("open runtime artifact", &file_display, error))?;
        Ok(ConfinedFile::new(file, self.state_dir.join(state_relative)))
    }

    /// SHA-256 hex of a workspace-relative file, matching `fs.read`'s
    /// content revision. Missing paths return `None`. Files above the
    /// canonical workspace mutation cap are skipped (`InvalidRequest`) so
    /// this never becomes an unbounded second full-file ingest path.
    pub async fn resource_revision(&self, key: &str) -> AgentResult<Option<String>> {
        const MAX_REVISION_BYTES: u64 = MAX_MUTATION_BYTES as u64;
        let path = agent_contracts::normalize_resource_path(key);
        if path.is_empty() {
            return Ok(None);
        }
        match self.confined_open_read(&path).await {
            Ok(confined) => {
                let metadata = confined.metadata().map_err(|error| {
                    AgentError::Io(format!(
                        "metadata {}: {error}",
                        confined.display().display()
                    ))
                })?;
                if metadata.len() > MAX_REVISION_BYTES {
                    return Err(AgentError::InvalidRequest(format!(
                        "file is {} bytes; revision lookup is capped at {MAX_REVISION_BYTES}",
                        metadata.len()
                    )));
                }
                use tokio::io::AsyncReadExt;
                let file = confined.into_tokio();
                let mut bytes = Vec::with_capacity(metadata.len() as usize);
                file.take(MAX_REVISION_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .await
                    .map_err(|error| {
                        AgentError::Io(format!("read {path} for revision: {error}"))
                    })?;
                if bytes.len() as u64 > MAX_REVISION_BYTES {
                    return Err(AgentError::InvalidRequest(format!(
                        "file grew beyond the revision lookup limit of {MAX_REVISION_BYTES} bytes while it was read"
                    )));
                }
                Ok(Some(ContentDigest::sha256_bytes(&bytes).to_string()))
            }
            Err(error) if revision_lookup_missing(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Open an already-existing mutation parent through one confined handle
    /// chain. File effects never create directory topology implicitly: a
    /// missing parent is refused before a transaction (and therefore before
    /// any authority intent, staged file, or review evidence) can exist.
    async fn confined_existing_parent(&self, relative: &Path) -> AgentResult<ConfinedDir> {
        let clean = clean_relative(relative)?;
        let mut dir = ConfinedDir::open_root(&self.root)
            .map_err(|e| AgentError::Io(format!("open workspace root handle: {e}")))?;
        let mut display = self.root.clone();
        for part in clean.components() {
            display.push(part.as_os_str());
            // The state directory is a trusted-core-owned region: no
            // mutation may descend into it (mirrors resolve_mutation).
            if self.is_runtime_state_path(&display) {
                return Err(AgentError::InvalidRequest(format!(
                    "mutations inside the runtime state directory are not allowed: {}",
                    display_relative(&self.root, &display)
                )));
            }
            match dir.open_child_dir(part.as_os_str()) {
                Ok(child) => dir = child,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    return Err(AgentError::InvalidRequest(format!(
                        "mutation parent directory not found: {}; file mutations only create a file inside an existing parent directory",
                        display_relative(&self.root, &display)
                    )));
                }
                Err(e) => return Err(confined_io_error("open dir", &display, e)),
            }
        }
        Ok(dir)
    }

    /// Begin a journaled, atomic mutation. The target is confined like
    /// `resolve_mutation` and its old content is captured (bounded) as the
    /// journal backup before anything is written.
    ///
    /// The parent directory must already exist and is confined with validation
    /// and open fused into a directory-handle-relative descent. The staged
    /// temp file and final atomic replace both happen relative to the pinned
    /// handle, so a link swap after validation cannot redirect the write
    /// outside the workspace. The target file itself may be absent; for a
    /// Core-managed write it is staged only after authority preparation,
    /// inside that already-existing parent.
    pub async fn begin_mutation(
        &self,
        tool: &str,
        action: &str,
        relative: impl AsRef<Path>,
    ) -> AgentResult<MutationTransaction> {
        let target = self.resolve_mutation(relative).await?;
        let target_name = target.file_name().ok_or_else(|| {
            AgentError::InvalidRequest(format!("no file name for {}", target.display()))
        })?;
        let relative = display_relative(&self.root, &target);
        let lease_group = self
            .acquire_mutation_keys(vec![mutation_lock_key(&relative)])
            .await;
        let parent_rel = target
            .parent()
            .and_then(|p| p.strip_prefix(&self.root).ok())
            .unwrap_or_else(|| Path::new(""));
        let parent = self.confined_existing_parent(parent_rel).await?;

        let mut bytes_before = 0u64;
        let mut target_existed = false;
        let mut before_hash = content_hash(&[]);
        let mut before_revision = None;
        let mut old_content = None;
        let mut original_permissions = None;
        match parent.open_existing(target_name) {
            Ok(file) => {
                target_existed = true;
                let meta = file
                    .metadata()
                    .map_err(|e| AgentError::Io(format!("metadata {}: {e}", target.display())))?;
                bytes_before = meta.len();
                if meta.is_file() {
                    if meta.len() > MAX_MUTATION_BYTES as u64 {
                        return Err(AgentError::InvalidRequest(format!(
                            "file is {} bytes; workspace mutations are limited to {MAX_MUTATION_BYTES} bytes",
                            meta.len()
                        )));
                    }
                    original_permissions = Some(meta.permissions());

                    // Recovery identity and the optional backup are derived
                    // from the same pinned, bounded read. A file that grows
                    // while being read is rejected at MAX + 1 rather than
                    // turning begin_mutation into unbounded synchronous I/O.
                    let mut file = file;
                    use std::io::Read;
                    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
                    let mut revision_hasher = Sha256::new();
                    let mut captured = if meta.len() <= CHANGE_CAPTURE_LIMIT as u64 {
                        Some(Vec::with_capacity(meta.len() as usize))
                    } else {
                        None
                    };
                    let mut buffer = [0_u8; 64 * 1024];
                    let mut total = 0_usize;
                    loop {
                        let remaining = (MAX_MUTATION_BYTES + 1).saturating_sub(total);
                        if remaining == 0 {
                            return Err(AgentError::InvalidRequest(format!(
                                "file grew beyond the workspace mutation limit of {MAX_MUTATION_BYTES} bytes while it was read"
                            )));
                        }
                        let read =
                            file.read(&mut buffer[..remaining.min(64 * 1024)])
                                .map_err(|e| {
                                    AgentError::Io(format!("read {}: {e}", target.display()))
                                })?;
                        if read == 0 {
                            break;
                        }
                        total += read;
                        if total > MAX_MUTATION_BYTES {
                            return Err(AgentError::InvalidRequest(format!(
                                "file grew beyond the workspace mutation limit of {MAX_MUTATION_BYTES} bytes while it was read"
                            )));
                        }
                        for byte in &buffer[..read] {
                            hash ^= u64::from(*byte);
                            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
                        }
                        revision_hasher.update(&buffer[..read]);
                        if let Some(bytes) = &mut captured {
                            if bytes.len().saturating_add(read) <= CHANGE_CAPTURE_LIMIT {
                                bytes.extend_from_slice(&buffer[..read]);
                            } else {
                                // Metadata can become stale if an external
                                // writer grows the file while it is read.
                                // Never let the journal backup cross its
                                // allocation boundary in that race.
                                captured = None;
                            }
                        }
                    }
                    bytes_before = total as u64;
                    before_hash = format!("{hash:016x}");
                    before_revision =
                        Some(ContentDigest::from_bytes(revision_hasher.finalize().into()));
                    old_content = captured.and_then(|bytes| String::from_utf8(bytes).ok());
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(confined_io_error("inspect", &target, e)),
        }
        Ok(MutationTransaction {
            workspace: self.clone(),
            parent,
            target_name: target_name.to_os_string(),
            target,
            relative,
            tool: tool.to_string(),
            action: action.to_string(),
            bytes_before,
            target_existed,
            before_hash,
            before_revision,
            old_content,
            original_permissions,
            tx_id: Uuid::new_v4().to_string(),
            lease_group,
            #[cfg(test)]
            prepare_crash_point: None,
        })
    }

    /// Prepare creation of exactly one workspace directory. The immediate
    /// parent must already exist; recursive topology is expressed as an
    /// explicit sequence of effects so each component has its own approval,
    /// journal identity and recovery result.
    pub async fn prepare_directory_creation(
        &self,
        tool: &str,
        relative: impl AsRef<Path>,
        effect_context: Option<OperationEffectContext>,
    ) -> AgentResult<DirectoryCreationPreparation> {
        if let Some(context) = &effect_context {
            context.validate().map_err(AgentError::InvalidRequest)?;
        }
        let target = self.resolve_mutation(relative).await?;
        if target == self.root {
            return Err(AgentError::InvalidRequest(
                "cannot create the workspace root".into(),
            ));
        }
        let target_name = target
            .file_name()
            .ok_or_else(|| AgentError::InvalidRequest("directory path has no final name".into()))?
            .to_os_string();
        let relative_target = display_relative(&self.root, &target);
        let lease_group = self
            .acquire_mutation_keys(vec![mutation_lock_key(&relative_target)])
            .await;
        let parent_rel = target
            .parent()
            .and_then(|parent| parent.strip_prefix(&self.root).ok())
            .unwrap_or_else(|| Path::new(""));
        let parent = self.confined_existing_parent(parent_rel).await?;
        match parent.open_child_dir(&target_name) {
            Ok(_) => {
                return Ok(DirectoryCreationPreparation::AlreadyExists {
                    relative: relative_target,
                });
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                if let Ok(entry) = parent.open_existing(&target_name)
                    && entry.metadata().is_ok_and(|metadata| metadata.is_file())
                {
                    return Err(AgentError::InvalidRequest(format!(
                        "directory target is an existing file: {relative_target}"
                    )));
                }
                return Err(confined_io_error("inspect directory", &target, error));
            }
        }

        let tx_id = Uuid::new_v4().to_string();
        if let Some(context) = &effect_context {
            self.effect_journal
                .append_prepared(journal::PreparedEvidence {
                    tx_id: tx_id.clone(),
                    context: context.clone(),
                    relative_target: relative_target.clone(),
                    temp_name: String::new(),
                    target_existed: false,
                    before_hash: String::new(),
                    after_hash: String::new(),
                    bytes_before: 0,
                    bytes_after: 0,
                    entry_kind: journal::WorkspaceEntryKind::Directory,
                })?;
        }
        if let Err(error) = self
            .record_change(ChangeRecord::DirectoryPrepared {
                tx_id: tx_id.clone(),
                timestamp_ms: now_ms(),
                tool: tool.to_string(),
                path: relative_target.clone(),
            })
            .await
        {
            if effect_context.is_some()
                && let Err(rollback_error) = self.effect_journal.append_rolled_back(&tx_id)
            {
                return Err(AgentError::RecoveryRequired(format!(
                    "record directory prepare failed ({error}); close workspace authority intent: {rollback_error}"
                )));
            }
            return Err(error);
        }
        Ok(DirectoryCreationPreparation::Prepared(Box::new(
            PreparedDirectoryCreation {
                workspace: self.clone(),
                parent,
                target_name,
                relative_target,
                tx_id,
                effect_context,
                finished: false,
                _lease_group: lease_group,
                #[cfg(test)]
                crash_after_create: false,
                #[cfg(test)]
                fail_bind_after_create: false,
            },
        )))
    }

    pub async fn write_artifact(
        &self,
        run_id: RunId,
        prefix: &str,
        _extension: &str,
        bytes: &[u8],
    ) -> AgentResult<String> {
        use tokio::io::AsyncWriteExt;

        let mut draft = self.create_artifact(run_id, prefix, _extension).await?;
        draft
            .write_all(bytes)
            .await
            .map_err(|e| AgentError::Io(format!("write artifact: {e}")))?;
        self.seal_artifact(draft).await
    }

    /// 打开仅用于写入的暂存文件。返回的 draft 在 `seal_artifact` 之前
    /// 不得作为不可变证据进入 completion。
    pub async fn create_artifact(
        &self,
        run_id: RunId,
        prefix: &str,
        _extension: &str,
    ) -> AgentResult<ArtifactDraft> {
        let owner = artifact_owner_from_prefix(prefix)?;
        let staging_id = Uuid::new_v4();
        let staging_name = format!(".tmp-{staging_id}");
        let owner_dir = self.artifact_owner_dir(run_id, &owner)?;
        let path = owner_dir.display().join(&staging_name);
        let file = owner_dir
            .create_new_file(std::ffi::OsStr::new(&staging_name))
            .map_err(|e| confined_io_error("create artifact", &path, e))?;
        Ok(ArtifactDraft {
            file: tokio::fs::File::from_std(file),
            hasher: Sha256::new(),
            run_id,
            owner,
            staging_id,
            staging_name,
        })
    }

    /// 把 draft 封成 owner/digest 身份：按写入哈希重命名，不再重读整文件。
    pub async fn seal_artifact(&self, mut draft: ArtifactDraft) -> AgentResult<String> {
        use tokio::io::AsyncWriteExt;

        draft
            .flush()
            .await
            .map_err(|e| AgentError::Io(format!("flush artifact: {e}")))?;
        #[cfg(any(test, feature = "test-faults"))]
        if storage_faults::active_plan(&self.storage_faults)
            .is_some_and(|p| p.refuse_artifact_file_sync)
        {
            return Err(AgentError::Storage(
                StorageFaultPlan::storage_full("artifact file sync").to_string(),
            ));
        }
        draft
            .file
            .sync_all()
            .await
            .map_err(|e| AgentError::Storage(format!("sync artifact bytes: {e}")))?;
        let hasher = std::mem::replace(&mut draft.hasher, Sha256::new());
        let digest = ContentDigest::from_bytes(hasher.finalize().into());
        let locator = ArtifactLocator::sealed(draft.run_id, draft.owner.clone(), digest)?;
        let std_file = draft
            .file
            .try_into_std()
            .map_err(|_| AgentError::Io("artifact handle still busy at seal".into()))?;
        let owner_dir = self.artifact_owner_dir(draft.run_id, &draft.owner)?;
        let digest_name = std::ffi::OsString::from(digest.to_string());
        let staging_name = std::ffi::OsString::from(&draft.staging_name);
        owner_dir
            .replace_file(&std_file, &staging_name, &digest_name)
            .map_err(|e| {
                confined_io_error("seal artifact", &owner_dir.display().join(&digest_name), e)
            })?;
        // Flush file metadata after rename as well (including on Windows),
        // then the owning directory on platforms with directory fsync.
        std_file
            .sync_all()
            .map_err(|e| AgentError::Storage(format!("sync sealed artifact: {e}")))?;
        #[cfg(any(test, feature = "test-faults"))]
        if storage_faults::active_plan(&self.storage_faults)
            .is_some_and(|p| p.refuse_artifact_directory_sync)
        {
            return Err(AgentError::Storage(
                StorageFaultPlan::storage_full("artifact directory sync").to_string(),
            ));
        }
        owner_dir
            .sync_all()
            .map_err(|e| AgentError::Storage(format!("sync sealed artifact directory: {e}")))?;
        Ok(locator.to_string())
    }

    /// 刷新 BufWriter 后再封口，给 shell/process 流式写入复用。
    pub async fn seal_buffered_artifact(
        &self,
        mut artifact: tokio::io::BufWriter<ArtifactDraft>,
    ) -> AgentResult<String> {
        use tokio::io::AsyncWriteExt;

        artifact
            .flush()
            .await
            .map_err(|e| AgentError::Io(format!("flush artifact: {e}")))?;
        // Tokio's BufWriter::into_inner returns the writer directly after flush.
        self.seal_artifact(artifact.into_inner()).await
    }

    /// Pin `.focus-agent/artifacts/<run>` and create the run directory
    /// relative to its already-open parent when needed. No path component is
    /// followed as a symlink/junction, and the returned handle remains the
    /// authority for the subsequent exclusive file creation.
    fn artifact_run_dir(&self, run_id: RunId) -> AgentResult<ConfinedDir> {
        let artifacts = open_or_create_child_dir(
            &self.state_handle,
            std::ffi::OsStr::new("artifacts"),
            "artifacts",
        )?;
        open_or_create_child_dir(
            &artifacts,
            std::ffi::OsStr::new(&run_id.to_string()),
            "artifact run",
        )
    }

    fn artifact_owner_dir(&self, run_id: RunId, owner: &str) -> AgentResult<ConfinedDir> {
        let run_dir = self.artifact_run_dir(run_id)?;
        open_or_create_child_dir(&run_dir, std::ffi::OsStr::new(owner), "artifact owner")
    }

    /// Append a mutation record to the workspace change journal
    /// (`.focus-agent/changes.jsonl`). Mutating tools call this so every
    /// write is visible and reviewable.
    pub async fn record_change(&self, change: ChangeRecord) -> AgentResult<()> {
        let mut line = serde_json::to_string(&change)
            .map_err(|e| AgentError::Storage(format!("serialize change: {e}")))?;
        line.push('\n');
        if line.len() > MAX_CHANGE_RECORD_BYTES {
            return Err(AgentError::Storage(format!(
                "change journal record is {} bytes; the limit is {MAX_CHANGE_RECORD_BYTES} bytes",
                line.len()
            )));
        }
        // This deliberately has no suspension point after taking the lock.
        // Dropping an async caller can therefore happen before a record or
        // after a complete JSON line, never halfway through `write_all`.
        // Mutation staging/rename already uses bounded synchronous confined
        // I/O; keeping this small audit append in the same indivisible poll
        // is cheaper and safer than an independently cancellable async write.
        let _journal_guard = self
            .change_journal_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let journal = self.state_dir.join("changes.jsonl");
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&journal)
            .map_err(|e| AgentError::Storage(format!("open change journal: {e}")))?;
        use std::io::Write;
        file.write_all(line.as_bytes())
            .map_err(|e| AgentError::Storage(format!("append change journal: {e}")))?;
        file.flush()
            .map_err(|e| AgentError::Storage(format!("flush change journal: {e}")))?;
        Ok(())
    }

    fn is_runtime_state_path(&self, path: &Path) -> bool {
        let logical_state = self.root.join(".focus-agent");
        path == logical_state
            || path.starts_with(&logical_state)
            || path == self.state_dir
            || path.starts_with(&self.state_dir)
    }

    /// Read the change journal (B3): the newest records first, bounded by
    /// `limit` and (when supplied) by the exclusive `after_tx` cursor — the
    /// cursor names a transaction, so EVERY phase of that transaction (its
    /// Prepared, Committed and any other record sharing the id) is excluded,
    /// and only records strictly newer than the whole transaction are
    /// returned (R12: a transaction id is not a unique record position, so
    /// the cursor must advance past the entire transaction, never a single
    /// phase). A caller that keeps the oldest returned `tx_id` and asks
    /// again with a LARGER limit walks strictly older records
    /// deterministically.
    ///
    /// Reading is a single sequential pass over the journal with constant
    /// memory: each line is parsed as one [`ChangeRecord`] and only the most
    /// recent `limit` lines are retained. This is safe because
    /// `record_change` writes one JSON line per record and the serializer
    /// escapes embedded newlines, so no bare `\n` byte ever appears inside a
    /// record. A line that fails to parse is a hard Storage error (fail
    /// closed): the journal is owned by this process's own writer. Returns
    /// records newest first, never exceeding `limit`.
    pub async fn read_changes(
        &self,
        limit: usize,
        after_tx: Option<&str>,
    ) -> AgentResult<Vec<ChangeRecord>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        // Same lock as record_change: a read never interleaves a half-appended
        // record, and the whole read is one indivisible poll (no suspension
        // point between lock and close).
        let _journal_guard = self
            .change_journal_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let journal = self.state_dir.join("changes.jsonl");
        let file = match std::fs::File::open(&journal) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(AgentError::Storage(format!("open change journal: {error}"))),
        };
        // Newest-first ring: parsed newest at index 0, capped at `limit`.
        // The cursor names a TRANSACTION, not a single journal record: a
        // write journals multiple phases under the same tx_id (Prepared then
        // Committed), so "cursor reached" must exclude every record of that
        // transaction and only collect records strictly newer than it —
        // otherwise the same transaction's later phases are returned again
        // and the incremental cursor never advances (R12).
        let mut newest: VecDeque<ChangeRecord> = VecDeque::with_capacity(limit);
        let mut after_cursor = after_tx.is_none();
        use std::io::BufRead;
        for line in std::io::BufReader::new(file).lines() {
            let line =
                line.map_err(|e| AgentError::Storage(format!("read change journal: {e}")))?;
            let record: ChangeRecord = serde_json::from_str(&line).map_err(|e| {
                AgentError::Storage(format!("change journal line is not valid JSON: {e}"))
            })?;
            if after_tx == Some(record.tx_id()) {
                // The cursor transaction — Prepared, Committed or any other
                // phase — is at or before the cursor and never collected.
                after_cursor = true;
                continue;
            }
            if !after_cursor {
                // Strictly older than the cursor transaction.
                continue;
            }
            newest.push_front(record);
            if newest.len() > limit {
                // Ring full: this record is older than everything retained.
                newest.pop_back();
            }
        }
        Ok(newest.into_iter().collect())
    }
}

/// Removes a newly-created staging entry unless ownership is explicitly
/// transferred to `PreparedMutation`. The guard is installed immediately
/// after exclusive creation, so every later error or unwind cleans the temp
/// before releasing the path lease.
struct StagedTempCleanup<'a> {
    parent: &'a ConfinedDir,
    temp_name: &'a std::ffi::OsStr,
    file: Option<std::fs::File>,
    armed: bool,
}

impl<'a> StagedTempCleanup<'a> {
    fn new(parent: &'a ConfinedDir, temp_name: &'a std::ffi::OsStr, file: std::fs::File) -> Self {
        Self {
            parent,
            temp_name,
            file: Some(file),
            armed: true,
        }
    }

    fn file_mut(&mut self) -> &mut std::fs::File {
        self.file
            .as_mut()
            .expect("staged cleanup owns the open file")
    }

    fn cleanup_now(&mut self) -> bool {
        let cleaned = cleanup_staged_file(self.parent, self.temp_name, self.file.as_ref());
        if cleaned {
            // Windows deletion is pending until this final handle closes.
            // Unix already unlinked the verified inode. Keep the handle on
            // failure so a retry never degrades into an unverified path-only
            // delete.
            self.file.take();
            self.armed = false;
        }
        cleaned
    }

    fn disarm_and_take_file(&mut self) -> std::fs::File {
        self.armed = false;
        self.file.take().expect("staged cleanup owns the open file")
    }
}

impl Drop for StagedTempCleanup<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.cleanup_now();
        }
    }
}

fn cleanup_staged_file(
    parent: &ConfinedDir,
    temp_name: &std::ffi::OsStr,
    open_file: Option<&std::fs::File>,
) -> bool {
    let removal = match open_file {
        Some(file) => parent.remove_open_file(file, temp_name),
        None => parent.remove_file(temp_name),
    };
    match removal {
        Ok(()) => parent.sync_all().is_ok(),
        // Without an open handle, NotFound proves there is no staging entry
        // left to clean. With a handle it can mean the inode was renamed to
        // an unknown name, so recovery must retain the uncertainty.
        Err(error) if open_file.is_none() && error.kind() == io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

/// One absent final directory component whose creation has been durably
/// prepared but not yet applied. Unlike file replacement there is no staged
/// user-visible topology: commit performs the single mkdir only after Core's
/// generation/intent fence, while rollback merely closes the prepared
/// journal record.
pub struct PreparedDirectoryCreation {
    workspace: Workspace,
    parent: ConfinedDir,
    target_name: std::ffi::OsString,
    relative_target: String,
    tx_id: String,
    effect_context: Option<OperationEffectContext>,
    finished: bool,
    _lease_group: Arc<MutationLeaseGroup>,
    #[cfg(test)]
    crash_after_create: bool,
    #[cfg(test)]
    fail_bind_after_create: bool,
}

impl PreparedDirectoryCreation {
    pub fn tx_id(&self) -> &str {
        &self.tx_id
    }

    #[cfg(test)]
    fn with_crash_after_create(mut self) -> Self {
        self.crash_after_create = true;
        self
    }

    #[cfg(test)]
    fn with_bind_failure_after_create(mut self) -> Self {
        self.fail_bind_after_create = true;
        self
    }

    async fn record_rolled_back(&self, reason: String) -> AgentResult<()> {
        if self.effect_context.is_some() {
            self.workspace
                .effect_journal
                .append_rolled_back(&self.tx_id)?;
        }
        self.workspace
            .record_change(ChangeRecord::DirectoryRolledBack {
                tx_id: self.tx_id.clone(),
                timestamp_ms: now_ms(),
                reason,
            })
            .await
    }

    async fn settle_not_applied(&mut self, reason: String) -> EffectReceipt {
        self.finished = true;
        match self.record_rolled_back(reason.clone()).await {
            Ok(()) => EffectReceipt::NotApplied { error: reason },
            Err(error) => EffectReceipt::Unknown {
                error: format!(
                    "{reason}; directory rollback journal could not be confirmed: {error}"
                ),
            },
        }
    }

    async fn remove_created(&mut self, child: ConfinedDir, reason: String) -> EffectReceipt {
        if let Err(error) = self.parent.remove_open_dir(&child, &self.target_name) {
            self.finished = true;
            return EffectReceipt::Unknown {
                error: format!(
                    "{reason}; created directory cleanup could not be confirmed: {error}"
                ),
            };
        }
        // Windows deletion is pending until the owned handle closes.
        drop(child);
        if let Err(error) = self.parent.sync_all() {
            self.finished = true;
            return EffectReceipt::Unknown {
                error: format!("{reason}; sync directory cleanup: {error}"),
            };
        }
        self.settle_not_applied(reason).await
    }

    pub async fn commit(mut self) -> EffectReceipt {
        match self.parent.open_child_dir(&self.target_name) {
            Ok(_) => {
                return self
                    .settle_not_applied(format!(
                        "stale_precondition: directory appeared after prepare: {}",
                        self.relative_target
                    ))
                    .await;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return self
                    .settle_not_applied(format!(
                        "directory precondition could not be verified for {}: {error}",
                        self.relative_target
                    ))
                    .await;
            }
        }
        let child = match self.parent.create_workspace_child_dir(
            &self.target_name,
            #[cfg(test)]
            self.fail_bind_after_create,
        ) {
            Ok(child) => child,
            Err(error) if error.may_have_created() => {
                self.finished = true;
                return EffectReceipt::Unknown {
                    error: format!(
                        "create directory {} reached the filesystem but its identity could not be bound: {error}",
                        self.relative_target
                    ),
                };
            }
            Err(error) => {
                return self
                    .settle_not_applied(format!(
                        "create directory {}: {error}",
                        self.relative_target
                    ))
                    .await;
            }
        };
        let identity = match child.entry_identity() {
            Ok(identity) => identity,
            Err(error) => {
                return self
                    .remove_created(
                        child,
                        format!(
                            "created directory identity unavailable for {}: {error}",
                            self.relative_target
                        ),
                    )
                    .await;
            }
        };
        match self
            .parent
            .named_entry_matches_dir(&self.target_name, &child)
        {
            Ok(true) => {}
            Ok(false) => {
                return self
                    .remove_created(
                        child,
                        format!(
                            "created directory identity changed before commit: {}",
                            self.relative_target
                        ),
                    )
                    .await;
            }
            Err(error) => {
                return self
                    .remove_created(
                        child,
                        format!(
                            "created directory identity could not be rebound for {}: {error}",
                            self.relative_target
                        ),
                    )
                    .await;
            }
        }
        if let Err(error) = child.sync_all().and_then(|()| self.parent.sync_all()) {
            return self
                .remove_created(
                    child,
                    format!("sync created directory {}: {error}", self.relative_target),
                )
                .await;
        }

        #[cfg(test)]
        if self.crash_after_create {
            self.finished = true;
            drop(child);
            return EffectReceipt::Unknown {
                error: "simulated crash after directory creation".into(),
            };
        }

        if self.effect_context.is_some()
            && let Err(error) = self
                .workspace
                .effect_journal
                .append_directory_committed(&self.tx_id, identity.clone())
        {
            self.finished = true;
            return EffectReceipt::Applied {
                durability: EffectDurability::DurabilityFailed(error.to_string()),
                evidence: Some(self.tx_id.clone()),
            };
        }
        self.finished = true;
        if let Err(error) = self
            .workspace
            .record_change(ChangeRecord::DirectoryCommitted {
                tx_id: self.tx_id.clone(),
                timestamp_ms: now_ms(),
                entry_identity: identity.clone(),
            })
            .await
        {
            return EffectReceipt::Applied {
                durability: EffectDurability::DurabilityFailed(error.to_string()),
                evidence: Some(self.tx_id.clone()),
            };
        }
        match self
            .parent
            .named_entry_matches_dir(&self.target_name, &child)
        {
            Ok(true)
                if child
                    .entry_identity()
                    .is_ok_and(|current| current == identity) =>
            {
                EffectReceipt::Applied {
                    durability: EffectDurability::Durable,
                    evidence: Some(self.tx_id.clone()),
                }
            }
            Ok(_) => EffectReceipt::Applied {
                durability: EffectDurability::DurabilityFailed(
                    "created directory identity changed before durable acknowledgement".into(),
                ),
                evidence: Some(self.tx_id.clone()),
            },
            Err(error) => EffectReceipt::Applied {
                durability: EffectDurability::DurabilityFailed(format!(
                    "final created directory identity verification failed: {error}"
                )),
                evidence: Some(self.tx_id.clone()),
            },
        }
    }

    pub async fn rollback(mut self, reason: &str) -> AgentResult<()> {
        self.finished = true;
        self.record_rolled_back(reason.to_string())
            .await
            .map_err(|error| {
                AgentError::RecoveryRequired(format!(
                    "directory creation {} rollback could not be confirmed: {error}",
                    self.tx_id
                ))
            })
    }
}

#[async_trait]
impl Effect for PreparedDirectoryCreation {
    fn describe(&self) -> String {
        format!("workspace directory creation {}", self.tx_id)
    }

    fn actual_workspace_writes(&self) -> Option<Vec<agent_contracts::ActualWorkspaceWrite>> {
        Some(vec![agent_contracts::ActualWorkspaceWrite {
            path: self.relative_target.clone(),
            bytes: 0,
        }])
    }

    async fn commit(self: Box<Self>) -> EffectReceipt {
        (*self).commit().await
    }

    async fn rollback(self: Box<Self>, reason: &str) -> AgentResult<()> {
        (*self).rollback(reason).await
    }
}

/// A single journaled, atomic file mutation, split into prepare and commit.
///
/// For Core-managed effects, `prepare` first persists an authority intent
/// that owns the deterministic staging name, then creates and syncs the
/// hidden file, and only then writes the review journal's
/// `MutationPrepared`. Thus every staging entry that can survive a crash is
/// already mapped by durable authority evidence. `commit` atomically renames
/// the staged file over the target and records `MutationCommitted`; a commit
/// failure rolls the staging back and records `MutationRolledBack`. The
/// runtime owns the commit/rollback decision behind its generation fence.
pub struct MutationTransaction {
    workspace: Workspace,
    /// Pinned parent directory handle: staging and the atomic replace both
    /// happen relative to this handle, never through a swappable path.
    parent: ConfinedDir,
    target_name: std::ffi::OsString,
    target: PathBuf,
    relative: String,
    tool: String,
    action: String,
    bytes_before: u64,
    target_existed: bool,
    /// Content hash of the real file at prepare time (computed even when the
    /// backup copy is truncated — recovery integrity must not depend on the
    /// capture limit).
    before_hash: String,
    /// SHA-256 of the regular file captured by `begin_mutation`. Tools use
    /// this to prove that the snapshot they transformed is the same bytes
    /// the transaction journaled; the prepared effect retains it for a
    /// commit-time compare-before-swap guard.
    before_revision: Option<ContentDigest>,
    old_content: Option<String>,
    /// Platform permissions copied to the replacement. On Unix this retains
    /// mode bits; on Windows it retains the readonly attribute expressible
    /// through `std::fs::Permissions` (not the complete ACL/attribute set).
    original_permissions: Option<std::fs::Permissions>,
    tx_id: String,
    /// Shared lease from snapshot acquisition through final commit,
    /// rollback, or drop. A multi-file batch gives every child the same
    /// group so no in-process writer can enter between sibling commits.
    lease_group: Arc<MutationLeaseGroup>,
    #[cfg(test)]
    prepare_crash_point: Option<PrepareCrashPoint>,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrepareCrashPoint {
    IntentPersisted,
    StageSynced,
    ReviewRecorded,
}

impl MutationTransaction {
    /// Exact byte revision observed while beginning this transaction.
    /// `None` means the target did not exist or was not a regular file.
    pub fn before_revision(&self) -> Option<ContentDigest> {
        self.before_revision
    }

    /// Stage `content` without a Core effect identity. This is retained for
    /// trusted tests and maintenance callers, but it is not crash-recoverable:
    /// production model/capability writes must use
    /// [`Self::prepare_with_effect_context`].
    pub async fn prepare(self, content: &[u8]) -> AgentResult<PreparedMutation> {
        self.prepare_inner(content, None).await
    }

    #[cfg(test)]
    fn with_prepare_crash_point(mut self, point: PrepareCrashPoint) -> Self {
        self.prepare_crash_point = Some(point);
        self
    }

    pub async fn prepare_with_effect_context(
        self,
        content: &[u8],
        context: OperationEffectContext,
    ) -> AgentResult<PreparedMutation> {
        context.validate().map_err(AgentError::InvalidRequest)?;
        self.prepare_inner(content, Some(context)).await
    }

    async fn prepare_inner(
        mut self,
        content: &[u8],
        effect_context: Option<OperationEffectContext>,
    ) -> AgentResult<PreparedMutation> {
        if content.len() > MAX_MUTATION_BYTES {
            return Err(AgentError::InvalidRequest(format!(
                "workspace mutation is {} bytes; the limit is {MAX_MUTATION_BYTES} bytes",
                content.len()
            )));
        }
        // One identity owns both journal evidence and the reserved staging
        // name. For a Core-managed effect the durable authority intent must
        // land before create_new: a torn/failed authority append therefore
        // cannot leave a filesystem entry behind.
        let temp_name = std::ffi::OsString::from(format!(".fa-{}.tmp", self.tx_id));
        let after_hash = content_hash(content);
        let staged_revision = ContentDigest::sha256_bytes(content);
        let before_authority_hash = self
            .before_revision
            .unwrap_or_else(|| ContentDigest::sha256_bytes(&[]))
            .to_string();
        if let Some(context) = &effect_context {
            if let Some(plan) = storage_faults::active_plan(&self.workspace.storage_faults)
                && plan.refuse_prepare_intent_append
            {
                return Err(AgentError::Storage(
                    storage_faults::StorageFaultPlan::storage_full("authority intent append")
                        .to_string(),
                ));
            }
            self.workspace
                .effect_journal
                .append_prepared(journal::PreparedEvidence {
                    tx_id: self.tx_id.clone(),
                    context: context.clone(),
                    relative_target: self.relative.clone(),
                    temp_name: temp_name.to_string_lossy().into_owned(),
                    target_existed: self.target_existed,
                    before_hash: before_authority_hash,
                    after_hash: staged_revision.to_string(),
                    bytes_before: self.bytes_before,
                    bytes_after: content.len() as u64,
                    entry_kind: journal::WorkspaceEntryKind::File,
                })?;
        }

        #[cfg(test)]
        if self.prepare_crash_point == Some(PrepareCrashPoint::IntentPersisted) {
            return Err(AgentError::RecoveryRequired(
                "simulated crash after workspace authority intent".into(),
            ));
        }

        // The parent is already confined (with missing components created
        // through the pinned handle chain); the staged file is created
        // exclusively under that handle, so a link swap cannot redirect it.
        // If create_new fails, no entry owned by this transaction exists and
        // it must never remove the colliding name.
        let file = match self.parent.create_new_file(&temp_name) {
            Ok(file) => file,
            Err(error) => {
                let create_error = confined_io_error("create temp", &self.target, error);
                if effect_context.is_some()
                    && let Err(rollback_error) = self
                        .workspace
                        .effect_journal
                        .append_rolled_back(&self.tx_id)
                {
                    return Err(AgentError::RecoveryRequired(format!(
                        "{create_error}; close workspace authority intent: {rollback_error}"
                    )));
                }
                return Err(create_error);
            }
        };
        let mut staged_cleanup = StagedTempCleanup::new(&self.parent, &temp_name, file);

        let stage_result = (|| -> io::Result<()> {
            use std::io::Write;

            let file = staged_cleanup.file_mut();
            // A truncated stage leaves exactly what a full disk would:
            // partial bytes in the exclusively-created temp, which the
            // prepare path must clean up itself before rolling the intent
            // back.
            if let Some(budget) = storage_faults::active_plan(&self.workspace.storage_faults)
                .and_then(|plan| plan.stage_write_budget_bytes)
                && (budget as usize) < content.len()
            {
                let budget = budget as usize;
                file.write_all(&content[..budget])?;
                file.flush()?;
                return Err(storage_faults::StorageFaultPlan::storage_full(
                    "staged temp write",
                ));
            }
            file.write_all(content)?;
            file.flush()?;
            #[cfg(not(windows))]
            if let Some(permissions) = &self.original_permissions {
                file.set_permissions(permissions.clone())?;
            }
            file.sync_all()
        })();
        if let Err(error) = stage_result {
            if !staged_cleanup.cleanup_now() {
                return Err(AgentError::RecoveryRequired(format!(
                    "stage mutation failed ({error}); staged file cleanup could not be confirmed"
                )));
            }
            if effect_context.is_some()
                && let Err(rollback_error) = self
                    .workspace
                    .effect_journal
                    .append_rolled_back(&self.tx_id)
            {
                return Err(AgentError::RecoveryRequired(format!(
                    "stage mutation failed ({error}); close workspace authority intent: {rollback_error}"
                )));
            }
            return Err(AgentError::Io(format!("stage temp file: {error}")));
        }

        #[cfg(test)]
        if self.prepare_crash_point == Some(PrepareCrashPoint::StageSynced) {
            let file = staged_cleanup.disarm_and_take_file();
            drop(file);
            drop(staged_cleanup);
            return Err(AgentError::RecoveryRequired(
                "simulated crash after staged file sync".into(),
            ));
        }

        let record = ChangeRecord::MutationPrepared {
            tx_id: self.tx_id.clone(),
            timestamp_ms: now_ms(),
            tool: self.tool.clone(),
            path: self.relative.clone(),
            action: self.action.clone(),
            bytes_before: self.bytes_before,
            bytes_after: content.len() as u64,
            before_hash: self.before_hash.clone(),
            after_hash: after_hash.clone(),
            old_content: self.old_content.take(),
        };
        if let Err(error) = self.workspace.record_change(record).await {
            if !staged_cleanup.cleanup_now() {
                return Err(AgentError::RecoveryRequired(format!(
                    "record mutation prepare failed ({error}); staged file cleanup could not be confirmed"
                )));
            }
            if effect_context.is_some()
                && let Err(rollback_error) = self
                    .workspace
                    .effect_journal
                    .append_rolled_back(&self.tx_id)
            {
                return Err(AgentError::RecoveryRequired(format!(
                    "record mutation prepare failed ({error}); close workspace authority intent: {rollback_error}"
                )));
            }
            return Err(error);
        }

        #[cfg(test)]
        if self.prepare_crash_point == Some(PrepareCrashPoint::ReviewRecorded) {
            let file = staged_cleanup.disarm_and_take_file();
            drop(file);
            drop(staged_cleanup);
            return Err(AgentError::RecoveryRequired(
                "simulated crash after mutation review record".into(),
            ));
        }

        // From this point `PreparedMutation` owns both the name and cleanup
        // responsibility. Disarm before moving the pinned parent/name out of
        // the transaction.
        let file = staged_cleanup.disarm_and_take_file();
        drop(staged_cleanup);
        Ok(PreparedMutation {
            workspace: self.workspace,
            parent: self.parent,
            target: self.target,
            target_name: self.target_name,
            tx_id: self.tx_id,
            temp_name: Some(temp_name),
            temp_file: Some(file),
            effect_context,
            finished: false,
            relative_target: self.relative,
            staged_bytes: content.len() as u64,
            staged_revision,
            bytes_before: self.bytes_before,
            target_existed: self.target_existed,
            before_revision: self.before_revision,
            #[cfg(windows)]
            original_permissions: self.original_permissions,
            _lease_group: self.lease_group,
            #[cfg(test)]
            cleanup_failures_remaining: 0,
            #[cfg(test)]
            post_replace_corruption: None,
            #[cfg(all(test, unix))]
            post_replace_same_bytes_substitution: false,
        })
    }

    /// Convenience for trusted, non-crash-recoverable maintenance paths.
    /// This carries no [`OperationEffectContext`], writes no authority intent,
    /// and bypasses the runtime generation fence; production model or
    /// capability effects must use `prepare_with_effect_context` instead.
    pub async fn apply(self, content: &[u8]) -> AgentResult<()> {
        let prepared = self.prepare(content).await?;
        match prepared.commit().await {
            // Apply collapses the structured receipt: the caller only needs
            // to know it failed and whether the world changed.
            EffectReceipt::Applied {
                durability: EffectDurability::Durable,
                ..
            } => Ok(()),
            EffectReceipt::NotApplied { error } => Err(AgentError::Internal(error)),
            EffectReceipt::Applied {
                durability: EffectDurability::DurabilityFailed(error),
                ..
            } => Err(AgentError::Internal(format!(
                "mutation applied but its journal record failed: {error}"
            ))),
            EffectReceipt::Unknown { error } => Err(AgentError::Internal(format!(
                "mutation applied state unknown: {error}"
            ))),
        }
    }
}

/// A staged mutation whose commit is owned by the runtime: commit after the
/// generation fence passes, roll back when the operation turned stale.
pub struct PreparedMutation {
    workspace: Workspace,
    /// Pinned parent directory handle the staged file lives under.
    parent: ConfinedDir,
    target: PathBuf,
    target_name: std::ffi::OsString,
    tx_id: String,
    temp_name: Option<std::ffi::OsString>,
    /// The staged file handle, kept for the Windows atomic replace (which
    /// renames through the handle); Unix renames by name under the pinned
    /// directory.
    temp_file: Option<std::fs::File>,
    effect_context: Option<OperationEffectContext>,
    finished: bool,
    /// Canonical actual write target + real staged byte count, reported to
    /// Core for the commit-time Actual ⊆ Approved check ().
    relative_target: String,
    staged_bytes: u64,
    /// Expected SHA-256 of the exact staged bytes. Commit re-derives this
    /// from the still-open staging handle before any target replacement.
    staged_revision: ContentDigest,
    bytes_before: u64,
    target_existed: bool,
    before_revision: Option<ContentDigest>,
    #[cfg(windows)]
    original_permissions: Option<std::fs::Permissions>,
    /// Retained solely for its drop semantics; releasing the final child
    /// releases every sorted path lease held by the batch.
    _lease_group: Arc<MutationLeaseGroup>,
    #[cfg(test)]
    cleanup_failures_remaining: usize,
    #[cfg(test)]
    post_replace_corruption: Option<Vec<u8>>,
    #[cfg(all(test, unix))]
    post_replace_same_bytes_substitution: bool,
}

impl PreparedMutation {
    /// The journal transaction id of this staged mutation.
    pub fn tx_id(&self) -> &str {
        &self.tx_id
    }

    #[cfg(test)]
    fn simulate_process_exit(mut self) {
        // Test-only crash seam: preserve the staged file and authority
        // record while releasing all in-process handles/locks.
        self.finished = true;
    }

    /// Atomically replace the target and record `MutationCommitted`. On
    /// failure the staged file is removed and `MutationRolledBack` is
    /// recorded, so the journal reflects reality. The failure is
    /// structured: `NotApplied` when the replace never landed,
    /// `AppliedButDurabilityFailed` when the replace landed but the
    /// `MutationCommitted` record could not be appended — the caller must
    /// treat that as a degraded state, never as "nothing happened".
    ///
    /// The pinned handles bind the staged file and destination directory
    /// through the atomic replacement.
    pub async fn commit(mut self) -> EffectReceipt {
        let Some(temp_name) = self.temp_name.clone() else {
            return EffectReceipt::Unknown {
                error: "prepared mutation lost its staged temp identity".into(),
            };
        };
        match self.target_still_matches_snapshot() {
            Ok(true) => {}
            Ok(false) => {
                return self
                    .settle_not_applied(
                        &temp_name,
                        "stale_revision: target changed after mutation preflight; staged content was not applied"
                            .into(),
                    )
                    .await;
            }
            Err(error) => {
                let reason = format!(
                    "commit precondition could not inspect current target; staged content was not applied: {error}"
                );
                return self.settle_not_applied(&temp_name, reason).await;
            }
        }

        match self.staged_file_matches_expected(&temp_name) {
            Ok(true) => {}
            Ok(false) => {
                return self
                    .settle_not_applied(
                        &temp_name,
                        "staged_integrity: staged name, length, or content changed before commit"
                            .into(),
                    )
                    .await;
            }
            Err(error) => {
                return self
                    .settle_not_applied(
                        &temp_name,
                        format!("staged_integrity: could not verify staged content: {error}"),
                    )
                    .await;
            }
        }

        let from = self
            .temp_file
            .as_ref()
            .expect("prepare created the staged file");
        let staged_metadata = match from.metadata() {
            Ok(metadata) => metadata,
            Err(error) => {
                return self
                    .settle_not_applied(
                        &temp_name,
                        format!("staged identity could not be captured: {error}"),
                    )
                    .await;
            }
        };
        if let Err(e) = self
            .parent
            .replace_file(from, &temp_name, &self.target_name)
        {
            let reason = confined_io_error("commit", &self.target, e).to_string();
            return self
                .settle_not_applied(&temp_name, format!("commit failed: {reason}"))
                .await;
        }
        // The target changed; from here on any failure is a durability
        // problem, not a "did not apply" one.
        self.temp_name = None;
        self.finished = true;

        #[cfg(windows)]
        if let Some(permissions) = &self.original_permissions {
            let from = self
                .temp_file
                .as_ref()
                .expect("committed mutation retains its open handle");
            if let Err(error) = from
                .set_permissions(permissions.clone())
                .and_then(|()| from.sync_all())
            {
                return EffectReceipt::Applied {
                    durability: EffectDurability::DurabilityFailed(format!(
                        "restore committed mutation permissions: {error}"
                    )),
                    evidence: Some(self.tx_id.clone()),
                };
            }
        }

        #[cfg(test)]
        if let Some(content) = self.post_replace_corruption.take() {
            use std::io::{Seek, SeekFrom, Write};
            let from = self
                .temp_file
                .as_mut()
                .expect("committed mutation retains its open handle");
            let _ = from
                .set_len(0)
                .and_then(|()| from.seek(SeekFrom::Start(0)).map(|_| ()))
                .and_then(|()| from.write_all(&content))
                .and_then(|()| from.sync_all());
        }

        // WSL/Windows-backed Unix mounts can hide the renamed target while
        // the old staging descriptor remains open. Cache its object identity
        // before rename, release that descriptor, then verify a freshly opened
        // target through the same pinned parent. This does not relax binding:
        // device/inode, entry identity, length and SHA-256 must all agree.
        #[cfg(unix)]
        self.temp_file.take();

        #[cfg(all(test, unix))]
        if self.post_replace_same_bytes_substitution {
            let replacement = self.target.with_extension("same-bytes-substitute");
            let bytes = std::fs::read(&self.target).expect("test target exists");
            std::fs::write(&replacement, bytes).expect("test replacement writes");
            std::fs::rename(replacement, &self.target).expect("test replacement swaps");
        }

        match self.committed_target_matches_staged(&staged_metadata) {
            Ok(true) => {}
            Ok(false) => {
                return EffectReceipt::Unknown {
                    error: "atomic replace returned success but the target does not contain the staged bytes"
                        .into(),
                };
            }
            Err(error) => {
                return EffectReceipt::Unknown {
                    error: format!(
                        "atomic replace returned success but committed target verification failed: {error}"
                    ),
                };
            }
        }

        if let Err(error) = self.parent.sync_all() {
            return EffectReceipt::Applied {
                durability: EffectDurability::DurabilityFailed(format!(
                    "sync committed mutation parent: {error}"
                )),
                evidence: Some(self.tx_id.clone()),
            };
        }
        if self.effect_context.is_some() {
            // The replace already landed; a full disk here is an applied-
            // but-not-durably-acknowledged outcome, never a rollback.
            if let Some(plan) = storage_faults::active_plan(&self.workspace.storage_faults)
                && plan.refuse_commit_record_append
            {
                return EffectReceipt::Applied {
                    durability: EffectDurability::DurabilityFailed(
                        "injected storage full during the committed-record append".into(),
                    ),
                    evidence: Some(self.tx_id.clone()),
                };
            }
            if let Err(error) = self.workspace.effect_journal.append_committed(&self.tx_id) {
                return EffectReceipt::Applied {
                    durability: EffectDurability::DurabilityFailed(error.to_string()),
                    evidence: Some(self.tx_id.clone()),
                };
            }
        }
        let record = ChangeRecord::MutationCommitted {
            tx_id: self.tx_id.clone(),
            timestamp_ms: now_ms(),
        };
        if let Err(error) = self.workspace.record_change(record).await {
            return EffectReceipt::Applied {
                durability: EffectDurability::DurabilityFailed(error.to_string()),
                evidence: Some(self.tx_id.clone()),
            };
        }
        match self.committed_target_matches_staged(&staged_metadata) {
            Ok(true) => {}
            Ok(false) => {
                return EffectReceipt::Applied {
                    durability: EffectDurability::DurabilityFailed(
                        "committed target changed before durable acknowledgement".into(),
                    ),
                    evidence: Some(self.tx_id.clone()),
                };
            }
            Err(error) => {
                return EffectReceipt::Applied {
                    durability: EffectDurability::DurabilityFailed(format!(
                        "final committed target verification failed: {error}"
                    )),
                    evidence: Some(self.tx_id.clone()),
                };
            }
        }
        EffectReceipt::Applied {
            durability: EffectDurability::Durable,
            evidence: Some(self.tx_id.clone()),
        }
    }

    /// Re-open through the pinned parent immediately before replace and
    /// compare the current bytes with the snapshot captured by
    /// `begin_mutation`. This detects drift already visible when the check
    /// begins and narrows the lost-update window; hash then rename is not an
    /// atomic filesystem CAS, so a simultaneous writer can still race it.
    fn target_still_matches_snapshot(&self) -> io::Result<bool> {
        match self.parent.open_existing(&self.target_name) {
            Ok(mut file) => {
                if !self.target_existed {
                    return Ok(false);
                }
                let metadata = file.metadata()?;
                if !metadata.is_file() {
                    return Ok(self.before_revision.is_none());
                }
                let (bytes, current) = bounded_open_file_revision(&mut file, MAX_MUTATION_BYTES)?;
                Ok(bytes == self.bytes_before && self.before_revision == Some(current))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(!self.target_existed),
            Err(error) => Err(error),
        }
    }

    fn staged_file_matches_expected(&mut self, temp_name: &std::ffi::OsStr) -> io::Result<bool> {
        let file = self.temp_file.as_mut().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "staged file handle is missing")
        })?;
        if !self.parent.named_entry_matches_file(temp_name, file)? {
            return Ok(false);
        }
        let (bytes, revision) = bounded_open_file_revision(file, MAX_MUTATION_BYTES)?;
        if !self.parent.named_entry_matches_file(temp_name, file)? {
            return Ok(false);
        }
        Ok(bytes == self.staged_bytes && revision == self.staged_revision)
    }

    fn committed_target_matches_staged(
        &mut self,
        _staged_metadata: &std::fs::Metadata,
    ) -> io::Result<bool> {
        #[cfg(unix)]
        let mut committed = {
            use std::os::unix::fs::MetadataExt;
            let file = self.parent.open_existing(&self.target_name)?;
            let opened = file.metadata()?;
            if opened.dev() != _staged_metadata.dev() || opened.ino() != _staged_metadata.ino() {
                return Ok(false);
            }
            file
        };
        #[cfg(unix)]
        let file = &mut committed;
        #[cfg(not(unix))]
        let file = self.temp_file.as_mut().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "committed file handle is missing")
        })?;
        if !self
            .parent
            .named_entry_matches_file(&self.target_name, file)?
        {
            return Ok(false);
        }
        let (bytes, revision) = bounded_open_file_revision(file, MAX_MUTATION_BYTES)?;
        if !self
            .parent
            .named_entry_matches_file(&self.target_name, file)?
        {
            return Ok(false);
        }
        Ok(bytes == self.staged_bytes && revision == self.staged_revision)
    }

    async fn settle_not_applied(
        &mut self,
        temp_name: &std::ffi::OsStr,
        reason: String,
    ) -> EffectReceipt {
        if !self.cleanup_staged(temp_name) {
            return EffectReceipt::Unknown {
                error: format!(
                    "{reason}; staged temp cleanup could not be confirmed and recovery is required"
                ),
            };
        }
        self.temp_name = None;
        self.finished = true;
        match self.record_rolled_back(reason.clone()).await {
            Ok(()) => EffectReceipt::NotApplied { error: reason },
            Err(error) => EffectReceipt::Unknown {
                error: format!(
                    "{reason}; rollback journal could not be confirmed and recovery is required: {error}"
                ),
            },
        }
    }

    /// Remove the staged file and record `MutationRolledBack`.
    /// Called when the owning operation is stale and the mutation must not
    /// land. The staging file is deleted here, not left behind for the
    /// `Drop` impl — a stale or cancelled mutation must never leak temp
    /// files.
    pub async fn rollback(mut self, reason: &str) -> AgentResult<()> {
        let cleaned = match self.temp_name.clone() {
            Some(temp_name) => self.cleanup_staged(&temp_name),
            None => true,
        };
        if !cleaned {
            return Err(AgentError::RecoveryRequired(format!(
                "workspace mutation {} staged temp cleanup could not be confirmed",
                self.tx_id
            )));
        }
        self.temp_name = None;
        self.finished = true;
        self.record_rolled_back(reason.to_string())
            .await
            .map_err(|error| {
                AgentError::RecoveryRequired(format!(
                    "workspace mutation {} rollback journal could not be confirmed: {error}",
                    self.tx_id
                ))
            })
    }

    fn cleanup_staged(&mut self, temp_name: &std::ffi::OsStr) -> bool {
        #[cfg(test)]
        if self.cleanup_failures_remaining > 0 {
            self.cleanup_failures_remaining -= 1;
            return false;
        }
        let cleaned = cleanup_staged_file(&self.parent, temp_name, self.temp_file.as_ref());
        if cleaned {
            self.temp_file.take();
        }
        cleaned
    }

    async fn record_rolled_back(&self, reason: String) -> AgentResult<()> {
        if self.effect_context.is_some() {
            self.workspace
                .effect_journal
                .append_rolled_back(&self.tx_id)?;
        }
        let record = ChangeRecord::MutationRolledBack {
            tx_id: self.tx_id.clone(),
            timestamp_ms: now_ms(),
            reason,
        };
        self.workspace.record_change(record).await
    }
}

impl Drop for PreparedMutation {
    fn drop(&mut self) {
        if !self.finished
            && let Some(temp_name) = self.temp_name.clone()
            && self.cleanup_staged(&temp_name)
        {
            self.temp_name = None;
            self.finished = true;
        }
    }
}

/// The contract seam for effect commit: a staged workspace mutation is an
/// `Effect` the runtime commits (after the generation fence) or rolls back
/// (stale operation). The runtime only ever sees the trait — it never knows
/// about temp files or the journal.
#[async_trait::async_trait]
impl Effect for PreparedMutation {
    fn describe(&self) -> String {
        format!("workspace mutation {}", self.tx_id)
    }

    fn actual_workspace_writes(&self) -> Option<Vec<agent_contracts::ActualWorkspaceWrite>> {
        // The real staged target and the real byte count — not an
        // approval-time estimate. Core compares these against the leased
        // intent's approved path set before committing ().
        Some(vec![agent_contracts::ActualWorkspaceWrite {
            path: self.relative_target.clone(),
            bytes: self.staged_bytes,
        }])
    }

    async fn commit(self: Box<Self>) -> EffectReceipt {
        (*self).commit().await
    }

    async fn rollback(self: Box<Self>, reason: &str) -> AgentResult<()> {
        (*self).rollback(reason).await
    }
}

fn display_relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn revision_lookup_missing(error: &AgentError) -> bool {
    match error {
        AgentError::Io(message) | AgentError::InvalidRequest(message) => {
            message_looks_like_not_found(message)
        }
        _ => false,
    }
}

#[async_trait]
impl ResourceVersionOracle for Workspace {
    async fn revision(&self, key: &str) -> AgentResult<Option<String>> {
        self.resource_revision(key).await
    }

    async fn directory_membership(&self, path: &str) -> AgentResult<Option<ContentDigest>> {
        Ok(self
            .search_directory_members(path)
            .await?
            .and_then(agent_contracts::SearchObservation::membership_digest))
    }

    async fn directory_membership_after_file_added(
        &self,
        directory: &str,
        name: &str,
        prior: ContentDigest,
    ) -> AgentResult<Option<ContentDigest>> {
        use agent_contracts::SearchObservation;
        if name.is_empty() || name.contains(['/', '\\']) || matches!(name, "." | "..") {
            return Ok(None);
        }
        let Some(mut members) = self.search_directory_members(directory).await? else {
            return Ok(None);
        };
        let Some(index) = members.iter().position(|(n, k)| n == name && *k == 2) else {
            return Ok(None);
        };
        let stamp = SearchObservation::membership_digest(members.clone());
        members.swap_remove(index);
        if SearchObservation::membership_digest(members) != Some(prior) {
            return Ok(None);
        }
        Ok(stamp)
    }
}

impl Workspace {
    async fn search_directory_members(&self, path: &str) -> AgentResult<Option<Vec<(String, u8)>>> {
        let path = Path::new(path);
        let open = || -> AgentResult<ConfinedDir> {
            let mut dir = ConfinedDir::open_root(&self.root)
                .map_err(|e| confined_io_error("open workspace", &self.root, e))?;
            for part in clean_relative(path)?.components() {
                let display = dir.display().join(part.as_os_str());
                if self.is_runtime_state_path(&display) {
                    return Err(AgentError::InvalidRequest(
                        "cannot inspect runtime state as search evidence".into(),
                    ));
                }
                dir = dir.child_directory(part.as_os_str()).map_err(|e| {
                    confined_io_error("open directory for membership check", &display, e)
                })?;
            }
            Ok(dir)
        };
        let dir = open()?;
        let identity = |dir: &ConfinedDir| {
            dir.entry_identity()
                .map_err(|e| confined_io_error("identify search directory", dir.display(), e))
        };
        let before = identity(&dir)?;
        let mut reader = fs::read_dir(dir.display())
            .await
            .map_err(|e| confined_io_error("list search directory", dir.display(), e))?;
        let mut members = Vec::new();
        while let Some(entry) = reader
            .next_entry()
            .await
            .map_err(|e| confined_io_error("list search entry", dir.display(), e))?
        {
            let Ok(name) = entry.file_name().into_string() else {
                return Ok(None);
            };
            if members.len() == agent_contracts::SearchObservation::MAX_DIRECTORY_MEMBERS
                || name.len() > 1024
            {
                return Ok(None);
            }
            let kind = entry
                .file_type()
                .await
                .map_err(|e| confined_io_error("identify search entry", dir.display(), e))?;
            members.push((
                name,
                if kind.is_dir() {
                    1
                } else if kind.is_file() {
                    2
                } else {
                    0
                },
            ));
        }
        if before != identity(&open()?)? {
            return Ok(None);
        }
        Ok(Some(members))
    }
}

/// Lexically clean a user-provided workspace-relative path: no absolute
/// prefixes, no `..`, no `.` segments. Shared by the path-string resolver
/// and the directory-handle-relative confined operations.
fn clean_relative(relative: &Path) -> AgentResult<PathBuf> {
    let mut clean = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(AgentError::InvalidRequest(
                    "path must stay inside workspace. Use a relative path without a root, drive or parent traversal.".into()
                ));
            }
        }
    }
    Ok(clean)
}

/// Map a confined-filesystem error onto the agent error space: a reparse
/// rejection is a policy violation (`InvalidRequest`), anything else is an
/// IO failure.
fn confined_io_error(operation: &str, path: &Path, e: io::Error) -> AgentError {
    if e.kind() == io::ErrorKind::InvalidData {
        AgentError::InvalidRequest(format!("{operation} {}: {e}", path.display()))
    } else if e.kind() == io::ErrorKind::NotFound {
        // Custom Windows NTSTATUS payloads display as `NTSTATUS 0xc0000034`
        // without the words "not found"; keep the kind in the agent string
        // so ordinary file tools can return a typed path_not_found hint.
        AgentError::Io(format!("{operation} {}: not found ({e})", path.display()))
    } else {
        AgentError::Io(format!("{operation} {}: {e}", path.display()))
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{ArgumentDigest, EffectId, OperationId, ToolOperationIdentity, TurnId};
    use std::path::Path;

    #[test]
    fn rejected_paths_do_not_enter_the_error_body() {
        for path in ["/home/private-marker/data", "../private-marker/data"] {
            let error = clean_relative(Path::new(path)).unwrap_err().to_string();
            assert!(error.contains("path must stay inside workspace"));
            assert!(!error.contains("private-marker"));
        }
        assert_eq!(
            clean_relative(Path::new("./src")).unwrap(),
            Path::new("src")
        );
    }

    #[tokio::test]
    async fn search_scope_membership_needs_exactly_one_regular_file_addition() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::open(tmp.path()).await.unwrap();
        let folder = tmp.path().join("notes");
        fs::create_dir(&folder).await.unwrap();
        fs::write(folder.join("source"), "original").await.unwrap();
        let prior = ws.directory_membership("notes").await.unwrap().unwrap();
        let check = || ws.directory_membership_after_file_added("notes", "report", prior);
        assert_eq!(check().await.unwrap(), None);
        fs::create_dir(folder.join("report")).await.unwrap();
        assert_eq!(check().await.unwrap(), None);
        fs::remove_dir(folder.join("report")).await.unwrap();
        fs::write(folder.join("report"), "delivery").await.unwrap();
        let current = ws.directory_membership("notes").await.unwrap().unwrap();
        assert_ne!(prior, current);
        assert_eq!(check().await.unwrap(), Some(current));
        assert_eq!(
            ws.directory_membership_after_file_added("notes", "../report", prior)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            ws.directory_membership_after_file_added("notes", "report", current)
                .await
                .unwrap(),
            None
        );
        fs::write(folder.join("unrelated"), "counterexample")
            .await
            .unwrap();
        assert_eq!(check().await.unwrap(), None);
        fs::remove_file(folder.join("source")).await.unwrap();
        assert_eq!(check().await.unwrap(), None);
    }

    #[cfg(windows)]
    #[test]
    fn canonical_windows_paths_keep_absolute_root_and_original_code_units() {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};

        let mut source: Vec<_> = r"\\?\UNC\server\share\project\".encode_utf16().collect();
        source.push(0xd800);
        let normalized = normalize_canonical(PathBuf::from(std::ffi::OsString::from_wide(&source)));
        let expected: Vec<_> = r"\\server\share\project\"
            .encode_utf16()
            .chain([0xd800])
            .collect();
        assert!(normalized.is_absolute());
        assert_eq!(
            normalized.as_os_str().encode_wide().collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            normalize_canonical(PathBuf::from(r"\\?\D:\project")),
            PathBuf::from(r"D:\project")
        );
        let volume = PathBuf::from(r"\\?\Volume{00000000-0000-0000-0000-000000000000}\project");
        assert_eq!(normalize_canonical(volume.clone()), volume);
    }

    #[tokio::test]
    async fn external_state_dir_keeps_runtime_artifacts_out_of_task_root() {
        let task_root = tempfile::tempdir().unwrap();
        let state_root = tempfile::tempdir().unwrap();
        let workspace = Workspace::open_with_state_dir(task_root.path(), state_root.path())
            .await
            .unwrap();

        assert_eq!(
            workspace.state_dir(),
            normalize_canonical(state_root.path().canonicalize().unwrap())
        );
        assert!(!task_root.path().join(".focus-agent").exists());

        let run_id = RunId::new();
        let reference = workspace
            .write_artifact(run_id, "result", "txt", b"external-state")
            .await
            .unwrap();
        let (_, file) = workspace
            .open_artifact_for_run(&reference, run_id)
            .await
            .unwrap();
        use tokio::io::AsyncReadExt;
        let mut content = Vec::new();
        file.into_tokio().read_to_end(&mut content).await.unwrap();
        assert_eq!(content, b"external-state");
        assert!(state_root.path().join("artifacts").is_dir());

        let result = workspace
            .begin_mutation("fs.write", "write", ".focus-agent/should-not-exist")
            .await;
        assert!(matches!(result, Err(AgentError::InvalidRequest(_))));
    }

    fn directory_effect_context() -> OperationEffectContext {
        OperationEffectContext {
            identity: ToolOperationIdentity {
                run_id: RunId::new(),
                task_id: None,
                turn_id: TurnId::new(),
                scope_id: None,
                operation_id: OperationId::new(),
                generation: 1,
                call_id: "mkdir-1".into(),
                tool_name: "fs.mkdir".into(),
                argument_digest: ArgumentDigest::sha256_bytes(b"mkdir args"),
            },
            effect_id: EffectId::new(),
        }
    }

    fn try_make_link(link: &Path, target: &Path) -> bool {
        #[cfg(windows)]
        {
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = (link, target);
            false
        }
    }

    async fn staged_temp_count(parent: &Path) -> usize {
        let mut count = 0usize;
        let mut entries = fs::read_dir(parent).await.unwrap();
        while let Some(entry) = entries.next_entry().await.unwrap() {
            if entry.file_name().to_string_lossy().ends_with(".tmp") {
                count += 1;
            }
        }
        count
    }

    #[tokio::test]
    async fn directory_creation_is_one_component_and_recovers_by_identity() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let context = directory_effect_context();
        let preparation = workspace
            .prepare_directory_creation("fs.mkdir", "src", Some(context.clone()))
            .await
            .unwrap();
        assert!(!workspace.root().join("src").exists());
        let DirectoryCreationPreparation::Prepared(prepared) = preparation else {
            panic!("absent directory must produce a prepared effect");
        };
        assert!(matches!(
            prepared.commit().await,
            EffectReceipt::Applied {
                durability: EffectDurability::Durable,
                ..
            }
        ));
        assert!(workspace.root().join("src").is_dir());
        assert!(matches!(
            workspace.reconcile_effect(&context).unwrap(),
            WorkspaceEffectRecovery::Applied { complete: true, .. }
        ));

        drop(workspace);
        let reopened = Workspace::open(dir.path()).await.unwrap();
        assert!(matches!(
            reopened.reconcile_effect(&context).unwrap(),
            WorkspaceEffectRecovery::Applied { complete: true, .. }
        ));
    }

    #[tokio::test]
    async fn directory_creation_is_idempotent_and_missing_parents_are_explicit() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("existing")).unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let existing_context = directory_effect_context();
        assert!(matches!(
            workspace
                .prepare_directory_creation("fs.mkdir", "existing", Some(existing_context.clone()))
                .await
                .unwrap(),
            DirectoryCreationPreparation::AlreadyExists { .. }
        ));
        assert_eq!(
            workspace.reconcile_effect(&existing_context).unwrap(),
            WorkspaceEffectRecovery::NotManaged
        );

        let missing_context = directory_effect_context();
        assert!(matches!(
            workspace
                .prepare_directory_creation(
                    "fs.mkdir",
                    "missing/child",
                    Some(missing_context.clone())
                )
                .await,
            Err(AgentError::InvalidRequest(message)) if message.contains("parent directory not found")
        ));
        assert!(!workspace.root().join("missing").exists());
        assert_eq!(
            workspace.reconcile_effect(&missing_context).unwrap(),
            WorkspaceEffectRecovery::NotManaged
        );
    }

    #[tokio::test]
    async fn directory_rollback_and_precondition_race_leave_foreign_topology_intact() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let rollback_context = directory_effect_context();
        let DirectoryCreationPreparation::Prepared(prepared) = workspace
            .prepare_directory_creation("fs.mkdir", "rolled-back", Some(rollback_context.clone()))
            .await
            .unwrap()
        else {
            panic!("absent directory must prepare");
        };
        prepared.rollback("stale operation").await.unwrap();
        assert!(!workspace.root().join("rolled-back").exists());
        assert!(matches!(
            workspace.reconcile_effect(&rollback_context).unwrap(),
            WorkspaceEffectRecovery::NotApplied { .. }
        ));

        let race_context = directory_effect_context();
        let DirectoryCreationPreparation::Prepared(prepared) = workspace
            .prepare_directory_creation("fs.mkdir", "raced", Some(race_context.clone()))
            .await
            .unwrap()
        else {
            panic!("absent directory must prepare");
        };
        std::fs::create_dir(workspace.root().join("raced")).unwrap();
        assert!(matches!(
            prepared.commit().await,
            EffectReceipt::NotApplied { .. }
        ));
        assert!(workspace.root().join("raced").is_dir());
        assert!(matches!(
            workspace.reconcile_effect(&race_context).unwrap(),
            WorkspaceEffectRecovery::NotApplied { .. }
        ));
    }

    #[tokio::test]
    async fn crash_after_directory_create_is_ambiguous_without_committed_identity() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let context = directory_effect_context();
        let DirectoryCreationPreparation::Prepared(prepared) = workspace
            .prepare_directory_creation("fs.mkdir", "uncertain", Some(context.clone()))
            .await
            .unwrap()
        else {
            panic!("absent directory must prepare");
        };
        assert!(matches!(
            prepared.with_crash_after_create().commit().await,
            EffectReceipt::Unknown { .. }
        ));
        assert!(workspace.root().join("uncertain").is_dir());

        drop(workspace);
        let reopened = Workspace::open(dir.path()).await.unwrap();
        assert!(matches!(
            reopened.reconcile_effect(&context).unwrap(),
            WorkspaceEffectRecovery::Ambiguous { .. }
        ));
    }

    #[tokio::test]
    async fn post_create_bind_failure_never_claims_not_applied() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let context = directory_effect_context();
        let DirectoryCreationPreparation::Prepared(prepared) = workspace
            .prepare_directory_creation("fs.mkdir", "unbound", Some(context.clone()))
            .await
            .unwrap()
        else {
            panic!("absent directory must prepare");
        };
        assert!(matches!(
            prepared.with_bind_failure_after_create().commit().await,
            EffectReceipt::Unknown { .. }
        ));
        assert!(workspace.root().join("unbound").is_dir());

        drop(workspace);
        let reopened = Workspace::open(dir.path()).await.unwrap();
        assert!(matches!(
            reopened.reconcile_effect(&context).unwrap(),
            WorkspaceEffectRecovery::Ambiguous { .. }
        ));
    }

    #[tokio::test]
    async fn directory_creation_refuses_files_and_runtime_state() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("occupied"), b"file").unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        assert!(
            workspace
                .prepare_directory_creation("fs.mkdir", "occupied", None)
                .await
                .is_err()
        );
        assert!(
            workspace
                .prepare_directory_creation("fs.mkdir", ".focus-agent/owned", None)
                .await
                .is_err()
        );
        assert!(workspace.root().join("occupied").is_file());
        assert!(!workspace.state_dir().join("owned").exists());
    }

    #[tokio::test]
    async fn rejects_parent_escape_and_absolute_paths() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        assert!(workspace.resolve_relative("../x").await.is_err());
        assert!(workspace.resolve_relative("a/../../x").await.is_err());
        // "Absolute" is platform-defined: `C:\x` and `\x` are absolute on
        // Windows but legal relative filenames on Unix, where `/x` is the
        // absolute form.
        #[cfg(windows)]
        {
            assert!(workspace.resolve_relative("C:\\x").await.is_err());
            assert!(workspace.resolve_relative("\\x").await.is_err());
        }
        #[cfg(not(windows))]
        {
            assert!(workspace.resolve_relative("/x").await.is_err());
            assert!(workspace.resolve_relative("//x").await.is_err());
        }
    }

    #[tokio::test]
    async fn resource_revision_matches_sha256_and_reports_missing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/util.py"), b"hello revision\n").unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let digest = workspace
            .resource_revision("src/util.py")
            .await
            .unwrap()
            .expect("file exists");
        assert_eq!(
            digest,
            ContentDigest::sha256_bytes(b"hello revision\n").to_string()
        );
        assert_eq!(
            workspace.resource_revision("src/missing.py").await.unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn resource_revision_uses_the_workspace_mutation_byte_limit() {
        let dir = tempfile::tempdir().unwrap();
        let at_limit = vec![b'x'; MAX_MUTATION_BYTES];
        std::fs::write(dir.path().join("at-limit.txt"), &at_limit).unwrap();
        std::fs::write(
            dir.path().join("over-limit.txt"),
            vec![b'x'; MAX_MUTATION_BYTES + 1],
        )
        .unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();

        assert_eq!(
            workspace.resource_revision("at-limit.txt").await.unwrap(),
            Some(ContentDigest::sha256_bytes(&at_limit).to_string())
        );
        assert!(matches!(
            workspace.resource_revision("over-limit.txt").await,
            Err(AgentError::InvalidRequest(message))
                if message.contains(&MAX_MUTATION_BYTES.to_string())
        ));
    }

    #[tokio::test]
    async fn resolves_clean_relative_paths() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let resolved = workspace.resolve_relative("src/lib.rs").await.unwrap();
        // The workspace root is canonicalized on open; on Windows that
        // expands 8.3 short names (e.g. RUNNER~1 -> runneradmin) that
        // `tempdir().path()` still reports, so compare against the
        // canonicalized root instead of the raw tempdir path.
        let canonical_root = normalize_canonical(std::fs::canonicalize(dir.path()).unwrap());
        assert_eq!(resolved, canonical_root.join("src/lib.rs"));
        let root = workspace.resolve_relative(".").await.unwrap();
        assert_eq!(root, workspace.root());
    }

    #[tokio::test]
    async fn missing_prefix_keeps_its_entire_lexical_tail() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("file.txt"), "root file")
            .await
            .unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();

        let resolved = workspace
            .resolve_relative("missing/file.txt")
            .await
            .unwrap();
        assert_eq!(resolved, workspace.root().join("missing/file.txt"));

        // Directory topology is established explicitly; the file mutation
        // only proves the missing lexical prefix did not alias the root file.
        fs::create_dir(workspace.root().join("missing"))
            .await
            .unwrap();
        workspace
            .begin_mutation("fs.write", "write", "missing/file.txt")
            .await
            .unwrap()
            .apply(b"nested file")
            .await
            .unwrap();
        assert_eq!(
            fs::read_to_string(workspace.root().join("file.txt"))
                .await
                .unwrap(),
            "root file",
            "a missing prefix must never collapse onto an existing root file"
        );
        assert_eq!(
            fs::read_to_string(workspace.root().join("missing/file.txt"))
                .await
                .unwrap(),
            "nested file"
        );
    }

    #[tokio::test]
    async fn open_rejects_state_dir_link_outside_workspace_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let state_link = dir.path().join(".focus-agent");
        if !try_make_link(&state_link, outside.path()) {
            return;
        }

        let result = Workspace::open(dir.path()).await;
        assert!(
            result.is_err(),
            "a pre-planted state-dir link must not escape the workspace"
        );
        assert!(
            !outside.path().join("artifacts").exists(),
            "open must validate the state-dir target before creating children"
        );
    }

    #[tokio::test]
    async fn artifact_write_rejects_a_replaced_artifact_directory() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let artifacts = workspace.state_dir().join("artifacts");
        fs::remove_dir(&artifacts).await.unwrap();
        if !try_make_link(&artifacts, outside.path()) {
            return;
        }

        let result = workspace
            .write_artifact(RunId::new(), "escape", "txt", b"must stay confined")
            .await;
        assert!(
            result.is_err(),
            "a replaced artifact directory must be rejected, not followed"
        );
        assert!(
            fs::read_dir(outside.path())
                .await
                .unwrap()
                .next_entry()
                .await
                .unwrap()
                .is_none(),
            "artifact bytes must never land through the replacement link"
        );
    }

    #[tokio::test]
    async fn symlink_escape_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let link = dir.path().join("link");
        if !try_make_link(&link, outside.path()) {
            return; // platform cannot create links here; nothing to assert
        }
        let result = workspace.resolve_relative("link/secret.txt").await;
        assert!(result.is_err(), "link must not escape the workspace");
    }

    #[tokio::test]
    async fn symlinked_state_dir_mutation_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let link = dir.path().join("state-link");
        if !try_make_link(&link, workspace.state_dir()) {
            return;
        }
        let result = workspace
            .begin_mutation("fs.write", "write", "state-link/x.txt")
            .await;
        assert!(result.is_err(), "state dir must not be reachable via links");
    }

    #[tokio::test]
    async fn mutation_inside_state_dir_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        assert!(
            workspace
                .begin_mutation("fs.write", "write", ".focus-agent/x.txt")
                .await
                .is_err()
        );
        assert!(
            workspace
                .begin_mutation("fs.write", "write", ".focus-agent")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn transaction_applies_journaled_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let target = workspace.resolve_relative("new.txt").await.unwrap();

        let tx = workspace
            .begin_mutation("fs.write", "write", "new.txt")
            .await
            .unwrap();
        tx.apply(b"hello").await.unwrap();
        assert_eq!(fs::read_to_string(&target).await.unwrap(), "hello");

        let journal = fs::read_to_string(workspace.state_dir().join("changes.jsonl"))
            .await
            .unwrap();
        let lines: Vec<&str> = journal.lines().collect();
        let prepared: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(prepared["kind"], "mutation_prepared");
        assert_eq!(prepared["tool"], "fs.write");
        assert_eq!(prepared["action"], "write");
        assert_eq!(prepared["bytes_before"], 0);
        assert_eq!(prepared["bytes_after"], 5);
        assert!(
            prepared["before_hash"].as_str().unwrap().len() == 16,
            "before hash must be present"
        );
        let committed: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(committed["kind"], "mutation_committed");
        assert_eq!(committed["tx_id"], prepared["tx_id"]);
        assert_eq!(
            prepared["after_hash"],
            content_hash(b"hello"),
            "the journaled hash must re-derive from the written content"
        );

        // Overwriting captures the old content in the journal backup.
        let tx = workspace
            .begin_mutation("fs.write", "write", "new.txt")
            .await
            .unwrap();
        tx.apply(b"world").await.unwrap();
        assert_eq!(fs::read_to_string(&target).await.unwrap(), "world");

        let journal = fs::read_to_string(workspace.state_dir().join("changes.jsonl"))
            .await
            .unwrap();
        let lines: Vec<&str> = journal.lines().collect();
        let record: serde_json::Value = serde_json::from_str(lines[2]).unwrap();
        assert_eq!(record["kind"], "mutation_prepared");
        assert_eq!(record["bytes_before"], 5);
        assert_eq!(record["old_content"], "hello");
        assert_eq!(record["before_hash"], content_hash(b"hello"));
        assert_eq!(record["after_hash"], content_hash(b"world"));
    }

    #[tokio::test]
    async fn concurrent_change_records_remain_complete_json_lines() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let mut tasks = Vec::new();
        for index in 0..32 {
            let workspace = workspace.clone();
            tasks.push(tokio::spawn(async move {
                let tx_id = format!("concurrent-{index}");
                workspace
                    .record_change(ChangeRecord::MutationPrepared {
                        tx_id: tx_id.clone(),
                        timestamp_ms: index,
                        tool: "test".into(),
                        path: format!("file-{index}.txt"),
                        action: "write".into(),
                        bytes_before: 0,
                        bytes_after: 16 * 1024,
                        before_hash: content_hash(&[]),
                        after_hash: content_hash(b"after"),
                        // Make each append large enough to expose split-write
                        // interleaving in the absence of serialization.
                        old_content: Some("x".repeat(16 * 1024)),
                    })
                    .await
                    .unwrap();
                tokio::task::yield_now().await;
                workspace
                    .record_change(ChangeRecord::MutationCommitted {
                        tx_id,
                        timestamp_ms: index + 1,
                    })
                    .await
                    .unwrap();
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }

        let journal = fs::read_to_string(workspace.state_dir().join("changes.jsonl"))
            .await
            .unwrap();
        let mut transitions: HashMap<String, Vec<String>> = HashMap::new();
        for line in journal.lines() {
            let record: serde_json::Value = serde_json::from_str(line)
                .unwrap_or_else(|error| panic!("journal line is not standalone JSON: {error}"));
            transitions
                .entry(record["tx_id"].as_str().unwrap().to_string())
                .or_default()
                .push(record["kind"].as_str().unwrap().to_string());
        }
        assert_eq!(transitions.len(), 32);
        for kinds in transitions.values() {
            assert_eq!(
                kinds,
                &["mutation_prepared", "mutation_committed"],
                "each transaction must retain its own ordered terminal pair"
            );
        }
    }

    #[tokio::test]
    async fn prepared_mutation_rolls_back_without_touching_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let target = workspace.resolve_relative("notes.txt").await.unwrap();
        fs::write(&target, "original").await.unwrap();

        let tx = workspace
            .begin_mutation("fs.write", "write", "notes.txt")
            .await
            .unwrap();
        let prepared = tx.prepare(b"staged but rolled back").await.unwrap();
        assert_eq!(
            fs::read_to_string(&target).await.unwrap(),
            "original",
            "prepare must not touch the target"
        );
        prepared.rollback("stale operation").await.unwrap();

        assert_eq!(
            fs::read_to_string(&target).await.unwrap(),
            "original",
            "rollback must leave the target untouched"
        );
        let journal = fs::read_to_string(workspace.state_dir().join("changes.jsonl"))
            .await
            .unwrap();
        let lines: Vec<&str> = journal.lines().collect();
        let prepared_record: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        let rolled_back: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(rolled_back["kind"], "mutation_rolled_back");
        assert_eq!(rolled_back["tx_id"], prepared_record["tx_id"]);
        assert_eq!(rolled_back["reason"], "stale operation");
    }

    #[tokio::test]
    async fn failed_apply_leaves_target_untouched_and_records_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let target = workspace.resolve_relative("dir/file.txt").await.unwrap();
        fs::create_dir_all(target.parent().unwrap()).await.unwrap();
        fs::write(&target, "original").await.unwrap();

        // Renaming over a non-empty directory is an error on every platform;
        // the target file must stay intact and the temp file must be cleaned up.
        let blocked = dir.path().join("dir");
        fs::create_dir(blocked.join("child")).await.unwrap();
        let tx = workspace
            .begin_mutation("fs.write", "write", "dir")
            .await
            .unwrap();
        let result = tx.apply(b"x").await;
        assert!(result.is_err(), "dir target must fail to commit");
        assert_eq!(
            fs::read_to_string(&target).await.unwrap(),
            "original",
            "unrelated target must be untouched"
        );

        // The journal must tell the truth: prepared, then rolled back.
        let journal = fs::read_to_string(workspace.state_dir().join("changes.jsonl"))
            .await
            .unwrap();
        let lines: Vec<&str> = journal.lines().collect();
        let prepared: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(prepared["kind"], "mutation_prepared");
        let rolled_back: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(rolled_back["kind"], "mutation_rolled_back");
        assert_eq!(rolled_back["tx_id"], prepared["tx_id"]);
    }

    #[tokio::test]
    async fn rollback_deletes_the_staged_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let target = workspace.resolve_relative("notes.txt").await.unwrap();
        fs::write(&target, "original").await.unwrap();

        let tx = workspace
            .begin_mutation("fs.write", "write", "notes.txt")
            .await
            .unwrap();
        let prepared = tx.prepare(b"staged").await.unwrap();

        let parent = target.parent().unwrap();
        let temp_count = || async {
            let mut count = 0usize;
            let mut entries = fs::read_dir(parent).await.unwrap();
            while let Some(entry) = entries.next_entry().await.unwrap() {
                if entry.file_name().to_string_lossy().ends_with(".tmp") {
                    count += 1;
                }
            }
            count
        };
        assert_eq!(temp_count().await, 1, "staging must leave one temp file");

        // A stale/cancelled mutation rolls back — and the staging file must
        // be gone, not leaked for the Drop impl to clean up later.
        prepared.rollback("stale operation").await.unwrap();
        assert_eq!(temp_count().await, 0, "rollback must delete the temp file");
        assert_eq!(
            fs::read_to_string(&target).await.unwrap(),
            "original",
            "the target is untouched"
        );
    }

    #[tokio::test]
    async fn change_journal_append_completes_in_one_poll_as_one_json_line() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let future = workspace.record_change(ChangeRecord::MutationRolledBack {
            tx_id: "one-poll".into(),
            timestamp_ms: 1,
            reason: "test".into(),
        });
        let mut future = std::pin::pin!(future);
        let waker = std::task::Waker::noop();
        let mut context = std::task::Context::from_waker(waker);
        assert!(
            matches!(
                std::future::Future::poll(future.as_mut(), &mut context),
                std::task::Poll::Ready(Ok(()))
            ),
            "the append must not expose a cancellable partial-write await"
        );

        let journal = fs::read_to_string(workspace.state_dir().join("changes.jsonl"))
            .await
            .unwrap();
        let lines = journal.lines().collect::<Vec<_>>();
        assert_eq!(lines.len(), 1);
        let record: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(record["tx_id"], "one-poll");
    }

    #[tokio::test]
    async fn change_journal_refuses_an_oversized_serialized_record() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let error = workspace
            .record_change(ChangeRecord::MutationRolledBack {
                tx_id: "oversized".into(),
                timestamp_ms: 1,
                reason: "x".repeat(MAX_CHANGE_RECORD_BYTES + 1),
            })
            .await
            .unwrap_err();
        assert!(matches!(error, AgentError::Storage(message) if message.contains("limit")));
        assert!(!workspace.state_dir().join("changes.jsonl").exists());
    }

    #[tokio::test]
    async fn rollback_cleanup_failure_keeps_temp_name_for_drop_retry() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let target = workspace.resolve_relative("notes.txt").await.unwrap();
        fs::write(&target, "original").await.unwrap();

        let mut prepared = workspace
            .begin_mutation("fs.write", "write", "notes.txt")
            .await
            .unwrap()
            .prepare(b"staged")
            .await
            .unwrap();
        prepared.cleanup_failures_remaining = 1;
        let error = prepared
            .rollback("injected cleanup failure")
            .await
            .unwrap_err();
        assert!(
            matches!(error, AgentError::RecoveryRequired(message) if message.contains("cleanup could not be confirmed"))
        );

        assert_eq!(
            staged_temp_count(dir.path()).await,
            0,
            "rollback must leave the name armed so Drop can retry cleanup"
        );
        assert_eq!(fs::read_to_string(&target).await.unwrap(), "original");
    }

    #[tokio::test]
    async fn rollback_journal_failure_is_reported_after_confirmed_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let target = workspace.resolve_relative("notes.txt").await.unwrap();
        fs::write(&target, "original").await.unwrap();

        let prepared = workspace
            .begin_mutation("fs.write", "write", "notes.txt")
            .await
            .unwrap()
            .prepare(b"staged")
            .await
            .unwrap();
        let error = prepared
            .rollback(&"x".repeat(MAX_CHANGE_RECORD_BYTES + 1))
            .await
            .unwrap_err();

        assert!(
            matches!(error, AgentError::RecoveryRequired(message) if message.contains("rollback journal could not be confirmed"))
        );
        assert_eq!(
            staged_temp_count(dir.path()).await,
            0,
            "journal failure occurs only after staged cleanup is confirmed"
        );
        assert_eq!(fs::read_to_string(&target).await.unwrap(), "original");
    }

    #[tokio::test]
    async fn commit_cleanup_failure_keeps_temp_name_for_drop_retry() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let target = workspace.resolve_relative("notes.txt").await.unwrap();
        fs::write(&target, "base").await.unwrap();

        let mut prepared = workspace
            .begin_mutation("edit.patch", "patch", "notes.txt")
            .await
            .unwrap()
            .prepare(b"agent")
            .await
            .unwrap();
        prepared.cleanup_failures_remaining = 1;
        fs::write(&target, "external").await.unwrap();

        let receipt = prepared.commit().await;
        assert!(
            matches!(receipt, EffectReceipt::Unknown { ref error }
                if error.contains("stale_revision") && error.contains("recovery is required")),
            "cleanup uncertainty must fence the operation for recovery: {receipt:?}"
        );
        assert_eq!(
            staged_temp_count(dir.path()).await,
            0,
            "commit must leave the name armed so Drop can retry cleanup"
        );
        assert_eq!(fs::read_to_string(&target).await.unwrap(), "external");
    }

    #[tokio::test]
    async fn staged_temp_name_is_fixed_and_short() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        fs::write(dir.path().join("descriptive-target-name.txt"), "before")
            .await
            .unwrap();

        let prepared = workspace
            .begin_mutation("fs.write", "write", "descriptive-target-name.txt")
            .await
            .unwrap()
            .prepare(b"after")
            .await
            .unwrap();
        let temp_name = prepared
            .temp_name
            .as_ref()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert_eq!(temp_name, format!(".fa-{}.tmp", prepared.tx_id));
        assert!(temp_name.starts_with(".fa-"));
        assert!(temp_name.ends_with(".tmp"));
        assert!(temp_name.len() <= 48, "unexpected temp name: {temp_name}");
        assert!(!temp_name.contains("descriptive-target-name"));

        prepared.rollback("test complete").await.unwrap();
    }

    #[tokio::test]
    async fn commit_rehashes_the_open_staged_file_before_replace() {
        use std::io::{Seek, SeekFrom, Write};

        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let target = dir.path().join("notes.txt");
        fs::write(&target, "before").await.unwrap();

        let mut prepared = workspace
            .begin_mutation("edit.replace", "replace", "notes.txt")
            .await
            .unwrap()
            .prepare(b"approved bytes")
            .await
            .unwrap();
        let staged = prepared.temp_file.as_mut().unwrap();
        staged.set_len(0).unwrap();
        staged.seek(SeekFrom::Start(0)).unwrap();
        staged.write_all(b"tampered bytes").unwrap();
        staged.sync_all().unwrap();

        let receipt = prepared.commit().await;
        assert!(
            matches!(receipt, EffectReceipt::NotApplied { ref error }
                if error.contains("staged_integrity")),
            "staged tampering must be rejected before replace: {receipt:?}"
        );
        assert_eq!(fs::read_to_string(&target).await.unwrap(), "before");
        assert_eq!(staged_temp_count(dir.path()).await, 0);
    }

    #[tokio::test]
    async fn post_replace_verification_never_reports_durable_for_wrong_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let target = dir.path().join("notes.txt");
        fs::write(&target, "before").await.unwrap();

        let mut prepared = workspace
            .begin_mutation("fs.write", "write", "notes.txt")
            .await
            .unwrap()
            .prepare(b"approved bytes")
            .await
            .unwrap();
        prepared.post_replace_corruption = Some(b"wrong bytes".to_vec());

        let receipt = prepared.commit().await;
        assert!(
            matches!(receipt, EffectReceipt::Unknown { ref error }
                if error.contains("does not contain the staged bytes")),
            "a mismatched committed target must require recovery: {receipt:?}"
        );
        assert_eq!(fs::read_to_string(&target).await.unwrap(), "wrong bytes");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn post_replace_reopen_rejects_a_different_inode_even_with_identical_bytes() {
        let directory = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(directory.path()).await.unwrap();
        let target = directory.path().join("value.txt");
        fs::write(&target, b"before").await.unwrap();
        let mut prepared = workspace
            .begin_mutation("fs.write", "write", "value.txt")
            .await
            .unwrap()
            .prepare(b"approved bytes")
            .await
            .unwrap();
        prepared.post_replace_same_bytes_substitution = true;
        let receipt = prepared.commit().await;
        assert!(
            matches!(receipt, EffectReceipt::Unknown { .. }),
            "fresh-open verification must retain staged object binding: {receipt:?}"
        );
        assert_eq!(fs::read(&target).await.unwrap(), b"approved bytes");
    }

    #[tokio::test]
    async fn rollback_journal_uncertainty_returns_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let target = dir.path().join("notes.txt");
        fs::write(&target, "base").await.unwrap();

        let prepared = workspace
            .begin_mutation("edit.patch", "patch", "notes.txt")
            .await
            .unwrap()
            .prepare(b"agent")
            .await
            .unwrap();
        let journal = workspace.state_dir().join("changes.jsonl");
        fs::remove_file(&journal).await.unwrap();
        fs::create_dir(&journal).await.unwrap();
        fs::write(&target, "external").await.unwrap();

        let receipt = prepared.commit().await;
        assert!(
            matches!(receipt, EffectReceipt::Unknown { ref error }
                if error.contains("rollback journal") && error.contains("recovery")),
            "a missing rollback terminal must not report a settled non-application: {receipt:?}"
        );
        assert_eq!(fs::read_to_string(&target).await.unwrap(), "external");
        assert_eq!(staged_temp_count(dir.path()).await, 0);
        fs::remove_dir(&journal).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn substituted_unix_temp_name_is_never_renamed_or_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let target = dir.path().join("notes.txt");
        fs::write(&target, "before").await.unwrap();

        let prepared = workspace
            .begin_mutation("fs.write", "write", "notes.txt")
            .await
            .unwrap()
            .prepare(b"approved")
            .await
            .unwrap();
        let temp_name = prepared.temp_name.as_ref().unwrap().clone();
        let temp_path = dir.path().join(&temp_name);
        let moved_path = dir.path().join("moved-stage");
        fs::rename(&temp_path, &moved_path).await.unwrap();
        fs::write(&temp_path, "substitute").await.unwrap();

        let receipt = prepared.commit().await;
        assert!(
            matches!(receipt, EffectReceipt::Unknown { ref error }
                if error.contains("staged") && error.contains("cleanup")),
            "a substituted staging name must fence the operation: {receipt:?}"
        );
        assert_eq!(fs::read_to_string(&target).await.unwrap(), "before");
        assert_eq!(fs::read_to_string(&temp_path).await.unwrap(), "substitute");
        assert_eq!(fs::read_to_string(&moved_path).await.unwrap(), "approved");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_staged_handle_denies_shared_write_and_delete() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        fs::write(dir.path().join("notes.txt"), "before")
            .await
            .unwrap();

        let prepared = workspace
            .begin_mutation("fs.write", "write", "notes.txt")
            .await
            .unwrap()
            .prepare(b"approved")
            .await
            .unwrap();
        let temp_path = dir.path().join(prepared.temp_name.as_ref().unwrap());
        assert!(
            std::fs::OpenOptions::new()
                .write(true)
                .open(&temp_path)
                .is_err(),
            "the live staging handle must deny another writer"
        );
        assert!(
            std::fs::remove_file(&temp_path).is_err(),
            "the live staging handle must deny path-based deletion"
        );
        prepared.rollback("test complete").await.unwrap();
        assert!(!temp_path.exists());
    }

    #[tokio::test]
    async fn same_path_mutations_wait_and_snapshot_the_committed_winner() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let target = workspace.resolve_relative("notes.txt").await.unwrap();
        fs::write(&target, "base").await.unwrap();

        // The first prepared effect owns the path lease through settlement.
        let first = workspace
            .begin_mutation("edit.patch", "patch", "notes.txt")
            .await
            .unwrap()
            .prepare(b"first")
            .await
            .unwrap();

        let contender_workspace = workspace.clone();
        let mut contender = tokio::spawn(async move {
            let transaction = contender_workspace
                .begin_mutation("edit.patch", "patch", "notes.txt")
                .await
                .unwrap();
            let revision = transaction.before_revision().unwrap();
            let prepared = transaction.prepare(b"second").await.unwrap();
            (revision, prepared)
        });
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut contender)
                .await
                .is_err(),
            "a same-path contender must wait while the prepared winner is unsettled"
        );

        assert!(matches!(
            first.commit().await,
            EffectReceipt::Applied { .. }
        ));
        let (second_revision, second) =
            tokio::time::timeout(std::time::Duration::from_secs(2), contender)
                .await
                .expect("the contender must resume after settlement")
                .unwrap();
        assert_eq!(
            second_revision,
            ContentDigest::sha256_bytes(b"first"),
            "the resumed writer must snapshot the committed winner, not the old base"
        );
        assert!(matches!(
            second.commit().await,
            EffectReceipt::Applied { .. }
        ));
        assert_eq!(fs::read_to_string(&target).await.unwrap(), "second");
    }

    #[tokio::test]
    async fn different_path_mutations_remain_parallel() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        fs::write(dir.path().join("a.txt"), "a").await.unwrap();
        fs::write(dir.path().join("b.txt"), "b").await.unwrap();

        let first = workspace
            .begin_mutation("fs.write", "write", "a.txt")
            .await
            .unwrap()
            .prepare(b"held")
            .await
            .unwrap();
        let second = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            workspace.begin_mutation("fs.write", "write", "b.txt"),
        )
        .await
        .expect("an unrelated path must not wait on the first lease")
        .unwrap();
        second
            .prepare(b"independent")
            .await
            .unwrap()
            .rollback("test complete")
            .await
            .unwrap();
        first.rollback("test complete").await.unwrap();
    }

    #[tokio::test]
    async fn reversed_batches_share_one_deadlock_free_lock_order() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        fs::write(dir.path().join("a.txt"), "a").await.unwrap();
        fs::write(dir.path().join("b.txt"), "b").await.unwrap();

        let first_paths = vec!["b.txt".to_string(), "a.txt".to_string()];
        let first = workspace
            .begin_existing_mutations("edit.patch", "patch", &first_paths, 1024)
            .await
            .unwrap();
        let contender_workspace = workspace.clone();
        let mut contender = tokio::spawn(async move {
            let paths = vec!["a.txt".to_string(), "b.txt".to_string()];
            contender_workspace
                .begin_existing_mutations("edit.patch", "patch", &paths, 1024)
                .await
        });
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut contender)
                .await
                .is_err(),
            "the reverse batch must wait rather than entering with a partial lease set"
        );
        drop(first);
        let second = tokio::time::timeout(std::time::Duration::from_secs(2), contender)
            .await
            .expect("sorted acquisition must resume without deadlock")
            .unwrap()
            .unwrap();
        assert_eq!(second.len(), 2);
        drop(second);

        // A later acquisition prunes expired Weak entries; the registry is
        // bounded by active/waiting paths, not path history.
        let paths = vec!["a.txt".to_string()];
        let active = workspace
            .begin_existing_mutations("edit.replace", "replace", &paths, 1024)
            .await
            .unwrap();
        let registry_len = workspace
            .mutation_locks
            .locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        assert_eq!(registry_len, 1);
        drop(active);
    }

    #[tokio::test]
    async fn cancelling_a_partial_batch_releases_every_acquired_lease() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        fs::write(dir.path().join("a.txt"), "a").await.unwrap();
        fs::write(dir.path().join("b.txt"), "b").await.unwrap();

        // Hold b so the sorted [a, b] batch can acquire a and then wait.
        let held_b = workspace
            .begin_mutation("fs.write", "write", "b.txt")
            .await
            .unwrap()
            .prepare(b"held")
            .await
            .unwrap();
        let batch_workspace = workspace.clone();
        let batch = tokio::spawn(async move {
            let paths = vec!["a.txt".to_string(), "b.txt".to_string()];
            batch_workspace
                .begin_existing_mutations("edit.patch", "patch", &paths, 1024)
                .await
        });

        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let contender_workspace = workspace.clone();
        let mut a_contender = tokio::spawn(async move {
            contender_workspace
                .begin_mutation("fs.write", "write", "a.txt")
                .await
        });
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut a_contender)
                .await
                .is_err(),
            "the partial batch must already own a while it waits for b"
        );

        batch.abort();
        assert!(matches!(batch.await, Err(error) if error.is_cancelled()));
        let a_transaction = tokio::time::timeout(std::time::Duration::from_secs(1), a_contender)
            .await
            .expect("cancelling the batch must release its already-acquired a lease")
            .unwrap()
            .unwrap();
        drop(a_transaction);
        held_b.rollback("test complete").await.unwrap();
    }

    #[tokio::test]
    async fn external_change_after_prepare_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let target = workspace.resolve_relative("notes.txt").await.unwrap();
        fs::write(&target, "base").await.unwrap();

        let prepared = workspace
            .begin_mutation("edit.patch", "patch", "notes.txt")
            .await
            .unwrap()
            .prepare(b"agent")
            .await
            .unwrap();
        fs::write(&target, "external").await.unwrap();

        let receipt = prepared.commit().await;
        assert!(
            matches!(receipt, EffectReceipt::NotApplied { ref error } if error.contains("stale_revision")),
            "external drift must prevent the replace: {receipt:?}"
        );
        assert_eq!(fs::read_to_string(&target).await.unwrap(), "external");
    }

    #[tokio::test]
    async fn mutation_boundary_rejects_oversized_content_before_staging() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let transaction = workspace
            .begin_mutation("capability.write", "write", "large.bin")
            .await
            .unwrap();
        let result = transaction
            .prepare(&vec![b'x'; MAX_MUTATION_BYTES + 1])
            .await;
        assert!(result.is_err());
        assert!(!dir.path().join("large.bin").exists());
        assert!(!workspace.state_dir().join("changes.jsonl").exists());
        let temp_files = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(temp_files, 0);
    }

    #[tokio::test]
    async fn begin_mutation_rejects_an_oversized_existing_target() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        fs::write(
            dir.path().join("large.bin"),
            vec![b'x'; MAX_MUTATION_BYTES + 1],
        )
        .await
        .unwrap();

        let result = workspace
            .begin_mutation("fs.write", "write", "large.bin")
            .await;
        assert!(
            matches!(result, Err(AgentError::InvalidRequest(message)) if message.contains("limited")),
            "existing targets must be bounded before hashing"
        );
        assert!(!workspace.state_dir().join("changes.jsonl").exists());
        assert_eq!(staged_temp_count(dir.path()).await, 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn batch_mutation_preserves_existing_unix_mode() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("script.sh");
        fs::write(&target, "#!/bin/sh\nexit 0\n").await.unwrap();
        fs::set_permissions(&target, std::fs::Permissions::from_mode(0o751))
            .await
            .unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let paths = vec!["script.sh".to_string()];
        let snapshot = workspace
            .begin_existing_mutations("edit.patch", "patch", &paths, 1024)
            .await
            .unwrap()
            .pop()
            .unwrap();
        let (transaction, _) = snapshot.into_parts();

        let receipt = transaction
            .prepare(b"#!/bin/sh\nexit 1\n")
            .await
            .unwrap()
            .commit()
            .await;
        assert!(matches!(
            receipt,
            EffectReceipt::Applied {
                durability: EffectDurability::Durable,
                ..
            }
        ));
        assert_eq!(std::fs::metadata(&target).unwrap().mode() & 0o7777, 0o751);
    }

    #[tokio::test]
    async fn commit_that_lands_but_cannot_journal_is_a_durability_failure() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let target = workspace.resolve_relative("file.txt").await.unwrap();
        fs::write(&target, "before").await.unwrap();

        workspace
            .begin_mutation("fs.write", "write", "file.txt")
            .await
            .unwrap()
            .apply(b"after")
            .await
            .unwrap();

        // Stage the second mutation while the journal is still healthy...
        let tx = workspace
            .begin_mutation("fs.write", "write", "file.txt")
            .await
            .unwrap();
        let prepared = tx.prepare(b"second").await.unwrap();

        // ...then break the journal *between* prepare and commit: the rename
        // lands, but the MutationCommitted record cannot be appended.
        let journal = workspace.state_dir().join("changes.jsonl");
        fs::remove_file(&journal).await.unwrap();
        fs::create_dir(&journal).await.unwrap();

        let receipt = prepared.commit().await;
        match &receipt {
            EffectReceipt::Applied {
                durability: EffectDurability::DurabilityFailed(_),
                ..
            } => {}
            other => panic!("expected Applied + DurabilityFailed, got {other:?}"),
        }

        // The world did change: the caller must treat this as a degraded
        // state needing recovery, never as "nothing happened".
        assert_eq!(
            fs::read_to_string(&target).await.unwrap(),
            "second",
            "the mutation landed even though the journal record failed"
        );

        fs::remove_dir(&journal).await.unwrap();
    }

    #[tokio::test]
    async fn before_hash_hashes_real_content_beyond_the_capture_limit() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let target = workspace.resolve_relative("big.bin").await.unwrap();
        let big = vec![b'z'; CHANGE_CAPTURE_LIMIT + 1000];
        fs::write(&target, &big).await.unwrap();

        let tx = workspace
            .begin_mutation("fs.write", "write", "big.bin")
            .await
            .unwrap();
        tx.prepare(b"small").await.unwrap();

        let journal = fs::read_to_string(workspace.state_dir().join("changes.jsonl"))
            .await
            .unwrap();
        let record: serde_json::Value =
            serde_json::from_str(journal.lines().next().unwrap()).unwrap();
        assert_eq!(record["kind"], "mutation_prepared");
        assert_eq!(record["bytes_before"], big.len() as u64);
        assert_eq!(
            record["before_hash"],
            content_hash(&big),
            "the hash must reflect the real 256KB+ content, not an empty fallback"
        );
        assert!(
            record["old_content"].is_null(),
            "the bounded backup copy must not capture a 256KB+ file"
        );
    }

    /// Rename with retry: transient sharing violations from the victim's
    /// open handles are expected on Windows and retried briefly.
    fn retry_rename(from: &Path, to: &Path) -> bool {
        for _ in 0..50 {
            if std::fs::rename(from, to).is_ok() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
        false
    }

    /// Swap `d` between a real directory (`real`, holding the inside file)
    /// and a link (`link`, pointing outside the workspace), both parked
    /// under `root`. Every step is a plain rename — no subprocess — so the
    /// swap genuinely races the victim. Returns whether the link ever
    /// occupied `d` (a real competition window existed); a later step can
    /// lose to the victim recreating `d`, which is exactly the workspace-
    /// confined behavior under test.
    fn swap_d_between_real_and_link(root: &Path) -> bool {
        let d = root.join("d");
        let real = root.join("real");
        let link = root.join("link");
        let hold = root.join("hold");
        // Initial state (established by the test): `d` is the real
        // directory and `link` is the pre-planted junction/symlink.
        let mut saw_link_at_d = false;
        for _ in 0..3 {
            // Move the current `d` (the real dir) away, put the link at
            // `d`, then park the real dir at `real` again.
            if !(retry_rename(&d, &hold) && retry_rename(&link, &d) && retry_rename(&hold, &real)) {
                return saw_link_at_d;
            }
            // Hold the link in place so a racing open can hit it.
            std::thread::sleep(std::time::Duration::from_millis(1));
            saw_link_at_d = true;
            // Swap back: link out, real dir back at `d`. A racing file
            // mutation refuses the temporary missing-parent gap; it never
            // recreates directory topology while the attacker restores it.
            if !(retry_rename(&d, &hold) && retry_rename(&real, &d) && retry_rename(&hold, &link)) {
                return saw_link_at_d;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        true
    }

    #[tokio::test]
    async fn confined_read_rejects_preplanted_reparse_link() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let link = dir.path().join("link");
        if !try_make_link(&link, outside.path()) {
            return; // platform cannot create links; nothing to assert
        }
        fs::write(outside.path().join("secret.txt"), "secret")
            .await
            .unwrap();
        let result = workspace.confined_open_read("link/secret.txt").await;
        assert!(
            result.is_err(),
            "a pre-planted link must be rejected at open time, not followed"
        );
    }

    #[tokio::test]
    async fn confined_mutation_refuses_missing_parent_before_any_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let result = workspace
            .begin_mutation("fs.write", "write", "a/b/c.txt")
            .await;
        let error = match result {
            Ok(_) => panic!("a file mutation must not create missing parent directories"),
            Err(error) => error,
        };
        assert!(
            matches!(
                &error,
                AgentError::InvalidRequest(message)
                    if message.contains("mutation parent directory not found: a")
                        && message.contains("existing parent directory")
            ),
            "unexpected missing-parent error: {error}"
        );
        assert!(
            !dir.path().join("a").exists(),
            "begin_mutation must leave missing directory topology untouched"
        );
        assert_eq!(
            staged_temp_count(dir.path()).await,
            0,
            "begin_mutation must fail before creating a staged file"
        );
        assert!(
            !workspace.state_dir().join("changes.jsonl").exists(),
            "begin_mutation must fail before recording review evidence"
        );
        let authority = fs::metadata(
            workspace
                .state_dir()
                .join("authority/workspace-effects.jsonl"),
        )
        .await
        .unwrap();
        assert_eq!(
            authority.len(),
            0,
            "begin_mutation must fail before recording workspace authority evidence"
        );
    }

    #[tokio::test]
    async fn confined_mutation_creates_file_inside_existing_parent() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("a/b")).await.unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        workspace
            .begin_mutation("fs.write", "write", "a/b/c.txt")
            .await
            .unwrap()
            .apply(b"deep")
            .await
            .unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("a/b/c.txt"))
                .await
                .unwrap(),
            "deep"
        );
    }

    #[tokio::test]
    async fn confined_replace_file_overwrites_and_creates() {
        use std::ffi::OsStr;
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let cdir = ConfinedDir::open_root(dir.path()).unwrap();

        // Pre-plant the destination, then replace it through the handle.
        std::fs::write(dir.path().join("target.txt"), b"old").unwrap();
        let mut src = cdir.create_new_file(OsStr::new("stage.tmp")).unwrap();
        src.write_all(b"new content").unwrap();
        src.flush().unwrap();
        cdir.replace_file(&src, OsStr::new("stage.tmp"), OsStr::new("target.txt"))
            .unwrap();
        assert_eq!(
            std::fs::read(dir.path().join("target.txt")).unwrap(),
            b"new content"
        );
        assert!(
            !dir.path().join("stage.tmp").exists(),
            "the staged file is consumed by the replace"
        );

        // A missing destination is created by the same operation.
        let mut src2 = cdir.create_new_file(OsStr::new("stage2.tmp")).unwrap();
        src2.write_all(b"fresh").unwrap();
        src2.flush().unwrap();
        cdir.replace_file(&src2, OsStr::new("stage2.tmp"), OsStr::new("fresh.txt"))
            .unwrap();
        assert_eq!(
            std::fs::read(dir.path().join("fresh.txt")).unwrap(),
            b"fresh"
        );
    }

    #[cfg(windows)]
    #[test]
    fn same_directory_rename_requires_the_staged_identity() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let first_dir = ConfinedDir::open_root(first.path()).unwrap();
        let second_dir = ConfinedDir::open_root(second.path()).unwrap();
        let name = std::ffi::OsStr::new("staged.tmp");
        let staged = first_dir.create_new_file(name).unwrap();
        let other = second_dir.create_new_file(name).unwrap();
        first_dir.verify_staged_sibling(name, &staged).unwrap();
        assert_eq!(
            first_dir
                .verify_staged_sibling(name, &other)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }

    #[tokio::test]
    async fn concurrent_dir_swap_never_reads_outside() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();

        // Park a real directory (holding the inside file) and a pre-planted
        // link pointing outside; the attacker swaps them in and out of `d`.
        let root = dir.path();
        fs::create_dir(root.join("real")).await.unwrap();
        fs::write(root.join("real/file.txt"), "inside")
            .await
            .unwrap();
        fs::write(outside.path().join("file.txt"), "outside")
            .await
            .unwrap();
        if !try_make_link(&root.join("link"), outside.path()) {
            return; // platform cannot create links; nothing to assert
        }
        assert!(
            std::fs::rename(root.join("real"), root.join("d")).is_ok(),
            "initial d must be the real directory"
        );

        let root = root.to_path_buf();
        let attacker = std::thread::spawn(move || swap_d_between_real_and_link(&root));

        let mut reads = 0usize;
        for _ in 0..600 {
            if let Ok(confined) = workspace.confined_open_read("d/file.txt").await {
                use std::io::Read;
                let mut content = String::new();
                let mut file = confined.into_std();
                if file.read_to_string(&mut content).is_ok() {
                    reads += 1;
                    assert_eq!(
                        content, "inside",
                        "a confined read must never surface content from outside the workspace"
                    );
                }
            }
        }
        let supported = attacker.join().unwrap();
        assert!(
            !supported || reads > 0,
            "the swap loop must race with real reads to be a meaningful test"
        );
    }

    #[tokio::test]
    async fn concurrent_dir_swap_never_writes_outside() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();

        let root = dir.path();
        fs::create_dir(root.join("real")).await.unwrap();
        fs::write(root.join("real/file.txt"), "inside")
            .await
            .unwrap();
        fs::write(outside.path().join("file.txt"), "outside")
            .await
            .unwrap();
        if !try_make_link(&root.join("link"), outside.path()) {
            return; // platform cannot create links; nothing to assert
        }
        assert!(
            std::fs::rename(root.join("real"), root.join("d")).is_ok(),
            "initial d must be the real directory"
        );

        let root = root.to_path_buf();
        let attacker = std::thread::spawn(move || swap_d_between_real_and_link(&root));

        let mut applied = 0usize;
        for _ in 0..150 {
            if let Ok(tx) = workspace
                .begin_mutation("fs.write", "write", "d/new.txt")
                .await
                && tx.apply(b"payload").await.is_ok()
            {
                applied += 1;
            }
        }
        let supported = attacker.join().unwrap();
        assert!(
            !supported || applied > 0,
            "the swap loop must race with real mutations to be a meaningful test"
        );

        // The write must never have landed outside the workspace: the
        // outside directory only ever holds its pre-planted file.
        let mut entries = fs::read_dir(outside.path()).await.unwrap();
        while let Some(entry) = entries.next_entry().await.unwrap() {
            assert_ne!(
                entry.file_name().to_string_lossy(),
                "new.txt",
                "a mutation escaped the workspace through the directory swap"
            );
        }
        // Every applied mutation must be visible inside the workspace (the
        // pinned handle keeps writing into the real directory even while
        // the path is being swapped). The real directory parks at `real`
        // or `d` depending on where the swap stopped.
        if applied > 0 {
            let landed = dir.path().join("real/new.txt").exists()
                || dir.path().join("d/new.txt").exists()
                || dir.path().join("hold/new.txt").exists();
            assert!(landed, "applied mutations must land inside the workspace");
        }
    }

    #[tokio::test]
    async fn artifact_relative_path_resolves_only_current_run_identity_locators() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let run_id = RunId::new();
        let reference = workspace
            .write_artifact(run_id, "fs-list", "txt", b"one\n")
            .await
            .unwrap();
        let locator = ArtifactLocator::parse(&reference).unwrap();
        assert!(locator.is_sealed());
        assert_eq!(locator.owner(), "fs-list");
        assert_eq!(locator.run_id(), run_id);

        let valid = workspace
            .artifact_relative_path_for_run(&reference, run_id)
            .expect("a genuine sealed artifact reference must resolve");
        assert_eq!(
            valid,
            std::path::PathBuf::from(format!(
                ".focus-agent/artifacts/{run_id}/fs-list/{}",
                locator.digest().unwrap()
            ))
        );

        // 路径形 URI、query/fragment、穿越和异 run 在解析阶段拒绝。
        for bad in [
            "https://example.com/x",
            "artifact://.focus-agent/artifacts/x/y.txt?page=2",
            "artifact://.focus-agent/artifacts/x/y.txt#L10",
            "artifact://.focus-agent/artifacts/../secret.txt",
            "artifact://C:/Windows/system32/notepad.exe",
            "artifact:///etc/passwd",
            "artifact://src/main.rs",
        ] {
            assert!(
                workspace
                    .artifact_relative_path_for_run(bad, run_id)
                    .is_err(),
                "must refuse {bad:?}"
            );
        }

        let other_run = RunId::new();
        let cross_run = workspace
            .write_artifact(other_run, "fs-list", "txt", b"other\n")
            .await
            .unwrap();
        assert!(
            workspace
                .artifact_relative_path_for_run(&cross_run, run_id)
                .is_err(),
            "a run must not read another run's artifacts"
        );
    }

    #[tokio::test]
    async fn sealed_artifact_verification_keeps_future_small_and_rewinds_large_content() {
        use std::io::Read;
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let run_id = RunId::new();
        let body: Vec<u8> = (0..(3 * 64 * 1024 + 17))
            .map(|index| (index % 251) as u8)
            .collect();
        let reference = workspace
            .write_artifact(run_id, "stack-regression", "bin", &body)
            .await
            .unwrap();
        let (prefix, size) = workspace
            .read_sealed_artifact_prefix_for_run(&reference, run_id, 9)
            .await
            .unwrap();
        assert_eq!(prefix, body[..9]);
        assert_eq!(size, body.len() as u64);
        assert!(
            workspace
                .read_sealed_artifact_prefix_for_run(&reference, RunId::new(), 9)
                .await
                .is_err()
        );
        let future = workspace.open_artifact_for_run(&reference, run_id);
        // This future is nested in completion, restore and command handlers.
        // A 64KiB inline buffer multiplied their polling stack until default
        // workers aborted; allow ordinary layout growth, not a full I/O buffer.
        assert!(std::mem::size_of_val(&future) < 16 * 1024);
        let (_, file) = future.await.unwrap();
        let mut read = Vec::new();
        file.into_std().read_to_end(&mut read).unwrap();
        assert_eq!(
            read, body,
            "the validated pinned handle must rewind to byte zero"
        );
        let relative = workspace
            .artifact_relative_path_for_run(&reference, run_id)
            .unwrap();
        let mut changed = body;
        *changed.last_mut().unwrap() ^= 1;
        tokio::fs::write(workspace.root().join(relative), changed)
            .await
            .unwrap();
        assert!(matches!(
            workspace.read_sealed_artifact_prefix_for_run(&reference, run_id, 9).await,
            Err(AgentError::InvalidRequest(message)) if message.contains("digest mismatch")
        ));
        assert!(
            matches!(workspace.open_artifact_for_run(&reference,run_id).await,Err(AgentError::InvalidRequest(message)) if message.contains("digest mismatch"))
        );
    }

    #[tokio::test]
    async fn sealed_artifact_open_rejects_a_tampered_body() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let run_id = RunId::new();
        let reference = workspace
            .write_artifact(run_id, "grep", "txt", b"trusted body")
            .await
            .unwrap();
        let relative = workspace
            .artifact_relative_path_for_run(&reference, run_id)
            .unwrap();
        tokio::fs::write(workspace.root().join(&relative), b"forged body")
            .await
            .unwrap();
        let error = match workspace.open_artifact_for_run(&reference, run_id).await {
            Ok(_) => panic!("a digest mismatch must fail closed"),
            Err(error) => error,
        };
        assert!(
            matches!(error, AgentError::InvalidRequest(ref message) if message.contains("digest mismatch")),
            "mismatch must be a typed invalid request, got {error}"
        );
    }

    #[tokio::test]
    async fn draft_locator_reads_before_seal_and_identity_after() {
        use tokio::io::AsyncWriteExt;

        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let run_id = RunId::new();
        let mut draft = workspace
            .create_artifact(run_id, "shell", "log")
            .await
            .unwrap();
        let draft_ref = draft.locator().to_string();
        draft.write_all(b"partial").await.unwrap();
        let (normalized, _file) = workspace
            .open_artifact_for_run(&draft_ref, run_id)
            .await
            .expect("a live draft must be readable");
        assert_eq!(normalized, draft_ref);
        assert!(!ArtifactLocator::parse(&draft_ref).unwrap().is_sealed());

        let sealed = workspace.seal_artifact(draft).await.unwrap();
        assert!(ArtifactLocator::parse(&sealed).unwrap().is_sealed());
        assert!(
            workspace
                .open_artifact_for_run(&draft_ref, run_id)
                .await
                .is_err(),
            "sealing must retire the draft locator"
        );
        let (_normalized, file) = workspace
            .open_artifact_for_run(&sealed, run_id)
            .await
            .unwrap();
        let bytes = tokio::fs::read(file.display()).await.unwrap();
        assert_eq!(bytes, b"partial");
    }

    // -----------------------------------------------------------------------
    // B3: change-journal reads.
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn review_artifact_sync_failures_do_not_acknowledge_a_sealed_locator() {
        for directory_failure in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let workspace = Workspace::open(temp.path()).await.unwrap();
            *workspace.storage_faults.lock().unwrap() = Some(StorageFaultPlan {
                refuse_artifact_file_sync: !directory_failure,
                refuse_artifact_directory_sync: directory_failure,
                ..Default::default()
            });
            let run = RunId::new();
            let result = workspace
                .write_artifact(run, "review", "txt", b"critical evidence")
                .await;
            assert!(
                matches!(result, Err(AgentError::Storage(message)) if message.contains("artifact") && message.contains("sync"))
            );
            let names = std::fs::read_dir(
                workspace
                    .state_dir()
                    .join("artifacts")
                    .join(run.to_string())
                    .join("review"),
            )
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
            if !directory_failure {
                assert!(names.iter().all(|name| name.starts_with(".tmp-")));
            }
            *workspace.storage_faults.lock().unwrap() = None;
            let sealed = workspace
                .write_artifact(run, "review", "txt", b"critical evidence")
                .await
                .unwrap();
            let (_, opened) = workspace.open_artifact_for_run(&sealed, run).await.unwrap();
            assert_eq!(
                std::fs::read(opened.display()).unwrap(),
                b"critical evidence"
            );
        }
    }

    /// Seed `n` journal records with deterministic tx ids ("tx-0", ...).
    async fn seed_changes(workspace: &Workspace, n: usize) {
        for i in 0..n {
            workspace
                .record_change(ChangeRecord::MutationCommitted {
                    tx_id: format!("tx-{i}"),
                    timestamp_ms: i as u64,
                })
                .await
                .unwrap();
        }
    }

    /// A record whose display text contains an embedded newline — the
    /// serializer escapes it, so a journal line never contains a raw LF byte.
    fn record_with_newline(tx: &str) -> ChangeRecord {
        ChangeRecord::MutationRolledBack {
            tx_id: tx.into(),
            timestamp_ms: 1,
            reason: "line one\nline two\tand a tab".into(),
        }
    }

    #[tokio::test]
    async fn read_changes_returns_the_newest_bound_without_a_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        seed_changes(&workspace, 5).await;

        let changes = workspace.read_changes(3, None).await.unwrap();
        let ids: Vec<&str> = changes.iter().map(ChangeRecord::tx_id).collect();
        assert_eq!(ids, vec!["tx-4", "tx-3", "tx-2"], "newest first, bounded");
    }

    #[tokio::test]
    async fn read_changes_with_a_cursor_returns_only_newer_records() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        seed_changes(&workspace, 5).await;

        let changes = workspace.read_changes(10, Some("tx-2")).await.unwrap();
        let ids: Vec<&str> = changes.iter().map(ChangeRecord::tx_id).collect();
        // Only records written after tx-2; the cursor itself is excluded.
        assert_eq!(ids, vec!["tx-4", "tx-3"]);

        // An unknown cursor fails closed to an empty page, never a guess.
        let unknown = workspace.read_changes(10, Some("tx-99")).await.unwrap();
        assert!(unknown.is_empty());

        // A sane reading rule: no cursor + a larger limit walks older records.
        let all = workspace.read_changes(10, None).await.unwrap();
        assert_eq!(all.len(), 5);
    }

    /// R12: a normal write journals two phases under one tx_id (Prepared,
    /// then Committed). A cursor naming that transaction must exclude EVERY
    /// phase — using one phase as the cursor must not resurface the other
    /// phase as "new", or the incremental cursor never advances and the
    /// client re-reads the last commit forever.
    #[tokio::test]
    async fn read_changes_cursor_excludes_every_phase_of_the_same_transaction() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        // One two-phase transaction, then a genuinely newer one.
        workspace
            .record_change(ChangeRecord::MutationPrepared {
                tx_id: "tx-1".into(),
                timestamp_ms: 1,
                tool: "fs.write".into(),
                path: "a.txt".into(),
                action: "overwrite".into(),
                bytes_before: 0,
                bytes_after: 1,
                before_hash: "h1".into(),
                after_hash: "h2".into(),
                old_content: None,
            })
            .await
            .unwrap();
        workspace
            .record_change(ChangeRecord::MutationCommitted {
                tx_id: "tx-1".into(),
                timestamp_ms: 2,
            })
            .await
            .unwrap();
        workspace
            .record_change(ChangeRecord::MutationCommitted {
                tx_id: "tx-2".into(),
                timestamp_ms: 3,
            })
            .await
            .unwrap();

        // The newest record is tx-2's Committed; the client uses it as its
        // cursor and must NOT see tx-1's stray Committed come back as new.
        let latest = workspace.read_changes(10, None).await.unwrap();
        assert_eq!(latest[0].tx_id(), "tx-2", "newest commit is the cursor");

        let after = workspace.read_changes(10, Some("tx-2")).await.unwrap();
        assert!(
            after.is_empty(),
            "nothing strictly newer than tx-2 exists — the cursor must not resurface old commits"
        );

        // The same guarantee holds when the cursor names only the PREPARED
        // phase of a later-opened transaction: the sibling Committed must
        // not leak back either.
        let after_tx1 = workspace.read_changes(10, Some("tx-1")).await.unwrap();
        let ids: Vec<&str> = after_tx1.iter().map(ChangeRecord::tx_id).collect();
        assert_eq!(
            ids,
            vec!["tx-2"],
            "only records strictly newer than the tx-1 transaction may return"
        );
    }

    #[tokio::test]
    async fn read_changes_round_trips_records_with_escaped_newlines() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        workspace
            .record_change(record_with_newline("tx-a"))
            .await
            .unwrap();
        workspace
            .record_change(ChangeRecord::MutationCommitted {
                tx_id: "tx-b".into(),
                timestamp_ms: 2,
            })
            .await
            .unwrap();

        let changes = workspace.read_changes(10, None).await.unwrap();
        assert_eq!(changes.len(), 2);
        let a = &changes[1]; // journal order preserved: tx-a is older
        assert_eq!(a.tx_id(), "tx-a");
        let ChangeRecord::MutationRolledBack { reason, .. } = a else {
            panic!("expected the rolled-back record")
        };
        assert!(reason.contains('\n') && reason.contains('\t'));
    }

    #[tokio::test]
    async fn read_changes_fails_closed_on_a_corrupt_line() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        seed_changes(&workspace, 2).await;
        // Append a torn line to the healthy journal: a parse failure must be
        // a hard Storage error, never a silently skipped record.
        let mut journal = tokio::fs::OpenOptions::new()
            .append(true)
            .open(workspace.state_dir().join("changes.jsonl"))
            .await
            .unwrap();
        use tokio::io::AsyncWriteExt;
        journal.write_all(b"{ not json\n").await.unwrap();
        journal.flush().await.unwrap();
        let error = workspace.read_changes(10, None).await.unwrap_err();
        assert!(
            error.to_string().contains("not valid JSON"),
            "a torn journal must fail closed, got: {error}"
        );
    }

    #[tokio::test]
    async fn read_changes_on_a_missing_journal_is_empty_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let changes = workspace.read_changes(10, None).await.unwrap();
        assert!(changes.is_empty());
    }

    /// CORE-3：冷恢复后 run 换新，恢复前捕获的 sealed 引用必须仍可读。
    /// 登记谱系后放行（digest 校验照旧）；未登记的异 run 依旧拒绝。
    #[tokio::test]
    async fn a_restored_run_reads_its_admitted_predecessors_sealed_artifact() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let predecessor = RunId::new();
        let reference = workspace
            .write_artifact(predecessor, "grep", "txt", b"snapshot body\n")
            .await
            .unwrap();

        // 登记前：异 run 引用被拒（原语义保持）。
        let restored = RunId::new();
        let Err(denied) = workspace.open_artifact_for_run(&reference, restored).await else {
            panic!("without lineage admission the cross-run read must fail");
        };
        assert!(
            denied.to_string().contains("does not belong to run"),
            "without lineage admission the cross-run read must fail: {denied}"
        );

        workspace
            .admit_artifact_run_lineage(restored, predecessor, &[])
            .await
            .unwrap();
        let (_normalized, file) = workspace
            .open_artifact_for_run(&reference, restored)
            .await
            .expect("an admitted predecessor's sealed artifact must open");
        let mut body = Vec::new();
        use tokio::io::AsyncReadExt;
        file.into_tokio().read_to_end(&mut body).await.unwrap();
        assert_eq!(body, b"snapshot body\n", "digest-verified content");

        // 无关 run 不在谱系内，依旧拒绝。
        let unrelated = RunId::new();
        let Err(still_denied) = workspace.open_artifact_for_run(&reference, unrelated).await else {
            panic!("an unadmitted run must stay denied");
        };
        assert!(still_denied.to_string().contains("does not belong to run"));
    }

    /// 谱系链传递：A→B→C 两跳恢复后，最新 run 仍可读最初 run 的快照
    /// （每次恢复继承前代的谱系），且有界——超出上限的最旧祖先被淘汰。
    #[tokio::test]
    async fn run_lineage_composes_transitively_across_restore_chains() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let oldest = RunId::new();
        let reference = workspace
            .write_artifact(oldest, "grep", "txt", b"oldest snapshot\n")
            .await
            .unwrap();
        let middle = RunId::new();
        workspace
            .admit_artifact_run_lineage(middle, oldest, &[])
            .await
            .unwrap();
        let newest = RunId::new();
        workspace
            .admit_artifact_run_lineage(newest, middle, &[])
            .await
            .unwrap();

        workspace
            .open_artifact_for_run(&reference, newest)
            .await
            .expect("the chain must keep the oldest run readable");

        // 损坏的谱系文件 fail closed：不放行任何前代。
        let lineage_path = workspace
            .state_dir()
            .join("artifacts")
            .join(newest.to_string())
            .join("lineage.json");
        std::fs::write(&lineage_path, "{ not json").unwrap();
        let Err(denied) = workspace.open_artifact_for_run(&reference, newest).await else {
            panic!("a corrupt lineage must fail closed");
        };
        assert!(
            denied.to_string().contains("does not belong to run"),
            "a corrupt lineage must fail closed: {denied}"
        );
    }
}

/// EXEC-3（E07）：33 次冷恢复后，纯血统链已把第一代淘汰（旧行为的
/// 边界，这里如实断言其拒绝）；而**仍被恢复状态引用**的前代以受保护
/// 集登记后，无论链多深都保持可读——保护依据是引用，不是年代。
#[tokio::test]
async fn a_still_referenced_first_generation_survives_deep_restore_chains() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::open(dir.path()).await.unwrap();
    let first = RunId::new();
    let reference = workspace
        .write_artifact(first, "grep", "txt", b"first generation snapshot\n")
        .await
        .unwrap();

    // 33 次「恢复」：每次新 run 只承认直接前代（不带保护集）。
    let mut runs = vec![first];
    for _ in 0..33 {
        let next = RunId::new();
        workspace
            .admit_artifact_run_lineage(next, *runs.last().unwrap(), &[])
            .await
            .unwrap();
        runs.push(next);
    }
    let latest = *runs.last().unwrap();
    let Err(dropped) = workspace.open_artifact_for_run(&reference, latest).await else {
        panic!("an age-evicted ancestor without protection stays fail-closed");
    };
    assert!(dropped.to_string().contains("does not belong to run"));

    // 操作者重新进入该 run（或恢复状态再次引用它）：保护式登记让
    // 第一代重新可读——引用在，资格就在。
    workspace
        .admit_artifact_run_lineage(latest, runs[runs.len() - 2], &[first])
        .await
        .unwrap();
    workspace
        .open_artifact_for_run(&reference, latest)
        .await
        .expect("a protected reference keeps its sealed artifact readable");
}

/// EXEC-3（E07）：受保护集超过有界承载时，超出部分进入 `unadmitted`
/// 类型化降级——已装入的照常可读，未装入的保持 fail closed，绝不静默。
#[tokio::test]
async fn an_over_capacity_protected_set_degrades_typed_not_silent() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::open(dir.path()).await.unwrap();
    let current = RunId::new();
    let predecessor = RunId::new();
    let mut protected = Vec::new();
    for _ in 0..(MAX_ARTIFACT_RUN_LINEAGE + 8) {
        protected.push(RunId::new());
    }
    let admission = workspace
        .admit_artifact_run_lineage(current, predecessor, &protected)
        .await
        .unwrap();
    assert_eq!(admission.admitted, MAX_ARTIFACT_RUN_LINEAGE);
    assert_eq!(
        admission.unadmitted.len(),
        9,
        "the overflow is named, not dropped silently"
    );
    // 装入的受保护 run 可读：把其中之一做成有工件的 run 验证。
    let admitted_run = protected[0];
    let reference = workspace
        .write_artifact(admitted_run, "grep", "txt", b"protected body\n")
        .await
        .unwrap();
    workspace
        .open_artifact_for_run(&reference, current)
        .await
        .expect("an admitted protected run stays readable");
}

/// EXEC-4（E08）：谱系文件读入有界——超过字节上限的文件在读入阶段即
/// fail closed（空谱系），绝不先吃下整个未知长度的文件；恰在上限内的
/// 正常谱系照旧解析（以前代工件的**可读性**为可观察行为）。
#[tokio::test]
async fn an_oversized_lineage_file_fails_closed_at_the_read_bound() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::open(dir.path()).await.unwrap();
    let current = RunId::new();
    let predecessor = RunId::new();
    let reference = workspace
        .write_artifact(
            predecessor,
            "grep",
            "txt",
            b"lineage bound probe
",
        )
        .await
        .unwrap();
    // 建立一条正常谱系（≤上限）：前代工件可读。
    workspace
        .admit_artifact_run_lineage(current, predecessor, &[])
        .await
        .unwrap();
    let lineage_path = workspace
        .state_dir()
        .join("artifacts")
        .join(current.to_string())
        .join("lineage.json");
    let normal = std::fs::read(&lineage_path).unwrap();
    assert!(normal.len() <= MAX_ARTIFACT_RUN_LINEAGE_BYTES);
    workspace
        .open_artifact_for_run(&reference, current)
        .await
        .expect("a within-bound lineage authorizes the read");

    // 超上限一字节的谱系：内容仍是合法 JSON，但读入有界拒绝——
    // 前代工件回到 fail closed，绝不整读超界文件。
    let mut oversized = normal.clone();
    // 合法 JSON 填充字段（serde 允许未知字段），把文件推过读入上限。
    let mut filler = b"\"pad\":\"".to_vec();
    filler.extend(std::iter::repeat_n(
        b'u',
        MAX_ARTIFACT_RUN_LINEAGE_BYTES + 1024,
    ));
    filler.extend(b"\",".iter());
    oversized.splice(1..1, filler);
    assert!(oversized.len() > MAX_ARTIFACT_RUN_LINEAGE_BYTES);
    std::fs::write(&lineage_path, &oversized).unwrap();
    assert!(
        workspace
            .open_artifact_for_run(&reference, current)
            .await
            .is_err(),
        "an over-bound lineage read fails closed without ingesting the file"
    );
}

#[tokio::test]
async fn two_workspaces_on_same_root_share_mutation_lock_registry_while_isolated_stays_separate() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let other_project = dir.path().join("other-project");
    let state_a = dir.path().join("sessions").join("a");
    let state_b = dir.path().join("sessions").join("b");
    let state_other = dir.path().join("sessions").join("other");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&other_project).unwrap();
    std::fs::create_dir_all(dir.path().join("sessions")).unwrap();

    let ws_a = Workspace::open_with_state_dir(&project, &state_a)
        .await
        .unwrap();
    let ws_b = Workspace::open_with_state_dir(&project, &state_b)
        .await
        .unwrap();
    let ws_other = Workspace::open_with_state_dir(&other_project, &state_other)
        .await
        .unwrap();

    assert!(
        Arc::ptr_eq(&ws_a.mutation_locks, &ws_b.mutation_locks),
        "sibling sessions sharing one canonical workspace root must share the mutation lock registry"
    );
    assert!(
        !Arc::ptr_eq(&ws_a.mutation_locks, &ws_other.mutation_locks),
        "distinct canonical workspace roots must keep independent mutation lock registries"
    );

    let guard_a = ws_a.mutation_locks.acquire_key("src/app.rs").await;
    let entered = Arc::new(tokio::sync::Notify::new());
    let acquired = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let entered_waiter = Arc::clone(&entered);
    let acquired_waiter = Arc::clone(&acquired);
    let locks_b = Arc::clone(&ws_b.mutation_locks);
    let waiter = tokio::spawn(async move {
        entered_waiter.notify_one();
        let _guard_b = locks_b.acquire_key("src/app.rs").await;
        acquired_waiter.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    entered.notified().await;
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(
        !acquired.load(std::sync::atomic::Ordering::SeqCst),
        "second session must wait while first session holds the shared path mutation lock"
    );
    drop(guard_a);
    tokio::time::timeout(std::time::Duration::from_secs(2), waiter)
        .await
        .expect("second session should acquire lock once first session releases it")
        .unwrap();
    assert!(acquired.load(std::sync::atomic::Ordering::SeqCst));
}
