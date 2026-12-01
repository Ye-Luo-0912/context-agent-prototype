//! Bounded, replace-only storage for an Actor's autonomous budget. Core's
//! held operation-journal lease serializes owners of the same authority.
use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use agent_contracts::{AgentError, AgentResult, AuthorityJournalId, ContentDigest, TaskId};
use agent_workspace::ConfinedDir;
use serde::{Deserialize, Serialize};

use crate::autonomy::{
    AutonomousBudgetReceipt, AutonomousRunBudget, DispatchOrigin, DurableBudgetReadback,
};
use crate::checkpoint::RuntimeCheckpoint;

const VERSION: u32 = 1;
const MAX_BYTES: usize = 8192;

pub(crate) fn file_name(task_id: TaskId) -> String {
    format!("autonomous-budget-{task_id}.json")
}

pub(crate) type Publisher = fn(&Path, &Path) -> AgentResult<()>;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BudgetBinding {
    pub journal: AuthorityJournalId,
    pub provider_profile: String,
    pub transport_recovery_limit: u8,
    pub verified_completion: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BudgetRecord {
    pub version: u32,
    pub task_id: TaskId,
    pub binding: BudgetBinding,
    pub budget: AutonomousRunBudget,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredBudget {
    digest: ContentDigest,
    record: BudgetRecord,
}

impl BudgetRecord {
    pub fn new(task_id: TaskId, binding: BudgetBinding, budget: AutonomousRunBudget) -> Self {
        Self {
            version: VERSION,
            task_id,
            binding,
            budget,
        }
    }

    pub fn covers(&self, observed: &AutonomousRunBudget) -> bool {
        let current = &self.budget;
        let Some(receipt) = current.durable_receipt.as_ref() else {
            return false;
        };
        !receipt.pending_usage
            && !receipt.earlier_usage_unknown
            && observed.durable_receipt.as_ref() == Some(receipt)
            && (self.counters_cover(observed) || self.renewal_covers(observed))
    }

    /// Match the entire spent budget and latest receipt. An unknown latest
    /// dispatch also needs independent evidence that it ended without output.
    pub fn matching_usage_gap(
        &self,
        observed: &AutonomousRunBudget,
    ) -> Option<(&AutonomousBudgetReceipt, &DispatchOrigin)> {
        let current = &self.budget;
        let receipt = current.durable_receipt.as_ref()?;
        let origin = receipt.origin.as_ref()?;
        if !(receipt.pending_usage || receipt.earlier_usage_unknown)
            || observed.durable_receipt.as_ref() != Some(receipt)
            || !self.counters_cover(observed)
            || origin.decision != current.decisions_used
            || current.decisions_used != observed.decisions_used
            || current.reviews_used != observed.reviews_used
            || current.transport_recoveries_used != observed.transport_recoveries_used
        {
            return None;
        }
        Some((receipt, origin))
    }

    fn counters_cover(&self, observed: &AutonomousRunBudget) -> bool {
        let current = &self.budget;
        current.owner_run_id == observed.owner_run_id
            && current.started_at_ms == observed.started_at_ms
            && current.deadline_ms == observed.deadline_ms
            && current.decision_limit == observed.decision_limit
            && current.review_limit == observed.review_limit
            && current.observed_at_ms >= observed.observed_at_ms
            && current.decisions_used >= observed.decisions_used
            && current.reviews_used >= observed.reviews_used
            && current.transport_recoveries_used >= observed.transport_recoveries_used
    }

    fn renewal_covers(&self, observed: &AutonomousRunBudget) -> bool {
        let current = &self.budget;
        current.previous_work_window.is_some_and(|previous| {
            previous.started_at_ms == observed.started_at_ms
                && previous.deadline_ms == observed.deadline_ms
        }) && current.owner_run_id == observed.owner_run_id
            && current.decision_limit == observed.decision_limit
            && current.review_limit == observed.review_limit
            && current.observed_at_ms >= observed.observed_at_ms
            && current.decisions_used == observed.decisions_used
            && current.reviews_used == observed.reviews_used
            && current.transport_recoveries_used == observed.transport_recoveries_used
    }

    /// Look back one dispatch only when it was admitted from this exact
    /// checkpoint and the earlier accounting baseline is still provable.
    pub fn settlement_candidate(
        &self,
        observed: &AutonomousRunBudget,
        snapshot_sequence: u64,
    ) -> Option<(
        agent_contracts::OperationId,
        &crate::autonomy::DispatchOrigin,
    )> {
        let receipt = self.budget.durable_receipt.as_ref()?;
        let checkpoint = observed.durable_receipt.as_ref()?;
        let origin = receipt.origin.as_ref()?;
        let operation = receipt.last_dispatch?;
        let matching_dispatch = checkpoint.last_dispatch == Some(operation)
            && checkpoint.origin.as_ref() == Some(origin);
        let matching_predecessor = !checkpoint.pending_usage
            && checkpoint.last_dispatch == origin.previous_dispatch
            && observed.decisions_used < origin.decision;
        (!receipt.earlier_usage_unknown
            && !checkpoint.earlier_usage_unknown
            && snapshot_sequence == origin.checkpoint_sequence
            && self.counters_cover(observed)
            && (matching_dispatch || matching_predecessor))
            .then_some((operation, origin))
    }

    fn validate(&self, task: TaskId) -> AgentResult<()> {
        if self.version != VERSION
            || self.task_id != task
            || self.budget.durable_receipt.as_ref().is_none_or(|receipt| {
                receipt.last_dispatch.is_none()
                    && (receipt.pending_usage || receipt.earlier_usage_unknown)
                    || receipt.last_dispatch.is_some() && self.budget.decisions_used == 0
                    || receipt.origin.as_ref().is_some_and(|origin| {
                        receipt.last_dispatch.is_none()
                            || origin.decision == 0
                            || origin.decision > self.budget.decisions_used
                            || origin.previous_dispatch == receipt.last_dispatch
                    })
            })
        {
            return Err(AgentError::RecoveryRequired(
                "invalid durable autonomous budget identity or receipt".into(),
            ));
        }
        self.budget.validate().map_err(AgentError::RecoveryRequired)
    }
}

pub(crate) async fn persist(
    path: PathBuf,
    record: BudgetRecord,
    publish: Publisher,
) -> AgentResult<()> {
    tokio::task::spawn_blocking(move || {
        record.validate(record.task_id)?;
        let payload = serde_json::to_vec(&record).map_err(storage_error)?;
        let stored = serde_json::to_vec(&StoredBudget {
            digest: ContentDigest::sha256_bytes(&payload),
            record,
        })
        .map_err(storage_error)?;
        if stored.len() > MAX_BYTES {
            return Err(AgentError::Storage(
                "durable autonomous budget exceeds the size limit".into(),
            ));
        }
        let directory = path.parent().expect("budget file has a workspace parent");
        let mut temp = tempfile::NamedTempFile::new_in(directory).map_err(storage_error)?;
        temp.write_all(&stored).map_err(storage_error)?;
        temp.as_file().sync_all().map_err(storage_error)?;
        publish(&temp.into_temp_path(), &path)
    })
    .await
    .map_err(storage_error)?
}

pub(crate) async fn load(path: PathBuf, task: TaskId) -> AgentResult<Option<BudgetRecord>> {
    tokio::task::spawn_blocking(move || {
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(storage_error(error)),
        };
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt as _;
            if metadata.file_attributes() & 0x400 != 0 {
                return Err(AgentError::RecoveryRequired(
                    "durable autonomous budget is a reparse point".into(),
                ));
            }
        }
        if !metadata.is_file() || metadata.len() > MAX_BYTES as u64 {
            return Err(AgentError::RecoveryRequired(
                "invalid durable autonomous budget file".into(),
            ));
        }
        decode(File::open(path).map_err(storage_error)?, task).map(Some)
    })
    .await
    .map_err(storage_error)?
}

