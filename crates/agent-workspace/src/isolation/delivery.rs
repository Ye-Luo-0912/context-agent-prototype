//! Offline delivery from a sealed task snapshot. The verifier reconstructs
//! the resulting inventory from baseline and bundle without reading the
//! working tree or starting a Runtime.
use std::collections::{BTreeMap, BTreeSet};

use super::{
    ConfinedDir, HARD_MANIFEST_BYTES, Inventory, IsolationManifest, OsStr, Path, SnapshotEntry,
    TaskWorkspaceBinding, TaskWorkspaceLimits, Workspace, claim_verified_task, digest, disjoint,
    existing_root, future_root, invalid, io_error, names, read_file, scan, validate_relative_path,
    verify, write_copy,
};
use agent_contracts::{AgentResult, TaskId};
use serde::{Deserialize, Serialize};

const DELIVERY_MANIFEST: &str = "delivery.json";
const VERIFICATION: &str = "verification.json";
const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Entry {
    Directory,
    File {
        bytes: u64,
        sha256: String,
        executable: bool,
    },
}

type Tree = BTreeMap<String, Entry>;

fn tree(entries: &[SnapshotEntry]) -> Tree {
    entries
        .iter()
        .map(|entry| {
            let state = if entry.directory {
                Entry::Directory
            } else {
                Entry::File {
                    bytes: entry.bytes,
                    sha256: entry.sha256.clone(),
                    executable: entry.executable,
                }
            };
            (entry.path.clone(), state)
        })
        .collect()
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    path: String,
    before: Option<Entry>,
    after: Option<Entry>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Delivery {
    schema_version: u32,
    task_id: TaskId,
    snapshot_digest: String,
    source_paths: Vec<String>,
    resulting_tree_sha256: String,
    changes: Vec<Change>,
}

/// Evidence of an exact baseline-plus-changes reconstruction. This receipt
/// concerns filesystem bytes and modes, independently of task acceptance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskDeliveryVerification {
    pub schema_version: u32,
    pub task_id: TaskId,
    pub snapshot_digest: String,
    pub delivery_sha256: String,
    pub resulting_tree_sha256: String,
    pub changed_entries: usize,
}

struct VerifiedDelivery {
    receipt: TaskDeliveryVerification,
    result: Tree,
    changes: Vec<Change>,
}

/// A disposable reconstruction whose physical root and covered tree can be
/// checked again after an operator's acceptance command.
pub struct TaskDeliveryCandidate {
    root: std::path::PathBuf,
    identity: String,
    limits: TaskWorkspaceLimits,
    receipt: TaskDeliveryVerification,
}

impl TaskDeliveryCandidate {
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn receipt(&self) -> &TaskDeliveryVerification {
        &self.receipt
    }

    pub async fn verify_unchanged(&self) -> AgentResult<()> {
        let path = self.root.clone();
        let identity = self.identity.clone();
        let limits = self.limits.clone();
        let digest = self.receipt.resulting_tree_sha256.clone();
        tokio::task::spawn_blocking(move || {
            let root = ConfinedDir::open_root(&path)
                .map_err(|error| io_error("pin validation candidate", error))?;
            check_candidate(&root, &identity, &limits, &digest)
        })
        .await
        .map_err(|error| io_error("validate candidate worker", error))?
    }
}

fn tree_digest(tree: &Tree) -> AgentResult<String> {
    serde_json::to_vec(tree)
        .map(|bytes| digest(&bytes))
        .map_err(|error| io_error("serialize delivery tree", error))
}

fn changes(before: &Tree, after: &Tree) -> Vec<Change> {
    let paths: BTreeSet<_> = before.keys().chain(after.keys()).collect();
    paths
        .into_iter()
        .filter_map(|path| {
            let old = before.get(path);
            let new = after.get(path);
            (old != new).then(|| Change {
                path: path.clone(),
                before: old.cloned(),
                after: new.cloned(),
            })
        })
        .collect()
}

fn read_tree(root: &ConfinedDir, limits: &TaskWorkspaceLimits) -> AgentResult<Inventory> {
    read_selected_tree(root, limits, super::ScanSelection::default())
}

fn read_selected_tree(
    root: &ConfinedDir,
    limits: &TaskWorkspaceLimits,
    selection: super::ScanSelection<'_>,
) -> AgentResult<Inventory> {
    let mut inventory = Inventory::default();
    scan(
        root,
        Path::new(""),
        0,
        limits,
        &mut inventory,
        None,
        selection,
    )?;
    Ok(inventory)
}

