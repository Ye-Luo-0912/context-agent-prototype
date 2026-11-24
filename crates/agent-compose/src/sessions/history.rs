use std::ffi::OsStr;
use std::io;
use std::path::Path;

use agent_contracts::{ContentDigest, RunId, RuntimeEvent};
use agent_workspace::{ConfinedDir, Workspace};
use serde::{Deserialize, Serialize};

mod index;

use index::{Candidate, Decoder, Index, Proof, Source, TextMask, Trace};

const MAX_GAPS_PER_SESSION: usize = 32;
const TRACE_DIRECTORY: &str = "traces";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapKind {
    OversizeRow,
    UndecodableRow,
    PartialRow,
    MissingRun,
    UnreadableRun,
    CursorRunUnavailable,
    CursorOffsetUnavailable,
    SourceChanged,
    TruncatedRun,
    WrongRun,
    SequenceGap,
    UnreadableInputBody,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Gap {
    pub run_id: RunId,
    pub offset: u64,
    pub kind: GapKind,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Position {
    pub run: RunId,
    catalog: ContentDigest,
    resume: Option<Resume>,
}

impl Position {
    fn before(run: RunId, catalog: ContentDigest) -> Self {
        Self {
            run,
            catalog,
            resume: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Resume {
    consumed: u64,
    before: Decoder,
    source: Source,
    proof: Proof,
}

#[derive(Clone, Copy)]
pub(super) struct Budget {
    bytes: u64,
    matches: usize,
    runs: usize,
}

impl Budget {
    pub fn new() -> Self {
        Self {
            bytes: 8 * 1024 * 1024,
            matches: 64,
            runs: 256,
        }
    }

    pub fn exhausted(self) -> bool {
        self.bytes == 0 || self.matches == 0 || self.runs == 0
    }

    pub fn consume(&mut self, page: &Page) {
        self.bytes = self.bytes.saturating_sub(page.work_bytes());
        self.matches = self.matches.saturating_sub(page.matches.len());
        self.runs = self.runs.saturating_sub(page.runs_scanned);
    }
}

#[derive(Debug, Default)]
pub(super) struct Page {
    pub next: Option<Position>,
    pub matches: Vec<super::SessionMessageMatch>,
    pub gaps: Vec<Gap>,
    pub gaps_omitted: usize,
    pub runs_scanned: usize,
    pub catalog_incomplete: bool,
    pub catalog_changed: bool,
    io: index::IoCount,
}

impl Page {
    fn gap(&mut self, run_id: RunId, offset: u64, kind: GapKind) {
        if self.gaps.len() < MAX_GAPS_PER_SESSION {
            self.gaps.push(Gap {
                run_id,
                offset,
                kind,
            });
        } else {
            self.gaps_omitted += 1;
        }
    }

    pub fn incomplete(&self) -> bool {
        self.gaps_omitted > 0
            || !self.gaps.is_empty()
            || self.catalog_incomplete
            || self.catalog_changed
    }

    pub fn work_bytes(&self) -> u64 {
        self.io.source_bytes.saturating_add(self.io.index_bytes)
    }

    pub fn source_bytes(&self) -> u64 {
        self.io.source_bytes
    }

    pub fn index_bytes(&self) -> u64 {
        self.io.index_bytes
    }

    pub fn reused_chunks(&self) -> usize {
        self.io.reused_chunks
    }

    pub fn indexed_chunks(&self) -> usize {
        self.io.indexed_chunks
    }
}

pub(super) async fn search(
    root: &Path,
    query: &str,
    from: Option<Position>,
    budget: Budget,
    checkpoint_run: RunId,
    event_cover: u64,
) -> anyhow::Result<Page> {
    let root = root.to_owned();
    let query = query.to_owned();
    Ok(tokio::task::spawn_blocking(move || {
        scan(&root, &query, from, budget, checkpoint_run, event_cover)
    })
    .await??)
}

fn scan(
    root: &Path,
    query: &str,
    from: Option<Position>,
    budget: Budget,
    checkpoint_run: RunId,
    event_cover: u64,
) -> io::Result<Page> {
    let directory = ConfinedDir::open_root(root)?;
    let index = Index::open(&directory);
    let traces = match directory.child_directory(OsStr::new(TRACE_DIRECTORY)) {
        Ok(traces) => Some(traces),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let mut surviving = Vec::new();
    if let Some(traces) = &traces {
        for entry in std::fs::read_dir(traces.display())? {
            let name = entry?.file_name();
            if let Some(stem) = name.to_str().and_then(|name| name.strip_suffix(".jsonl"))
                && let Ok(run) = stem.parse::<RunId>()
                && run.to_string() == stem
            {
                surviving.push(run);
            }
        }
        if !directory.still_child_directory(OsStr::new(TRACE_DIRECTORY), traces)? {
            return Err(io::Error::other(
                "trace directory changed during enumeration",
            ));
        }
    }
    surviving.sort_unstable_by_key(|run| run.0);
    surviving.dedup();
    let catalog = ContentDigest::sha256_bytes(&serde_json::to_vec(&surviving)?);
    let mut page = Page {
        catalog_changed: from
            .as_ref()
            .is_some_and(|position| position.catalog != catalog),
        ..Page::default()
    };
    let (mut runs, catalog_ok) = index.remember_runs(&surviving, &mut page.io);
    page.catalog_incomplete = !catalog_ok;
    // A checkpoint with an event frontier proves its run existed. Legacy
    // checkpoints may predate that frontier but still name a run in the store.
    if event_cover > 0 || !surviving.is_empty() {
        runs.push(checkpoint_run);
    }
    if let Some(cursor) = &from {
        runs.push(cursor.run);
    }
    runs.sort_unstable_by_key(|run| run.0);
    runs.dedup();

    let scanner = Scanner {
        root,
        index,
        query,
        catalog,
        mask: TextMask::new(query),
        budget,
    };
    for run in runs {
        let resume = from.as_ref().filter(|cursor| cursor.run == run);
        let offset = resume
            .and_then(|from| from.resume.as_ref())
            .map_or(0, |from| from.consumed);
        if surviving
            .binary_search_by_key(&run.0, |candidate| candidate.0)
            .is_err()
        {
            let kind = if resume.is_some() && run != checkpoint_run {
                GapKind::CursorRunUnavailable
            } else {
                GapKind::MissingRun
            };
            page.gap(run, offset, kind);
            continue;
        }
        if from.as_ref().is_some_and(|cursor| cursor.run.0 > run.0) {
            continue;
        }
        if page.runs_scanned > 0 && scanner.exhausted(&page) {
            page.next = Some(Position::before(run, scanner.catalog));
            break;
        }
        let Some(dir) = traces.as_ref() else { break };
        let Ok(mut trace) = Trace::open(dir, run) else {
            page.gap(run, offset, GapKind::UnreadableRun);
            continue;
        };
        page.runs_scanned += 1;
        let matched = page.matches.len();
        let required_sequence = if run == checkpoint_run {
            event_cover
        } else {
            0
        };
        let result = scanner.run(
            &mut trace,
            resume.and_then(|cursor| cursor.resume.as_ref()),
            required_sequence,
            &mut page,
        );
        if !trace.still_available(dir) {
            page.matches.truncate(matched);
            page.gap(run, offset, GapKind::SourceChanged);
            continue;
        }
        match result {
            Ok(Some(next)) => {
                page.next = Some(next);
                break;
            }
            Ok(None) => {}
            Err(_) => page.gap(run, offset, GapKind::UnreadableRun),
        }
    }
    if let Some(traces) = &traces
        && !directory.still_child_directory(OsStr::new(TRACE_DIRECTORY), traces)?
    {
        return Err(io::Error::other("trace directory changed during search"));
    }
    Ok(page)
}

struct Scanner<'a> {
    root: &'a Path,
    index: Index,
    query: &'a str,
    catalog: ContentDigest,
    mask: TextMask,
    budget: Budget,
}

impl Scanner<'_> {
    fn exhausted(&self, page: &Page) -> bool {
        page.runs_scanned >= self.budget.runs || self.chunk_budget_spent(page)
    }

    fn chunk_budget_spent(&self, page: &Page) -> bool {
        page.matches.len() >= self.budget.matches || page.work_bytes() >= self.budget.bytes
    }

    fn run(
        &self,
        trace: &mut Trace,
        resume: Option<&Resume>,
        required_sequence: u64,
        page: &mut Page,
    ) -> io::Result<Option<Position>> {
        let (mut start, mut before, mut consumed) = if let Some(cursor) = resume {
            if cursor.proof.start > cursor.consumed
                || cursor.consumed > cursor.proof.end
                || cursor.proof.end > trace.source.len
            {
                page.gap(trace.run, cursor.consumed, GapKind::CursorOffsetUnavailable);
                return Ok(None);
            }
            if !cursor.source.exact(&trace.source)
                && (!cursor.source.can_recheck(&trace.source)
                    || !self.index.verify_prefix(
                        trace,
                        cursor.proof.start,
                        &cursor.before,
                        &mut page.io,
                    )?
                    || !trace.check_proof(&cursor.proof, &mut page.io)?)
            {
                page.gap(trace.run, cursor.consumed, GapKind::SourceChanged);
                return Ok(None);
            }
            (cursor.proof.start, cursor.before.clone(), cursor.consumed)
        } else {
            (0, Decoder::default(), 0)
        };
        while start < trace.source.len {
            let chunk = self.index.chunk(trace, start, &before, &mut page.io)?;
            // An append can extend a previously short chunk. Previously
            // consumed positions are never yielded again.
            for gap in chunk.gaps.iter().filter(|g| g.offset >= consumed) {
                page.gap(gap.run_id, gap.offset, gap.kind);
            }
            page.gaps_omitted += chunk.gaps_omitted;
            let mut candidates = chunk
                .candidates
                .iter()
                .filter(|item| item.end > consumed)
                .peekable();
            let mut cursor_offset = chunk.proof.end;
            while let Some(candidate) = candidates.next() {
                if candidate.possible_match(self.mask) {
                    self.candidate(trace, candidate, page);
                }
                if self.chunk_budget_spent(page) && candidates.peek().is_some() {
                    cursor_offset = candidate.end;
                    break;
                }
            }
            let has_more = cursor_offset < chunk.proof.end
                || !chunk.partial_tail && chunk.proof.end < trace.source.len;
            if has_more && self.chunk_budget_spent(page) {
                return Ok(Some(Position {
                    run: trace.run,
                    catalog: self.catalog,
                    resume: Some(Resume {
                        consumed: cursor_offset,
                        before,
                        source: trace.source.clone(),
                        proof: chunk.proof,
                    }),
                }));
            }
            before = chunk.after;
            if chunk.partial_tail || chunk.proof.end <= start {
                break;
            }
            start = chunk.proof.end;
            consumed = start;
        }
        if before.covered_sequence() < required_sequence {
            page.gap(trace.run, trace.source.len, GapKind::TruncatedRun);
        }
        Ok(None)
    }

    fn candidate(&self, trace: &mut Trace, item: &Candidate, page: &mut Page) {
        let Some(row) = trace.event(item, &mut page.io) else {
            page.gap(trace.run, item.offset(), GapKind::SourceChanged);
            return;
        };
        let hit = match row.event {
            RuntimeEvent::AssistantMessage { content } if item.assistant => {
                content.to_lowercase().contains(self.query)
            }
            RuntimeEvent::UserMessageAccepted { input } if !item.assistant => {
                if input.preview.to_lowercase().contains(self.query) {
                    true
                } else if let Some(reference) = input.body_ref {
                    match Workspace::read_session_input(self.root, &reference) {
                        Ok(body) => {
                            page.io.source_bytes += body.len() as u64;
                            body.to_lowercase().contains(self.query)
                        }
                        Err(_) => {
                            page.gap(trace.run, item.offset(), GapKind::UnreadableInputBody);
                            false
                        }
                    }
                } else {
                    false
                }
            }
            _ => {
                page.gap(trace.run, item.offset(), GapKind::SourceChanged);
                false
            }
        };
        if hit {
            page.matches.push(super::SessionMessageMatch {
                run_id: trace.run,
                sequence: row.seq,
                role: if item.assistant { "assistant" } else { "user" },
            });
        }
    }
}
