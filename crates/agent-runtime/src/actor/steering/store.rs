//! Indexed projection of the committed input receipts.
use super::*;
use agent_contracts::AuthorityJournalId;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

mod disk;
#[cfg(test)]
mod tests;

pub(super) use disk::{Disk, Write, storage};
pub(super) const MAX_PENDING: usize = 16;
pub(super) const LEGACY_FILE: &str = "input-receipts-v1.json";
pub(super) const HEAD_FILE: &str = "input-receipts-v2.json";
const VOLATILE_RECEIPTS: usize = 8192;
const PAGE_ROWS: usize = 128;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    pub(super) id: RuntimeInputId,
    pub(super) task: TaskId,
    pub(super) sequence: u64,
    pub(super) state: InputDelivery,
    // Binds text, interruption mode and revision precondition.
    pub(super) digest: ContentDigest,
    pub(super) body: Option<String>,
    #[serde(default)]
    pub(super) expected_revision: Option<u64>,
    pub(super) parent: Option<RuntimeInputId>,
    pub(super) revision: Option<u64>,
    pub(super) turn: Option<TurnId>,
    #[serde(default)]
    pub(super) prepared_operation: Option<OperationId>,
    #[serde(default)]
    pub(super) target_closed: bool,
}

impl Record {
    fn slot(&self) -> Option<usize> {
        self.sequence
            .checked_sub(1)
            .and_then(|n| usize::try_from(n).ok())
    }

    fn validate(&self) -> AgentResult<()> {
        if self.id.0.is_nil()
            || self.task.0.is_nil()
            || matches!(
                self.state,
                InputDelivery::Unknown | InputDelivery::Pausing | InputDelivery::TargetUnavailable
            )
            || (self.state == InputDelivery::Queued) != self.body.is_some()
            || self
                .body
                .as_ref()
                .is_some_and(|s| s.len() > USER_INPUT_MAX_BYTES)
            || self.prepared_operation.is_some() && self.state != InputDelivery::Applied
        {
            return Err(storage("invalid stored receipt"));
        }
        Ok(())
    }
}

#[derive(Default)]
pub(in crate::actor) struct Inbox {
    records: Vec<Record>,
    by_id: HashMap<RuntimeInputId, usize>,
    by_task: HashMap<TaskId, Vec<usize>>,
    pending: BTreeSet<usize>,
    pauses: HashMap<TaskId, usize>,
    pub(super) disk: Option<Disk>,
}

impl Inbox {
    pub(super) fn open(
        dir: PathBuf,
        journal: AuthorityJournalId,
        publish: crate::autonomous_budget_store::Publisher,
    ) -> AgentResult<Self> {
        let (disk, records) = Disk::open(dir, journal, publish)?;
        let mut inbox = Self {
            disk: Some(disk),
            ..Self::default()
        };
        for row in records {
            inbox.insert(row);
        }
        Ok(inbox)
    }

    pub(super) fn records(&self) -> &[Record] {
        &self.records
    }

    pub(super) fn at_sequence(&self, sequence: u64) -> Option<&Record> {
        let slot = usize::try_from(sequence.checked_sub(1)?).ok()?;
        self.records.get(slot)
    }

    pub(super) fn get(&self, id: RuntimeInputId) -> Option<&Record> {
        self.by_id.get(&id).map(|&slot| &self.records[slot])
    }

    pub(super) fn next_sequence(&self) -> AgentResult<u64> {
        if self.disk.is_none() && self.records.len() >= VOLATILE_RECEIPTS {
            return Err(AgentError::InvalidRequest(
                "volatile input receipt capacity reached".into(),
            ));
        }
        u64::try_from(self.records.len())
            .ok()
            .and_then(|count| count.checked_add(1))
            .ok_or_else(|| storage("input sequence exhausted"))
    }

    pub(super) fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub(super) fn queued(&self) -> impl DoubleEndedIterator<Item = &Record> {
        self.pending.iter().map(|&slot| &self.records[slot])
    }