#[cfg(all(test, windows))]
#[test]
fn windows_staging_excludes_private_state_before_reading_its_files() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("project");
    let target = temp.path().join("staging");
    let private = source.join("runtime").join("session-state");
    std::fs::create_dir_all(&private).unwrap();
    std::fs::create_dir(&target).unwrap();
    std::fs::write(
        source.join("runtime/fixture.txt"),
        b"declared project input",
    )
    .unwrap();
    std::fs::File::create(private.join("journal.jsonl"))
        .unwrap()
        .set_len(super::MAX_VERIFICATION_FILE_BYTES + 1)
        .unwrap();

    Workspace::stage_windows_verification_input(&source, &target, Some(&private)).unwrap();
    assert_eq!(
        std::fs::read(target.join("runtime/fixture.txt")).unwrap(),
        b"declared project input"
    );
    assert!(!target.join("runtime/session-state").exists());
}

#[cfg(windows)]
impl Workspace {
    /// Materialize a verification input using the same handle-pinned copy
    /// and byte checks as delivery reconstruction. The destination is a
    /// fresh, caller-owned staging directory.
    pub fn stage_windows_verification_input(
        source: &Path,
        destination: &Path,
        private: Option<&Path>,
    ) -> AgentResult<std::path::PathBuf> {
        Self::stage_scoped_windows_verification_input(
            source,
            destination,
            private,
            &super::TaskWorkspaceScope::default(),
        )
    }

    /// Materialize selected runtime files with their original relative layout.
    pub fn stage_scoped_windows_verification_input(
        source: &Path,
        destination: &Path,
        private: Option<&Path>,
        scope: &super::TaskWorkspaceScope,
    ) -> AgentResult<std::path::PathBuf> {
        scope.validate_for_allocation()?;
        if private.is_some_and(|root| source.starts_with(root)) {
            return Err(invalid(
                "Windows verification cannot stage its private state root",
            ));
        }
        let metadata = std::fs::symlink_metadata(source)
            .map_err(|error| io_error("inspect Windows verification input", error))?;
        let target = ConfinedDir::open_root(destination)
            .map_err(|error| io_error("pin Windows verification staging directory", error))?;
        let limits = TaskWorkspaceLimits {
            max_file_bytes: super::MAX_VERIFICATION_FILE_BYTES,
            ..TaskWorkspaceLimits::default()
        };
        if metadata.is_dir() {
            let opened = ConfinedDir::open_readonly_root(source)
                .map_err(|error| io_error("pin Windows verification input", error))?;
            let private = private
                .and_then(|path| path.strip_prefix(source).ok())
                .map(super::snapshot_path)
                .transpose()?;
            let entries = read_selected_tree(
                &opened,
                &limits,
                super::ScanSelection {
                    scope: (!scope.paths().is_empty()).then_some(scope),
                    excluded_subtree: private.as_deref(),
                    ..Default::default()
                },
            )?;
            write_tree(&target, &tree(&entries.entries), |_| &opened)?;
            return Ok(destination.to_path_buf());
        }
        if !scope.paths().is_empty() {
            return Err(invalid(
                "a scoped Windows verification input must be a directory",
            ));
        }
        let path = source
            .file_name()
            .ok_or_else(|| invalid("Windows verification input has no file name"))?;
        let parent = source
            .parent()
            .ok_or_else(|| invalid("Windows verification input has no parent directory"))?;
        let opened = ConfinedDir::open_readonly_root(parent)
            .map_err(|error| io_error("pin Windows verification executable parent", error))?;
        let mut file = opened
            .open_existing(path)
            .map_err(|error| io_error("open Windows verification executable", error))?;
        // One explicitly declared binary or input uses the same total
        // budget as a tree. Large native executables need no sibling copy.
        let bytes = read_file(&mut file, limits.max_total_bytes)?;
        if !opened
            .named_entry_matches_file(path, &file)
            .map_err(|error| io_error("check Windows verification input identity", error))?
        {
            return Err(invalid("Windows verification input changed during staging"));
        }
        write_copy(&target, path, &bytes, false, false)?;
        Ok(destination.join(path))
    }
}

