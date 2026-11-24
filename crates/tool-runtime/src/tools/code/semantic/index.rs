use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_contracts::{AgentError, AgentResult, CancellationToken, ContentDigest};
use serde::Deserialize;
use tokio::io::AsyncReadExt;

const BUNDLE_SCHEMA: &str = "agent.scip-index.v1";
const MAX_INDEX_BYTES: u64 = 16 * 1024 * 1024;
const MAX_INPUT_FILES: usize = 4_096;
const MAX_OCCURRENCES: usize = 250_000;
pub(super) const MAX_SOURCE_READ_BYTES: usize = 64 * 1024 * 1024;

pub(super) struct IndexSource {
    path: PathBuf,
    parsed: tokio::sync::Mutex<Option<Arc<Snapshot>>>,
    pinned: Option<ContentDigest>,
}

pub(super) struct LoadedIndex {
    pub(super) snapshot: Arc<Snapshot>,
    pub(super) read_and_hash: Duration,
    pub(super) parse: Option<Duration>,
    pub(super) pinned_cache_hit: bool,
}

impl IndexSource {
    pub(super) fn new(path: PathBuf, workspace: &Path) -> AgentResult<Self> {
        if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
            return Err(AgentError::InvalidRequest(
                "semantic index must be an absolute operator-configured file path".into(),
            ));
        }
        let parent = path
            .parent()
            .ok_or_else(|| invalid("index needs a file parent"))?;
        let parent = parent
            .canonicalize()
            .map_err(|_| invalid("index parent is unavailable"))?;
        let workspace = workspace
            .canonicalize()
            .map_err(|_| invalid("workspace root is unavailable"))?;
        if parent.starts_with(workspace) {
            return Err(invalid("index must be stored outside the model workspace"));
        }
        let file_name = path
            .file_name()
            .ok_or_else(|| invalid("index needs a file name"))?;
        Ok(Self {
            path: parent.join(file_name),
            parsed: Default::default(),
            pinned: pinned_digest(file_name),
        })
    }

    pub(super) async fn load(&self, cancel: &CancellationToken) -> AgentResult<LoadedIndex> {
        let pinned_cache = if self.pinned.is_some() {
            // Share a single initial read and parse of this revision.
            let cached = self.lock_cache(cancel).await?;
            if let Some(snapshot) = cached.as_ref() {
                return Ok(LoadedIndex {
                    snapshot: snapshot.clone(),
                    read_and_hash: Duration::ZERO,
                    parse: None,
                    pinned_cache_hit: true,
                });
            }
            Some(cached)
        } else {
            None
        };
        let started = Instant::now();
        let bytes = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(AgentError::Cancelled),
            result = read_index(&self.path) => result.map_err(|error| AgentError::Io(format!("read semantic index: {error}")))?,
        };
        let hash =
            tokio::task::spawn_blocking(move || (ContentDigest::sha256_bytes(&bytes), bytes));
        let (digest, bytes) = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(AgentError::Cancelled),
            result = hash => result.map_err(|_| AgentError::Tool("semantic index hash worker stopped".into()))?,
        };
        let read_and_hash = started.elapsed();
        if self.pinned.is_some_and(|expected| expected != digest) {
            return Err(invalid(
                "pinned bundle bytes do not match the configured SHA-256",
            ));
        }
        let mut cached = match pinned_cache {
            Some(cached) => cached,
            None => self.lock_cache(cancel).await?,
        };
        if let Some(parsed) = cached.as_ref().filter(|index| index.digest == digest) {
            return Ok(LoadedIndex {
                snapshot: parsed.clone(),
                read_and_hash,
                parse: None,
                pinned_cache_hit: false,
            });
        }
        let started = Instant::now();
        let parse = tokio::task::spawn_blocking(move || Snapshot::parse(&bytes, digest));
        let snapshot = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(AgentError::Cancelled),
            result = parse => result.map_err(|_| AgentError::Tool("semantic index parser stopped".into()))??,
        };
        let snapshot = Arc::new(snapshot);
        *cached = Some(snapshot.clone());
        Ok(LoadedIndex {
            snapshot,
            read_and_hash,
            parse: Some(started.elapsed()),
            pinned_cache_hit: false,
        })
    }

    async fn lock_cache(
        &self,
        cancel: &CancellationToken,
    ) -> AgentResult<tokio::sync::MutexGuard<'_, Option<Arc<Snapshot>>>> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(AgentError::Cancelled),
            guard = self.parsed.lock() => Ok(guard),
        }
    }
}

