//! Bounded, replace-only storage for an Actor's autonomous budget. Core's
//! held operation-journal lease serializes owners of the same authority.
use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use agent_contracts::{AgentError, AgentResult, AuthorityJournalId, ContentDigest, TaskId};
use serde::{Deserialize, Serialize};

use crate::autonomy::{AutonomousBudgetReceipt, AutonomousRunBudget, DispatchOrigin};

const VERSION: u32 = 1;
const MAX_BYTES: usize = 8192;

pub(crate) type Publisher = fn(&Path, &Path) -> AgentResult<()>;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BudgetBinding {
    pub journal: AuthorityJournalId,
    pub provider_profile: String,
    /// Legacy records may not know whether the provider enforced a separate
    /// cumulative budget. Only known decision-and-time records can switch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cumulative_usage_limited: Option<bool>,
    pub transport_recovery_limit: u8,
    pub verified_completion: bool,
}

impl BudgetBinding {
    pub fn same_budget_scope(&self, binding: &Self) -> bool {
        self.journal == binding.journal
            && self.transport_recovery_limit == binding.transport_recovery_limit
            && self.verified_completion == binding.verified_completion
            && self
                .cumulative_usage_limited
                .is_none_or(|old| binding.cumulative_usage_limited == Some(old))
    }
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

    pub fn allows_model_change(
        &self,
        binding: &BudgetBinding,
        observed: &AutonomousRunBudget,
    ) -> bool {
        self.binding.same_budget_scope(binding)
            && self.binding.provider_profile != binding.provider_profile
            && !self.binding.provider_profile.is_empty()
            && !binding.provider_profile.is_empty()
            && self.binding.cumulative_usage_limited == Some(false)
            && binding.cumulative_usage_limited == Some(false)
            && self.covers(observed)
    }

    pub fn covers(&self, observed: &AutonomousRunBudget) -> bool {
        let current = &self.budget;
        let Some(receipt) = current.durable_receipt.as_ref() else {
            return false;
        };
        !receipt.pending_usage
            && !receipt.earlier_usage_unknown
            && observed.durable_receipt.as_ref() == Some(receipt)
            && self.counters_cover(observed)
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
        let mut bytes = Vec::new();
        File::open(path)
            .map_err(storage_error)?
            .take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(storage_error)?;
        if bytes.len() > MAX_BYTES {
            return Err(AgentError::RecoveryRequired(
                "durable autonomous budget exceeds the size limit".into(),
            ));
        }
        let stored: StoredBudget = serde_json::from_slice(&bytes).map_err(|_| {
            AgentError::RecoveryRequired("unreadable durable autonomous budget".into())
        })?;
        let payload = serde_json::to_vec(&stored.record).map_err(storage_error)?;
        if stored.digest != ContentDigest::sha256_bytes(&payload) {
            return Err(AgentError::RecoveryRequired(
                "durable autonomous budget checksum mismatch".into(),
            ));
        }
        stored.record.validate(task)?;
        Ok(Some(stored.record))
    })
    .await
    .map_err(storage_error)?
}

fn storage_error(error: impl std::fmt::Display) -> AgentError {
    AgentError::Storage(format!("durable autonomous budget: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autonomy::AutonomousBudgetReceipt;
    use agent_contracts::{OperationId, RunId};

    fn record() -> BudgetRecord {
        BudgetRecord::new(
            TaskId::new(),
            BudgetBinding {
                journal: AuthorityJournalId::new(),
                provider_profile: "fixture".into(),
                cumulative_usage_limited: None,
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
                stop_reason: None,
                durable_receipt: Some(AutonomousBudgetReceipt {
                    last_dispatch: Some(OperationId::new()),
                    ..Default::default()
                }),
            },
        )
    }

    #[test]
    fn model_change_needs_settled_budget_and_known_local_policy() {
        let mut old = record();
        old.binding.provider_profile = "old-profile".into();
        old.binding.cumulative_usage_limited = Some(false);
        let mut new_binding = BudgetBinding {
            provider_profile: "new-profile".into(),
            journal: old.binding.journal,
            ..record().binding
        };
        let mut observed = old.budget.clone();
        new_binding.cumulative_usage_limited = Some(false);
        assert!(old.allows_model_change(&new_binding, &observed));
        new_binding.journal = AuthorityJournalId::new();
        assert!(!old.allows_model_change(&new_binding, &observed));
        new_binding.journal = old.binding.journal;
        for state in [Some(true), None] {
            old.binding.cumulative_usage_limited = state;
            assert!(!old.allows_model_change(&new_binding, &observed));
        }
        old.binding.cumulative_usage_limited = Some(false);
        observed.durable_receipt.as_mut().unwrap().pending_usage = true;
        old.budget.durable_receipt.as_mut().unwrap().pending_usage = true;
        assert!(!old.allows_model_change(&new_binding, &observed));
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
