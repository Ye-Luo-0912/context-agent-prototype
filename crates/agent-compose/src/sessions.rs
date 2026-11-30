//! Operator-owned names for independent RuntimeActor stores. This is a locator,
//! not a second task catalog: the verified checkpoint owns the conversation.
use std::path::{Path, PathBuf};

use agent_contracts::{ContentDigest, RunId, TaskId};
use agent_runtime::{CheckpointStore, RuntimeCheckpoint};
use agent_workspace::{
    TaskWorkspaceBinding, TaskWorkspaceScope, Workspace, valid_project_session_name as valid_name,
};
use anyhow::{Context, bail};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};

mod history;
pub mod review;
pub use history::{Gap as SessionHistoryGap, GapKind as SessionHistoryGapKind};

const SESSION_SEARCH_PAGE: usize = 8;
const ISOLATION_POOL: &str = "isolated";
const ISOLATED_MODE: &str = "isolated-mode";

/// The operator-owned session root shared by the local CLI and platform host.
pub fn default_session_home() -> anyhow::Result<PathBuf> {
    #[cfg(windows)]
    let variable = "LOCALAPPDATA";
    #[cfg(not(windows))]
    let variable = "HOME";
    let home = PathBuf::from(
        std::env::var_os(variable)
            .with_context(|| format!("missing {variable} for the default session root"))?,
    );
    if !home.is_absolute()
        || home
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        bail!("{variable} must be an absolute operator-owned directory");
    }
    Ok(home.join(".focus-agent-sessions"))
}

pub fn project_storage_key(canonical_project: &Path) -> ContentDigest {
    ContentDigest::sha256_bytes(canonical_project.as_os_str().as_encoded_bytes())
}

#[derive(Debug, Clone)]
pub struct NamedSession {
    name: String,
    project: PathBuf,
    state_dir: PathBuf,
}

enum WorkspacePlan {
    Shared,
    AllocateIsolated(TaskWorkspaceScope),
    OpenIsolated(Box<TaskWorkspaceBinding>),
}

/// A verified startup choice. The named-session lock must cover planning,
/// opening and serving. The isolated workspace manifest owns its identity.
pub struct SessionPlan<'a> {
    session: &'a NamedSession,
    storage: WorkspacePlan,
    pub checkpoint: Option<RuntimeCheckpoint>,
}

impl SessionPlan<'_> {
    pub fn isolated(&self) -> bool {
        !matches!(self.storage, WorkspacePlan::Shared)
    }

    pub fn binding(&self) -> Option<&TaskWorkspaceBinding> {
        match &self.storage {
            WorkspacePlan::OpenIsolated(binding) => Some(binding),
            _ => None,
        }
    }

    pub fn source_paths(&self) -> &[String] {
        match &self.storage {
            WorkspacePlan::Shared => &[],
            WorkspacePlan::AllocateIsolated(scope) => scope.paths(),
            WorkspacePlan::OpenIsolated(binding) => &binding.source_paths,
        }
    }

    pub fn has_autonomous_budget(&self) -> bool {
        self.checkpoint.as_ref().is_some_and(|checkpoint| {
            checkpoint
                .tasks
                .tasks
                .iter()
                .any(|task| task.resume.autonomous_budget.is_some())
        })
    }

    pub async fn open_workspace(&self) -> anyhow::Result<Workspace> {
        let session = self.session;
        match &self.storage {
            WorkspacePlan::Shared => Ok(Workspace::open_with_state_dir(
                &session.project,
                &session.state_dir,
            )
            .await?
            .with_named_project_memory(&session.name)?),
            WorkspacePlan::AllocateIsolated(scope) => {
                // Record the storage mode outside the pool. An interrupted
                // allocation or a lost pool cannot reopen the source as shared.
                tokio::fs::create_dir(session.state_dir.join(ISOLATED_MODE))
                    .await
                    .context("record new isolated session mode")?;
                Ok(Workspace::prepare_scoped_task_isolation(
                    &session.project,
                    &session.state_dir.join(ISOLATION_POOL),
                    TaskId::new(),
                    Default::default(),
                    scope.clone(),
                )
                .await?)
            }
            WorkspacePlan::OpenIsolated(binding) => {
                let workspace = Workspace::open_task_isolation(&binding.directory).await?;
                if workspace.task_binding() != Some(binding.as_ref()) {
                    bail!("isolated workspace binding changed between inspection and opening");
                }
                Ok(workspace)
            }
        }
    }
}

