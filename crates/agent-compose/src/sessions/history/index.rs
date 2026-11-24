//! Rebuildable projections of journal ranges in the named session's state directory.
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};

use agent_contracts::{
    ContentDigest, InputKind, InputLifecycle, InputSource, RunId, RuntimeCommitKind, RuntimeEvent,
    RuntimeEventEnvelope, RuntimeInputId,
};
use agent_workspace::{
    ConfinedDir,
    file_revision::{self, FileRevision},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

use super::{Gap, GapKind};

const DIRECTORY: &str = ".dialogue-search-v1";
const CHUNK_BYTES: u64 = 256 * 1024;
const LINE_LIMIT: usize = agent_storage::MAX_TAIL_LINE_BYTES + 2;
const MAX_INDEX_FILE: u64 = 12 * 1024 * 1024;
const MAX_STORED_GAPS: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Source {
    pub len: u64,
    revision: Option<FileRevision>,
}

impl Source {
    fn sample(file: &File) -> io::Result<Self> {
        Ok(Self {
            len: file.metadata()?.len(),
            revision: file_revision::read(file),
        })
    }

    pub fn exact(&self, other: &Self) -> bool {
        self.revision.is_some() && self == other
    }

    pub fn grew(&self, newer: &Self) -> bool {
        newer.len > self.len
            && self
                .revision
                .zip(newer.revision)
                .is_some_and(|(old, new)| old.same_file(new))
    }

    pub fn can_recheck(&self, newer: &Self) -> bool {
        self.grew(newer)
            || (self.revision.is_none() || newer.revision.is_none()) && newer.len >= self.len
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Proof {
    pub start: u64,
    pub end: u64,
    pub digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Message {
    offset: u64,
    len: u32,
    seq: u64,
    search: Option<MessageSearch>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct MessageSearch {
    mask: TextMask,
    digest: ContentDigest,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(super) struct Decoder {
    explicit_commits: bool,
    last_dialogue: Option<RuntimeInputId>,
    last_seq: Option<u64>,
    assistant: Option<Message>,
    skipping_oversized: bool,
    prefix: Option<ContentDigest>,
}

impl Decoder {
    pub fn covered_sequence(&self) -> u64 {
        self.last_seq.unwrap_or(0)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Candidate {
    /// Position in the stream at which the input or assistant commit occurred.
    pub end: u64,
    message: Message,
    pub assistant: bool,
    sealed_body: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Chunk {
    pub before: Decoder,
    pub after: Decoder,
    pub proof: Proof,
    pub candidates: Vec<Candidate>,
    pub gaps: Vec<Gap>,
    pub gaps_omitted: usize,
    pub partial_tail: bool,
}

#[derive(Serialize, Deserialize)]
struct SavedChunk {
    run: RunId,
    source: Source,
    chunk: Chunk,
}

#[derive(Serialize, Deserialize)]
struct Sealed<T> {
    value: T,
    digest: ContentDigest,
}

#[derive(Debug, Default)]
pub(super) struct IoCount {
    pub source_bytes: u64,
    pub index_bytes: u64,
    pub reused_chunks: usize,
    pub indexed_chunks: usize,
}

pub(super) struct Index(Option<ConfinedDir>);

impl Index {
    pub fn open(root: &ConfinedDir) -> Self {
        Self(root.state_directory(OsStr::new(DIRECTORY)).ok())
    }

    /// Directory entries are observed afresh. Retained names make a later
    /// deletion visible, including a run that a previous query did not scan.
    pub fn remember_runs(&self, runs: &[RunId], stats: &mut IoCount) -> (Vec<RunId>, bool) {
        let Some(dir) = self.0.as_ref() else {
            return (runs.to_vec(), true);
        };
        let lock = dir.lock_state_file(OsStr::new("catalog.lock")).ok();
        let name = OsStr::new("runs.json");
        let remembered = read_state::<Vec<RunId>>(dir, name, stats);
        let damaged = remembered.is_none() && dir.child_file(name).is_ok();
        let mut all = remembered.unwrap_or_default();
        let old = all.len();
        all.extend_from_slice(runs);
        all.sort_unstable_by_key(|run| run.0);
        all.dedup();
        if !damaged && lock.is_some() && all.len() != old {
            let _ = write_state(dir, name, &all, true);
        }
        (all, !damaged)
    }

    pub fn chunk(
        &self,
        trace: &mut Trace,
        start: u64,
        before: &Decoder,
        stats: &mut IoCount,
    ) -> io::Result<Chunk> {
        let name = format!("{}-{start}.json", trace.run);
        let cached = self
            .0
            .as_ref()
            .and_then(|dir| read_state::<SavedChunk>(dir, OsStr::new(&name), stats));
        if let Some(saved) = cached
            && saved.run == trace.run
            && saved.chunk.before == *before
            && saved.chunk.proof.start == start
            && saved.chunk.proof.end > start
            && saved.chunk.proof.end <= trace.source.len
        {
            if saved.source.exact(&trace.source) {
                stats.reused_chunks += 1;
                return Ok(saved.chunk);
            }
            if !saved.chunk.partial_tail
                && saved.source.grew(&trace.source)
                && trace.check_proof(&saved.chunk.proof, stats)?
            {
                let upgraded = SavedChunk {
                    run: saved.run,
                    source: trace.source.clone(),
                    chunk: saved.chunk,
                };
                self.save(&name, &upgraded);
                stats.reused_chunks += 1;
                return Ok(upgraded.chunk);
            }
        }
        let chunk = trace.decode(start, trace.source.len, before, stats)?;
        if chunk.proof.end > start && trace.source.revision.is_some() {
            let saved = SavedChunk {
                run: trace.run,
                source: trace.source.clone(),
                chunk,
            };
            self.save(&name, &saved);
            stats.indexed_chunks += 1;
            return Ok(saved.chunk);
        }
        Ok(chunk)
    }

    /// On a different source stamp the resume cursor also needs its already
    /// traversed prefix. Validate the previously indexed boundaries and
    /// their source bytes before using any saved decoder state.
    pub fn verify_prefix(
        &self,
        trace: &mut Trace,
        end: u64,
        state: &Decoder,
        stats: &mut IoCount,
    ) -> io::Result<bool> {
        let mut start = 0;
        let mut decoder = Decoder::default();
        while start < end {
            let name = format!("{}-{start}.json", trace.run);
            let saved = self
                .0
                .as_ref()
                .and_then(|dir| read_state::<SavedChunk>(dir, OsStr::new(&name), stats));
            let chunk = if let Some(saved) = saved
                && saved.run == trace.run
                && saved.chunk.before == decoder
                && saved.chunk.proof.start == start
                && saved.chunk.proof.end > start
                && saved.chunk.proof.end <= end
                && trace.check_proof(&saved.chunk.proof, stats)?
            {
                saved.chunk
            } else {
                trace.decode(start, end, &decoder, stats)?
            };
            if chunk.proof.end <= start || chunk.partial_tail {
                return Ok(false);
            }
            start = chunk.proof.end;
            decoder = chunk.after;
        }
        Ok(&decoder == state)
    }

    fn save(&self, name: &str, entry: &SavedChunk) {
        if let Some(dir) = &self.0 {
            let _ = write_state(dir, OsStr::new(name), entry, false);
        }
    }
}

fn read_state<T: DeserializeOwned + Serialize>(
    dir: &ConfinedDir,
    name: &OsStr,
    stats: &mut IoCount,
) -> Option<T> {
    let file = dir.child_file(name).ok()?;
    let len = file.metadata().ok()?.len();
    if len > MAX_INDEX_FILE {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_INDEX_FILE + 1).read_to_end(&mut bytes).ok()?;
    stats.index_bytes += bytes.len() as u64;
    if bytes.len() as u64 > MAX_INDEX_FILE {
        return None;
    }
    let entry: Sealed<T> = serde_json::from_slice(&bytes).ok()?;
    (ContentDigest::sha256_bytes(&serde_json::to_vec(&entry.value).ok()?) == entry.digest)
        .then_some(entry.value)
}

fn write_state<T: Serialize>(
    dir: &ConfinedDir,
    name: &OsStr,
    value: &T,
    durable: bool,
) -> io::Result<()> {
    let digest = ContentDigest::sha256_bytes(&serde_json::to_vec(value)?);
    let bytes = serde_json::to_vec(&Sealed { value, digest })?;
    if bytes.len() as u64 > MAX_INDEX_FILE {
        return Err(io::Error::other("dialogue index entry too large"));
    }
    dir.write_state_file(name, &bytes, durable)
}

pub(super) struct Trace {
    pub run: RunId,
    pub source: Source,
    file: File,
}

impl Trace {
    pub fn open(directory: &ConfinedDir, run: RunId) -> io::Result<Self> {
        let file = directory.child_file(OsStr::new(&format!("{run}.jsonl")))?;
        let source = Source::sample(&file)?;
        Ok(Self { run, source, file })
    }

    /// Another append can land while a page is assembled. The handle's
    /// original end remains the bound for this page.
    pub fn still_available(&self, directory: &ConfinedDir) -> bool {
        let Ok(current) = Self::open(directory, self.run) else {
            return false;
        };
        self.source.exact(&current.source)
            || self.source.grew(&current.source)
            || (self.source.revision.is_none() && self.source == current.source)
    }

    pub fn check_proof(&mut self, proof: &Proof, stats: &mut IoCount) -> io::Result<bool> {
        let Some(len) = proof.end.checked_sub(proof.start) else {
            return Ok(false);
        };
        if proof.end > self.source.len || len > CHUNK_BYTES + LINE_LIMIT as u64 {
            return Ok(false);
        }
        self.file.seek(SeekFrom::Start(proof.start))?;
        let mut bytes = self.file.by_ref().take(len);
        let mut digest = Sha256::new();
        let mut block = [0; 8192];
        loop {
            let count = bytes.read(&mut block)?;
            if count == 0 {
                break;
            }
            digest.update(&block[..count]);
            stats.source_bytes += count as u64;
        }
        Ok(bytes.limit() == 0 && format!("{:x}", digest.finalize()) == proof.digest)
    }

    pub fn event(&mut self, item: &Candidate, stats: &mut IoCount) -> Option<RuntimeEventEnvelope> {
        let search = item.message.search.as_ref()?;
        let (row, digest) = self.read_message(&item.message, stats)?;
        (digest == search.digest).then_some(row)
    }

    fn read_message(
        &mut self,
        m: &Message,
        stats: &mut IoCount,
    ) -> Option<(RuntimeEventEnvelope, ContentDigest)> {
        if m.len as usize > LINE_LIMIT || m.offset.checked_add(m.len as u64)? > self.source.len {
            return None;
        }
        self.file.seek(SeekFrom::Start(m.offset)).ok()?;
        let mut bytes = vec![0; m.len as usize];
        self.file.read_exact(&mut bytes).ok()?;
        stats.source_bytes += bytes.len() as u64;
        let row: RuntimeEventEnvelope = serde_json::from_slice(&bytes).ok()?;
        (row.run_id == self.run && row.seq == m.seq)
            .then(|| (row, ContentDigest::sha256_bytes(&bytes)))
    }

    fn decode(
        &mut self,
        start: u64,
        limit: u64,
        before: &Decoder,
        stats: &mut IoCount,
    ) -> io::Result<Chunk> {
        if start > limit || limit > self.source.len {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "journal was truncated",
            ));
        }
        self.file.seek(SeekFrom::Start(start))?;
        let mut reader = BufReader::new(self.file.by_ref().take(limit - start));
        let mut chunk = Chunk {
            before: before.clone(),
            after: before.clone(),
            proof: Proof {
                start,
                end: start,
                digest: String::new(),
            },
            candidates: Vec::new(),
            gaps: Vec::new(),
            gaps_omitted: 0,
            partial_tail: false,
        };
        let mut line = Vec::new();
        let mut digest = Sha256::new();
        while chunk.proof.end - start < CHUNK_BYTES {
            line.clear();
            let len = reader
                .by_ref()
                .take(LINE_LIMIT as u64)
                .read_until(b'\n', &mut line)?;
            if len == 0 {
                if chunk.after.skipping_oversized {
                    chunk.partial_tail = true;
                    chunk.gap(self.run, chunk.proof.end, GapKind::PartialRow);
                }
                break;
            }
            stats.source_bytes += len as u64;
            let offset = chunk.proof.end;
            let terminated = line.ends_with(b"\n");
            let oversized = len == LINE_LIMIT && !terminated;
            if !terminated && !oversized && !chunk.after.skipping_oversized {
                chunk.partial_tail = true;
                chunk.gap(self.run, offset, GapKind::PartialRow);
                break;
            }
            chunk.proof.end += len as u64;
            digest.update(&line);
            if oversized || chunk.after.skipping_oversized {
                if !chunk.after.skipping_oversized {
                    chunk.gap(self.run, offset, GapKind::OversizeRow);
                }
                chunk.after.skipping_oversized = !terminated;
            } else if line
                .strip_suffix(b"\n")
                .and_then(|line| line.strip_suffix(b"\r"))
                .map_or(len - 1, <[u8]>::len)
                > agent_storage::MAX_TAIL_LINE_BYTES
            {
                chunk.gap(self.run, offset, GapKind::OversizeRow);
            } else if let Ok(row) = serde_json::from_slice::<RuntimeEventEnvelope>(&line) {
                chunk.row(self.run, offset, &line, row);
            } else if !line.iter().all(u8::is_ascii_whitespace) {
                chunk.gap(self.run, offset, GapKind::UndecodableRow);
            }
        }
        chunk.proof.digest = format!("{:x}", digest.finalize());
        if chunk.proof.end > start {
            chunk.after.prefix = Some(chunk.proof.extend_prefix(before.prefix.as_ref()));
        }
        // Assistant drafts can be superseded or aborted. Compute their
        // search mask and locator digest only when a commit selects one.
        drop(reader);
        for candidate in chunk
            .candidates
            .iter_mut()
            .filter(|candidate| candidate.assistant)
        {
            if let Some((row, digest)) = self.read_message(&candidate.message, stats)
                && let RuntimeEvent::AssistantMessage { content } = row.event
            {
                candidate.message.search = Some(MessageSearch {
                    mask: TextMask::new(&content.to_lowercase()),
                    digest,
                });
            }
        }
        Ok(chunk)
    }
}

impl Chunk {
    fn gap(&mut self, run: RunId, offset: u64, kind: GapKind) {
        self.after.assistant = None;
        if self.gaps.len() >= MAX_STORED_GAPS {
            self.gaps_omitted += 1;
        } else {
            self.gaps.push(Gap {
                run_id: run,
                offset,
                kind,
            });
        }
    }

    fn row(&mut self, run: RunId, offset: u64, bytes: &[u8], row: RuntimeEventEnvelope) {
        if row.run_id != run {
            self.gap(run, offset, GapKind::WrongRun);
            return;
        }
        if let Some(previous) = self.after.last_seq {
            if row.seq <= previous {
                self.gap(run, offset, GapKind::SequenceGap);
                return;
            }
            if previous.checked_add(1) != Some(row.seq) {
                self.gap(run, offset, GapKind::SequenceGap);
            }
        } else if row.seq != 1 {
            self.gap(run, offset, GapKind::SequenceGap);
        }
        self.after.last_seq = Some(row.seq);
        let message = |text: Option<&str>| Message {
            offset,
            len: bytes.len() as u32,
            seq: row.seq,
            search: text.map(|text| MessageSearch {
                mask: TextMask::new(&text.to_lowercase()),
                digest: ContentDigest::sha256_bytes(bytes),
            }),
        };
        let (accepted, assistant, sealed_body) = match row.event {
            RuntimeEvent::UserMessageAccepted { input }
                if input.source == InputSource::User
                    && matches!(
                        input.lifecycle,
                        InputLifecycle::Applied | InputLifecycle::InterruptCommitted
                    ) =>
            {
                // For a real dialogue the interruption settles the same
                // applied input. Commands do not replace that dialogue id.
                if input.kind == InputKind::Dialogue {
                    if input.input_id.is_some() && input.input_id == self.after.last_dialogue {
                        return;
                    }
                    self.after.last_dialogue = input.input_id;
                }
                (
                    Some(message(Some(&input.preview))),
                    false,
                    input.body_ref.is_some(),
                )
            }
            RuntimeEvent::AssistantMessage { .. } => {
                self.after.assistant = Some(message(None));
                return;
            }
            RuntimeEvent::RuntimeCommitBarrier {
                kind: RuntimeCommitKind::RunStart,
                ..
            } => {
                self.after.explicit_commits = true;
                self.after.assistant = None;
                return;
            }
            RuntimeEvent::RuntimeCommitBarrier {
                kind: RuntimeCommitKind::Turn,
                ..
            } => {
                self.after.explicit_commits = true;
                (self.after.assistant.take(), true, false)
            }
            RuntimeEvent::TurnCompleted if !self.after.explicit_commits => {
                (self.after.assistant.take(), true, false)
            }
            RuntimeEvent::TurnCancelled { .. }
            | RuntimeEvent::TurnFailed { .. }
            | RuntimeEvent::TurnCommitFailed { .. } => {
                self.after.assistant = None;
                return;
            }
            _ => return,
        };
        if let Some(message) = accepted {
            self.candidates.push(Candidate {
                end: self.proof.end,
                message,
                assistant,
                sealed_body,
            });
        }
    }
}

impl Proof {
    fn extend_prefix(&self, prefix: Option<&ContentDigest>) -> ContentDigest {
        ContentDigest::sha256_bytes(
            format!(
                "{}/{}/{}/{}",
                prefix.map(ToString::to_string).unwrap_or_default(),
                self.start,
                self.end,
                self.digest
            )
            .as_bytes(),
        )
    }
}

impl Candidate {
    pub fn possible_match(&self, query: TextMask) -> bool {
        self.sealed_body
            || self
                .message
                .search
                .as_ref()
                .is_none_or(|search| search.mask.contains(query))
    }

    pub fn offset(&self) -> u64 {
        self.message.offset
    }
}

/// Fixed-size substring prefilter. Positives always read and match the actual
/// source event, including sealed user input through Workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct TextMask([u64; 4]);

impl TextMask {
    pub fn new(text: &str) -> Self {
        let mut mask = [0; 4];
        for window in text.as_bytes().windows(3) {
            let hash =
                (window[0] as usize * 29 + window[1] as usize * 67 + window[2] as usize) & 255;
            mask[hash / 64] |= 1 << (hash % 64);
        }
        Self(mask)
    }

    fn contains(self, query: Self) -> bool {
        self.0
            .into_iter()
            .zip(query.0)
            .all(|(available, required)| available & required == required)
    }
}