fn with_parent<T>(
    root: &ConfinedDir,
    path: &str,
    use_entry: impl FnOnce(&ConfinedDir, &OsStr) -> AgentResult<T>,
) -> AgentResult<T> {
    let (parent, leaf) = path.rsplit_once('/').unwrap_or(("", path));
    let mut opened = None;
    for segment in parent.split('/').filter(|segment| !segment.is_empty()) {
        opened = Some(
            opened
                .as_ref()
                .unwrap_or(root)
                .open_child_dir(OsStr::new(segment))
                .map_err(|error| io_error("open delivery parent", error))?,
        );
    }
    use_entry(opened.as_ref().unwrap_or(root), OsStr::new(leaf))
}

fn side(changes: &[Change], state: impl Fn(&Change) -> &Option<Entry>) -> AgentResult<Tree> {
    let mut entries = Tree::new();
    for change in changes {
        let Some(entry) = state(change) else {
            continue;
        };
        entries.insert(change.path.clone(), entry.clone());
        let mut path = change.path.as_str();
        while let Some((parent, _)) = path.rsplit_once('/') {
            if entries.entry(parent.to_owned()).or_insert(Entry::Directory) != &Entry::Directory {
                return Err(invalid(
                    "delivery side contains a file where a directory is required",
                ));
            }
            path = parent;
        }
    }
    Ok(entries)
}

fn write_tree<'a>(
    destination: &ConfinedDir,
    entries: &Tree,
    source: impl Fn(&str) -> &'a ConfinedDir,
) -> AgentResult<()> {
    for (path, entry) in entries {
        match entry {
            Entry::Directory => with_parent(destination, path, |parent, name| {
                parent
                    .create_child_dir(name)
                    .map_err(|error| io_error("create delivery directory", error))
            })?,
            Entry::File {
                bytes,
                sha256,
                executable,
            } => {
                let content = with_parent(source(path), path, |parent, name| {
                    let mut file = parent
                        .open_existing(name)
                        .map_err(|error| io_error("open delivery source", error))?;
                    let content = read_file(&mut file, *bytes)?;
                    if !parent
                        .named_entry_matches_file(name, &file)
                        .map_err(|error| io_error("delivery source identity", error))?
                        || content.len() as u64 != *bytes
                        || digest(&content) != *sha256
                    {
                        return Err(invalid("delivery source changed while exporting"));
                    }
                    Ok(content)
                })?;
                with_parent(destination, path, |parent, name| {
                    write_copy(parent, name, &content, *executable, false)
                })?;
            }
        }
    }
    for (path, entry) in entries.iter().rev() {
        if *entry == Entry::Directory {
            with_parent(destination, path, |parent, name| {
                parent
                    .open_child_dir(name)
                    .and_then(|directory| directory.sync_all())
                    .map_err(|error| io_error("sync delivery directory", error))
            })?;
        }
    }
    destination
        .sync_all()
        .map_err(|error| io_error("sync delivery side", error))
}

fn apply_changes(
    base: &Tree,
    changes: &[Change],
    limits: &TaskWorkspaceLimits,
) -> AgentResult<Tree> {
    if changes.len() > 2 * (limits.max_files + limits.max_directories) {
        return Err(invalid("delivery change count exceeds snapshot limits"));
    }
    let mut result = base.clone();
    let mut previous: Option<&str> = None;
    for change in changes {
        validate_relative_path(&change.path)?;
        if previous.is_some_and(|path| path >= change.path.as_str())
            || change.before == change.after
            || base.get(&change.path) != change.before.as_ref()
        {
            return Err(invalid("delivery changes do not match the sealed baseline"));
        }
        previous = Some(&change.path);
        if let Some(entry) = &change.after {
            result.insert(change.path.clone(), entry.clone());
        } else {
            result.remove(&change.path);
        }
    }
    let mut files = 0;
    let mut directories = 0;
    let mut bytes = 0u64;
    for (path, entry) in &result {
        if path
            .rsplit_once('/')
            .is_some_and(|(parent, _)| result.get(parent) != Some(&Entry::Directory))
        {
            return Err(invalid(
                "delivery reconstruction contains a missing parent directory",
            ));
        }
        let depth = path.bytes().filter(|&byte| byte == b'/').count();
        let directory_depth = depth + usize::from(*entry == Entry::Directory);
        if directory_depth > limits.max_depth {
            return Err(invalid(
                "delivery reconstruction exceeds the snapshot depth limit",
            ));
        }
        match entry {
            Entry::Directory => directories += 1,
            Entry::File { bytes: size, .. } => {
                files += 1;
                bytes = bytes.saturating_add(*size);
                if *size > limits.max_file_bytes {
                    return Err(invalid("delivery file exceeds the snapshot size limit"));
                }
            }
        }
    }
    if files > limits.max_files
        || directories > limits.max_directories
        || result.len() > limits.max_entries
        || bytes > limits.max_total_bytes
    {
        return Err(invalid(
            "delivery reconstruction exceeds the snapshot limits",
        ));
    }
    Ok(result)
}

