//! Physical task snapshots and exclusive runtime ownership. This is storage
//! identity, never permission to restore a checkpoint or replay an effect.
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use agent_contracts::{AgentError, AgentResult, TaskId, VerificationSourceScope};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{ConfinedDir, Workspace, normalize_canonical};

const MANIFEST: &str = "task-isolation.json";
const HARD_MANIFEST_BYTES: usize = 8 * 1024 * 1024;
const MAX_VERIFICATION_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_VERIFICATION_SOURCE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_VERIFICATION_FILES: usize = 32_768;
const EXCLUSIONS: [&str; 4] = [".git", ".focus-agent", "target", "node_modules"];
/// Additional build/cache directories excluded from read-only verification
/// source digests (while keeping `EXCLUSIONS` stable for `task-isolation.json`
/// manifests and preserving `build/` for CTest build-scope checks).
const VERIFICATION_EXTRA_EXCLUSIONS: [&str; 11] = [
    ".venv",
    "venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    "dist",
    "bin",
    "obj",
    ".next",
    ".turbo",
];

mod delivery;
pub use delivery::{TaskDeliveryCandidate, TaskDeliveryVerification};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskWorkspaceBinding {
    pub task_id: TaskId,
    pub directory: PathBuf,
    pub source_root: PathBuf,
    pub workspace_root: PathBuf,
    pub state_root: PathBuf,
    pub snapshot_digest: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_paths: Vec<String>,
}

/// Trusted host-selected relative files or subtrees. An empty scope means
/// the historical whole-project snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskWorkspaceScope(Vec<String>);

impl TaskWorkspaceScope {
    pub fn new(mut paths: Vec<String>) -> AgentResult<Self> {
        if paths.len() > 256 {
            return Err(invalid(
                "at most 256 task snapshot source paths are allowed",
            ));
        }
        for path in &paths {
            validate_relative_path(path)?;
            if path.matches('/').take(129).count() > 128 {
                return Err(invalid(
                    "task snapshot source path exceeds the maximum depth",
                ));
            }
        }
        paths.sort_unstable();
        let mut folded: Vec<_> = paths.iter().map(|path| path.to_ascii_lowercase()).collect();
        folded.sort_unstable();
        for (index, path) in folded.iter().enumerate() {
            if folded[..index]
                .iter()
                .any(|ancestor| covered_by(path, ancestor))
            {
                return Err(invalid(
                    "task snapshot source paths must be distinct and non-overlapping",
                ));
            }
        }
        Ok(Self(paths))
    }

    pub fn paths(&self) -> &[String] {
        &self.0
    }

    /// Fresh snapshots need one spelling for each selected ancestor on
    /// case-insensitive hosts. Already sealed snapshots retain their paths.
    pub fn validate_for_allocation(&self) -> AgentResult<()> {
        let mut spellings = BTreeMap::new();
        for path in &self.0 {
            for (end, _) in path.match_indices('/') {
                let prefix = &path[..end];
                if let Some(previous) = spellings.insert(prefix.to_ascii_lowercase(), prefix)
                    && previous != prefix
                {
                    return Err(invalid(format!(
                        "task snapshot source paths use inconsistent casing: {previous:?} and {prefix:?}"
                    )));
                }
            }
        }
        Ok(())
    }

    fn children(&self, prefix: &str) -> Option<Vec<OsString>> {
        if self.0.is_empty() || self.0.iter().any(|root| covered_by(prefix, root)) {
            return None;
        }
        let children: BTreeSet<_> = self
            .0
            .iter()
            .filter_map(|path| {
                let relative = if prefix.is_empty() {
                    path.as_str()
                } else {
                    path.strip_prefix(prefix)?.strip_prefix('/')?
                };
                relative.split('/').next().map(OsString::from)
            })
            .collect();
        Some(children.into_iter().collect())
    }
}

fn covered_by(path: &str, root: &str) -> bool {
    path == root
        || path
            .strip_prefix(root)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

fn excluded(name: &str) -> bool {
    EXCLUSIONS
        .iter()
        .any(|entry| name.eq_ignore_ascii_case(entry))
}

fn verification_excluded(name: &str) -> bool {
    excluded(name)
        || VERIFICATION_EXTRA_EXCLUSIONS
            .iter()
            .any(|entry| name.eq_ignore_ascii_case(entry))
}

fn validate_relative_path(path: &str) -> AgentResult<()> {
    if path.len() > 4096
        || path.split('/').any(|name| {
            name.is_empty()
                || name.len() > 1024
                || name == "."
                || name == ".."
                || name.ends_with([' ', '.'])
                || name
                    .chars()
                    .any(|c| c.is_control() || "<>:\"\\|?*".contains(c))
                || excluded(name)
        })
    {
        return Err(invalid(format!(
            "invalid or excluded task snapshot path: {path:?}"
        )));
    }
    Ok(())
}

/// Limits apply to one source snapshot. Preparation copies it twice (private
/// immutable evidence plus mutable workspace), so data storage is at most
/// 2 * max_total_bytes, plus bounded manifest and subsequently generated state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskWorkspaceLimits {
    pub max_files: usize,
    pub max_directories: usize,
    pub max_entries: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
    pub max_depth: usize,
    pub max_manifest_bytes: usize,
}

impl Default for TaskWorkspaceLimits {
    fn default() -> Self {
        Self {
            max_files: 20_000,
            max_directories: 4096,
            max_entries: 50_000,
            max_file_bytes: 16 * 1024 * 1024,
            max_total_bytes: 256 * 1024 * 1024,
            max_depth: 32,
            max_manifest_bytes: HARD_MANIFEST_BYTES,
        }
    }
}