fn decode(file: File, task: TaskId) -> AgentResult<BudgetRecord> {
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(storage_error)?;
    if bytes.len() > MAX_BYTES {
        return Err(AgentError::RecoveryRequired(
            "durable autonomous budget exceeds the size limit".into(),
        ));
    }
    let stored: StoredBudget = serde_json::from_slice(&bytes)
        .map_err(|_| AgentError::RecoveryRequired("unreadable durable autonomous budget".into()))?;
    let payload = serde_json::to_vec(&stored.record).map_err(storage_error)?;
    if stored.digest != ContentDigest::sha256_bytes(&payload) {
        return Err(AgentError::RecoveryRequired(
            "durable autonomous budget checksum mismatch".into(),
        ));
    }
    stored.record.validate(task)?;
    Ok(stored.record)
}

/// Inspect the named budget's checksum, identity, and checkpoint lineage
/// without opening the Core authority journal or reconciling an operation.
/// A verified result describes the persisted record, including pending usage.
pub async fn inspect_durable_budget(
    state_root: &Path,
    checkpoint: &RuntimeCheckpoint,
    task_id: TaskId,
) -> Option<DurableBudgetReadback> {
    use DurableBudgetReadback as Readback;
    let task = checkpoint
        .tasks
        .tasks
        .iter()
        .find(|task| task.id == task_id)?;
    let observed = task.resume.autonomous_budget.as_deref()?;
    observed.durable_receipt.as_ref()?;
    let Some(authority) = &checkpoint.authority else {
        return Some(Readback::CheckpointMismatch);
    };
    let journal_id = authority.journal_id;
    let profile = checkpoint.run_metadata.provider_profile_digest.clone();
    let run_id = checkpoint.run_metadata.run_id;
    let sequence = checkpoint.snapshot_sequence;
    let state_root = state_root.to_path_buf();
    let observed = observed.clone();
    let result = tokio::task::spawn_blocking(move || {
        let Ok(file) = ConfinedDir::open_root(&state_root)
            .and_then(|state| state.child_file(file_name(task_id).as_ref()))
        else {
            return Readback::Unavailable;
        };
        let Ok(record) = decode(file, task_id) else {
            return Readback::Unavailable;
        };
        let exact_receipt = record.budget.durable_receipt == observed.durable_receipt;
        let next_dispatch = record
            .settlement_candidate(&observed, sequence)
            .is_some_and(|(_, origin)| origin.run_id == run_id);
        if record.binding.journal != journal_id
            || record.binding.provider_profile != profile
            || !(record.covers(&observed)
                || record.counters_cover(&observed) && (exact_receipt || next_dispatch))
        {
            return Readback::CheckpointMismatch;
        }
        Readback::Verified {
            view: record.budget.recovery_view(task_id),
            observed_at_ms: record.budget.observed_at_ms,
            dispatch_checkpoint_sequence: record
                .budget
                .durable_receipt
                .as_ref()
                .and_then(|receipt| receipt.origin.as_ref())
                .map(|origin| origin.checkpoint_sequence),
        }
    })
    .await;
    Some(result.unwrap_or(Readback::Unavailable))
}