fn json_bytes(value: &impl Serialize, limit: usize) -> AgentResult<Vec<u8>> {
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|error| io_error("serialize delivery evidence", error))?;
    if bytes.len() > limit {
        return Err(invalid("delivery manifest exceeds its size limit"));
    }
    Ok(bytes)
}

fn read_named(root: &ConfinedDir, name: &str, max: u64) -> AgentResult<Vec<u8>> {
    with_parent(root, name, |parent, name| {
        let mut file = parent
            .open_existing(name)
            .map_err(|error| io_error("open delivery evidence", error))?;
        let bytes = read_file(&mut file, max)?;
        if !parent
            .named_entry_matches_file(name, &file)
            .map_err(|error| io_error("delivery evidence identity", error))?
        {
            return Err(invalid("delivery evidence entry changed while reading"));
        }
        Ok(bytes)
    })
}

fn verify_contents(
    root: &ConfinedDir,
    baseline: &IsolationManifest,
) -> AgentResult<VerifiedDelivery> {
    let manifest_bytes = read_named(root, DELIVERY_MANIFEST, HARD_MANIFEST_BYTES as u64)?;
    let delivery: Delivery = serde_json::from_slice(&manifest_bytes)
        .map_err(|error| io_error("parse delivery manifest", error))?;
    let binding = &baseline.binding;
    if delivery.schema_version != VERSION
        || delivery.task_id != binding.task_id
        || delivery.snapshot_digest != binding.snapshot_digest
        || delivery.source_paths != binding.source_paths
    {
        return Err(invalid("delivery belongs to a different sealed baseline"));
    }
    let result = apply_changes(
        &tree(&baseline.entries),
        &delivery.changes,
        &baseline.limits,
    )?;
    for (name, expected) in [
        ("before", side(&delivery.changes, |change| &change.before)?),
        ("after", side(&delivery.changes, |change| &change.after)?),
    ] {
        let directory = root
            .open_child_dir(OsStr::new(name))
            .map_err(|error| io_error("open delivery side", error))?;
        let actual = read_tree(&directory, &baseline.limits)?;
        if !actual.excluded.is_empty() || tree(&actual.entries) != expected {
            return Err(invalid(format!(
                "delivery {name} bytes or entry coverage differ from the manifest"
            )));
        }
    }
    let resulting_tree_sha256 = tree_digest(&result)?;
    if resulting_tree_sha256 != delivery.resulting_tree_sha256 {
        return Err(invalid(
            "delivery reconstruction does not match the resulting tree digest",
        ));
    }
    let receipt = TaskDeliveryVerification {
        schema_version: VERSION,
        task_id: binding.task_id,
        snapshot_digest: binding.snapshot_digest.clone(),
        delivery_sha256: digest(&manifest_bytes),
        resulting_tree_sha256,
        changed_entries: delivery.changes.len(),
    };
    Ok(VerifiedDelivery {
        receipt,
        result,
        changes: delivery.changes,
    })
}

fn baseline(binding: &TaskWorkspaceBinding) -> AgentResult<IsolationManifest> {
    let baseline = verify(&binding.directory)?;
    if baseline.binding != *binding {
        return Err(invalid("task binding changed before delivery"));
    }
    Ok(baseline)
}

fn delivery_root_path(
    binding: &TaskWorkspaceBinding,
    path: &Path,
) -> AgentResult<std::path::PathBuf> {
    if !path.is_absolute() {
        return Err(invalid("delivery directory must be absolute"));
    }
    let path = future_root(path)?;
    if !disjoint(&path, &binding.source_root) || !disjoint(&path, &binding.directory) {
        return Err(invalid(
            "delivery directory must be outside the source project and task allocation",
        ));
    }
    Ok(path)
}

