use std::fs::{self, File};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use agent_contracts::{ContentDigest, RunId, RuntimeEvent, RuntimeEventEnvelope, TaskId};
use serde::{Deserialize, Serialize};

use super::trace_history::{HistoryBuilder, Projection};

const MAX_PENDING: usize = 64;
const MAX_POINTER_BYTES: usize = 512;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pointer {
    offset: u64,
    length: u32,
    pub(crate) seq: u64,
    digest: ContentDigest,
}

impl Pointer {
    pub(crate) fn end(self) -> Option<u64> {
        self.offset.checked_add(u64::from(self.length) + 1)
    }
}

/// Rebuildable projection for a trace opened at byte zero. A failed pointer
/// write disables fast lookups for this writer until a full rebuild.
pub(crate) struct CompletionIndex {
    pending: Vec<(TaskId, Pointer)>,
    seal: bool,
    history: Option<HistoryBuilder>,
}

impl Default for CompletionIndex {
    fn default() -> Self {
        Self {
            pending: Vec::new(),
            seal: false,
            history: Some(HistoryBuilder::default()),
        }
    }
}

impl CompletionIndex {
    pub(crate) fn advance(&mut self, seq: u64) {
        if let Some(history) = self.history.as_mut()
            && !history.advance(seq)
        {
            self.history = None;
        }
    }

    pub(crate) fn history(&self, task: TaskId) -> Option<Projection> {
        self.history.as_ref()?.project(task)
    }

    pub(crate) fn track(
        &mut self,
        envelope: &RuntimeEventEnvelope,
        offset: u64,
        line: &[u8],
    ) -> bool {
        if line.len() > super::MAX_TAIL_LINE_BYTES {
            return false;
        }
        let pointer = Pointer {
            offset,
            length: line.len() as u32,
            seq: envelope.seq,
            digest: ContentDigest::sha256_bytes(line),
        };
        if let Some(history) = self.history.as_mut()
            && !history.record(envelope, pointer)
        {
            self.history = None;
        }
        match &envelope.event {
            RuntimeEvent::TaskCompleted { task_id, .. } => {
                if self.pending.len() == MAX_PENDING {
                    return false;
                }
                self.pending.push((*task_id, pointer));
            }
            RuntimeEvent::RunCompleted => self.seal = true,
            _ => {}
        }
        true
    }

    pub(crate) fn has_pending(&self) -> bool {
        !self.pending.is_empty() || self.seal
    }

    /// Called only once the trace itself is synced. Index I/O failures are
    /// disposable, since readers still have access to the authoritative log.
    pub(crate) fn publish(
        &mut self,
        directory: &Path,
        run: RunId,
        trace: &File,
    ) -> std::io::Result<()> {
        if !self.has_pending()
            && !self
                .history
                .as_ref()
                .is_some_and(HistoryBuilder::needs_commit)
        {
            return Ok(());
        }
        let directory = index_dir(directory, run);
        if self.has_pending() {
            fs::create_dir_all(&directory)?;
            for (task, row) in self.pending.drain(..) {
                write_entry(&directory, &format!("{task}.json"), &row)?;
            }
            if self.seal {
                write_entry(&directory, "sealed.json", &trace.metadata()?.len())?;
                self.seal = false;
            }
        }
        if let Some(history) = self.history.as_mut()
            && history.committed(&directory, run).is_err()
        {
            self.history = None;
        }
        Ok(())
    }
}

pub(crate) fn index_dir(trace_directory: &Path, run: RunId) -> PathBuf {
    trace_directory
        .join(".completion-index-v1")
        .join(run.to_string())
}

pub(crate) fn write_entry(
    directory: &Path,
    name: &str,
    value: &impl Serialize,
) -> std::io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer(&mut temp, value)?;
    temp.flush()?;
    // A seal may survive a power loss only after its pointers are durable.
    // Index failure never invalidates the trace's independent commit.
    temp.as_file().sync_all()?;
    super::publish_synced_file(&temp.into_temp_path(), &directory.join(name))
        .map_err(std::io::Error::other)
}

pub(crate) fn read_entry_bounded<T: serde::de::DeserializeOwned>(
    path: PathBuf,
    max_bytes: usize,
) -> Option<T> {
    let metadata = ordinary_file(&path)?;
    if metadata.len() > max_bytes as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= max_bytes)
        .then(|| serde_json::from_slice(&bytes).ok())
        .flatten()
}

fn ordinary_file(path: &Path) -> Option<fs::Metadata> {
    let metadata = fs::symlink_metadata(path).ok()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        if metadata.file_attributes() & 0x400 != 0 {
            return None;
        }
    }
    metadata.is_file().then_some(metadata)
}

pub(crate) fn find(
    directory: &Path,
    run: RunId,
    task: TaskId,
    live: bool,
) -> Option<RuntimeEventEnvelope> {
    let index = index_dir(directory, run);
    let row: Pointer = read_entry_bounded(index.join(format!("{task}.json")), MAX_POINTER_BYTES)?;
    let path = super::trace_path(directory, run);
    ordinary_file(&path)?;
    let mut trace = File::open(path).ok()?;
    let end = trace.metadata().ok()?.len();
    if !live && read_entry_bounded::<u64>(index.join("sealed.json"), MAX_POINTER_BYTES) != Some(end)
    {
        return None;
    }
    let envelope = read_pointer(&mut trace, end, run, row)?;
    matches!(&envelope.event, RuntimeEvent::TaskCompleted { task_id, .. } if *task_id == task)
        .then_some(envelope)
}

pub(crate) fn read_pointer(
    trace: &mut File,
    end: u64,
    run: RunId,
    row: Pointer,
) -> Option<RuntimeEventEnvelope> {
    if row.length == 0 || row.length as usize > super::MAX_TAIL_LINE_BYTES || row.end()? > end {
        return None;
    }
    trace.seek(SeekFrom::Start(row.offset)).ok()?;
    let mut bytes = vec![0; row.length as usize];
    trace.read_exact(&mut bytes).ok()?;
    let mut newline = [0];
    trace.read_exact(&mut newline).ok()?;
    if newline != *b"\n" || ContentDigest::sha256_bytes(&bytes) != row.digest {
        return None;
    }
    let envelope: RuntimeEventEnvelope = serde_json::from_slice(&bytes).ok()?;
    (envelope.run_id == run && envelope.seq == row.seq).then_some(envelope)
}