impl TaskWorkspaceLimits {
    fn validate(&self) -> AgentResult<()> {
        if self.max_files == 0
            || self.max_files > 100_000
            || self.max_directories == 0
            || self.max_directories > 20_000
            || self.max_entries == 0
            || self.max_entries > 200_000
            || self.max_depth == 0
            || self.max_depth > 128
            || self.max_file_bytes == 0
            || self.max_file_bytes > 1024 * 1024 * 1024
            || self.max_total_bytes == 0
            || self.max_total_bytes > 8 * 1024 * 1024 * 1024
            || self.max_manifest_bytes == 0
            || self.max_manifest_bytes > HARD_MANIFEST_BYTES
        {
            return Err(invalid("invalid or excessive task snapshot limits"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapshotEntry {
    path: String,
    directory: bool,
    bytes: u64,
    sha256: String,
    executable: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IsolationManifest {
    schema_version: u32,
    ready: bool,
    binding: TaskWorkspaceBinding,
    limits: TaskWorkspaceLimits,
    exclusions: Vec<String>,
    excluded_paths: Vec<String>,
    entries: Vec<SnapshotEntry>,
    total_bytes: u64,
    directory_identity: String,
    workspace_identity: String,
    state_identity: String,
    snapshot_identity: String,
    runtime_lock_identity: String,
}

/// One owning live Runtime. Drop releases the OS file lock without deleting
/// the lock file, journals, checkpoint or any evidence.
#[derive(Debug)]
pub struct TaskRuntimeLease {
    _file: crate::ExclusiveFileLock,
    binding: TaskWorkspaceBinding,
    _directories: [ConfinedDir; 4],
    directory_identities: [String; 4],
    runtime_lock_identity: String,
}
impl TaskRuntimeLease {
    pub fn task_id(&self) -> TaskId {
        self.binding.task_id
    }

    pub fn belongs_to(&self, binding: &TaskWorkspaceBinding) -> bool {
        &self.binding == binding
    }

    /// Cheap live mapping fence. It checks the current named directory
    /// objects and fixed owner file against the already admitted lease;
    /// immutable snapshot content hashing stays in prepare/open/inspect.
    pub fn validate_binding(&self) -> AgentResult<()> {
        let task = ConfinedDir::open_root(&self.binding.directory)
            .map_err(|e| io_error("live task directory", e))?;
        let workspace = task
            .open_child_dir(OsStr::new("workspace"))
            .map_err(|e| io_error("live task workspace", e))?;
        let state = task
            .open_child_dir(OsStr::new("state"))
            .map_err(|e| io_error("live task state", e))?;
        let snapshot = task
            .open_child_dir(OsStr::new("snapshot"))
            .map_err(|e| io_error("live task snapshot", e))?;
        for (actual, expected) in [&task, &workspace, &state, &snapshot]
            .into_iter()
            .zip(&self.directory_identities)
        {
            if actual
                .entry_identity()
                .map_err(|e| io_error("live directory identity", e))?
                != *expected
            {
                return Err(invalid("task runtime physical directory mapping changed"));
            }
        }
        let owner = state
            .open_existing(OsStr::new("task-runtime.lock"))
            .map_err(|e| io_error("live runtime lock", e))?;
        if file_identity(&owner)? != self.runtime_lock_identity {
            return Err(invalid("task runtime owner lock object changed"));
        }
        Ok(())
    }
}

fn invalid(message: impl Into<String>) -> AgentError {
    AgentError::InvalidRequest(message.into())
}
fn io_error(context: &str, error: impl std::fmt::Display) -> AgentError {
    AgentError::Storage(format!("task isolation {context}: {error}"))
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn existing_root(path: &Path) -> AgentResult<PathBuf> {
    // Reject the named root itself as a link/reparse point before resolving
    // ancestors selected by the trusted host. open_root repeats this at use.
    let metadata = std::fs::symlink_metadata(path).map_err(|e| io_error("inspect root", e))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(invalid("task isolation root must be an ordinary directory"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(invalid("task isolation root cannot be a reparse point"));
        }
    }
    let root = normalize_canonical(
        std::fs::canonicalize(path).map_err(|e| io_error("canonicalize root", e))?,
    );
    if root.to_str().is_none() {
        return Err(invalid("task isolation roots require UTF-8 paths"));
    }
    ConfinedDir::open_root(&root).map_err(|e| io_error("pin root", e))?;
    Ok(root)
}

fn future_root(path: &Path) -> AgentResult<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()
            .map_err(|e| io_error("current directory", e))?
            .join(path)
    };
    if absolute
        .components()
        .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(invalid(
            "task isolation pool cannot contain parent traversal",
        ));
    }
    let mut ancestor = absolute.clone();
    let mut missing = Vec::new();
    while !ancestor.exists() {
        missing.push(
            ancestor
                .file_name()
                .ok_or_else(|| invalid("invalid pool path"))?
                .to_os_string(),
        );
        if !ancestor.pop() {
            return Err(invalid("pool has no existing parent"));
        }
    }
    let mut canonical = existing_root(&ancestor)?;
    for name in missing.into_iter().rev() {
        canonical.push(name);
    }
    Ok(canonical)
}

fn disjoint(first: &Path, second: &Path) -> bool {
    !first.starts_with(second) && !second.starts_with(first)
}

fn names(directory: &ConfinedDir, remaining: usize) -> AgentResult<Vec<OsString>> {
    // Enumeration is an advisory name inventory only. Every actual file and
    // directory is opened relative to its pinned parent below, never by path.
    let mut result = Vec::new();
    for entry in
        std::fs::read_dir(directory.display()).map_err(|e| io_error("inventory directory", e))?
    {
        if result.len() >= remaining {
            return Err(invalid("task snapshot entry limit exceeded"));
        }
        let name = entry
            .map_err(|e| io_error("inventory entry", e))?
            .file_name();
        let text = name
            .to_str()
            .ok_or_else(|| invalid("task snapshot requires UTF-8 entry names"))?;
        if text.len() > 1024
            || text.is_empty()
            || !matches!(
                Path::new(text).components().next(),
                Some(Component::Normal(_))
            )
        {
            return Err(invalid("invalid task snapshot name"));
        }
        result.push(name);
    }
    result.sort();
    Ok(result)
}

fn read_file(file: &mut File, limit: u64) -> AgentResult<Vec<u8>> {
    let mut bytes = Vec::new();
    read_file_into(file, limit, &mut bytes)?;
    Ok(bytes)
}

fn read_file_into(file: &mut File, limit: u64, output: &mut impl Write) -> AgentResult<u64> {
    let before = file.metadata().map_err(|e| io_error("file metadata", e))?;
    if !before.is_file() || before.len() > limit {
        return Err(invalid("task snapshot regular file size limit exceeded"));
    }
    file.seek(SeekFrom::Start(0))
        .map_err(|e| io_error("rewind source", e))?;
    let size = std::io::copy(&mut file.take(limit + 1), output)
        .map_err(|e| io_error("read pinned source", e))?;
    let after = file
        .metadata()
        .map_err(|e| io_error("source metadata after read", e))?;
    if size > limit
        || before.len() != size
        || before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
    {
        return Err(invalid("task snapshot source changed during read"));
    }
    Ok(size)
}

fn file_identity(file: &File) -> AgentResult<String> {
    file_identity_and_links(file).map(|(id, _)| id)
}

pub(crate) fn file_identity_and_links(file: &File) -> AgentResult<(String, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = file.metadata().map_err(|e| io_error("file identity", e))?;
        Ok((format!("{}:{}", m.dev(), m.ino()), m.nlink()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
            return Err(io_error("file identity", std::io::Error::last_os_error()));
        }
        let info = unsafe { info.assume_init() };
        Ok((
            format!(
                "{}:{}:{}",
                info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
            ),
            u64::from(info.nNumberOfLinks),
        ))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        Err(invalid(
            "task isolation requires pinned file identities on this platform",
        ))
    }
}

#[derive(Default, PartialEq, Eq)]
struct Inventory {
    entries: Vec<SnapshotEntry>,
    excluded: Vec<String>,
    identities: Vec<(String, String)>,
    bytes: u64,
    scanned: usize,
    files: usize,
    directories: usize,
}

#[derive(Clone, Copy, Default)]
struct ScanSelection<'a> {
    scope: Option<&'a TaskWorkspaceScope>,
    excluded_subtree: Option<&'a str>,
    source_scope: VerificationSourceScope,
    verification_only: bool,
}

const CTEST_REPORT_FILES: &[&str] = &[
    "build/Testing/Temporary/CTestCostData.txt",
    "build/Testing/Temporary/LastTest.log",
    "build/Testing/Temporary/LastTestsFailed.log",
    "build/Testing/Temporary/LastTestsDisabled.log",
];
const CTEST_RUN_STAMP_DIR: &str = "build/Testing/Temporary/LastTestRun";
const CTEST_REPORT_DIRS: &[&str] = &[
    "build/Testing",
    "build/Testing/Temporary",
    CTEST_RUN_STAMP_DIR,
];

fn report_path_matches(path: &str, paths: &[&str]) -> bool {
    paths.iter().any(|expected| {
        if cfg!(windows) {
            path.eq_ignore_ascii_case(expected)
        } else {
            path == *expected
        }
    })
}

fn is_ctest_run_stamp(path: &str) -> bool {
    let Some((directory, name)) = path.rsplit_once('/') else {
        return false;
    };
    report_path_matches(directory, &[CTEST_RUN_STAMP_DIR])
        && name.strip_suffix(".stamp").is_some_and(|id| {
            id.len() == 32
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
}

fn write_copy(
    parent: &ConfinedDir,
    name: &OsStr,
    bytes: &[u8],
    executable: bool,
    snapshot: bool,
) -> AgentResult<()> {
    let mut file = parent
        .create_new_file(name)
        .map_err(|e| io_error("create exclusive copied file", e))?;
    file.write_all(bytes)
        .map_err(|e| io_error("write copied file", e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if snapshot { 0o400 } else { 0o600 } | if executable { 0o100 } else { 0 };
        file.set_permissions(std::fs::Permissions::from_mode(mode))
            .map_err(|e| io_error("copy executable permission", e))?;
    }
    #[cfg(not(unix))]
    let _ = (executable, snapshot);
    file.sync_all()
        .map_err(|e| io_error("sync copied file", e))?;
    if !parent
        .named_entry_matches_file(name, &file)
        .map_err(|e| io_error("copied file identity", e))?
    {
        return Err(invalid("task copied file entry changed"));
    }
    Ok(())
}

fn scan(
    source: &ConfinedDir,
    prefix: &Path,
    depth: usize,
    limits: &TaskWorkspaceLimits,
    inventory: &mut Inventory,
    copies: Option<(&ConfinedDir, Option<&ConfinedDir>)>,
    selection: ScanSelection<'_>,
) -> AgentResult<()> {
    if depth > limits.max_depth {
        return Err(invalid("task snapshot depth limit exceeded"));
    }
    let prefix_text = snapshot_path(prefix)?;
    let selected = selection
        .scope
        .and_then(|scope| scope.children(&prefix_text));
    let restricted = selected.is_some();
    let remaining = limits.max_entries.saturating_sub(inventory.scanned);
    let before = match selected {
        Some(children) if children.len() <= remaining => children,
        Some(_) => return Err(invalid("task snapshot entry limit exceeded")),
        None => names(source, remaining)?,
    };
    let selection = ScanSelection {
        scope: selection.scope.filter(|_| restricted),
        ..selection
    };
    for name in &before {
        inventory.scanned += 1;
        let name_text = name.to_str().ok_or_else(|| invalid("non-UTF-8 name"))?;
        let relative = prefix.join(name);
        let path = snapshot_path(&relative)?;
        if path.len() > 4096 {
            return Err(invalid("task snapshot path limit exceeded"));
        }
        let is_excluded = if selection.verification_only {
            verification_excluded(name_text)
        } else {
            excluded(name_text)
        };
        if is_excluded
            || selection
                .excluded_subtree
                .is_some_and(|root| path.eq_ignore_ascii_case(root))
        {
            inventory.excluded.push(path);
            continue;
        }
        let mut file = source
            .open_existing(name)
            .map_err(|e| io_error("open pinned source entry", e))?;
        let metadata = file
            .metadata()
            .map_err(|e| io_error("inspect pinned source entry", e))?;
        let ctest = selection.source_scope == VerificationSourceScope::CtestBuild;
        if ctest
            && metadata.is_file()
            && (report_path_matches(&path, CTEST_REPORT_FILES) || is_ctest_run_stamp(&path))
        {
            inventory.excluded.push(path);
            continue;
        }
        if metadata.is_dir() {
            inventory.directories += 1;
            if inventory.directories > limits.max_directories {
                return Err(invalid("task snapshot directory limit exceeded"));
            }
            let child = source
                .open_child_dir(name)
                .map_err(|e| io_error("open pinned child directory", e))?;
            inventory.identities.push((
                path.clone(),
                child
                    .entry_identity()
                    .map_err(|e| io_error("source directory identity", e))?,
            ));
            if !ctest || !report_path_matches(&path, CTEST_REPORT_DIRS) {
                inventory.entries.push(SnapshotEntry {
                    path,
                    directory: true,
                    bytes: 0,
                    sha256: String::new(),
                    executable: false,
                });
            }
            let copied_children = if let Some((snapshot, workspace)) = copies {
                snapshot
                    .create_child_dir(name)
                    .map_err(|e| io_error("create snapshot directory", e))?;
                let workspace = workspace
                    .map(|directory| {
                        directory.create_child_dir(name)?;
                        directory.open_child_dir(name)
                    })
                    .transpose()
                    .map_err(|e| io_error("copy workspace directory", e))?;
                Some((
                    snapshot
                        .open_child_dir(name)
                        .map_err(|e| io_error("pin snapshot child", e))?,
                    workspace,
                ))
            } else {
                None
            };
            scan(
                &child,
                &relative,
                depth + 1,
                limits,
                inventory,
                copied_children.as_ref().map(|(s, w)| (s, w.as_ref())),
                selection,
            )?;
            if !source
                .named_entry_matches_dir(name, &child)
                .map_err(|e| io_error("source child binding", e))?
            {
                return Err(invalid("task source directory changed during snapshot"));
            }
            if let Some((snapshot, workspace)) = copied_children {
                snapshot
                    .sync_all()
                    .map_err(|e| io_error("sync snapshot directory", e))?;
                if let Some(workspace) = workspace {
                    workspace
                        .sync_all()
                        .map_err(|e| io_error("sync workspace directory", e))?;
                }
            }
        } else if metadata.is_file() {
            if selection
                .scope
                .is_some_and(|scope| scope.children(&path).is_some())
            {
                return Err(invalid("a selected source path traverses a regular file"));
            }
            inventory.files += 1;
            if inventory.files > limits.max_files {
                return Err(invalid("task snapshot file count limit exceeded"));
            }
            let identity = file_identity(&file)?;
            let remaining = limits.max_total_bytes.saturating_sub(inventory.bytes);
            if metadata.len() > remaining {
                return Err(invalid("task snapshot total byte limit exceeded"));
            }
            let limit = limits.max_file_bytes.min(remaining);
            let executable = executable_bit(&metadata);
            let (size, hash) = match copies {
                Some((snapshot, workspace)) => {
                    let bytes = read_file(&mut file, limit)?;
                    write_copy(snapshot, name, &bytes, executable, true)?;
                    if let Some(workspace) = workspace {
                        write_copy(workspace, name, &bytes, executable, false)?;
                    }
                    (bytes.len() as u64, digest(&bytes))
                }
                None => {
                    let mut hasher = Sha256::new();
                    let size = read_file_into(&mut file, limit, &mut hasher)?;
                    (size, format!("{:x}", hasher.finalize()))
                }
            };
            inventory.bytes = inventory
                .bytes
                .checked_add(size)
                .ok_or_else(|| invalid("snapshot byte count overflow"))?;
            if inventory.bytes > limits.max_total_bytes {
                return Err(invalid("task snapshot total byte limit exceeded"));
            }
            if !source
                .named_entry_matches_file(name, &file)
                .map_err(|e| io_error("source file binding", e))?
            {
                return Err(invalid("task source file changed during snapshot"));
            }
            inventory.identities.push((path.clone(), identity));
            inventory.entries.push(SnapshotEntry {
                path,
                directory: false,
                bytes: size,
                sha256: hash,
                executable,
            });
        } else {
            return Err(invalid("task snapshot rejects special filesystem nodes"));
        }
    }
    if !restricted && names(source, limits.max_entries)? != before {
        return Err(invalid("task source inventory changed during snapshot"));
    }
    Ok(())
}

fn executable_bit(metadata: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        false
    }
}

fn snapshot_path(path: &Path) -> AgentResult<String> {
    let text = path.to_str().ok_or_else(|| invalid("non-UTF-8 path"))?;
    #[cfg(windows)]
    let text = text.replace('\\', "/");
    #[cfg(not(windows))]
    let text = text.to_owned();
    Ok(text)
}

fn inventory_digest(
    inventory: &Inventory,
    identities: [&str; 5],
    scope: &[String],
) -> AgentResult<String> {
    let basis = (
        &inventory.entries,
        &inventory.excluded,
        inventory.bytes,
        identities,
    );
    let encoded = if scope.is_empty() {
        serde_json::to_vec(&basis)
    } else {
        serde_json::to_vec(&(basis, scope))
    };
    encoded
        .map(|bytes| digest(&bytes))
        .map_err(|e| io_error("serialize snapshot digest", e))
}

const PROJECT_BASELINES: &str = "verification-baselines";
const BASELINE_SEAL: &str = "seal.json";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectBaselineSeal {
    task_id: TaskId,
    project: PathBuf,
    source_identity: String,
    copy_identity: String,
    digest: agent_contracts::ContentDigest,
}

fn project_inventory(
    directory: &ConfinedDir,
    copy: Option<&ConfinedDir>,
) -> AgentResult<Inventory> {
    project_inventory_in_scope(directory, copy, VerificationSourceScope::Project)
}

fn project_inventory_in_scope(
    directory: &ConfinedDir,
    copy: Option<&ConfinedDir>,
    source_scope: VerificationSourceScope,
) -> AgentResult<Inventory> {
    let mut inventory = Inventory::default();
    scan(
        directory,
        Path::new(""),
        0,
        &TaskWorkspaceLimits {
            max_entries: MAX_VERIFICATION_FILES,
            max_files: MAX_VERIFICATION_FILES,
            max_file_bytes: MAX_VERIFICATION_FILE_BYTES,
            max_total_bytes: MAX_VERIFICATION_SOURCE_BYTES,
            ..Default::default()
        },
        &mut inventory,
        copy.map(|directory| (directory, None)),
        ScanSelection {
            source_scope,
            verification_only: true,
            ..Default::default()
        },
    )?;
    Ok(inventory)
}

fn project_digest(inventory: &Inventory) -> AgentResult<agent_contracts::ContentDigest> {
    let bytes = serde_json::to_vec(&inventory.entries)
        .map_err(|error| io_error("encode project source inventory", error))?;
    Ok(agent_contracts::ContentDigest::sha256_bytes(&bytes))
}

impl Workspace {
    /// Bounded, read-only project inventory using the source-delivery
    /// exclusions. An incomplete scan never supplies a digest.
    pub fn project_source_digest(root: &Path) -> AgentResult<agent_contracts::ContentDigest> {
        Self::verification_source_digest(root, VerificationSourceScope::Project)
    }

    /// Compare the same host-observed inventory before and after a verifier.
    /// Only the packaged CTest lane omits its known generated reports.
    pub fn verification_source_digest(
        root: &Path,
        source_scope: VerificationSourceScope,
    ) -> AgentResult<agent_contracts::ContentDigest> {
        let directory =
            ConfinedDir::open_root(root).map_err(|error| io_error("open project source", error))?;
        let digest = project_digest(&project_inventory_in_scope(&directory, None, source_scope)?)?;
        Ok(match source_scope {
            VerificationSourceScope::Project => digest,
            VerificationSourceScope::CtestBuild => agent_contracts::ContentDigest::sha256_bytes(
                format!("ctest-build-v1:{digest}").as_bytes(),
            ),
        })
    }

    /// Capture before the host delivers this Task's first instruction. A
    /// failed or partial capture never becomes the reference for later tools.
    pub async fn capture_project_baseline(&self, task_id: TaskId) -> AgentResult<()> {
        let workspace = self.clone();
        tokio::task::spawn_blocking(move || {
            if !disjoint(workspace.root(), workspace.state_dir()) {
                return Err(invalid(
                    "the project baseline needs private state outside the project",
                ));
            }
            let source = ConfinedDir::open_root(workspace.root())
                .map_err(|e| io_error("pin project for baseline", e))?;
            let source_identity = source
                .entry_identity()
                .map_err(|e| io_error("identify baseline project", e))?;
            let pool = workspace
                .state_handle
                .state_directory(OsStr::new(PROJECT_BASELINES))
                .map_err(|e| io_error("open project baseline store", e))?;
            let name = task_id.to_string();
            let name = OsStr::new(&name);
            pool.create_child_dir(name)
                .map_err(|e| io_error("create exclusive project baseline", e))?;
            let task = pool
                .child_directory(name)
                .map_err(|e| io_error("pin task baseline", e))?;
            let copy = task
                .state_directory(OsStr::new("source"))
                .map_err(|e| io_error("open baseline source", e))?;
            let inventory = project_inventory(&source, Some(&copy))?;
            let digest = project_digest(&inventory)?;
            if inventory != project_inventory(&source, None)?
                || digest != project_digest(&project_inventory(&copy, None)?)?
                || ConfinedDir::open_root(workspace.root())
                    .and_then(|dir| dir.entry_identity())
                    .map_err(|e| io_error("recheck baseline project", e))?
                    != source_identity
            {
                return Err(invalid(
                    "project changed while its before-edit baseline was being captured",
                ));
            }
            let seal = ProjectBaselineSeal {
                task_id,
                project: workspace.root().to_owned(),
                source_identity,
                copy_identity: copy
                    .entry_identity()
                    .map_err(|e| io_error("identify baseline copy", e))?,
                digest,
            };
            copy.sync_all()
                .map_err(|e| io_error("sync baseline source", e))?;
            let bytes =
                serde_json::to_vec(&seal).map_err(|e| io_error("encode baseline seal", e))?;
            task.write_state_file(OsStr::new(BASELINE_SEAL), &bytes, true)
                .and_then(|()| pool.sync_all())
                .and_then(|()| workspace.state_handle.sync_all())
                .map_err(|e| io_error("publish project baseline seal", e))
        })
        .await
        .map_err(|e| io_error("join project baseline capture", e))?
    }

    /// Copy only the verified source tree into an empty host-owned verifier
    /// input. The execution sandbox never needs access to session state.
    pub async fn stage_project_baseline(
        &self,
        task_id: TaskId,
        destination: PathBuf,
    ) -> AgentResult<agent_contracts::ContentDigest> {
        let workspace = self.clone();
        tokio::task::spawn_blocking(move || {
            let destination = existing_root(&destination)?;
            if !disjoint(workspace.root(), &destination)
                || !disjoint(workspace.state_dir(), &destination)
            {
                return Err(invalid(
                    "baseline verifier input overlaps project or private state",
                ));
            }
            let pool = workspace
                .state_handle
                .child_directory(OsStr::new(PROJECT_BASELINES))
                .map_err(|e| io_error("this Task has no captured before-edit baseline", e))?;
            let task = pool
                .child_directory(OsStr::new(&task_id.to_string()))
                .map_err(|e| io_error("this Task has no captured before-edit baseline", e))?;
            let mut file = task
                .child_file(OsStr::new(BASELINE_SEAL))
                .map_err(|e| io_error("this Task lacks a sealed before-edit baseline", e))?;
            let seal: ProjectBaselineSeal =
                serde_json::from_slice(&read_file(&mut file, 16 * 1024)?)
                    .map_err(|e| io_error("decode project baseline seal", e))?;
            let source_identity = ConfinedDir::open_root(workspace.root())
                .and_then(|dir| dir.entry_identity())
                .map_err(|e| io_error("identify current project", e))?;
            let source = task
                .child_directory(OsStr::new("source"))
                .map_err(|e| io_error("open captured baseline", e))?;
            if seal.task_id != task_id
                || seal.project != workspace.root()
                || seal.source_identity != source_identity
                || seal.copy_identity
                    != source
                        .entry_identity()
                        .map_err(|e| io_error("identify captured baseline", e))?
            {
                return Err(invalid("project baseline binding changed"));
            }
            let target = ConfinedDir::open_root(&destination)
                .map_err(|e| io_error("open fresh baseline verifier input", e))?;
            if !names(&target, 1)?.is_empty() {
                return Err(invalid("baseline verifier input must be empty"));
            }
            if project_digest(&project_inventory(&source, Some(&target))?)? != seal.digest
                || project_digest(&project_inventory(&target, None)?)? != seal.digest
            {
                return Err(invalid("project baseline source digest changed"));
            }
            Ok(seal.digest)
        })
        .await
        .map_err(|e| io_error("join project baseline verification", e))?
    }

    /// Read the exact relative path of a recorded write without opening a
    /// Workspace owner or creating journals.
    pub fn inspect_project_file(
        root: &Path,
        path: &str,
    ) -> AgentResult<Option<agent_contracts::ContentDigest>> {
        let relative = Path::new(path);
        let normal = relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
        if !normal
            || path.contains(['\\', ':'])
            || path
                .split('/')
                .any(|part| part.is_empty() || matches!(part, "." | ".."))
        {
            return Err(invalid("invalid recorded project path"));
        }
        let mut parts = relative
            .components()
            .map(|part| part.as_os_str())
            .collect::<Vec<_>>();
        let name = parts
            .pop()
            .ok_or_else(|| invalid("empty recorded project path"))?;
        let mut directory =
            ConfinedDir::open_root(root).map_err(|error| io_error("open project source", error))?;
        for part in parts {
            directory = match directory.child_directory(part) {
                Ok(directory) => directory,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(io_error("read recorded parent", error)),
            };
        }
        let mut file = match directory.child_file(name) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error("read recorded file", error)),
        };
        let bytes = read_file(&mut file, super::MAX_MUTATION_BYTES as u64)?;
        Ok(Some(agent_contracts::ContentDigest::sha256_bytes(&bytes)))
    }
}

impl TaskWorkspaceBinding {
    /// Includes snapshot bytes, exclusions and the physical directory objects
    /// in snapshot_digest. Recreating identical paths/files produces a new
    /// fingerprint and cannot inherit an old checkpoint binding.
    pub fn fingerprint(&self) -> String {
        digest(
            &serde_json::to_vec(self).expect("task binding contains serializable concrete values"),
        )
    }
}

fn prepare_with_recheck(
    source: &Path,
    pool: &Path,
    task_id: TaskId,
    limits: TaskWorkspaceLimits,
    scope: TaskWorkspaceScope,
    before_recheck: impl FnOnce(),
) -> AgentResult<IsolationManifest> {
    limits.validate()?;
    let source_root = existing_root(source)?;
    let pool_root = future_root(pool)?;
    if !disjoint(&source_root, &pool_root) {
        return Err(invalid("task isolation source and pool overlap"));
    }
    std::fs::create_dir_all(&pool_root).map_err(|e| io_error("create trusted pool", e))?;
    let pool_root = existing_root(&pool_root)?;
    if !disjoint(&source_root, &pool_root) {
        return Err(invalid(
            "task isolation source and pool overlap after creation",
        ));
    }
    let pool = ConfinedDir::open_root(&pool_root).map_err(|e| io_error("pin pool", e))?;
    let name = task_id.to_string();
    pool.create_child_dir(OsStr::new(&name))
        .map_err(|e| io_error("exclusive task directory (partial evidence retained)", e))?;
    let task = pool
        .open_child_dir(OsStr::new(&name))
        .map_err(|e| io_error("pin task directory", e))?;
    for name in ["snapshot", "workspace", "state"] {
        task.create_child_dir(OsStr::new(name))
            .map_err(|e| io_error("create task child", e))?;
    }
    let snapshot = task
        .open_child_dir(OsStr::new("snapshot"))
        .map_err(|e| io_error("pin snapshot", e))?;
    let workspace = task
        .open_child_dir(OsStr::new("workspace"))
        .map_err(|e| io_error("pin workspace", e))?;
    let state = task
        .open_child_dir(OsStr::new("state"))
        .map_err(|e| io_error("pin state", e))?;
    let source = ConfinedDir::open_root(&source_root).map_err(|e| io_error("pin source", e))?;
    let source_identity = source
        .entry_identity()
        .map_err(|e| io_error("source identity", e))?;
    let mut inventory = Inventory::default();
    scan(
        &source,
        Path::new(""),
        0,
        &limits,
        &mut inventory,
        Some((&snapshot, Some(&workspace))),
        ScanSelection {
            scope: Some(&scope),
            ..Default::default()
        },
    )?;
    before_recheck();
    let mut after = Inventory::default();
    scan(
        &source,
        Path::new(""),
        0,
        &limits,
        &mut after,
        None,
        ScanSelection {
            scope: Some(&scope),
            ..Default::default()
        },
    )?;
    let source_again =
        ConfinedDir::open_root(&source_root).map_err(|e| io_error("recheck source root", e))?;
    if inventory != after
        || source_identity
            != source_again
                .entry_identity()
                .map_err(|e| io_error("recheck source identity", e))?
    {
        return Err(invalid(
            "task source changed before snapshot readiness; partial evidence retained",
        ));
    }
    let mut working_initial = Inventory::default();
    scan(
        &workspace,
        Path::new(""),
        0,
        &limits,
        &mut working_initial,
        None,
        ScanSelection::default(),
    )?;
    if !working_initial.excluded.is_empty()
        || working_initial.entries != inventory.entries
        || working_initial.bytes != inventory.bytes
    {
        return Err(invalid(
            "task initial working copy changed before readiness; partial evidence retained",
        ));
    }
    let directory = pool_root.join(name);
    let directory_identity = task
        .entry_identity()
        .map_err(|e| io_error("task identity", e))?;
    let workspace_identity = workspace
        .entry_identity()
        .map_err(|e| io_error("workspace identity", e))?;
    let state_identity = state
        .entry_identity()
        .map_err(|e| io_error("state identity", e))?;
    let snapshot_identity = snapshot
        .entry_identity()
        .map_err(|e| io_error("snapshot identity", e))?;
    let mut owner = state
        .create_new_file(OsStr::new("task-runtime.lock"))
        .map_err(|e| io_error("create bound runtime owner lock", e))?;
    owner
        .write_all(format!("task-runtime-v1:{task_id}").as_bytes())
        .map_err(|e| io_error("write bound owner identity", e))?;
    owner
        .sync_all()
        .map_err(|e| io_error("sync bound owner identity", e))?;
    let runtime_lock_identity = file_identity(&owner)?;
    let snapshot_digest = inventory_digest(
        &inventory,
        [
            &directory_identity,
            &workspace_identity,
            &state_identity,
            &snapshot_identity,
            &runtime_lock_identity,
        ],
        scope.paths(),
    )?;
    let manifest = IsolationManifest {
        schema_version: if scope.paths().is_empty() { 1 } else { 2 },
        ready: true,
        binding: TaskWorkspaceBinding {
            task_id,
            workspace_root: directory.join("workspace"),
            state_root: directory.join("state"),
            source_root,
            directory,
            snapshot_digest,
            source_paths: scope.0,
        },
        limits,
        exclusions: EXCLUSIONS.iter().map(|name| (*name).to_owned()).collect(),
        excluded_paths: inventory.excluded,
        entries: inventory.entries,
        total_bytes: inventory.bytes,
        directory_identity,
        workspace_identity,
        state_identity,
        snapshot_identity,
        runtime_lock_identity,
    };
    let bytes =
        serde_json::to_vec(&manifest).map_err(|e| io_error("serialize ready manifest", e))?;
    if bytes.len() > manifest.limits.max_manifest_bytes {
        return Err(invalid(
            "task isolation manifest size limit exceeded; partial evidence retained",
        ));
    }
    for dir in [&snapshot, &workspace, &state] {
        dir.sync_all().map_err(|e| io_error("sync task child", e))?;
    }
    let mut file = task
        .create_new_file(OsStr::new(MANIFEST))
        .map_err(|e| io_error("create ready manifest", e))?;
    file.write_all(&bytes)
        .map_err(|e| io_error("write ready manifest", e))?;
    file.sync_all()
        .map_err(|e| io_error("sync ready manifest", e))?;
    task.sync_all()
        .map_err(|e| io_error("sync ready task directory", e))?;
    pool.sync_all().map_err(|e| io_error("sync task pool", e))?;
    Ok(manifest)
}

fn verify(directory: &Path) -> AgentResult<IsolationManifest> {
    let directory = existing_root(directory)?;
    let task = ConfinedDir::open_root(&directory).map_err(|e| io_error("pin existing task", e))?;
    let mut file = task
        .open_existing(OsStr::new(MANIFEST))
        .map_err(|e| io_error("open ready manifest", e))?;
    let bytes = read_file(&mut file, HARD_MANIFEST_BYTES as u64)?;
    let manifest: IsolationManifest =
        serde_json::from_slice(&bytes).map_err(|e| io_error("parse ready manifest", e))?;
    manifest.limits.validate()?;
    let scope = TaskWorkspaceScope::new(manifest.binding.source_paths.clone())?;
    if manifest.schema_version != if scope.paths().is_empty() { 1 } else { 2 }
        || scope.paths() != manifest.binding.source_paths
        || !manifest.ready
        || bytes.len() > manifest.limits.max_manifest_bytes
        || manifest.binding.directory != directory
        || directory.file_name().and_then(OsStr::to_str)
            != Some(manifest.binding.task_id.to_string().as_str())
        || manifest.binding.workspace_root != directory.join("workspace")
        || manifest.binding.state_root != directory.join("state")
        || !manifest.binding.source_root.is_absolute()
        || !disjoint(&manifest.binding.source_root, &directory)
        || manifest.exclusions
            != EXCLUSIONS
                .iter()
                .map(|name| (*name).to_owned())
                .collect::<Vec<_>>()
    {
        return Err(invalid(
            "task isolation manifest identity or schema mismatch",
        ));
    }
    let workspace = task
        .open_child_dir(OsStr::new("workspace"))
        .map_err(|e| io_error("pin existing workspace", e))?;
    let state = task
        .open_child_dir(OsStr::new("state"))
        .map_err(|e| io_error("pin existing state", e))?;
    let snapshot = task
        .open_child_dir(OsStr::new("snapshot"))
        .map_err(|e| io_error("pin existing snapshot", e))?;
    for (dir, expected) in [
        (&task, &manifest.directory_identity),
        (&workspace, &manifest.workspace_identity),
        (&state, &manifest.state_identity),
        (&snapshot, &manifest.snapshot_identity),
    ] {
        if dir
            .entry_identity()
            .map_err(|e| io_error("validate directory identity", e))?
            != *expected
        {
            return Err(invalid("task isolation directory object was replaced"));
        }
    }
    let mut owner = state
        .open_existing(OsStr::new("task-runtime.lock"))
        .map_err(|e| io_error("validate bound runtime lock", e))?;
    if file_identity(&owner)? != manifest.runtime_lock_identity
        || !owner
            .metadata()
            .map_err(|e| io_error("runtime lock metadata", e))?
            .is_file()
    {
        return Err(invalid("task runtime lock file object was replaced"));
    }
    if read_file(&mut owner, 256)?
        != format!("task-runtime-v1:{}", manifest.binding.task_id).as_bytes()
    {
        return Err(invalid("task runtime owner identity is corrupt"));
    }
    let mut actual = Inventory::default();
    scan(
        &snapshot,
        Path::new(""),
        0,
        &manifest.limits,
        &mut actual,
        None,
        ScanSelection::default(),
    )?;
    // Excluded source paths intentionally do not exist in the immutable tree;
    // a newly planted excluded name is still immutable-snapshot corruption.
    if !actual.excluded.is_empty() {
        return Err(invalid("unexpected excluded entry in task snapshot"));
    }
    actual.excluded = manifest.excluded_paths.clone();
    if actual.entries != manifest.entries
        || actual.bytes != manifest.total_bytes
        || inventory_digest(
            &actual,
            [
                &manifest.directory_identity,
                &manifest.workspace_identity,
                &manifest.state_identity,
                &manifest.snapshot_identity,
                &manifest.runtime_lock_identity,
            ],
            scope.paths(),
        )? != manifest.binding.snapshot_digest
    {
        return Err(invalid(
            "task isolation snapshot digest or coverage mismatch",
        ));
    }
    Ok(manifest)
}

impl Workspace {
    pub async fn prepare_task_isolation(
        source: &Path,
        pool: &Path,
        task_id: TaskId,
        limits: TaskWorkspaceLimits,
    ) -> AgentResult<Self> {
        Self::prepare_scoped_task_isolation(
            source,
            pool,
            task_id,
            limits,
            TaskWorkspaceScope::default(),
        )
        .await
    }

    pub async fn prepare_scoped_task_isolation(
        source: &Path,
        pool: &Path,
        task_id: TaskId,
        limits: TaskWorkspaceLimits,
        scope: TaskWorkspaceScope,
    ) -> AgentResult<Self> {
        scope.validate_for_allocation()?;
        let source = source.to_owned();
        let pool = pool.to_owned();
        let manifest = tokio::task::spawn_blocking(move || {
            prepare_with_recheck(&source, &pool, task_id, limits, scope, || {})
        })
        .await
        .map_err(|e| io_error("snapshot worker", e))??;
        Self::open_task_isolation(&manifest.binding.directory).await
    }

    /// Validate persisted identity and immutable snapshot without opening
    /// authority journals or initializing state. Inspect is not recovery
    /// approval; the caller must still compare its checkpoint binding.
    pub async fn inspect_task_isolation(directory: &Path) -> AgentResult<TaskWorkspaceBinding> {
        let directory = directory.to_owned();
        tokio::task::spawn_blocking(move || verify(&directory).map(|manifest| manifest.binding))
            .await
            .map_err(|error| io_error("inspection worker", error))?
    }

    pub async fn open_task_isolation(directory: &Path) -> AgentResult<Self> {
        let directory = directory.to_owned();
        let manifest = tokio::task::spawn_blocking(move || verify(&directory))
            .await
            .map_err(|e| io_error("verification worker", e))??;
        let mut workspace = Self::open_with_state_dir(
            &manifest.binding.workspace_root,
            &manifest.binding.state_root,
        )
        .await?;
        // The public opener may initialize state, but cannot silently bind a
        // replacement object that appeared after manifest verification.
        let root = ConfinedDir::open_root(workspace.root())
            .map_err(|e| io_error("bind opened workspace", e))?;
        if root
            .entry_identity()
            .map_err(|e| io_error("opened workspace identity", e))?
            != manifest.workspace_identity
            || workspace
                .state_handle
                .entry_identity()
                .map_err(|e| io_error("opened state identity", e))?
                != manifest.state_identity
        {
            return Err(invalid("task isolation directory changed while opening"));
        }
        workspace.task_binding = Some(Arc::new(manifest.binding));
        Ok(workspace)
    }

    pub fn claim_task_runtime(&self) -> AgentResult<Option<TaskRuntimeLease>> {
        let Some(binding) = &self.task_binding else {
            return Ok(None);
        };
        let manifest = verify(&binding.directory)?;
        if manifest.binding != **binding
            || self
                .state_handle
                .entry_identity()
                .map_err(|e| io_error("lease state identity", e))?
                != manifest.state_identity
        {
            return Err(invalid("task runtime binding changed"));
        }
        claim_verified_task(&manifest).map(Some)
    }
}

fn claim_verified_task(manifest: &IsolationManifest) -> AgentResult<TaskRuntimeLease> {
    let binding = &manifest.binding;
    let task = ConfinedDir::open_root(&binding.directory)
        .map_err(|e| io_error("hold admitted task directory", e))?;
    let workspace = task
        .open_child_dir(OsStr::new("workspace"))
        .map_err(|e| io_error("hold admitted workspace", e))?;
    let state = task
        .open_child_dir(OsStr::new("state"))
        .map_err(|e| io_error("hold admitted state", e))?;
    let snapshot = task
        .open_child_dir(OsStr::new("snapshot"))
        .map_err(|e| io_error("hold admitted snapshot", e))?;
    let file = state
        .open_existing(OsStr::new("task-runtime.lock"))
        .map_err(|e| io_error("open bound runtime owner lock", e))?;
    if file_identity(&file)? != manifest.runtime_lock_identity {
        return Err(invalid("task runtime lock identity mismatch"));
    }
    file.try_lock().map_err(|e| {
        io_error(
            "another live task runtime owns this state or lock unavailable",
            e,
        )
    })?;
    let mut file = crate::ExclusiveFileLock::from_locked(file);
    let bytes = read_file(&mut file, 256)?;
    let identity = format!("task-runtime-v1:{}", binding.task_id);
    if bytes != identity.as_bytes() {
        return Err(invalid("task runtime owner identity mismatch"));
    }
    let lease = TaskRuntimeLease {
        _file: file,
        binding: binding.clone(),
        _directories: [task, workspace, state, snapshot],
        directory_identities: [
            manifest.directory_identity.clone(),
            manifest.workspace_identity.clone(),
            manifest.state_identity.clone(),
            manifest.snapshot_identity.clone(),
        ],
        runtime_lock_identity: manifest.runtime_lock_identity.clone(),
    };
    lease.validate_binding()?;
    Ok(lease)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepare(
        source: &Path,
        pool: &Path,
        task_id: TaskId,
        limits: TaskWorkspaceLimits,
    ) -> AgentResult<IsolationManifest> {
        prepare_with_recheck(
            source,
            pool,
            task_id,
            limits,
            TaskWorkspaceScope::default(),
            || {},
        )
    }

    fn source() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("same.txt"), "original").unwrap();
        std::fs::create_dir(dir.path().join("nested")).unwrap();
        std::fs::write(dir.path().join("nested/value.txt"), "child").unwrap();
        for excluded in EXCLUSIONS {
            std::fs::create_dir(dir.path().join(excluded)).unwrap();
            std::fs::write(
                dir.path().join(excluded).join("old-ledger.txt"),
                "never inherit",
            )
            .unwrap();
        }
        dir
    }

    #[tokio::test]
    async fn explicit_files_do_not_enumerate_unselected_siblings() {
        let source = source();
        let pool = tempfile::tempdir().unwrap();
        for index in 0..40 {
            std::fs::write(source.path().join(format!("unselected-{index}")), b"root").unwrap();
            std::fs::write(
                source.path().join(format!("nested/unselected-{index}")),
                b"nested",
            )
            .unwrap();
        }
        let limits = TaskWorkspaceLimits {
            max_entries: 4,
            ..Default::default()
        };
        let whole = Workspace::prepare_task_isolation(
            source.path(),
            pool.path(),
            TaskId::new(),
            limits.clone(),
        )
        .await
        .unwrap_err();
        assert!(whole.to_string().contains("entry limit"), "{whole}");
        let scope =
            TaskWorkspaceScope::new(vec!["same.txt".into(), "nested/value.txt".into()]).unwrap();
        let workspace = Workspace::prepare_scoped_task_isolation(
            source.path(),
            pool.path(),
            TaskId::new(),
            limits,
            scope,
        )
        .await
        .unwrap();
        let binding = workspace.task_binding().unwrap();
        assert_eq!(binding.source_paths, ["nested/value.txt", "same.txt"]);
        assert_eq!(
            std::fs::read(workspace.root().join("nested/value.txt")).unwrap(),
            b"child"
        );
        assert!(!workspace.root().join("unselected-0").exists());
        assert!(!workspace.root().join("nested/unselected-0").exists());
        assert_eq!(
            Workspace::inspect_task_isolation(&binding.directory)
                .await
                .unwrap(),
            *binding
        );
    }

    #[test]
    fn explicit_paths_reject_aliases_traversal_and_excluded_components() {
        for paths in [
            vec!["../outside"],
            vec!["a/../b"],
            vec!["a\\b"],
            vec!["a//b"],
            vec!["D:/project"],
            vec!["a/.GIT/config"],
            vec!["target"],
            vec!["nested", "NESTED/value.txt"],
            vec!["same.txt", "Same.txt"],
        ] {
            assert!(
                TaskWorkspaceScope::new(paths.iter().map(|path| (*path).into()).collect()).is_err(),
                "{paths:?}"
            );
        }
    }

    #[test]
    fn allocation_rejects_conflicting_ancestor_case_before_touching_storage() {
        let scope =
            TaskWorkspaceScope::new(vec!["Code/one.txt".into(), "code/two.txt".into()]).unwrap();
        assert!(
            scope
                .validate_for_allocation()
                .unwrap_err()
                .to_string()
                .contains("inconsistent casing")
        );
    }

    #[cfg(unix)]
    #[test]
    fn existing_scopes_from_case_sensitive_filesystems_remain_verifiable() {
        let source = tempfile::tempdir().unwrap();
        let pool = tempfile::tempdir().unwrap();
        std::fs::create_dir(source.path().join("Code")).unwrap();
        match std::fs::create_dir(source.path().join("code")) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return,
            Err(error) => panic!("{error}"),
        }
        std::fs::write(source.path().join("Code/one.txt"), b"one").unwrap();
        std::fs::write(source.path().join("code/two.txt"), b"two").unwrap();
        let scope =
            TaskWorkspaceScope::new(vec!["Code/one.txt".into(), "code/two.txt".into()]).unwrap();
        let old = prepare_with_recheck(
            source.path(),
            pool.path(),
            TaskId::new(),
            Default::default(),
            scope,
            || {},
        )
        .unwrap();
        assert_eq!(verify(&old.binding.directory).unwrap().binding, old.binding);
    }