fn export(binding: &TaskWorkspaceBinding, path: &Path) -> AgentResult<TaskDeliveryVerification> {
    let path = delivery_root_path(binding, path)?;
    let baseline = baseline(binding)?;
    let lease = claim_verified_task(&baseline)?;
    let workspace = &lease._directories[1];
    let snapshot = &lease._directories[3];
    let captured = read_tree(workspace, &baseline.limits)?;
    let before = tree(&baseline.entries);
    let after = tree(&captured.entries);
    let changes = changes(&before, &after);
    for path in before.keys().chain(after.keys()) {
        validate_relative_path(path)?;
    }
    let delivery = Delivery {
        schema_version: VERSION,
        task_id: binding.task_id,
        snapshot_digest: binding.snapshot_digest.clone(),
        source_paths: binding.source_paths.clone(),
        resulting_tree_sha256: tree_digest(&after)?,
        changes,
    };
    let manifest_bytes = json_bytes(&delivery, HARD_MANIFEST_BYTES)?;
    let parent = path
        .parent()
        .ok_or_else(|| invalid("delivery directory needs a parent"))?;
    let parent =
        ConfinedDir::open_root(parent).map_err(|error| io_error("pin delivery parent", error))?;
    let name = path
        .file_name()
        .ok_or_else(|| invalid("delivery directory needs a name"))?;
    parent
        .create_child_dir(name)
        .map_err(|error| io_error("create new delivery directory", error))?;
    let output = parent
        .open_child_dir(name)
        .map_err(|error| io_error("pin new delivery directory", error))?;
    for (name, source, entries) in [
        (
            "before",
            snapshot,
            side(&delivery.changes, |change| &change.before)?,
        ),
        (
            "after",
            workspace,
            side(&delivery.changes, |change| &change.after)?,
        ),
    ] {
        let name = OsStr::new(name);
        output
            .create_child_dir(name)
            .map_err(|error| io_error("create delivery side", error))?;
        let directory = output
            .open_child_dir(name)
            .map_err(|error| io_error("pin delivery side", error))?;
        write_tree(&directory, &entries, |_| source)?;
    }
    if read_tree(workspace, &baseline.limits)? != captured {
        return Err(invalid(
            "working tree changed during export; partial delivery retained",
        ));
    }
    let sealed = read_tree(snapshot, &baseline.limits)?;
    if !sealed.excluded.is_empty() || tree(&sealed.entries) != before {
        return Err(invalid(
            "sealed baseline changed during export; partial delivery retained",
        ));
    }
    lease.validate_binding()?;
    write_copy(
        &output,
        OsStr::new(DELIVERY_MANIFEST),
        &manifest_bytes,
        false,
        false,
    )?;
    let receipt = verify_contents(&output, &baseline)?.receipt;
    if names(&output, 4)? != ["after", "before", DELIVERY_MANIFEST]
        || !parent
            .named_entry_matches_dir(name, &output)
            .map_err(|error| io_error("delivery directory identity", error))?
    {
        return Err(invalid("delivery destination changed before readiness"));
    }
    write_copy(
        &output,
        OsStr::new(VERIFICATION),
        &json_bytes(&receipt, 8192)?,
        false,
        false,
    )?;
    output
        .sync_all()
        .and_then(|_| parent.sync_all())
        .map_err(|error| io_error("sync delivery receipt", error))?;
    Ok(receipt)
}

fn open_verified_delivery(
    path: &Path,
    baseline: &IsolationManifest,
) -> AgentResult<(ConfinedDir, VerifiedDelivery)> {
    let root = ConfinedDir::open_root(&existing_root(path)?)
        .map_err(|error| io_error("pin existing delivery", error))?;
    if names(&root, 5)? != ["after", "before", DELIVERY_MANIFEST, VERIFICATION] {
        return Err(invalid(
            "delivery directory is incomplete or contains unexpected entries",
        ));
    }
    let stored: TaskDeliveryVerification =
        serde_json::from_slice(&read_named(&root, VERIFICATION, 8192)?)
            .map_err(|error| io_error("parse delivery receipt", error))?;
    let actual = verify_contents(&root, baseline)?;
    if stored != actual.receipt {
        return Err(invalid(
            "delivery receipt differs from independent verification",
        ));
    }
    Ok((root, actual))
}

