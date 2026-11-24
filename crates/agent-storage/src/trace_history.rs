//! Compact, disposable history for one run. A sealed projection is complete
//! for task completions and restore links. Every returned positive fact is
//! checked against the pinned source trace.

use std::collections::HashMap;
use std::io::{self, Seek as _, SeekFrom};
use std::path::Path;

use agent_contracts::{
    AgentError, AgentResult, ContentDigest, IndexedRunHistory, RunId, RuntimeEvent,
    RuntimeEventEnvelope, TaskId,
};
use serde::{Deserialize, Serialize, Serializer, ser::SerializeMap as _};

use super::trace_completion::{Pointer, index_dir, read_entry_bounded, read_pointer, write_entry};
use super::{TraceWindow, read_trace_window};

const MAX_TASKS: usize = 2048;
const MAX_PREDECESSORS: usize = 256;
const MAX_SUMMARY_BYTES: usize = 512 * 1024;
const SMALL_TRACE_BYTES: u64 = 64 * 1024;
const SUMMARY_NAME: &str = "run-history-v1.json";

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entries {
    #[serde(serialize_with = "serialize_in_trace_order")]
    tasks: HashMap<TaskId, Pointer>,
    #[serde(serialize_with = "serialize_in_trace_order")]
    restores: HashMap<RunId, Pointer>,
}

fn serialize_in_trace_order<K: Serialize, S: Serializer>(
    pointers: &HashMap<K, Pointer>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut rows = pointers.iter().collect::<Vec<_>>();
    rows.sort_unstable_by_key(|(_, pointer)| pointer.seq);
    let mut map = serializer.serialize_map(Some(rows.len()))?;
    for (id, pointer) in rows {
        map.serialize_entry(id, pointer)?;
    }
    map.end()
}

#[derive(Default)]
pub(crate) struct HistoryBuilder {
    entries: Entries,
    seq: u64,
    dirty: bool,
    last_event: Option<Pointer>,
}

pub(crate) struct Projection {
    completion: Option<Pointer>,
    restores: Vec<(RunId, Pointer)>,
}