    pub(super) fn pending(&self, task: TaskId) -> Option<&Record> {
        self.queued().find(|r| r.task == task)
    }

    pub(super) fn pause(&self, task: TaskId) -> Option<&Record> {
        self.pauses.get(&task).map(|&slot| &self.records[slot])
    }

    pub(in crate::actor) fn paused(&self, task: TaskId) -> bool {
        self.pauses.contains_key(&task)
    }

    pub(super) fn task_count(&self, task: TaskId) -> usize {
        self.by_task.get(&task).map_or(0, Vec::len)
    }

    pub(super) fn for_task(&self, task: TaskId) -> impl DoubleEndedIterator<Item = &Record> {
        self.by_task
            .get(&task)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(|&slot| &self.records[slot])
    }

    pub(super) fn receipt(&self, task: TaskId, id: RuntimeInputId) -> WorkInputReceipt {
        self.receipt_for(task, id, self.get(id).filter(|r| r.task == task))
    }

    pub(super) fn receipt_for(
        &self,
        task: TaskId,
        id: RuntimeInputId,
        row: Option<&Record>,
    ) -> WorkInputReceipt {
        WorkInputReceipt {
            input_id: id,
            task_id: task,
            durable: self.disk.is_some(),
            state: row.map_or(InputDelivery::Unknown, |r| r.state),
            sequence: row.map(|r| r.sequence),
            directive_revision: row.and_then(|r| r.revision),
            turn_id: row.and_then(|r| r.turn),
            prepared_operation: row.and_then(|r| r.prepared_operation),
        }
    }

    /// Prepare only pages touched by this transaction. The caller installs
    /// these rows after the worker has acknowledged the new selector.
    pub(super) fn prepare(&self, changes: &[Record]) -> AgentResult<Option<Write>> {
        let mut pages = BTreeMap::new();
        let mut count = self.records.len();
        let mut previous = None;
        for row in changes {
            row.validate()?;
            let slot = row.slot().ok_or_else(|| storage("invalid sequence"))?;
            if previous.is_some_and(|n| n >= slot) || slot > count {
                return Err(storage("disordered input update"));
            }
            previous = Some(slot);
            if slot == count {
                if count != self.records.len() || self.by_id.contains_key(&row.id) {
                    return Err(storage("invalid new input identity"));
                }
                count += 1;
            } else if self.get(row.id).is_none_or(|old| {
                old.sequence != row.sequence || old.task != row.task || old.digest != row.digest
            }) {
                return Err(storage("input update changed its identity"));
            }
            if self.disk.is_some() {
                let page = slot / PAGE_ROWS;
                let records = pages.entry(page).or_insert_with(|| {
                    let start = page * PAGE_ROWS;
                    self.records[start..(start + PAGE_ROWS).min(self.records.len())].to_vec()
                });
                if slot % PAGE_ROWS == records.len() {
                    records.push(row.clone());
                } else {
                    records[slot % PAGE_ROWS] = row.clone();
                }
            }
        }
        Ok(self
            .disk
            .as_ref()
            .map(|disk| Write::new(disk.clone(), pages, count)))
    }

    pub(super) fn install(&mut self, changes: Vec<Record>, disk: Option<Disk>) {
        for row in changes {
            self.insert(row);
        }
        self.disk = disk;
    }

    fn insert(&mut self, row: Record) {
        let slot = row.slot().expect("validated input sequence");
        if let Some(old) = self.records.get(slot) {
            self.pending.remove(&slot);
            if old.state == InputDelivery::Paused {
                self.pauses.remove(&old.task);
            }
        }
        match row.state {
            InputDelivery::Queued => {
                self.pending.insert(slot);
            }
            InputDelivery::Paused => {
                self.pauses.insert(row.task, slot);
            }
            _ => {}
        }
        if slot == self.records.len() {
            self.by_task.entry(row.task).or_default().push(slot);
            self.by_id.insert(row.id, slot);
            self.records.push(row);
        } else {
            self.records[slot] = row;
        }
    }
}
