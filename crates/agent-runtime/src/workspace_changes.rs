//! Optional host observations between committed task turns. A change can
//! suggest where to look. It never confers file coverage, freshness or rights.

use crate::RuntimeServices;
use agent_contracts::{
    AgentError, AgentResult, CancellationToken, ContentDigest, ModelMessage, TaskId, ToolCall,
    path_exactly_in_directive,
};
use agent_core::ApprovalVerdict;
use agent_workspace::watch::{MAX_DIRECTORIES, MAX_FILES, Unavailable, valid_directory};
use futures_util::FutureExt;
use serde::{Deserialize, Serialize};
use std::{
    panic::AssertUnwindSafe,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Semaphore;

#[cfg(test)]
mod tests;

const MAX_VISIBLE: usize = 4;
const MAX_NOTE_BYTES: usize = 1280;
const PER_DIRECTORY: Duration = Duration::from_millis(200);

fn scope_identity(scope: &str) -> ContentDigest {
    ContentDigest::sha256_bytes(format!("workspace-scope/v1\0{scope}").as_bytes())
}

#[derive(Clone)]
pub(crate) struct Watch {
    directories: Vec<String>,
    // A cancelled blocking IO operation can outlive its async owner. Keep
    // its permit with the job so timeouts cannot create a worker backlog.
    worker: Arc<Semaphore>,
}

impl Watch {
    pub(crate) fn new(mut directories: Vec<String>) -> AgentResult<Self> {
        directories.sort();
        if !(1..=MAX_DIRECTORIES).contains(&directories.len())
            || !directories.iter().all(|d| valid_directory(d))
            || directories
                .iter()
                .enumerate()
                .any(|(n, d)| directories[..n].iter().any(|v| v.eq_ignore_ascii_case(d)))
        {
            return Err(AgentError::InvalidRequest(
                "workspace changes require 1 to 4 distinct, safe, relative directories".into(),
            ));
        }
        Ok(Self {
            directories,
            worker: Arc::new(Semaphore::new(1)),
        })
    }

    async fn blocking<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> Result<T, Unavailable> + Send + 'static,
    ) -> Result<T, Unavailable> {
        let permit = self
            .worker
            .clone()
            .try_acquire_owned()
            .map_err(|_| Unavailable::Unreadable)?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            job()
        })
        .await
        .map_err(|_| Unavailable::Unreadable)?
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Folder {
    // Domain-separated workspace + configured directory identity. There
    // are no recoverable paths, file texts or permissions in the cursor.
    identity: ContentDigest,
    #[serde(default)]
    scope: Option<ContentDigest>,
    files: Vec<(ContentDigest, ContentDigest)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceBaseline {
    task: TaskId,
    observed_ms: u64,
    folders: Vec<Folder>,
}

impl WorkspaceBaseline {
    pub(crate) fn validate(&self, task: Option<TaskId>) -> Result<(), String> {
        if self.task.0.is_nil()
            || task.is_some_and(|t| t != self.task)
            || self.observed_ms == 0
            || !(1..=MAX_DIRECTORIES).contains(&self.folders.len())
            || self.folders.iter().enumerate().any(|(i, f)| {
                self.folders[..i].iter().any(|prev| {
                    (prev.scope.is_some() && prev.scope == f.scope)
                        || (prev.scope.is_none() && prev.identity == f.identity)
                }) || f.files.len() > MAX_FILES
                    || f.files
                        .iter()
                        .enumerate()
                        .any(|(j, (name, _))| f.files[..j].iter().any(|(v, _)| v == name))
            })
        {
            return Err("invalid workspace observation cursor".into());
        }
        Ok(())
    }
}

pub(crate) struct Observation {
    pub(crate) next: Option<Box<WorkspaceBaseline>>,
    round: usize,
    text: String,
}

impl Observation {
    pub(crate) fn for_round(&self, round: usize) -> bool {
        self.round == round
    }
    pub(crate) fn message(&self, round: usize) -> Option<ModelMessage> {
        if !self.for_round(round) {
            return None;
        }
        let mut message = ModelMessage::user(self.text.clone());
        message.name = Some("workspace_changes".into());
        Some(message)
    }
}

struct Sample {
    identity: ContentDigest,
    files: Vec<(String, ContentDigest)>,
}

async fn authorize(
    services: &RuntimeServices,
    tool: &str,
    path: &str,
    cancel: &CancellationToken,
) -> bool {
    if cancel.is_cancelled() {
        return false;
    }
    let Some(spec) = services.watch_read_spec(tool) else {
        return false;
    };
    let call = ToolCall {
        id: format!(
            "workspace-observation-{}",
            agent_contracts::OperationId::new()
        ),
        name: tool.into(),
        arguments: serde_json::json!({"path":path}),
    };
    matches!(
        services.core_port().authorize(&call, &spec, cancel).await,
        ApprovalVerdict::Allowed
    ) && !cancel.is_cancelled()
}

async fn sample(
    services: &RuntimeServices,
    watch: &Watch,
    path: &str,
    cancel: &CancellationToken,
) -> Result<Sample, Unavailable> {
    let workspace = services.watch_workspace().ok_or(Unavailable::Unreadable)?;
    if !authorize(services, "fs.list", path, cancel).await {
        return Err(Unavailable::Unreadable);
    }
    let owner = workspace.clone();
    let scope = path.to_owned();
    let listing = watch.blocking(move || owner.watch_listing(&scope)).await?;
    for file in listing.paths() {
        if !authorize(services, "fs.read", &file, cancel).await {
            return Err(Unavailable::Unreadable);
        }
    }
    if cancel.is_cancelled() {
        return Err(Unavailable::Unreadable);
    }
    let identity = ContentDigest::sha256_bytes(
        format!("workspace-directory/v1\0{}\0{path}", listing.root()).as_bytes(),
    );
    let files = watch
        .blocking(move || listing.fingerprints(&workspace))
        .await?;
    Ok(Sample { identity, files })
}

/// Optional observations use the existing cancellation/generation-fenced
/// revalidation lane. A failure here must not short-circuit mandatory checks.
#[cfg(test)]
pub(crate) async fn observe(
    services: &RuntimeServices,
    task: TaskId,
    round: usize,
    previous: Option<&WorkspaceBaseline>,
    directive: &str,
    cancel: &CancellationToken,
) -> Observation {
    observe_with_pair(services, task, round, previous, directive, false, cancel).await
}

pub(crate) async fn observe_with_pair(
    services: &RuntimeServices,
    task: TaskId,
    round: usize,
    previous: Option<&WorkspaceBaseline>,
    directive: &str,
    paired_reply: bool,
    cancel: &CancellationToken,
) -> Observation {
    let mut samples = Vec::new();
    let mut unavailable = 0;
    if let Some(watch) = services.workspace_watch.as_ref() {
        for dir in &watch.directories {
            if services.isolated_task_id().is_some_and(|id| id != task) || cancel.is_cancelled() {
                unavailable += 1;
                continue;
            }
            let checked = tokio::time::timeout(
                PER_DIRECTORY,
                AssertUnwindSafe(sample(services, watch, dir, cancel)).catch_unwind(),
            )
            .await;
            match checked {
                Ok(Ok(Ok(result))) => samples.push((dir.as_str(), result)),
                _ => unavailable += 1,
            }
        }
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default();
    project_with_pair(
        task,
        round,
        previous,
        directive,
        samples,
        unavailable,
        paired_reply,
        now,
    )
}

#[cfg(test)]
fn project(
    task: TaskId,
    round: usize,
    previous: Option<&WorkspaceBaseline>,
    directive: &str,
    samples: Vec<(&str, Sample)>,
    unavailable: usize,
    now: u64,
) -> Observation {
    project_with_pair(
        task,
        round,
        previous,
        directive,
        samples,
        unavailable,
        false,
        now,
    )
}

#[allow(clippy::too_many_arguments)]
fn project_with_pair(
    task: TaskId,
    round: usize,
    previous: Option<&WorkspaceBaseline>,
    directive: &str,
    samples: Vec<(&str, Sample)>,
    unavailable: usize,
    paired_reply: bool,
    now: u64,
) -> Observation {
    let earlier = previous
        .filter(|v| v.validate(Some(task)).is_ok() && v.observed_ms <= now)
        .filter(|v| v.folders.iter().all(|folder| folder.scope.is_some()));
    let mut folders = earlier.map(|v| v.folders.clone()).unwrap_or_default();
    let mut compared = Vec::new();
    let mut changes = Vec::new();
    let mut unchanged = 0usize;
    let mut removed = 0usize;
    let mut initial = 0;
    let sampled = !samples.is_empty();
    for (directory, sample) in samples {
        let start = changes.len();
        let scope_id = scope_identity(directory);
        let old = earlier.and_then(|v| {
            v.folders.iter().find(|f| {
                f.scope == Some(scope_id) || (f.scope.is_none() && f.identity == sample.identity)
            })
        });
        let comparable = old.filter(|f| f.identity == sample.identity);
        let mut files = Vec::with_capacity(sample.files.len());
        for (path, revision) in sample.files {
            let key = ContentDigest::sha256_bytes(path.as_bytes());
            files.push((key, revision));
            let Some(before) = comparable else { continue };
            let change = match before.files.iter().find(|v| v.0 == key) {
                Some(v) if v.1 == revision => {
                    unchanged += 1;
                    continue;
                }
                Some(_) => "modified",
                None => "added",
            };
            changes.push((
                usize::from(!path_exactly_in_directive(directive, &path)),
                path,
                change,
            ));
        }
        // Give each directory a first row before filling the remaining
        // slots. Explicit mentions keep priority across all directories.
        let local = &mut changes[start..];
        local.sort();
        for (index, (rank, _, _)) in local.iter_mut().enumerate() {
            if *rank > 0 {
                *rank = index + 1;
            }
        }
        if let Some(before) = comparable {
            compared.push(directory);
            // No current file permission can be assumed for vanished names.
            removed += before
                .files
                .iter()
                .filter(|prior| !files.iter().any(|v| v.0 == prior.0))
                .count();
        } else {
            initial += 1;
        }
        folders.retain(|f| {
            f.scope != Some(scope_id) && !(f.scope.is_none() && f.identity == sample.identity)
        });
        folders.push(Folder {
            identity: sample.identity,
            scope: Some(scope_id),
            files,
        });
    }
    changes.sort();
    let coverage = if compared.is_empty() {
        if earlier.is_some() && (sampled || initial > 0) {
            "partial"
        } else if unavailable > 0 {
            "unavailable"
        } else {
            "no_baseline"
        }
    } else if unavailable > 0 || initial > 0 {
        "partial"
    } else {
        "compared"
    };
    let mut notice = serde_json::json!({
        "source":"host.workspace_changes/v1","scope":"eligible immediate files",
        "coverage":coverage,"sample_ms":now,
    });
    if paired_reply {
        notice["prior_reply_status"] = "committed_reply_available".into();
    }
    if unavailable > 0 {
        notice["unavailable_dirs"] = unavailable.into();
    }
    if initial > 0 {
        notice["uncompared_dirs"] = initial.into();
    }
    if !compared.is_empty() {
        notice["directories"] = serde_json::json!(compared);
        notice["since_ms"] = earlier
            .expect("comparison has a baseline")
            .observed_ms
            .into();
        notice["unchanged"] = unchanged.into();
        if removed > 0 {
            notice["no_longer_listed"] = removed.into();
        }
        let mut visible = Vec::new();
        let mut room = MAX_NOTE_BYTES.saturating_sub(notice.to_string().len() + 64);
        for (_, path, change) in &changes {
            if visible.len() >= MAX_VISIBLE {
                break;
            }
            let item = serde_json::json!({"path":path,"change":change});
            let size = item.to_string().len() + 1;
            if size <= room {
                room -= size;
                visible.push(item);
            }
        }
        if changes.len() > visible.len() {
            notice["omitted_changes"] = (changes.len() - visible.len()).into();
        }
        notice["changes"] = visible.into();
    }
    let next = (!folders.is_empty() && now > 0).then(|| {
        Box::new(WorkspaceBaseline {
            task,
            observed_ms: now,
            folders,
        })
    });
    let text = notice.to_string();
    debug_assert!(text.len() <= MAX_NOTE_BYTES);
    Observation { next, round, text }
}