fn storage_error(error: impl std::fmt::Display) -> AgentError {
    AgentError::Storage(format!("durable autonomous budget: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autonomy::{AutonomousBudgetReceipt, AutonomousRecoveryPhase};
    use crate::checkpoint::{RUNTIME_CHECKPOINT_VERSION, RunMetadata, TaskManagerSnapshot};
    use crate::task::TaskManager;
    use agent_contracts::{
        AuthorityCheckpointMarker, AuthorityStateDigest, OperationId, RunId, TurnId,
    };

    fn record() -> BudgetRecord {
        BudgetRecord::new(
            TaskId::new(),
            BudgetBinding {
                journal: AuthorityJournalId::new(),
                provider_profile: "fixture".into(),
                transport_recovery_limit: 3,
                verified_completion: false,
            },
            AutonomousRunBudget {
                owner_run_id: RunId::new(),
                decision_limit: 10,
                decisions_used: 2,
                review_limit: 2,
                reviews_used: 1,
                transport_recoveries_used: 0,
                started_at_ms: 1_000,
                deadline_ms: 61_000,
                observed_at_ms: 1_100,
                previous_work_window: None,
                stop_reason: None,
                durable_receipt: Some(AutonomousBudgetReceipt {
                    last_dispatch: Some(OperationId::new()),
                    ..Default::default()
                }),
            },
        )
    }

    #[test]
    fn matching_settlement_can_cover_preparation_debits_but_never_another_dispatch() {
        let mut record = record();
        let checkpoint = record.budget.clone();
        record.budget.decisions_used += 1;
        assert!(record.covers(&checkpoint));
        record
            .budget
            .durable_receipt
            .as_mut()
            .unwrap()
            .last_dispatch = Some(OperationId::new());
        assert!(!record.covers(&checkpoint));
        record
            .budget
            .durable_receipt
            .as_mut()
            .unwrap()
            .earlier_usage_unknown = true;
        assert!(!record.covers(&record.budget));
    }

    #[tokio::test]
    async fn readback_verifies_pending_dispatch_from_the_selected_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let mut tasks = TaskManager::new();
        let (txn, task_id) = tasks.prepare_create("fixture").unwrap();
        tasks.commit(txn);
        let mut record = record();
        record.task_id = task_id;
        let mut snapshot = TaskManagerSnapshot::from_manager(&tasks);
        snapshot.tasks[0].resume.autonomous_budget = Some(Box::new(record.budget.clone()));
        let mut checkpoint = RuntimeCheckpoint {
            version: RUNTIME_CHECKPOINT_VERSION,
            run_metadata: RunMetadata {
                run_id: record.budget.owner_run_id,
                created_at_ms: 1_000,
                provider_profile_digest: record.binding.provider_profile.clone(),
                system_policy_pin: None,
                task_workspace_binding: None,
            },
            tasks: snapshot,
            current_task_id: Some(task_id),
            focus_revision: 0,
            last_surface_revision: 0,
            context: serde_json::json!({}),
            capabilities: Vec::new(),
            authority: Some(AuthorityCheckpointMarker {
                journal_id: record.binding.journal,
                generation: 1,
                authority_epoch: 1,
                last_seq: 0,
                state_digest: AuthorityStateDigest::sha256_bytes(b"fixture"),
            }),
            snapshot_sequence: 3,
            capability_generation: 0,
            unresolved_ack_debts: Vec::new(),
            event_cover_seq: 0,
            terminal_commit: false,
        };
        assert_eq!(
            inspect_durable_budget(dir.path(), &checkpoint, task_id).await,
            Some(DurableBudgetReadback::Unavailable)
        );

        let op = OperationId::new();
        let receipt = record.budget.durable_receipt.as_mut().unwrap();
        let previous_dispatch = receipt.last_dispatch;
        receipt.last_dispatch = Some(op);
        receipt.pending_usage = true;
        receipt.origin = Some(DispatchOrigin {
            run_id: record.budget.owner_run_id,
            turn_id: TurnId::new(),
            decision: 3,
            checkpoint_sequence: 3,
            previous_dispatch,
        });
        record.budget.decisions_used = 3;
        persist(
            dir.path().join(file_name(task_id)),
            record,
            agent_storage::publish_synced_file,
        )
        .await
        .unwrap();

        let Some(DurableBudgetReadback::Verified { view, .. }) =
            inspect_durable_budget(dir.path(), &checkpoint, task_id).await
        else {
            panic!("expected bound readback");
        };
        assert_eq!(view.phase, AutonomousRecoveryPhase::UsagePending);
        assert_eq!(view.operation_id, Some(op));
        assert_eq!(view.decisions_used, 3);
        assert_eq!(
            checkpoint.tasks.tasks[0]
                .resume
                .autonomous_budget
                .as_ref()
                .unwrap()
                .decisions_used,
            2
        );

        checkpoint.snapshot_sequence -= 1;
        assert_eq!(
            inspect_durable_budget(dir.path(), &checkpoint, task_id).await,
            Some(DurableBudgetReadback::CheckpointMismatch)
        );
    }

    #[tokio::test]
    async fn a_valid_json_record_with_changed_counters_fails_its_checksum() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("budget.json");
        let record = record();
        let task = record.task_id;
        let expected = record.budget.clone();
        persist(path.clone(), record, agent_storage::publish_synced_file)
            .await
            .unwrap();
        assert_eq!(
            load(path.clone(), task).await.unwrap().unwrap().budget,
            expected
        );
        let mut stored: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        stored["record"]["budget"]["decisions_used"] = serde_json::json!(1);
        fs::write(&path, serde_json::to_vec(&stored).unwrap()).unwrap();
        assert!(matches!(
            load(path, task).await,
            Err(AgentError::RecoveryRequired(error)) if error.contains("checksum")
        ));
    }
}