pub(crate) enum HistorySource {
    Live(Projection),
    Archived,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SealedHistory<E> {
    entries: E,
    last_event: Pointer,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredHistory<E> {
    run_id: RunId,
    digest: ContentDigest,
    history: SealedHistory<E>,
}

impl HistoryBuilder {
    pub(crate) fn needs_commit(&self) -> bool {
        self.dirty
    }

    pub(crate) fn advance(&mut self, seq: u64) -> bool {
        if self.seq.checked_add(1) != Some(seq) {
            return false;
        }
        self.seq = seq;
        // A RunCompleted row can only seal the exact end of the trace.
        self.last_event = None;
        true
    }

    pub(crate) fn record(&mut self, row: &RuntimeEventEnvelope, pointer: Pointer) -> bool {
        match &row.event {
            RuntimeEvent::TaskCompleted { task_id, .. } => {
                self.entries.tasks.insert(*task_id, pointer);
            }
            RuntimeEvent::RuntimeRestored {
                restored_run_id,
                current_run_id,
                ..
            } => {
                if *current_run_id != row.run_id {
                    return false;
                }
                self.entries.restores.insert(*restored_run_id, pointer);
            }
            RuntimeEvent::RunCompleted => self.last_event = Some(pointer),
            _ => return true,
        }
        self.dirty = true;
        self.entries.tasks.len() <= MAX_TASKS && self.entries.restores.len() <= MAX_PREDECESSORS
    }

    pub(crate) fn committed(&mut self, directory: &Path, run: RunId) -> io::Result<()> {
        if self.dirty
            && let Some(last_event) = self.last_event
        {
            let history = SealedHistory {
                entries: &self.entries,
                last_event,
            };
            let digest = ContentDigest::sha256_bytes(&serde_json::to_vec(&(run, &history))?);
            write_entry(
                directory,
                SUMMARY_NAME,
                &StoredHistory {
                    run_id: run,
                    digest,
                    history,
                },
            )?;
        }
        self.dirty = false;
        Ok(())
    }

    pub(crate) fn project(&self, task: TaskId) -> Option<Projection> {
        (!self.dirty).then(|| self.entries.project(task))
    }
}

impl Entries {
    fn project(&self, task: TaskId) -> Projection {
        let mut restores = self
            .restores
            .iter()
            .map(|(&run, &pointer)| (run, pointer))
            .collect::<Vec<_>>();
        restores.sort_unstable_by_key(|(_, pointer)| std::cmp::Reverse(pointer.seq));
        Projection {
            completion: self.tasks.get(&task).copied(),
            restores,
        }
    }
}

pub(crate) fn read(
    run: RunId,
    task: TaskId,
    mut window: TraceWindow,
    source: HistorySource,
) -> AgentResult<Option<IndexedRunHistory>> {
    let index = index_dir(
        window.path.parent().expect("trace file has a directory"),
        run,
    );
    match source {
        HistorySource::Live(projection) => Ok(verify(run, task, &mut window, projection)),
        HistorySource::Archived => {
            if let Some(projection) = sealed_projection(&index, run, task, &mut window)
                && let Some(found) = verify(run, task, &mut window, projection)
            {
                return Ok(Some(found));
            }
            if window.end <= SMALL_TRACE_BYTES {
                return read_small(window, run, task);
            }
            Ok(None)
        }
    }
}

fn sealed_projection(
    index: &Path,
    run: RunId,
    task: TaskId,
    window: &mut TraceWindow,
) -> Option<Projection> {
    let stored: StoredHistory<Entries> =
        read_entry_bounded(index.join(SUMMARY_NAME), MAX_SUMMARY_BYTES)?;
    let seal = &stored.history;
    if stored.run_id != run
        || seal.last_event.end()? != window.end
        || seal.entries.tasks.len() > MAX_TASKS
        || seal.entries.restores.len() > MAX_PREDECESSORS
        || ContentDigest::sha256_bytes(&serde_json::to_vec(&(run, seal)).ok()?) != stored.digest
    {
        return None;
    }
    let row = read_pointer(&mut window.file, window.end, run, seal.last_event)?;
    matches!(row.event, RuntimeEvent::RunCompleted).then(|| seal.entries.project(task))
}

fn verify(
    run: RunId,
    task: TaskId,
    window: &mut TraceWindow,
    projection: Projection,
) -> Option<IndexedRunHistory> {
    let completion = match projection.completion {
        Some(pointer) => {
            let row = read_pointer(&mut window.file, window.end, run, pointer)?;
            if !is_completion(&row, task) {
                return None;
            }
            Some(row)
        }
        None => None,
    };
    let mut predecessors = Vec::with_capacity(projection.restores.len());
    for (parent, pointer) in projection.restores {
        let row = read_pointer(&mut window.file, window.end, run, pointer)?;
        if !matches!(row.event, RuntimeEvent::RuntimeRestored { restored_run_id, current_run_id, .. }
            if restored_run_id == parent && current_run_id == run)
        {
            return None;
        }
        predecessors.push(parent);
    }
    Some(IndexedRunHistory {
        completion,
        predecessors,
    })
}

fn read_small(
    mut window: TraceWindow,
    run: RunId,
    task: TaskId,
) -> AgentResult<Option<IndexedRunHistory>> {
    // Small legacy or abruptly closed partitions are cheap to read in full.
    window.file.seek(SeekFrom::Start(0)).map_err(|error| {
        AgentError::Storage(format!("seek trace {}: {error}", window.path.display()))
    })?;
    let (rows, complete) = read_trace_window(window, 1024)?;
    if !complete
        || rows.is_empty()
        || rows
            .iter()
            .enumerate()
            .any(|(i, row)| row.run_id != run || row.seq != i as u64 + 1)
    {
        return Ok(None);
    }
    let mut predecessors = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut completion = None;
    for row in rows.into_iter().rev() {
        if let RuntimeEvent::RuntimeRestored {
            restored_run_id,
            current_run_id,
            ..
        } = &row.event
        {
            if *current_run_id != run {
                return Ok(None);
            }
            if seen.insert(*restored_run_id) {
                predecessors.push(*restored_run_id);
            }
        } else if completion.is_none() && is_completion(&row, task) {
            completion = Some(row);
        }
    }
    Ok(Some(IndexedRunHistory {
        completion,
        predecessors,
    }))
}

fn is_completion(row: &RuntimeEventEnvelope, task: TaskId) -> bool {
    matches!(&row.event, RuntimeEvent::TaskCompleted { task_id, .. } if *task_id == task)
}
