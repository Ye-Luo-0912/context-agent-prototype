//! Local, operator-owned acceptance receipts. A delivery result never
//! participates in Runtime/Core task completion.
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use agent_contracts::{AgentError, ContentDigest};
use agent_workspace::{TaskDeliveryVerification, TaskWorkspaceBinding, Workspace};
use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use tool_runtime::{DeliveryCheckRun, VerificationRecipe, run_delivery_check_with_resource_state};

const VERSION: u32 = 1;
const MAX_RECORD_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Missing,
    Stale,
    InProgress,
    Passed,
    Failed,
    TimedOut,
    Invalidated,
    Error,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema_version: u32,
    delivery: TaskDeliveryVerification,
    recipe_id: String,
    recipe_sha256: String,
    status: Status,
    started_at_ms: u64,
    finished_at_ms: Option<u64>,
    run: Option<DeliveryCheckRun>,
    detail: Option<String>,
}

impl Record {
    fn reject_empty_suite(&mut self) {
        if self.status == Status::Passed
            && self
                .run
                .as_ref()
                .and_then(|run| run.reported_test_counts(&self.recipe_id))
                .is_some_and(|counts| counts.executed == 0)
        {
            self.status = Status::Failed;
            self.detail = Some("The runner completed with zero executed tests.".into());
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct Report {
    status: Status,
    delivery: TaskDeliveryVerification,
    recipe_id: String,
    recipe_sha256: String,
    record: Option<Record>,
}

impl Report {
    pub(crate) fn passed(&self) -> bool {
        self.status == Status::Passed
    }
}

fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

fn recipe_digest(recipe: &VerificationRecipe) -> anyhow::Result<String> {
    Ok(ContentDigest::sha256_bytes(&serde_json::to_vec(recipe)?).to_string())
}

fn slot(home: &Path, recipe_id: &str) -> PathBuf {
    let key = ContentDigest::sha256_bytes(recipe_id.as_bytes());
    home.join(format!("delivery-acceptance-{key}.json"))
}

fn load(path: &Path, recipe_id: &str) -> anyhow::Result<Option<Record>> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        if metadata.file_attributes() & 0x400 != 0 {
            bail!("acceptance receipt cannot be a reparse point");
        }
    }
    if !metadata.is_file() || metadata.len() > MAX_RECORD_BYTES {
        bail!("invalid delivery acceptance receipt file");
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_RECORD_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        bail!("delivery acceptance receipt exceeds its size bound");
    }
    let mut record: Record =
        serde_json::from_slice(&bytes).context("decode local delivery acceptance receipt")?;
    if record.schema_version != VERSION
        || record.recipe_id != recipe_id
        || matches!(record.status, Status::Missing | Status::Stale)
        || record.status == Status::Passed
            && (record.finished_at_ms.is_none()
                || record.detail.is_some()
                || record
                    .run
                    .as_ref()
                    .is_none_or(|run| run.timed_out || run.exit_code != Some(0)))
    {
        bail!("delivery acceptance receipt does not match its slot or status");
    }
    record.reject_empty_suite();
    Ok(Some(record))
}

fn store(path: &Path, record: &Record) -> anyhow::Result<()> {
    let bytes = serde_json::to_vec_pretty(record)?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        bail!("delivery acceptance receipt exceeds its size bound");
    }
    let directory = path
        .parent()
        .context("delivery acceptance receipt needs a directory")?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(&bytes)?;
    temporary.as_file().sync_all()?;
    agent_storage::publish_synced_file(&temporary.into_temp_path(), path)?;
    Ok(())
}

fn report(
    delivery: TaskDeliveryVerification,
    recipe: &VerificationRecipe,
    recipe_sha256: String,
    record: Option<Record>,
) -> Report {
    let status = match &record {
        None => Status::Missing,
        Some(record) if record.delivery == delivery && record.recipe_sha256 == recipe_sha256 => {
            record.status
        }
        Some(_) => Status::Stale,
    };
    Report {
        status,
        delivery,
        recipe_id: recipe.id.clone(),
        recipe_sha256,
        record,
    }
}

pub(crate) async fn check(
    binding: TaskWorkspaceBinding,
    bundle: &Path,
    home: &Path,
    recipe: &VerificationRecipe,
) -> anyhow::Result<Report> {
    let delivery = Workspace::verify_task_delivery(binding, bundle).await?;
    let record = load(&slot(home, &recipe.id), &recipe.id)?;
    Ok(report(delivery, recipe, recipe_digest(recipe)?, record))
}