#[derive(Debug, serde::Serialize)]
pub struct SessionSearchPage {
    pub matches: Vec<SessionMatch>,
    /// Names whose saved content could not be verified in this scan.
    pub unavailable: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub history_incomplete: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub coverage: Vec<SessionHistoryCoverage>,
    pub complete: bool,
    pub scanned: usize,
    pub next_after: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SessionHistoryCoverage {
    pub session: String,
    pub runs_scanned: usize,
    pub bytes: u64,
    pub source_bytes: u64,
    pub index_bytes: u64,
    pub reused_chunks: usize,
    pub indexed_chunks: usize,
    pub complete: bool,
    pub pending: bool,
    pub catalog_incomplete: bool,
    pub catalog_changed: bool,
    pub gaps: Vec<SessionHistoryGap>,
    pub gaps_omitted: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchCursor {
    // No filesystem path or user content is carried by a cursor.
    scope: ContentDigest,
    incomplete: bool,
    position: Option<history::Position>,
}

impl SearchCursor {
    const MAX_BYTES: usize = 4096;

    fn decode(raw: &str, scope: ContentDigest) -> anyhow::Result<(&str, Self)> {
        if raw.len() > Self::MAX_BYTES {
            bail!("session search cursor exceeds its size limit");
        }
        let Some((name, opaque)) = raw.split_once('|') else {
            if !valid_name(raw) {
                bail!("invalid session name cursor");
            }
            return Ok((
                raw,
                Self {
                    scope,
                    incomplete: false,
                    position: None,
                },
            ));
        };
        let Some((run, payload)) = opaque.split_once('@') else {
            bail!("invalid session history cursor");
        };
        let payload = payload
            .strip_prefix("1.")
            .context("unsupported session cursor version")?;
        let (checksum, encoded) = payload
            .split_once('.')
            .context("invalid session cursor integrity")?;
        let bytes = URL_SAFE_NO_PAD.decode(encoded)?;
        let cursor: Self = serde_json::from_slice(&bytes)?;
        let run_matches = cursor
            .position
            .as_ref()
            .map_or(run == "-", |p| run.parse::<RunId>().ok() == Some(p.run));
        if !valid_name(name)
            || scope != cursor.scope
            || checksum != cursor.checksum(name, &bytes).to_string()
            || !run_matches
        {
            bail!("session search cursor does not match its project, query or position");
        }
        Ok((name, cursor))
    }

    fn checksum(&self, name: &str, bytes: &[u8]) -> ContentDigest {
        let mut data = format!("session-search-v1/{name}/").into_bytes();
        data.extend_from_slice(bytes);
        ContentDigest::sha256_bytes(&data)
    }

    fn encode(&self, name: &str) -> anyhow::Result<String> {
        let run = self
            .position
            .as_ref()
            .map_or_else(|| "-".into(), |p| p.run.to_string());
        let bytes = serde_json::to_vec(self)?;
        let checksum = self.checksum(name, &bytes);
        Ok(format!(
            "{name}|{run}@1.{checksum}.{}",
            URL_SAFE_NO_PAD.encode(bytes)
        ))
    }
}

#[derive(Debug, serde::Serialize)]
pub struct SessionMatch {
    pub session: String,
    pub name_match: bool,
    pub tasks: Vec<SessionTaskMatch>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<SessionMessageMatch>,
}

#[derive(Debug, serde::Serialize)]
pub struct SessionMessageMatch {
    pub run_id: agent_contracts::RunId,
    pub sequence: u64,
    pub role: &'static str,
}

#[derive(Debug, serde::Serialize)]
pub struct SessionTaskMatch {
    pub task_id: agent_contracts::TaskId,
    pub goal: String,
    pub matched_retained_instruction: bool,
}

fn reparse(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

async fn verified_dir(path: &Path, create: bool) -> anyhow::Result<()> {
    if create {
        match tokio::fs::create_dir(path).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    let metadata = tokio::fs::symlink_metadata(path).await?;
    if !metadata.is_dir() || reparse(&metadata) {
        bail!(
            "session directory is not an ordinary directory: {}",
            path.display()
        );
    }
    Ok(())
}

async fn directory_exists(path: &Path) -> anyhow::Result<bool> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(metadata) if metadata.is_dir() && !reparse(&metadata) => Ok(true),
        Ok(_) => bail!(
            "session directory is not an ordinary directory: {}",
            path.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

async fn project_dir(
    workspace: &Path,
    home: &Path,
    create: bool,
) -> anyhow::Result<(PathBuf, PathBuf)> {
    if !home.is_absolute()
        || home
            .components()
            .any(|p| p == std::path::Component::ParentDir)
    {
        bail!("session home must be absolute and cannot contain '..'");
    }
    let project = tokio::fs::canonicalize(workspace).await?;
    // Resolve the operator-selected existing parent first; never create
    // directories in the workspace and then discover the root was wrong.
    let home = if directory_exists(home).await? {
        tokio::fs::canonicalize(home).await?
    } else {
        let parent =
            tokio::fs::canonicalize(home.parent().context("session home has no parent")?).await?;
        parent.join(
            home.file_name()
                .context("session home has no directory name")?,
        )
    };
    if home.starts_with(&project) {
        bail!("session home must be outside the workspace");
    }
    if create {
        verified_dir(&home, true).await?;
    }
    let key = project_storage_key(&project);
    let directory = home.join(key.to_string());
    if create {
        verified_dir(&directory, true).await?;
    } else {
        directory_exists(&directory).await?;
    }
    Ok((project, directory))
}

impl NamedSession {
    pub async fn open(project: &Path, home: &Path, name: &str) -> anyhow::Result<Self> {
        Self::locate(project, home, name, true).await
    }

    /// Resolve the name for a read-only startup check. An unused name does
    /// not create any directories, lock files or authority journals.
    pub async fn inspect(project: &Path, home: &Path, name: &str) -> anyhow::Result<Self> {
        Self::locate(project, home, name, false).await
    }

    async fn locate(project: &Path, home: &Path, name: &str, create: bool) -> anyhow::Result<Self> {
        if !valid_name(name) {
            bail!("session name must be 1–64 lowercase ASCII letters, digits or hyphens");
        }
        let (project, directory) = project_dir(project, home, create).await?;
        let state_dir = directory.join(name);
        if create {
            verified_dir(&state_dir, true).await?;
        } else {
            directory_exists(&state_dir).await?;
        }
        Ok(Self {
            name: name.to_owned(),
            project,
            state_dir,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    /// Offline, name-bound archive sweep. The lock covers both the checkpoint
    /// enumeration and deletion; an active Rolling store holds a shared lease.
    pub async fn reclaim_rolling_checkpoint_bodies(
        &self,
        scope: &TaskWorkspaceScope,
    ) -> anyhow::Result<(usize, agent_workspace::ContextCheckpointBodyGcReport)> {
        let session = self.acquire()?;
        let binding = self.isolation_binding(scope).await?;
        let state = binding
            .as_ref()
            .map_or(self.state_dir(), |bound| &bound.state_root);
        let gc = agent_workspace::ContextCheckpointBodyGc::acquire(state)?;
        let directory = state.join("checkpoints");
        verified_dir(&directory, false).await?;
        let store = CheckpointStore::new(&directory);
        // Scan all possible owners under the leases. The newest-first
        // display inventory has a row limit and cannot supply GC roots.
        let mut entries = tokio::fs::read_dir(&directory).await?;
        let mut protected = std::collections::BTreeSet::new();
        let mut checkpoints = 0;
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name();
            let artifact = name.to_string_lossy();
            if !agent_runtime::checkpoint::is_store_artifact_name(&artifact) {
                continue;
            }
            let metadata = tokio::fs::symlink_metadata(entry.path()).await?;
            if !metadata.is_file() || reparse(&metadata) {
                bail!("retained checkpoint is not an ordinary file");
            }
            let payload = store.load_verified(&artifact).await?;
            let checkpoint = agent_runtime::decode_checkpoint_bytes(&payload)?;
            verify_checkpoint_workspace(&checkpoint, binding.as_ref())?;
            protected.extend(context_baselines::rolling_checkpoint_body_digests(
                checkpoint.context,
            )?);
            checkpoints += 1;
        }
        if checkpoints == 0 {
            bail!("Rolling body collection requires a complete verified checkpoint inventory");
        }
        let report = tokio::task::spawn_blocking(move || {
            // A cancelled async caller can leave the blocking sweep running.
            // Keep the named-session lease as well as the body-store lease.
            let _session = session;
            gc.reclaim(&protected)
        })
        .await??;
        Ok((checkpoints, report))
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// Plan from storage facts before opening authority journals.
    pub async fn plan(&self, isolate_new: bool) -> anyhow::Result<SessionPlan<'_>> {
        self.plan_with_scope(isolate_new, TaskWorkspaceScope::default())
            .await
    }

    pub async fn plan_with_scope(
        &self,
        isolate_new: bool,
        scope: TaskWorkspaceScope,
    ) -> anyhow::Result<SessionPlan<'_>> {
        let (storage, checkpoint) = if let Some(binding) = self.isolation_binding(&scope).await? {
            let checkpoint = read_resume_checkpoint(&binding.state_root, Some(&binding)).await?;
            (WorkspacePlan::OpenIsolated(Box::new(binding)), checkpoint)
        } else {
            let checkpoint = read_resume_checkpoint(&self.state_dir, None).await?;
            if isolate_new && checkpoint.is_some() {
                bail!(
                    "the session already uses shared project files; choose a new name for isolation"
                );
            }
            let storage = if isolate_new {
                scope.validate_for_allocation()?;
                WorkspacePlan::AllocateIsolated(scope)
            } else {
                if !scope.paths().is_empty() {
                    bail!(
                        "isolation_sources requires a new --isolated session or an existing isolated session"
                    );
                }
                WorkspacePlan::Shared
            };
            (storage, checkpoint)
        };
        Ok(SessionPlan {
            session: self,
            storage,
            checkpoint,
        })
    }

    /// Resolve the sealed baseline without loading live task or checkpoint state.
    pub async fn isolation_binding(
        &self,
        scope: &TaskWorkspaceScope,
    ) -> anyhow::Result<Option<TaskWorkspaceBinding>> {
        let pool = self.state_dir.join(ISOLATION_POOL);
        let isolated = directory_exists(&self.state_dir.join(ISOLATED_MODE)).await?;
        let pool_exists = directory_exists(&pool).await?;
        if isolated && !pool_exists {
            bail!("isolated session workspace is missing; refusing to reopen the shared project");
        }
        if pool_exists {
            let mut allocations = tokio::fs::read_dir(&pool).await?;
            let entry = allocations
                .next_entry()
                .await?
                .context("isolated session allocation is incomplete; its workspace is missing")?;
            if allocations.next_entry().await?.is_some() {
                bail!("isolated session has multiple allocations; refusing an ambiguous restart");
            }
            let binding = Workspace::inspect_task_isolation(&entry.path())
                .await
                .context("verify isolated session workspace")?;
            if tokio::fs::canonicalize(&binding.source_root).await? != self.project {
                bail!("isolated session workspace belongs to another source project");
            }
            if !scope.paths().is_empty() && scope.paths() != binding.source_paths {
                bail!(
                    "isolated session already has a sealed source scope; choose a new session to change it"
                );
            }
            Ok(Some(binding))
        } else {
            Ok(None)
        }
    }

    /// Both the IPC host and stdin entry hold this OS lock for the full run.
    pub fn acquire(&self) -> anyhow::Result<std::fs::File> {
        let path = self.state_dir.join("session.lock");
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if reparse(&meta) || !meta.is_file() => bail!("invalid session lock file"),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        file.try_lock()
            .with_context(|| format!("session {} already has an owner", self.name))?;
        Ok(file)
    }

    /// Before accepting any user input, restore the current checkpoint or
    /// establish the durable empty checkpoint of a genuinely new session.
    pub async fn boot(
        &self,
        instance: &agent_runtime::RuntimeInstance,
        workspace: &Workspace,
        resume: Option<RuntimeCheckpoint>,
    ) -> anyhow::Result<()> {
        if let Some(checkpoint) = resume {
            instance
                .restore(checkpoint)
                .await
                .context("restore named session")?;
        } else {
            let checkpoint = instance.checkpoint_for_persistence().await?;
            verify_checkpoint_workspace(&checkpoint, workspace.task_binding())?;
            CheckpointStore::new(workspace.state_dir().join("checkpoints"))
                .write_runtime_checkpoint(&checkpoint)
                .await?;
        }
        instance.handle().enable_durable_turn_admission().await?;
        Ok(())
    }

    /// Discover actual named stores without opening a provider or an actor.
    pub async fn list(project: &Path, home: &Path) -> anyhow::Result<Vec<String>> {
        let (_, directory) = project_dir(project, home, false).await?;
        Self::list_in(&directory).await
    }

    async fn list_in(directory: &Path) -> anyhow::Result<Vec<String>> {
        let mut rows = match tokio::fs::read_dir(directory).await {
            Ok(rows) => rows,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut names = Vec::new();
        while let Some(entry) = rows.next_entry().await? {
            let Some(name) = entry
                .file_name()
                .into_string()
                .ok()
                .filter(|name| valid_name(name))
            else {
                continue;
            };
            let metadata = tokio::fs::symlink_metadata(entry.path()).await?;
            if reparse(&metadata) {
                bail!("named session path is not an ordinary directory: {name}");
            }
            if metadata.is_dir() {
                if names.len() == 1_024 {
                    bail!("session listing exceeds 1024 entries; no complete list can be returned");
                }
                names.push(name);
            }
        }
        names.sort_unstable();
        Ok(names)
    }

    /// Search verified task metadata and retained dialogue without starting a
    /// Runtime or provider. The history field reports incomplete coverage.
    pub async fn search(
        project: &Path,
        home: &Path,
        query: &str,
        after: Option<&str>,
    ) -> anyhow::Result<SessionSearchPage> {
        let query = query.trim();
        if query.is_empty() || query.len() > 256 || query.chars().any(char::is_control) {
            bail!("session search needs a non-empty bounded query");
        }
        let (project, directory) = project_dir(project, home, false).await?;
        let query = query.to_lowercase();
        let scope = ContentDigest::sha256_bytes(&serde_json::to_vec(&(
            directory.as_os_str().as_encoded_bytes(),
            &query,
        ))?);
        let resume = after
            .map(|raw| SearchCursor::decode(raw, scope))
            .transpose()?;
        let mut names = Self::list_in(&directory)
            .await?
            .into_iter()
            .filter(|name| {
                resume.as_ref().is_none_or(|(last, cursor)| {
                    if cursor.position.is_some() {
                        name.as_str() >= *last
                    } else {
                        name.as_str() > *last
                    }
                })
            })
            .peekable();
        let mut page = SessionSearchPage {
            matches: Vec::new(),
            unavailable: Vec::new(),
            history_incomplete: Vec::new(),
            coverage: Vec::new(),
            complete: false,
            scanned: 0,
            next_after: None,
        };
        let mut incomplete = resume.as_ref().is_some_and(|(_, cursor)| cursor.incomplete);
        if let Some((name, cursor)) = &resume
            && cursor.position.is_some()
            && names.peek().is_none_or(|first| first != name)
        {
            page.unavailable.push((*name).to_owned());
            incomplete = true;
        }
        let mut budget = history::Budget::new();
        let mut last = None;
        while page.scanned < SESSION_SEARCH_PAGE && !budget.exhausted() {
            let Some(name) = names.next() else { break };
            let session = Self {
                state_dir: directory.join(&name),
                name,
                project: project.clone(),
            };
            page.scanned += 1;
            let from = resume
                .as_ref()
                .filter(|(name, _)| *name == session.name)
                .and_then(|(_, cursor)| cursor.position.clone());
            let resumed_inside = from.is_some();
            let name_match = !resumed_inside && session.name.contains(&query);
            let mut messages = Vec::new();
            let mut next = None;
            let tasks = match session.resume_checkpoint().await {
                Ok(None) => Vec::new(),
                Ok(Some(checkpoint)) => {
                    let state_root = checkpoint
                        .run_metadata
                        .task_workspace_binding
                        .as_ref()
                        .map_or(session.state_dir.as_path(), |binding| {
                            binding.state_root.as_path()
                        });
                    match history::search(
                        state_root,
                        &query,
                        from,
                        budget,
                        checkpoint.run_metadata.run_id,
                        checkpoint.event_cover_seq,
                    )
                    .await
                    {
                        Ok(history) => {
                            budget.consume(&history);
                            let lost = history.incomplete();
                            if lost {
                                page.history_incomplete.push(session.name.clone());
                            }
                            page.coverage.push(SessionHistoryCoverage {
                                session: session.name.clone(),
                                runs_scanned: history.runs_scanned,
                                bytes: history.work_bytes(),
                                source_bytes: history.source_bytes(),
                                index_bytes: history.index_bytes(),
                                reused_chunks: history.reused_chunks(),
                                indexed_chunks: history.indexed_chunks(),
                                complete: !lost && history.next.is_none(),
                                pending: history.next.is_some(),
                                catalog_incomplete: history.catalog_incomplete,
                                catalog_changed: history.catalog_changed,
                                gaps: history.gaps,
                                gaps_omitted: history.gaps_omitted,
                            });
                            messages = history.matches;
                            next = history.next;
                        }
                        Err(_) => page.history_incomplete.push(session.name.clone()),
                    }
                    checkpoint
                        .tasks
                        .tasks
                        .into_iter()
                        .filter(|_| !resumed_inside)
                        .filter_map(|task| {
                            let instruction = task.turn_intent.to_lowercase().contains(&query);
                            (instruction || task.goal.to_lowercase().contains(&query)).then_some(
                                SessionTaskMatch {
                                    task_id: task.id,
                                    goal: task.goal,
                                    matched_retained_instruction: instruction,
                                },
                            )
                        })
                        .collect()
                }
                Err(_) => {
                    page.unavailable.push(session.name.clone());
                    Vec::new()
                }
            };
            if name_match || !tasks.is_empty() || !messages.is_empty() {
                page.matches.push(SessionMatch {
                    session: session.name.clone(),
                    name_match,
                    tasks,
                    messages,
                });
            }
            incomplete |= !page.unavailable.is_empty() || !page.history_incomplete.is_empty();
            if next.is_some() {
                page.next_after = Some(
                    SearchCursor {
                        scope,
                        incomplete,
                        position: next,
                    }
                    .encode(&session.name)?,
                );
                break;
            }
            last = Some(session.name);
        }
        if page.next_after.is_none()
            && names.peek().is_some()
            && let Some(name) = last.as_deref()
        {
            page.next_after = Some(
                SearchCursor {
                    scope,
                    incomplete,
                    position: None,
                }
                .encode(name)?,
            );
        }
        page.complete = page.next_after.is_none() && !incomplete;
        Ok(page)
    }

    /// Offline discovery reads verified stored state. Execution plans again
    /// under the named-session lock before accepting commands.
    async fn resume_checkpoint(&self) -> anyhow::Result<Option<RuntimeCheckpoint>> {
        Ok(self.plan(false).await?.checkpoint)
    }
}

fn verify_checkpoint_workspace(
    checkpoint: &RuntimeCheckpoint,
    binding: Option<&TaskWorkspaceBinding>,
) -> anyhow::Result<()> {
    if checkpoint.run_metadata.task_workspace_binding.as_deref() != binding {
        bail!("session checkpoint workspace binding does not match its verified storage");
    }
    Ok(())
}

async fn read_resume_checkpoint(
    state_dir: &Path,
    binding: Option<&TaskWorkspaceBinding>,
) -> anyhow::Result<Option<RuntimeCheckpoint>> {
    let directory = state_dir.join("checkpoints");
    if !directory_exists(&directory).await? {
        return no_checkpoint(state_dir).await;
    }
    let store = CheckpointStore::new(&directory);
    match store.load_latest_runtime_checkpoint(binding).await? {
        Some(checkpoint) => Ok(Some(checkpoint)),
        None => no_checkpoint(state_dir).await,
    }
}

async fn no_checkpoint(state_dir: &Path) -> anyhow::Result<Option<RuntimeCheckpoint>> {
    for dir in ["traces", "authority"] {
        let directory = state_dir.join(dir);
        match tokio::fs::symlink_metadata(&directory).await {
            Ok(metadata) if !metadata.is_dir() || reparse(&metadata) => {
                bail!("session history directory is not an ordinary directory");
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        }
        match tokio::fs::read_dir(directory).await {
            Ok(mut rows) => {
                while let Some(entry) = rows.next_entry().await? {
                    let metadata = tokio::fs::symlink_metadata(entry.path()).await?;
                    if reparse(&metadata) || metadata.is_file() && metadata.len() > 0 {
                        bail!(
                            "session has runtime history but no verified checkpoint; refusing to start a new conversation over it"
                        );
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(None)
}