/// The operator selects a fixed bundle revision by its full SHA-256.
/// Ordinary filenames continue to select the current bytes at a path.
fn pinned_digest(file_name: &std::ffi::OsStr) -> Option<ContentDigest> {
    file_name
        .to_str()?
        .strip_prefix("scip-sha256-")?
        .strip_suffix(".json")?
        .parse()
        .ok()
}

async fn read_index(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut options = tokio::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    #[cfg(windows)]
    options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    let file = options.open(path).await?;
    let metadata = file.metadata().await?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(std::io::Error::other("index is a reparse point"));
        }
    }
    if !metadata.is_file() || metadata.len() > MAX_INDEX_BYTES {
        return Err(std::io::Error::other(
            "expected a regular, bounded index file",
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_INDEX_BYTES + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() as u64 > MAX_INDEX_BYTES {
        return Err(std::io::Error::other("index grew beyond its byte cap"));
    }
    Ok(bytes)
}

pub(super) struct Snapshot {
    pub(super) digest: ContentDigest,
    pub(super) inputs: BTreeMap<String, ContentDigest>,
    pub(super) documents: BTreeMap<String, Document>,
    global_symbols: HashMap<Arc<str>, Vec<usize>>,
    document_paths: Vec<String>,
}

impl Snapshot {
    fn parse(bytes: &[u8], digest: ContentDigest) -> AgentResult<Self> {
        let bundle: Bundle =
            serde_json::from_slice(bytes).map_err(|error| invalid(error.to_string()))?;
        if bundle.schema != BUNDLE_SCHEMA
            || bundle.inputs.is_empty()
            || bundle.inputs.len() > MAX_INPUT_FILES
        {
            return Err(invalid("unsupported schema or input count"));
        }
        let mut inputs = BTreeMap::new();
        for input in bundle.inputs {
            if !ordinary_source_path(&input.path)
                || inputs.insert(input.path, input.sha256).is_some()
            {
                return Err(invalid("invalid or duplicate input path"));
            }
        }
        let mut documents = BTreeMap::new();
        let mut global_symbols = HashMap::<Arc<str>, Vec<usize>>::new();
        let mut document_paths = Vec::new();
        let mut occurrences = 0_usize;
        for document in bundle.index.documents {
            if !inputs.contains_key(&document.relative_path) {
                return Err(invalid("indexed document lacks a source revision"));
            }
            let encoding =
                Encoding::resolve(document.position_encoding, bundle.default_position_encoding)?;
            occurrences = occurrences.saturating_add(document.occurrences.len());
            if occurrences > MAX_OCCURRENCES {
                return Err(invalid("occurrence count exceeds its cap"));
            }
            let mut parsed = document
                .occurrences
                .into_iter()
                .filter(|row| !row.symbol.is_empty())
                .map(Occurrence::try_from)
                .collect::<AgentResult<Vec<_>>>()?;
            parsed.sort_by_key(|row| (row.range.start, row.range.end));
            let number = document_paths.len();
            document_paths.push(document.relative_path.clone());
            for row in &mut parsed {
                if row.symbol.starts_with("local ") {
                    continue;
                }
                match global_symbols.entry(row.symbol.clone()) {
                    std::collections::hash_map::Entry::Occupied(mut entry) => {
                        row.symbol = entry.key().clone();
                        let paths = entry.get_mut();
                        if paths.last() != Some(&number) {
                            paths.push(number);
                        }
                    }
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        entry.insert(vec![number]);
                    }
                }
            }
            if documents
                .insert(
                    document.relative_path,
                    Document {
                        encoding,
                        occurrences: parsed,
                    },
                )
                .is_some()
            {
                return Err(invalid("duplicate indexed document"));
            }
        }
        if documents.is_empty() {
            return Err(invalid("no indexed documents"));
        }
        Ok(Self {
            digest,
            inputs,
            documents,
            global_symbols,
            document_paths,
        })
    }

    pub(super) fn symbol_documents<'a>(&'a self, symbol: &SymbolIdentity<'a>) -> Vec<&'a str> {
        match symbol {
            SymbolIdentity::Local { path, .. } => vec![path],
            SymbolIdentity::Global(symbol) => self
                .global_symbols
                .get(*symbol)
                .into_iter()
                .flatten()
                .map(|number| self.document_paths[*number].as_str())
                .collect(),
        }
    }
}

pub(super) fn ordinary_source_path(path: &str) -> bool {
    path.len() <= 512
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
        && !crate::tools::ordinary_view_blocked(path)
}

fn invalid(message: impl std::fmt::Display) -> AgentError {
    AgentError::InvalidRequest(format!("invalid semantic index: {message}"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bundle {
    schema: String,
    inputs: Vec<Input>,
    default_position_encoding: Option<Encoding>,
    index: ScipIndex,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    path: String,
    sha256: ContentDigest,
}

#[derive(Deserialize)]
struct ScipIndex {
    documents: Vec<ScipDocument>,
}

#[derive(Deserialize)]
struct ScipDocument {
    relative_path: String,
    #[serde(default)]
    position_encoding: u8,
    #[serde(default)]
    occurrences: Vec<ScipOccurrence>,
}

#[derive(Deserialize)]
struct ScipOccurrence {
    #[serde(default)]
    range: Vec<u32>,
    #[serde(rename = "TypedRange")]
    typed_range: Option<TypedRange>,
    #[serde(default)]
    symbol: String,
    #[serde(default)]
    symbol_roles: u32,
}

#[derive(Deserialize)]
enum TypedRange {
    SingleLineRange {
        #[serde(default)]
        line: u32,
        #[serde(default)]
        start_character: u32,
        #[serde(default)]
        end_character: u32,
    },
    MultiLineRange {
        #[serde(default)]
        start_line: u32,
        #[serde(default)]
        start_character: u32,
        #[serde(default)]
        end_line: u32,
        #[serde(default)]
        end_character: u32,
    },
}

pub(super) struct Document {
    pub(super) encoding: Encoding,
    pub(super) occurrences: Vec<Occurrence>,
}

pub(super) enum SymbolAt<'a> {
    Missing,
    Ambiguous,
    Resolved(SymbolIdentity<'a>),
}

impl Document {
    pub(super) fn symbol_at<'a>(&'a self, path: &'a str, position: SourcePosition) -> SymbolAt<'a> {
        let covering = || {
            self.occurrences
                .iter()
                .take_while(|item| item.range.start <= position)
                .filter(|item| item.range.contains(position))
        };
        let mut matches = covering();
        let Some(first) = matches.next() else {
            return SymbolAt::Missing;
        };
        let first_symbol = first.identity(path);
        let mut intersection = first.range;
        let mut distinct = false;
        for item in matches {
            intersection.start = intersection.start.max(item.range.start);
            intersection.end = intersection.end.min(item.range.end);
            distinct |= item.identity(path) != first_symbol;
        }
        if !distinct {
            return SymbolAt::Resolved(first_symbol);
        }

        // A module range can cover the entire file in rust-analyzer's
        // export. A narrower reported range wins if it is contained in
        // every candidate. Equal or incomparable conflicting ranges stay
        // ambiguous.
        let mut innermost = covering()
            .filter(|item| item.range == intersection)
            .map(|item| item.identity(path));
        match innermost.next() {
            Some(symbol) if innermost.all(|other| other == symbol) => SymbolAt::Resolved(symbol),
            _ => SymbolAt::Ambiguous,
        }
    }
}

pub(super) struct Occurrence {
    pub(super) range: SourceRange,
    symbol: Arc<str>,
    pub(super) is_definition: bool,
}

impl TryFrom<ScipOccurrence> for Occurrence {
    type Error = AgentError;

    fn try_from(row: ScipOccurrence) -> AgentResult<Self> {
        if row.symbol.len() > 4_096 {
            return Err(invalid("symbol exceeds its byte cap"));
        }
        let (line, column, end_line, end_column) = match row.typed_range {
            Some(TypedRange::SingleLineRange {
                line,
                start_character,
                end_character,
            }) => (line, start_character, line, end_character),
            Some(TypedRange::MultiLineRange {
                start_line,
                start_character,
                end_line,
                end_character,
            }) => (start_line, start_character, end_line, end_character),
            None => match row.range.as_slice() {
                [line, column, end] => (*line, *column, *line, *end),
                [line, column, end_line, end_column] => (*line, *column, *end_line, *end_column),
                _ => return Err(invalid("occurrence lacks a valid range")),
            },
        };
        let start = SourcePosition { line, column };
        let end = SourcePosition {
            line: end_line,
            column: end_column,
        };
        if start > end {
            return Err(invalid("occurrence range is reversed"));
        }
        Ok(Self {
            range: SourceRange { start, end },
            symbol: row.symbol.into(),
            is_definition: row.symbol_roles & 1 != 0,
        })
    }
}

#[derive(PartialEq, Eq)]
pub(super) enum SymbolIdentity<'a> {
    Global(&'a str),
    Local { path: &'a str, symbol: &'a str },
}

impl Occurrence {
    pub(super) fn identity<'a>(&'a self, path: &'a str) -> SymbolIdentity<'a> {
        if self.symbol.starts_with("local ") {
            SymbolIdentity::Local {
                path,
                symbol: &self.symbol,
            }
        } else {
            SymbolIdentity::Global(&self.symbol)
        }
    }
}

#[derive(Clone, Copy, Hash, PartialOrd, Ord, PartialEq, Eq)]
pub(super) struct SourcePosition {
    pub(super) line: u32,
    pub(super) column: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct SourceRange {
    pub(super) start: SourcePosition,
    pub(super) end: SourcePosition,
}

impl SourceRange {
    pub(super) fn contains(&self, position: SourcePosition) -> bool {
        self.start <= position && position < self.end
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Encoding {
    Utf8,
    Utf16,
    Utf32,
}

impl Encoding {
    fn resolve(raw: u8, fallback: Option<Self>) -> AgentResult<Self> {
        match raw {
            0 => fallback.ok_or_else(|| invalid("document position encoding is unspecified")),
            1 => Ok(Self::Utf8),
            2 => Ok(Self::Utf16),
            3 => Ok(Self::Utf32),
            _ => Err(invalid("document position encoding is unsupported")),
        }
    }

    fn units(self, ch: char) -> u32 {
        match self {
            Self::Utf8 => ch.len_utf8() as u32,
            Self::Utf16 => ch.len_utf16() as u32,
            Self::Utf32 => 1,
        }
    }

    pub(super) fn encode_position(
        self,
        source: &str,
        position: SourcePosition,
    ) -> Option<SourcePosition> {
        let line = source.lines().nth(position.line as usize)?;
        let column = line
            .chars()
            .take(position.column as usize)
            .map(|ch| self.units(ch))
            .sum();
        (line.chars().nth(position.column as usize).is_some())
            .then_some(SourcePosition { column, ..position })
    }

    pub(super) fn scalar_position(
        self,
        source: &str,
        position: SourcePosition,
    ) -> Option<SourcePosition> {
        let line = source.lines().nth(position.line as usize)?;
        let mut units = 0;
        for (column, ch) in line.chars().enumerate() {
            if units == position.column {
                return Some(SourcePosition {
                    column: column as u32,
                    ..position
                });
            }
            units += self.units(ch);
            if units > position.column {
                return None;
            }
        }
        (units == position.column).then_some(SourcePosition {
            column: line.chars().count() as u32,
            ..position
        })
    }
}