fn check_candidate(
    root: &ConfinedDir,
    identity: &str,
    limits: &TaskWorkspaceLimits,
    expected: &str,
) -> AgentResult<()> {
    if root
        .entry_identity()
        .map_err(|error| io_error("candidate identity", error))?
        != identity
        || tree_digest(&tree(&read_tree(root, limits)?.entries))? != expected
    {
        return Err(invalid(
            "acceptance candidate differs from the verified delivery tree",
        ));
    }
    let current = ConfinedDir::open_root(root.display())
        .map_err(|error| io_error("reopen validation candidate", error))?;
    if current
        .entry_identity()
        .map_err(|error| io_error("recheck candidate identity", error))?
        != identity
    {
        return Err(invalid(
            "acceptance candidate root changed during verification",
        ));
    }
    Ok(())
}

fn reconstruct(
    binding: &TaskWorkspaceBinding,
    path: &Path,
    destination: &Path,
) -> AgentResult<TaskDeliveryCandidate> {
    let path = delivery_root_path(binding, path)?;
    let destination = delivery_root_path(binding, destination)?;
    if !disjoint(&path, &destination) {
        return Err(invalid(
            "acceptance candidate must be separate from its delivery",
        ));
    }
    let baseline = baseline(binding)?;
    let (bundle, verified) = open_verified_delivery(&path, &baseline)?;
    let task = ConfinedDir::open_root(&binding.directory)
        .map_err(|error| io_error("pin delivery baseline allocation", error))?;
    let snapshot = task
        .open_child_dir(OsStr::new("snapshot"))
        .map_err(|error| io_error("pin delivery baseline tree", error))?;
    if snapshot
        .entry_identity()
        .map_err(|error| io_error("delivery snapshot identity", error))?
        != baseline.snapshot_identity
    {
        return Err(invalid(
            "delivery baseline directory changed before reconstruction",
        ));
    }
    let after = bundle
        .open_child_dir(OsStr::new("after"))
        .map_err(|error| io_error("pin verified changed files", error))?;
    let changed: BTreeSet<_> = verified
        .changes
        .iter()
        .filter(|change| change.after.is_some())
        .map(|change| change.path.as_str())
        .collect();
    for path in verified.result.keys() {
        validate_relative_path(path)?;
    }
    let parent = destination
        .parent()
        .ok_or_else(|| invalid("candidate needs a parent directory"))?;
    let parent =
        ConfinedDir::open_root(parent).map_err(|error| io_error("pin candidate parent", error))?;
    let name = destination
        .file_name()
        .ok_or_else(|| invalid("candidate needs a directory name"))?;
    parent
        .create_child_dir(name)
        .map_err(|error| io_error("create new validation candidate", error))?;
    let output = parent
        .open_child_dir(name)
        .map_err(|error| io_error("pin new validation candidate", error))?;
    write_tree(&output, &verified.result, |path| {
        if changed.contains(path) {
            &after
        } else {
            &snapshot
        }
    })?;
    let identity = output
        .entry_identity()
        .map_err(|error| io_error("new candidate identity", error))?;
    check_candidate(
        &output,
        &identity,
        &baseline.limits,
        &verified.receipt.resulting_tree_sha256,
    )?;
    Ok(TaskDeliveryCandidate {
        root: destination,
        identity,
        limits: baseline.limits,
        receipt: verified.receipt,
    })
}

impl Workspace {
    pub async fn export_task_delivery(
        binding: TaskWorkspaceBinding,
        path: &Path,
    ) -> AgentResult<TaskDeliveryVerification> {
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || export(&binding, &path))
            .await
            .map_err(|error| io_error("delivery export worker", error))?
    }

    pub async fn verify_task_delivery(
        binding: TaskWorkspaceBinding,
        path: &Path,
    ) -> AgentResult<TaskDeliveryVerification> {
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || {
            let path = delivery_root_path(&binding, &path)?;
            let baseline = baseline(&binding)?;
            Ok(open_verified_delivery(&path, &baseline)?.1.receipt)
        })
        .await
        .map_err(|error| io_error("delivery verification worker", error))?
    }

    pub async fn reconstruct_task_delivery(
        binding: TaskWorkspaceBinding,
        path: &Path,
        destination: &Path,
    ) -> AgentResult<TaskDeliveryCandidate> {
        let path = path.to_owned();
        let destination = destination.to_owned();
        tokio::task::spawn_blocking(move || reconstruct(&binding, &path, &destination))
            .await
            .map_err(|error| io_error("delivery reconstruction worker", error))?
    }
}