pub(crate) async fn validate(
    binding: TaskWorkspaceBinding,
    bundle: &Path,
    home: &Path,
    recipe: &VerificationRecipe,
) -> anyhow::Result<Report> {
    let recipe_sha256 = recipe_digest(recipe)?;
    let path = slot(home, &recipe.id);
    // Confirm the destination is an ordinary existing receipt, if any,
    // before replacing it with a new attempt.
    let _ = load(&path, &recipe.id)?;
    let scratch = AcceptanceScratch::create(home, recipe.resources.is_some())?;
    let candidate =
        Workspace::reconstruct_task_delivery(binding, bundle, &scratch.path().join("source"))
            .await?;
    let workspace =
        Workspace::open_with_state_dir(candidate.root(), scratch.path().join("state")).await?;
    candidate.verify_unchanged().await?;
    let delivery = candidate.receipt().clone();
    let mut record = Record {
        schema_version: VERSION,
        delivery: delivery.clone(),
        recipe_id: recipe.id.clone(),
        recipe_sha256: recipe_sha256.clone(),
        status: Status::InProgress,
        started_at_ms: timestamp(),
        finished_at_ms: None,
        run: None,
        detail: None,
    };
    // Supersede a previous PASS before dispatch so a crash leaves an
    // explicitly unresolved attempt instead of silently reusing old success.
    store(&path, &record)?;
    let mut retain_scratch = false;
    match run_delivery_check_with_resource_state(&workspace, recipe, home, scratch.resource_path())
        .await
    {
        Ok(run) => {
            record.status = match candidate.verify_unchanged().await {
                Err(error) => {
                    record.detail = Some(agent_contracts::bounded_text_chars(
                        &error.to_string(),
                        2048,
                    ));
                    Status::Invalidated
                }
                Ok(()) if run.timed_out => Status::TimedOut,
                Ok(()) if run.exit_code == Some(0) => Status::Passed,
                Ok(()) => Status::Failed,
            };
            record.run = Some(run);
            record.reject_empty_suite();
        }
        Err(error) => {
            record.status = Status::Error;
            let mut detail = error.to_string();
            if matches!(error, AgentError::RecoveryRequired(_)) {
                retain_scratch = true;
                detail.push_str(&format!(
                    "; candidate retained at {}",
                    scratch.path().display()
                ));
            }
            record.detail = Some(agent_contracts::bounded_text_chars(&detail, 2048));
        }
    }
    record.finished_at_ms = Some(timestamp());
    store(&path, &record)?;
    scratch.finish(retain_scratch)?;
    Ok(report(delivery, recipe, recipe_sha256, Some(record)))
}

enum AcceptanceScratch {
    Temporary(tempfile::TempDir),
    Recoverable(PathBuf),
}

impl AcceptanceScratch {
    fn create(home: &Path, recoverable: bool) -> std::io::Result<Self> {
        if recoverable {
            return tool_runtime::supervision::create_delivery_candidate(home)
                .map(Self::Recoverable);
        }
        tempfile::Builder::new()
            .prefix("agent-delivery-acceptance-")
            .tempdir()
            .map(Self::Temporary)
    }

    fn path(&self) -> &Path {
        match self {
            Self::Temporary(scratch) => scratch.path(),
            Self::Recoverable(path) => path,
        }
    }

    fn resource_path(&self) -> Option<&Path> {
        match self {
            Self::Recoverable(path) => Some(path),
            Self::Temporary(_) => None,
        }
    }

    fn finish(self, retain: bool) -> std::io::Result<()> {
        match self {
            Self::Temporary(scratch) if retain => {
                let _ = scratch.keep();
                Ok(())
            }
            Self::Recoverable(path) if !retain => std::fs::remove_dir_all(path),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_success_record_with_all_skipped_ctest_keeps_exit_but_fails_acceptance() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("legacy-receipt.json");
        let task_id = agent_contracts::TaskId::new();
        let legacy = serde_json::json!({
            "schema_version": 1,
            "delivery": {
                "schema_version": 1,
                "task_id": task_id,
                "snapshot_digest": "baseline",
                "delivery_sha256": "delivery",
                "resulting_tree_sha256": "tree",
                "changed_entries": 1,
            },
            "recipe_id": "cmake.ctest",
            "recipe_sha256": "recipe",
            "status": "passed",
            "started_at_ms": 1,
            "finished_at_ms": 2,
            "run": {
                "exit_code": 0, "timed_out": false, "elapsed_ms": 1,
                "stdout_tail": "1/1 Test #1: smoke ................***Skipped   0.00 sec\n",
                "stderr_tail": "",
            },
            "detail": null,
        });
        let bytes = serde_json::to_vec(&legacy).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let review = load(&path, "cmake.ctest").unwrap().unwrap();
        assert_eq!(review.status, Status::Failed);
        assert_eq!(review.run.unwrap().exit_code, Some(0));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
}