    #[tokio::test]
    async fn delivery_verifies_binary_changes_deletions_and_modes_without_reading_live_files() {
        let source = source();
        let pool = tempfile::tempdir().unwrap();
        let outputs = tempfile::tempdir().unwrap();
        let workspace = Workspace::prepare_task_isolation(
            source.path(),
            pool.path(),
            TaskId::new(),
            Default::default(),
        )
        .await
        .unwrap();
        let binding = workspace.task_binding().unwrap().clone();
        let changed = workspace.root().join("same.txt");
        std::fs::write(&changed, b"updated\r\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&changed, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        std::fs::remove_file(workspace.root().join("nested/value.txt")).unwrap();
        std::fs::write(workspace.root().join("nested/data.bin"), [0, 255, 3]).unwrap();
        std::fs::create_dir(workspace.root().join("empty")).unwrap();
        let output = outputs.path().join("delivery");
        let lease = workspace.claim_task_runtime().unwrap().unwrap();
        assert!(
            Workspace::export_task_delivery(binding.clone(), &output)
                .await
                .is_err()
        );
        assert!(!output.exists());
        drop(lease);
        assert!(
            Workspace::export_task_delivery(binding.clone(), &source.path().join("inside"))
                .await
                .is_err()
        );

        let receipt = Workspace::export_task_delivery(binding.clone(), &output)
            .await
            .unwrap();
        assert_eq!(receipt.changed_entries, 4);
        assert_eq!(
            std::fs::read(output.join("before/same.txt")).unwrap(),
            b"original"
        );
        assert_eq!(
            std::fs::read(output.join("before/nested/value.txt")).unwrap(),
            b"child"
        );
        assert_eq!(
            std::fs::read(output.join("after/same.txt")).unwrap(),
            b"updated\r\n"
        );
        assert_eq!(
            std::fs::read(output.join("after/nested/data.bin")).unwrap(),
            [0, 255, 3]
        );
        assert!(output.join("after/empty").is_dir());
        assert!(!output.join("after/nested/value.txt").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(
                std::fs::metadata(output.join("after/same.txt"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o100,
                0
            );
        }
        assert!(
            Workspace::export_task_delivery(binding.clone(), &output)
                .await
                .is_err()
        );
        std::fs::write(&changed, b"newer live edit").unwrap();
        assert_eq!(
            Workspace::verify_task_delivery(binding.clone(), &output)
                .await
                .unwrap(),
            receipt
        );
        std::fs::write(output.join("after/nested/data.bin"), [0, 255, 4]).unwrap();
        let error = Workspace::verify_task_delivery(binding, &output)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("delivery after bytes"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn task_workspaces_snapshot_files_and_state_without_source_or_peer_mutation() {
        let source = source();
        let pool = tempfile::tempdir().unwrap();
        let a = Workspace::prepare_task_isolation(
            source.path(),
            pool.path(),
            TaskId::new(),
            TaskWorkspaceLimits::default(),
        )
        .await
        .unwrap();
        let b = Workspace::prepare_task_isolation(
            source.path(),
            pool.path(),
            TaskId::new(),
            TaskWorkspaceLimits::default(),
        )
        .await
        .unwrap();
        assert_ne!(a.root(), b.root());
        assert_ne!(a.state_dir(), b.state_dir());
        assert_ne!(
            a.task_binding.as_ref().unwrap().snapshot_digest,
            b.task_binding.as_ref().unwrap().snapshot_digest
        );
        std::fs::write(a.root().join("same.txt"), "a changes").unwrap();
        std::fs::write(a.state_dir().join("task-checkpoint.json"), "a checkpoint").unwrap();
        assert_eq!(
            std::fs::read_to_string(source.path().join("same.txt")).unwrap(),
            "original"
        );
        assert_eq!(
            std::fs::read_to_string(b.root().join("same.txt")).unwrap(),
            "original"
        );
        assert!(!b.state_dir().join("task-checkpoint.json").exists());
        for excluded in EXCLUSIONS {
            assert!(!a.root().join(excluded).exists());
        }
        assert!(!a.root().join(MANIFEST).exists());
        let directory = a.task_binding.as_ref().unwrap().directory.clone();
        assert_eq!(
            std::fs::read_to_string(directory.join("snapshot/same.txt")).unwrap(),
            "original"
        );
        assert!(a.confined_open_read("../snapshot/same.txt").await.is_err());
        let binding = a.task_binding.clone();
        drop(a);
        let reopened = Workspace::open_task_isolation(&directory).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(reopened.root().join("same.txt")).unwrap(),
            "a changes"
        );
        assert_eq!(reopened.task_binding, binding);
    }

    #[tokio::test]
    async fn task_runtime_lease_refuses_live_duplicate_and_drop_releases_without_clearing_state() {
        let source = source();
        let pool = tempfile::tempdir().unwrap();
        let workspace = Workspace::prepare_task_isolation(
            source.path(),
            pool.path(),
            TaskId::new(),
            TaskWorkspaceLimits::default(),
        )
        .await
        .unwrap();
        // The Core effect journal already fences a separate reopened writer.
        // Cloning shares those journals; the explicit task lease also fences
        // a second Runtime built from this otherwise valid shared instance.
        let peer = workspace.clone();
        let owner = workspace.claim_task_runtime().unwrap().unwrap();
        assert_eq!(
            owner.task_id(),
            workspace.task_binding.as_ref().unwrap().task_id
        );
        assert!(peer.claim_task_runtime().is_err());
        std::fs::write(workspace.state_dir().join("unknown.json"), "unresolved").unwrap();
        drop(owner);
        let next = peer.claim_task_runtime().unwrap().unwrap();
        assert_eq!(
            std::fs::read_to_string(workspace.state_dir().join("unknown.json")).unwrap(),
            "unresolved"
        );
        drop(next);
        let ordinary = Workspace::open(source.path()).await.unwrap();
        assert!(ordinary.claim_task_runtime().unwrap().is_none());
    }

    #[tokio::test]
    async fn task_snapshot_overlap_limits_and_partial_duplicate_fail_closed() {
        let source = source();
        let pool = tempfile::tempdir().unwrap();
        assert!(
            Workspace::prepare_task_isolation(
                source.path(),
                &source.path().join("task-pool"),
                TaskId::new(),
                TaskWorkspaceLimits::default()
            )
            .await
            .is_err()
        );
        assert!(!source.path().join("task-pool").exists());
        assert!(
            Workspace::prepare_task_isolation(
                source.path(),
                source.path().parent().unwrap(),
                TaskId::new(),
                TaskWorkspaceLimits::default()
            )
            .await
            .is_err()
        );
        let task_id = TaskId::new();
        let limits = TaskWorkspaceLimits {
            max_file_bytes: 2,
            ..TaskWorkspaceLimits::default()
        };
        assert!(
            Workspace::prepare_task_isolation(source.path(), pool.path(), task_id, limits)
                .await
                .is_err()
        );
        let partial = pool.path().join(task_id.to_string());
        assert!(
            partial.exists(),
            "failure evidence must not be silently deleted"
        );
        assert!(!partial.join(MANIFEST).exists());
        assert!(Workspace::open_task_isolation(&partial).await.is_err());
        assert!(
            Workspace::prepare_task_isolation(
                source.path(),
                pool.path(),
                task_id,
                TaskWorkspaceLimits::default()
            )
            .await
            .is_err()
        );
        assert_eq!(
            std::fs::read_to_string(source.path().join("same.txt")).unwrap(),
            "original"
        );
        for limits in [
            TaskWorkspaceLimits {
                max_files: 1,
                ..TaskWorkspaceLimits::default()
            },
            TaskWorkspaceLimits {
                max_total_bytes: 2,
                ..TaskWorkspaceLimits::default()
            },
            TaskWorkspaceLimits {
                max_entries: 1,
                ..TaskWorkspaceLimits::default()
            },
            TaskWorkspaceLimits {
                max_manifest_bytes: 64,
                ..TaskWorkspaceLimits::default()
            },
        ] {
            assert!(
                Workspace::prepare_task_isolation(
                    source.path(),
                    pool.path(),
                    TaskId::new(),
                    limits
                )
                .await
                .is_err()
            );
        }
    }

    #[test]
    fn source_changes_before_readiness_reject_and_preserve_partial_evidence() {
        let source = source();
        let pool = tempfile::tempdir().unwrap();
        let task_id = TaskId::new();
        let result = prepare_with_recheck(
            source.path(),
            pool.path(),
            task_id,
            TaskWorkspaceLimits::default(),
            TaskWorkspaceScope::default(),
            || {
                std::fs::write(source.path().join("same.txt"), "changed by another writer")
                    .unwrap();
            },
        );
        assert!(result.is_err());
        let partial = pool.path().join(task_id.to_string());
        assert!(partial.join("snapshot/same.txt").exists());
        assert!(!partial.join(MANIFEST).exists());
        assert_eq!(
            std::fs::read_to_string(partial.join("snapshot/same.txt")).unwrap(),
            "original"
        );
    }

    #[tokio::test]
    async fn task_snapshot_manifest_corruption_and_directory_replacement_are_rejected() {
        let source = source();
        let pool = tempfile::tempdir().unwrap();
        let workspace = Workspace::prepare_task_isolation(
            source.path(),
            pool.path(),
            TaskId::new(),
            TaskWorkspaceLimits::default(),
        )
        .await
        .unwrap();
        let directory = &workspace.task_binding.as_ref().unwrap().directory;
        let manifest_path = directory.join(MANIFEST);
        let original = std::fs::read(&manifest_path).unwrap();
        let mut manifest: serde_json::Value = serde_json::from_slice(&original).unwrap();
        manifest["binding"]["state_root"] = serde_json::json!(source.path());
        std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert!(Workspace::open_task_isolation(directory).await.is_err());
        std::fs::write(&manifest_path, &original).unwrap();
        std::fs::rename(directory.join("workspace"), directory.join("workspace-old")).unwrap();
        std::fs::create_dir(directory.join("workspace")).unwrap();
        assert!(Workspace::open_task_isolation(directory).await.is_err());
        // Updating only the new object identity still cannot forge the old
        // immutable identity+content digest retained in checkpoints.
        let new = ConfinedDir::open_root(&directory.join("workspace")).unwrap();
        manifest = serde_json::from_slice(&original).unwrap();
        manifest["workspace_identity"] = serde_json::json!(new.entry_identity().unwrap());
        std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert!(Workspace::open_task_isolation(directory).await.is_err());
    }

    #[tokio::test]
    async fn live_lease_detects_directory_and_owner_file_replacement_without_releasing_old_lock() {
        let source = source();
        let pool = tempfile::tempdir().unwrap();
        let workspace = Workspace::prepare_task_isolation(
            source.path(),
            pool.path(),
            TaskId::new(),
            TaskWorkspaceLimits::default(),
        )
        .await
        .unwrap();
        let binding = workspace.task_binding.as_ref().unwrap();
        let lease = workspace.claim_task_runtime().unwrap().unwrap();
        assert!(lease.belongs_to(binding));
        lease.validate_binding().unwrap();
        std::fs::rename(
            workspace.root(),
            binding.directory.join("workspace-retained"),
        )
        .unwrap();
        std::fs::create_dir(workspace.root()).unwrap();
        assert!(lease.validate_binding().is_err());
        assert!(workspace.claim_task_runtime().is_err());
        assert!(
            binding
                .directory
                .join("workspace-retained/same.txt")
                .exists()
        );
        drop(lease);
        // No automatic cleanup or ledger repair was attempted.
        assert!(workspace.state_dir().join("task-runtime.lock").exists());
        let other = Workspace::prepare_task_isolation(
            source.path(),
            pool.path(),
            TaskId::new(),
            TaskWorkspaceLimits::default(),
        )
        .await
        .unwrap();
        let owner = other.claim_task_runtime().unwrap().unwrap();
        let lock = other.state_dir().join("task-runtime.lock");
        std::fs::rename(&lock, other.state_dir().join("owner-retained.lock")).unwrap();
        std::fs::write(&lock, format!("task-runtime-v1:{}", owner.task_id())).unwrap();
        assert!(owner.validate_binding().is_err());
        assert!(
            other.claim_task_runtime().is_err(),
            "new inode cannot bypass old owner's lock"
        );
        drop(owner);
        assert!(other.state_dir().join("owner-retained.lock").exists());
    }

    #[tokio::test]
    async fn snapshot_depth_and_directory_limits_are_enforced_before_readiness() {
        let source = source();
        let pool = tempfile::tempdir().unwrap();
        std::fs::create_dir(source.path().join("nested/deeper")).unwrap();
        std::fs::write(source.path().join("nested/deeper/data.txt"), "deep").unwrap();
        for limits in [
            TaskWorkspaceLimits {
                max_depth: 1,
                ..TaskWorkspaceLimits::default()
            },
            TaskWorkspaceLimits {
                max_directories: 1,
                ..TaskWorkspaceLimits::default()
            },
        ] {
            let task_id = TaskId::new();
            assert!(
                Workspace::prepare_task_isolation(source.path(), pool.path(), task_id, limits)
                    .await
                    .is_err()
            );
            let directory = pool.path().join(task_id.to_string());
            assert!(directory.exists());
            assert!(!directory.join(MANIFEST).exists());
        }
        assert_eq!(
            std::fs::read_to_string(source.path().join("nested/deeper/data.txt")).unwrap(),
            "deep"
        );
    }

    #[tokio::test]
    async fn inspection_is_read_only_and_new_directory_objects_have_new_checkpoint_fingerprints() {
        let source = source();
        let pool = tempfile::tempdir().unwrap();
        let task_id = TaskId::new();
        // Use the actual ready writer before any Workspace opener initializes
        // state. The CLI can inspect safely before deciding to restore.
        let manifest = prepare(
            source.path(),
            pool.path(),
            task_id,
            TaskWorkspaceLimits::default(),
        )
        .unwrap();
        assert_eq!(
            std::fs::read_dir(&manifest.binding.state_root)
                .unwrap()
                .count(),
            1
        );
        let inspected = Workspace::inspect_task_isolation(&manifest.binding.directory)
            .await
            .unwrap();
        assert_eq!(inspected, manifest.binding);
        assert_eq!(
            std::fs::read_dir(&manifest.binding.state_root)
                .unwrap()
                .count(),
            1
        );
        let previous_fingerprint = inspected.fingerprint();
        std::fs::rename(
            &inspected.directory,
            pool.path().join(format!("{task_id}-preserved")),
        )
        .unwrap();
        let new = Workspace::prepare_task_isolation(
            source.path(),
            pool.path(),
            task_id,
            TaskWorkspaceLimits::default(),
        )
        .await
        .unwrap();
        assert_ne!(
            new.task_binding.as_ref().unwrap().fingerprint(),
            previous_fingerprint
        );
        assert!(
            pool.path().join(format!("{task_id}-preserved")).exists(),
            "old evidence is retained"
        );
    }

    #[tokio::test]
    async fn snapshot_payload_and_excessive_manifest_are_rejected_before_state_open() {
        let source = source();
        let pool = tempfile::tempdir().unwrap();
        let manifest = prepare(
            source.path(),
            pool.path(),
            TaskId::new(),
            TaskWorkspaceLimits::default(),
        )
        .unwrap();
        let file = manifest.binding.directory.join("snapshot/same.txt");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        std::fs::write(file, "tampered").unwrap();
        assert!(
            Workspace::inspect_task_isolation(&manifest.binding.directory)
                .await
                .is_err()
        );
        assert_eq!(
            std::fs::read_dir(&manifest.binding.state_root)
                .unwrap()
                .count(),
            1
        );
        std::fs::write(
            manifest.binding.directory.join(MANIFEST),
            vec![b' '; HARD_MANIFEST_BYTES + 1],
        )
        .unwrap();
        assert!(
            Workspace::inspect_task_isolation(&manifest.binding.directory)
                .await
                .is_err()
        );
        assert_eq!(
            std::fs::read_dir(&manifest.binding.state_root)
                .unwrap()
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn cleared_static_owner_identity_is_not_reinitialized_or_treated_as_freshness() {
        let source = source();
        let pool = tempfile::tempdir().unwrap();
        let manifest = prepare(
            source.path(),
            pool.path(),
            TaskId::new(),
            TaskWorkspaceLimits::default(),
        )
        .unwrap();
        let owner = manifest.binding.state_root.join("task-runtime.lock");
        let original = std::fs::read(&owner).unwrap();
        assert_eq!(
            original,
            format!("task-runtime-v1:{}", manifest.binding.task_id).as_bytes()
        );
        std::fs::write(&owner, b"").unwrap();
        assert!(
            Workspace::inspect_task_isolation(&manifest.binding.directory)
                .await
                .is_err()
        );
        assert!(!manifest.binding.state_root.join("authority").exists());
        assert!(
            std::fs::read(&owner).unwrap().is_empty(),
            "identity corruption is never repaired automatically"
        );
    }

    #[tokio::test]
    async fn task_snapshot_extra_excluded_entry_is_not_silently_accepted() {
        let source = source();
        let pool = tempfile::tempdir().unwrap();
        let workspace = Workspace::prepare_task_isolation(
            source.path(),
            pool.path(),
            TaskId::new(),
            TaskWorkspaceLimits::default(),
        )
        .await
        .unwrap();
        let directory = &workspace.task_binding.as_ref().unwrap().directory;
        std::fs::create_dir(directory.join("snapshot/.git")).unwrap();
        assert!(Workspace::open_task_isolation(directory).await.is_err());
    }

    #[tokio::test]
    async fn task_snapshot_rejects_included_directory_links_or_reparse_points() {
        let source = source();
        let pool = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "outside").unwrap();
        let link = source.path().join("linked");
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(outside.path())
                .output()
                .unwrap();
            assert!(
                status.status.success(),
                "junction fixture requires native mklink: {}",
                String::from_utf8_lossy(&status.stderr)
            );
        }
        let task_id = TaskId::new();
        assert!(
            Workspace::prepare_task_isolation(
                source.path(),
                pool.path(),
                task_id,
                TaskWorkspaceLimits::default()
            )
            .await
            .is_err()
        );
        assert!(
            !pool
                .path()
                .join(task_id.to_string())
                .join(MANIFEST)
                .exists()
        );
        assert_eq!(
            std::fs::read_to_string(outside.path().join("secret.txt")).unwrap(),
            "outside"
        );
    }

    #[test]
    fn ctest_source_identity_omits_only_named_runner_output() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        std::fs::create_dir(root.join("build")).unwrap();
        std::fs::write(root.join("CMakeLists.txt"), "enable_testing()\n").unwrap();
        std::fs::write(
            root.join("build/CTestTestfile.cmake"),
            "schedule original test",
        )
        .unwrap();
        let scope = VerificationSourceScope::CtestBuild;
        let ctest = Workspace::verification_source_digest(root, scope).unwrap();
        let whole = Workspace::project_source_digest(root).unwrap();
        std::fs::create_dir_all(root.join("build/Testing/Temporary")).unwrap();
        for path in CTEST_REPORT_FILES {
            std::fs::write(root.join(path), "generated report").unwrap();
        }
        let stamp_dir = root.join(CTEST_RUN_STAMP_DIR);
        std::fs::create_dir(&stamp_dir).unwrap();
        std::fs::write(stamp_dir.join(format!("{}.stamp", "a".repeat(32))), "").unwrap();
        assert_eq!(
            Workspace::verification_source_digest(root, scope).unwrap(),
            ctest
        );
        assert_ne!(Workspace::project_source_digest(root).unwrap(), whole);

        std::fs::write(root.join("build/CTestTestfile.cmake"), "schedule new test").unwrap();
        let changed = Workspace::verification_source_digest(root, scope).unwrap();
        assert_ne!(changed, ctest);
        std::fs::write(
            root.join("build/Testing/Temporary/custom-input.cmake"),
            "test input",
        )
        .unwrap();
        let related = Workspace::verification_source_digest(root, scope).unwrap();
        assert_ne!(related, changed);
        std::fs::write(stamp_dir.join("custom-input.stamp"), "test input").unwrap();
        let related_stamp = Workspace::verification_source_digest(root, scope).unwrap();
        assert_ne!(related_stamp, related);
        std::fs::write(
            root.join("CMakeLists.txt"),
            "enable_testing()\n# configure edit\n",
        )
        .unwrap();
        assert_ne!(
            Workspace::verification_source_digest(root, scope).unwrap(),
            related_stamp
        );
    }

    #[test]
    fn verification_hashes_large_assets_and_keeps_a_file_cap() {
        let project = tempfile::tempdir().unwrap();
        let asset = project.path().join("asset.bin");
        let source = File::create(&asset).unwrap();
        source.set_len(16 * 1024 * 1024 + 1).unwrap();
        let initial = Workspace::project_source_digest(project.path()).unwrap();
        let mut source = std::fs::OpenOptions::new()
            .write(true)
            .open(&asset)
            .unwrap();
        source.write_all(&[1]).unwrap();
        assert_ne!(
            Workspace::project_source_digest(project.path()).unwrap(),
            initial
        );
        source.set_len(MAX_VERIFICATION_FILE_BYTES + 1).unwrap();
        assert!(Workspace::project_source_digest(project.path()).is_err());
    }

    #[test]
    fn verification_source_digest_excludes_venv_pycache_and_dist_caches() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join("app.py"), "print('ok')\n").unwrap();
        let baseline = Workspace::project_source_digest(project.path()).unwrap();
        for dir_name in [".venv", "__pycache__", "dist", "obj", ".pytest_cache"] {
            let dir = project.path().join(dir_name);
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("artifact.bin"), b"ignored").unwrap();
        }
        assert_eq!(
            Workspace::project_source_digest(project.path()).unwrap(),
            baseline
        );
    }
}
