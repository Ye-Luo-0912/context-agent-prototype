mod append;
mod artifact;
mod code;
mod context;
mod counterexample;
mod edit;
mod file_review;
mod fs;
mod git;
mod json_edit;
mod page;
mod patch;
mod process;
mod project_memory;
mod research;
mod search;
mod session;
mod shell;
mod stream;
mod task;
mod task_manage;
mod task_notes;
mod validation_report;
mod verify;
mod view;

pub(crate) use append::AppendTool;
pub(crate) use artifact::ArtifactReadTool;
pub(crate) use code::semantic;
pub(crate) use code::{CodeDiagnosticsTool, CodeSymbolsTool};
pub(crate) use context::ContextManageTool;
pub(crate) use counterexample::CounterexampleTool;
pub(crate) use edit::EditReplaceTool;
pub(crate) use file_review::FileReviewTool;
pub(crate) use fs::{FsListTool, FsMkdirTool, FsReadTool, FsWriteTool};
pub(crate) use git::{GitDiffTool, GitStatusTool};
pub(crate) use json_edit::JsonEditTool;
pub(crate) use patch::EditPatchTool;
pub(crate) use process::{
    ProcessInvocation, ProcessRunTool,
    outcome_equivalence_material as process_outcome_equivalence_material, resolve_program,
    verification_executable_identity,
};
pub(crate) use project_memory::ProjectMemoryTool;
pub(crate) use research::ResearchRequestTool;
pub(crate) use search::SearchGrepTool;
pub(crate) use session::{
    ProcessSessionTool, SessionRegistry, SessionSlot, drain_sessions, session_inventory,
};
pub use shell::{ShellDialect, ShellKind};
pub(crate) use shell::{
    ShellExecTool, outcome_equivalence_material as shell_outcome_equivalence_material,
};
pub(crate) use task::TaskCompleteTool;
pub(crate) use task_manage::TaskManageTool;
pub(crate) use task_notes::TaskNotesTool;
pub(crate) use verify::VerificationRunTool;
pub(crate) use view::{
    hidden_path_output, is_hidden_name, is_not_found_error, missing_parent_output,
    missing_path_output, ordinary_view_blocked,
};

use agent_contracts::{
    AgentError, AgentResult, CancellationToken, OperationEffectContext, RunId, ToolExecutionFacts,
    ToolOutcome, ToolSpec, is_non_transactional_process_tool, process_spawn_is_covered,
};
use agent_process::kill_process_tree;
use agent_workspace::Workspace;
use async_trait::async_trait;
use serde_json::Value;
use std::borrow::Cow;
use std::path::Path;
use tokio::fs as tokio_fs;
use tokio::io::AsyncReadExt;

/// The explicit workspace-mutation bound builtin producers assert about
/// their own results. It mirrors the builtin-name table; every builtin
/// now stamps its bound natively, including `process.session` as
/// `may_mutate=true` (Unknown footprint, matching `shell.exec` and
/// `process.run`) so session children that write workspace files are not
/// silently treated as read-only.
pub(crate) fn builtin_bound(may_mutate_workspace: bool) -> ToolExecutionFacts {
    ToolExecutionFacts::empty()
        .with_verification(false)
        .with_mutation_bound(may_mutate_workspace)
}

/// Lock the handler-native facts channel to the legacy key derivation for
/// one stamped output: the two channels must agree until legacy stamps are
/// retired. Test-only.
#[cfg(test)]
pub(super) fn assert_native_facts_match_derivation(output: &agent_contracts::ToolOutput) {
    let native = output
        .native_execution_facts()
        .expect("handler must stamp native facts");
    let derived = crate::BuiltinToolDispatcher::translate_stamped_execution_facts(output);
    // Body spans have no legacy metadata equivalent. Their phase, bounds,
    // digest and final-byte checks are covered by the native contract tests.
    let mut legacy_native = serde_json::to_value(&native).unwrap();
    let fields = legacy_native.as_object_mut().unwrap();
    fields.remove("rendered_file_bodies");
    // Native search versions and membership do not have legacy metadata.
    fields.remove("search_observation");
    assert_eq!(
        legacy_native,
        serde_json::to_value(&derived).unwrap(),
        "native facts diverge from derivation for {}",
        output.tool_name
    );
}

/// Directories the workspace scanners skip by default, so build artifacts
/// and runtime state never pollute the working set.
pub(crate) const IGNORED_DIRS: &[&str] = &[
    ".git",
    ".focus-agent",
    "target",
    "node_modules",
    "vendor",
    "dist",
    "build",
    ".idea",
    ".vscode",
];

pub(crate) fn is_ignored_dir(name: &str) -> bool {
    IGNORED_DIRS.contains(&name)
}

/// 每处理这么多目录项就协作让出一次，让 `search.grep` 的取消能打断 walk。
const WALK_YIELD_EVERY: u32 = 32;
const MAX_WALK_ENTRIES: usize = 50_000;
const MAX_WALK_PATH_BYTES: usize = 8 * 1024 * 1024;

/// Depth-first walk collecting regular files under `root`, honoring
/// `IGNORED_DIRS` and stopping once `budget` files have been collected.
///
/// `cancel` 为 `Some` 时在目录项之间检查 token 并协作让出；已收集的路径留在
/// `out` 中。`code.symbols` 传 `None`，walk 语义与取消前一致。
pub(crate) async fn walk_files(
    root: &Path,
    out: &mut Vec<std::path::PathBuf>,
    budget: &mut usize,
    cancel: Option<&CancellationToken>,
) -> AgentResult<bool> {
    walk_files_bounded(
        root,
        out,
        budget,
        cancel,
        MAX_WALK_ENTRIES,
        MAX_WALK_PATH_BYTES,
    )
    .await
}

// Returns true if traversal stopped at a resource cap. Empty directories,
// ignored entries and long path names all consume bounded scan resources.
async fn walk_files_bounded(
    root: &Path,
    out: &mut Vec<std::path::PathBuf>,
    budget: &mut usize,
    cancel: Option<&CancellationToken>,
    mut entries_left: usize,
    mut path_bytes_left: usize,
) -> AgentResult<bool> {
    let mut stack: Vec<std::path::PathBuf> = vec![root.to_path_buf()];
    let mut entries_since_yield = 0u32;
    while let Some(dir) = stack.pop() {
        if *budget == 0 {
            return Ok(true);
        }
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Ok(false);
        }
        let mut reader = tokio_fs::read_dir(&dir)
            .await
            .map_err(|e| AgentError::Io(format!("read dir {}: {e}", dir.display())))?;
        while let Some(entry) = reader
            .next_entry()
            .await
            .map_err(|e| AgentError::Io(format!("read dir entry: {e}")))?
        {
            if *budget == 0 {
                return Ok(true);
            }
            if entries_left == 0 {
                return Ok(true);
            }
            entries_left -= 1;
            if let Some(token) = cancel {
                if token.is_cancelled() {
                    return Ok(false);
                }
                entries_since_yield += 1;
                if entries_since_yield >= WALK_YIELD_EVERY {
                    entries_since_yield = 0;
                    tokio::task::yield_now().await;
                }
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let path_bytes = path.as_os_str().as_encoded_bytes().len();
            if path_bytes > path_bytes_left {
                return Ok(true);
            }
            path_bytes_left -= path_bytes;
            let file_type = entry
                .file_type()
                .await
                .map_err(|e| AgentError::Io(format!("file type: {e}")))?;
            if file_type.is_dir() {
                if is_ignored_dir(&name) {
                    continue;
                }
                stack.push(path);
            } else if file_type.is_file() {
                *budget = budget.saturating_sub(1);
                out.push(path);
            }
        }
    }
    Ok(false)
}

/// Render a path relative to the workspace with forward slashes, so tool
/// results are stable across platforms.
pub(crate) fn display_relative(workspace: &Workspace, path: &Path) -> String {
    path.strip_prefix(workspace.root())
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Read a workspace-relative UTF-8 file through the same confined handle
/// and byte ceiling `fs.read` uses. Oversized, unreadable, or non-UTF-8
/// files return `None` so callers can record a skip instead of treating
/// later OutputBroker clipping as a memory bound.
pub(crate) async fn read_confined_utf8(
    workspace: &Workspace,
    relative: &str,
    max_bytes: u64,
) -> AgentResult<Option<String>> {
    let confined = match workspace.confined_open_read(relative).await {
        Ok(confined) => confined,
        Err(_) => return Ok(None),
    };
    let metadata = match confined.metadata() {
        Ok(metadata) => metadata,
        Err(_) => return Ok(None),
    };
    if metadata.len() > max_bytes {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    if confined
        .into_tokio()
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .await
        .is_err()
    {
        return Ok(None);
    }
    if bytes.len() as u64 > max_bytes {
        return Ok(None);
    }
    Ok(String::from_utf8(bytes).ok())
}

/// Quote untrusted workspace text before placing it in a line-oriented model
/// protocol. Workspace paths can contain spaces and, on Unix, newlines; JSON
/// string syntax keeps them from forging adjacent `revision=` fields.
pub(crate) fn model_json_string(value: &str) -> String {
    serde_json::to_string(value).expect("serializing a Rust string cannot fail")
}

/// The file-revision identity shared by the read and patch tools: the
/// SHA-256 of the file's bytes as a lowercase hex string. `fs.read`
/// reports it (`revision`), and `edit.patch` requires it as
/// `base_revision`, so an edit is refused unless the file is exactly the
/// revision the model based its change on the file-revision
/// semantics).
pub(crate) fn content_digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// The line-ending shape of the current on-disk text. Exact edits preserve
/// a uniform target style; mixed files use logical newline-token matching
/// and reconstruct only the matched region's physical EOL sequence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LineEnding {
    None,
    Lf,
    CrLf,
    Mixed,
}

impl LineEnding {
    pub(crate) fn detect(text: &str) -> Self {
        let bytes = text.as_bytes();
        let mut lf = 0usize;
        let mut crlf = 0usize;
        let mut lone_cr = 0usize;
        let mut index = 0usize;
        while index < bytes.len() {
            match bytes[index] {
                b'\r' if bytes.get(index + 1) == Some(&b'\n') => {
                    crlf += 1;
                    index += 2;
                }
                b'\r' => {
                    lone_cr += 1;
                    index += 1;
                }
                b'\n' => {
                    lf += 1;
                    index += 1;
                }
                _ => index += 1,
            }
        }
        match (lf, crlf, lone_cr) {
            (0, 0, 0) => Self::None,
            (0, _, 0) => Self::CrLf,
            (_, 0, 0) => Self::Lf,
            _ => Self::Mixed,
        }
    }

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Lf => "lf",
            Self::CrLf => "crlf",
            Self::Mixed => "mixed",
        }
    }
}

/// Exact byte-shape observations for one UTF-8 revision. These describe the
/// content, not whether an edit satisfied the user's requirement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct TextShape {
    pub(crate) bytes: usize,
    /// Unicode scalar values in the entire raw UTF-8 revision, including EOLs.
    pub(crate) chars: usize,
    pub(crate) line_count: usize,
    pub(crate) eof: &'static str,
    pub(crate) trailing_newlines: usize,
}

impl TextShape {
    pub(crate) fn new(text: &str) -> Self {
        let bytes = text.as_bytes();
        let eof = if bytes.ends_with(b"\r\n") {
            "crlf"
        } else if bytes.ends_with(b"\n") {
            "lf"
        } else if bytes.ends_with(b"\r") {
            "cr"
        } else {
            "none"
        };
        let mut end = bytes.len();
        let mut trailing_newlines = 0;
        while end > 0 {
            match bytes[end - 1] {
                b'\n' => {
                    end -= 1;
                    if end > 0 && bytes[end - 1] == b'\r' {
                        end -= 1;
                    }
                }
                b'\r' => end -= 1,
                _ => break,
            }
            trailing_newlines += 1;
        }
        Self {
            bytes: bytes.len(),
            chars: text.chars().count(),
            line_count: text.lines().count(),
            eof,
            trailing_newlines,
        }
    }

    pub(crate) fn render(self) -> String {
        format!(
            "text_bytes={} eof={} trailing_newlines={} file_text_chars={}",
            self.bytes, self.eof, self.trailing_newlines, self.chars
        )
    }

    pub(crate) fn compact(self) -> String {
        format!(
            "{}/{}/{}/{}",
            self.bytes, self.line_count, self.eof, self.trailing_newlines
        )
    }
}

/// Normalize only the representation of line breaks in model-provided edit
/// text for a uniform target. This is not fuzzy matching: every non-EOL byte
/// still matches exactly. Mixed targets are handled later against a concrete
/// raw match so each physical newline can be preserved by ordinal rather than
/// guessing one global style.
pub(crate) fn normalize_edit_line_endings(text: &str, target: LineEnding) -> Cow<'_, str> {
    match target {
        LineEnding::CrLf => {
            if text.contains('\n') && LineEnding::detect(text) != LineEnding::CrLf {
                Cow::Owned(text.replace("\r\n", "\n").replace('\n', "\r\n"))
            } else {
                Cow::Borrowed(text)
            }
        }
        LineEnding::Lf => {
            if text.contains("\r\n") {
                Cow::Owned(text.replace("\r\n", "\n"))
            } else {
                Cow::Borrowed(text)
            }
        }
        LineEnding::None | LineEnding::Mixed => Cow::Borrowed(text),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ExactMatch {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) count: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ExactMatchError {
    NoMatch { count: usize },
    Ambiguous { count: usize },
}

/// Locate an exact (non-overlapping) occurrence in one scan and constant
/// auxiliary memory. The previous implementation collected every match,
/// which could allocate millions of offsets for a small needle in a 4 MiB
/// file even though only one offset was needed.
pub(crate) fn exact_match(
    text: &str,
    needle: &str,
    occurrence: Option<usize>,
) -> Result<ExactMatch, ExactMatchError> {
    let mut count = 0usize;
    let mut selected = None;
    for (start, matched) in text.match_indices(needle) {
        count += 1;
        if occurrence == Some(count) || (occurrence.is_none() && count == 1) {
            selected = Some((start, start + matched.len()));
        }
    }
    match (occurrence, selected, count) {
        (Some(requested), Some((start, end)), _) if requested > 0 => {
            Ok(ExactMatch { start, end, count })
        }
        (Some(_), _, _) | (None, None, 0) => Err(ExactMatchError::NoMatch { count }),
        (None, Some((start, end)), 1) => Ok(ExactMatch { start, end, count }),
        (None, _, _) => Err(ExactMatchError::Ambiguous { count }),
    }
}

/// Locate an edit anchor with the same strict content contract as
/// `exact_match`, except that LF and CRLF are two physical encodings of one
/// logical newline token. Lone CR remains an ordinary byte. This closes the
/// `fs.read` projection gap for mixed-EOL files without admitting whitespace,
/// indentation, case, Unicode, or positional fuzziness.
pub(crate) fn exact_edit_match(
    text: &str,
    needle: &str,
    target: LineEnding,
    occurrence: Option<usize>,
) -> Result<ExactMatch, ExactMatchError> {
    let needs_logical_eol_match =
        target == LineEnding::Mixed || (target == LineEnding::CrLf && contains_lone_cr(needle));
    if !needs_logical_eol_match {
        return exact_match(text, needle, occurrence);
    }
    let canonical_text = canonical_eol(text);
    let canonical_needle = canonical_eol(needle);
    let found = exact_match(&canonical_text, &canonical_needle, occurrence)?;
    let mut mapper = CanonicalOffsetMapper::new(text);
    let start = mapper.advance_to(found.start);
    let end = mapper.advance_to(found.end);
    debug_assert!(text.is_char_boundary(start));
    debug_assert!(text.is_char_boundary(end));
    Ok(ExactMatch {
        start,
        end,
        count: found.count,
    })
}

/// Whether `text` contains a CR byte that is not the first half of CRLF.
/// Byte scanning is intentional: CR/LF are ASCII and cannot occur inside a
/// multi-byte UTF-8 code point.
pub(crate) fn contains_lone_cr(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes
        .iter()
        .enumerate()
        .any(|(index, byte)| *byte == b'\r' && bytes.get(index + 1) != Some(&b'\n'))
}

fn canonical_eol(text: &str) -> Cow<'_, str> {
    if text.contains("\r\n") {
        Cow::Owned(text.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(text)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EolStyle {
    Lf,
    CrLf,
}

impl EolStyle {
    const fn len(self) -> usize {
        match self {
            Self::Lf => 1,
            Self::CrLf => 2,
        }
    }

    fn push_to(self, output: &mut String) {
        match self {
            Self::Lf => output.push('\n'),
            Self::CrLf => output.push_str("\r\n"),
        }
    }
}

#[derive(Clone, Copy)]
struct EolToken {
    start: usize,
    end: usize,
    style: EolStyle,
}

struct EolTokens<'a> {
    bytes: &'a [u8],
    index: usize,
}

impl<'a> EolTokens<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            bytes: text.as_bytes(),
            index: 0,
        }
    }
}

impl Iterator for EolTokens<'_> {
    type Item = EolToken;

    fn next(&mut self) -> Option<Self::Item> {
        while self.index < self.bytes.len() {
            let start = self.index;
            if self.bytes[start] == b'\r' && self.bytes.get(start + 1) == Some(&b'\n') {
                self.index += 2;
                return Some(EolToken {
                    start,
                    end: self.index,
                    style: EolStyle::CrLf,
                });
            }
            self.index += 1;
            if self.bytes[start] == b'\n' {
                return Some(EolToken {
                    start,
                    end: self.index,
                    style: EolStyle::Lf,
                });
            }
        }
        None
    }
}

/// Monotonic canonical-LF offset to raw-byte mapper. Advancing through a
/// CRLF consumes one canonical byte and two raw bytes; every other byte is
/// one-to-one. `last_eol` gives replace-all a local deterministic style
/// without rescanning the file for every occurrence.
struct CanonicalOffsetMapper<'a> {
    bytes: &'a [u8],
    raw: usize,
    canonical: usize,
    last_eol: Option<EolStyle>,
}

impl<'a> CanonicalOffsetMapper<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            bytes: text.as_bytes(),
            raw: 0,
            canonical: 0,
            last_eol: None,
        }
    }

    fn advance_to(&mut self, target: usize) -> usize {
        while self.canonical < target && self.raw < self.bytes.len() {
            if self.bytes[self.raw] == b'\r' && self.bytes.get(self.raw + 1) == Some(&b'\n') {
                self.raw += 2;
                self.canonical += 1;
                self.last_eol = Some(EolStyle::CrLf);
            } else {
                if self.bytes[self.raw] == b'\n' {
                    self.last_eol = Some(EolStyle::Lf);
                }
                self.raw += 1;
                self.canonical += 1;
            }
        }
        debug_assert_eq!(self.canonical, target);
        self.raw
    }
}

fn replacement_metrics(
    replacement: &str,
    matched: &str,
    fallback: Option<EolStyle>,
) -> (usize, bool) {
    let mut matched_eols = EolTokens::new(matched);
    let mut last_matched = None;
    let mut length = replacement.len();
    let mut changed = false;
    for token in EolTokens::new(replacement) {
        let selected = matched_eols
            .next()
            .map(|token| token.style)
            .or(last_matched);
        let selected = selected.or(fallback).unwrap_or(token.style);
        if selected != token.style {
            changed = true;
        }
        length = length - token.style.len() + selected.len();
        last_matched = Some(selected);
    }
    (length, changed)
}

fn push_reconstructed_replacement(
    output: &mut String,
    replacement: &str,
    matched: &str,
    fallback: Option<EolStyle>,
) -> bool {
    let mut matched_eols = EolTokens::new(matched);
    let mut last_matched = None;
    let mut cursor = 0usize;
    let mut changed = false;
    for token in EolTokens::new(replacement) {
        output.push_str(&replacement[cursor..token.start]);
        let selected = matched_eols
            .next()
            .map(|token| token.style)
            .or(last_matched);
        let selected = selected.or(fallback).unwrap_or(token.style);
        selected.push_to(output);
        changed |= selected != token.style;
        last_matched = Some(selected);
        cursor = token.end;
    }
    output.push_str(&replacement[cursor..]);
    changed
}

fn preceding_eol(text: &str, raw_offset: usize) -> Option<EolStyle> {
    EolTokens::new(&text[..raw_offset])
        .last()
        .map(|token| token.style)
}

fn following_eol(text: &str, raw_offset: usize) -> Option<EolStyle> {
    EolTokens::new(&text[raw_offset..])
        .next()
        .map(|token| token.style)
}

/// Rebuild model-provided newlines for one mixed-EOL raw match. Newline j
/// inherits physical style j from the matched span; extras inherit the last
/// matched style, then a deterministic local neighbor, then their explicit
/// argument style. Only newline encoding can change.
pub(crate) fn adapt_edit_replacement<'a>(
    text: &str,
    found: ExactMatch,
    replacement: &'a str,
    target: LineEnding,
) -> Cow<'a, str> {
    if target != LineEnding::Mixed || !replacement.contains('\n') {
        return Cow::Borrowed(replacement);
    }
    let matched = &text[found.start..found.end];
    let fallback = preceding_eol(text, found.start).or_else(|| following_eol(text, found.end));
    let mut rebuilt = String::with_capacity(replacement.len());
    let changed = push_reconstructed_replacement(&mut rebuilt, replacement, matched, fallback);
    if changed {
        Cow::Owned(rebuilt)
    } else {
        Cow::Borrowed(replacement)
    }
}

pub(crate) struct LogicalEolReplaceAll {
    pub(crate) count: usize,
    pub(crate) updated: Option<String>,
    pub(crate) line_endings_adapted: bool,
}

/// Replace every logical-newline-exact occurrence when raw matching is not
/// token-safe: mixed EOL text, or an anchor containing a literal lone CR
/// against a CRLF target.
/// Two monotonic passes keep match state constant: the first computes the
/// exact physical output size before allocation; the second emits directly
/// without collecting occurrence offsets.
pub(crate) fn replace_all_logical_eol(
    text: &str,
    old: &str,
    new: &str,
    max_output_bytes: usize,
) -> Result<LogicalEolReplaceAll, ()> {
    debug_assert!(!old.is_empty());
    let canonical_text = canonical_eol(text);
    let canonical_old = canonical_eol(old);
    let first_eol = EolTokens::new(text).next().map(|token| token.style);
    let mut mapper = CanonicalOffsetMapper::new(text);
    let mut count = 0usize;
    let mut removed = 0usize;
    let mut added = 0usize;
    let mut adapted = false;
    for (canonical_start, matched) in canonical_text.match_indices(canonical_old.as_ref()) {
        count += 1;
        let start = mapper.advance_to(canonical_start);
        let preceding = mapper.last_eol;
        let end = mapper.advance_to(canonical_start + matched.len());
        let raw_match = &text[start..end];
        let fallback = preceding.or(first_eol);
        let (replacement_len, replacement_adapted) = replacement_metrics(new, raw_match, fallback);
        removed = removed.checked_add(end - start).ok_or(())?;
        added = added.checked_add(replacement_len).ok_or(())?;
        if added > max_output_bytes {
            return Err(());
        }
        adapted |= raw_match != old || replacement_adapted;
    }
    if count == 0 {
        return Ok(LogicalEolReplaceAll {
            count,
            updated: None,
            line_endings_adapted: false,
        });
    }

    let projected = text
        .len()
        .checked_sub(removed)
        .and_then(|length| length.checked_add(added))
        .ok_or(())?;
    if projected > max_output_bytes {
        return Err(());
    }
    let mut output = String::with_capacity(projected);
    let mut mapper = CanonicalOffsetMapper::new(text);
    let mut raw_cursor = 0usize;
    for (canonical_start, matched) in canonical_text.match_indices(canonical_old.as_ref()) {
        let start = mapper.advance_to(canonical_start);
        let preceding = mapper.last_eol;
        let end = mapper.advance_to(canonical_start + matched.len());
        output.push_str(&text[raw_cursor..start]);
        push_reconstructed_replacement(
            &mut output,
            new,
            &text[start..end],
            preceding.or(first_eol),
        );
        raw_cursor = end;
    }
    output.push_str(&text[raw_cursor..]);
    debug_assert_eq!(output.len(), projected);
    Ok(LogicalEolReplaceAll {
        count,
        updated: Some(output),
        line_endings_adapted: adapted,
    })
}

/// Project a replacement before allocating the result. All text mutators
/// use the same file-size ceiling for both input and output, preventing a
/// small replace-all request from expanding into an unbounded allocation.
pub(crate) fn projected_replacement_len(
    current: usize,
    old: usize,
    new: usize,
    replacements: usize,
) -> Option<usize> {
    if new >= old {
        current.checked_add(new.checked_sub(old)?.checked_mul(replacements)?)
    } else {
        current.checked_sub(old.checked_sub(new)?.checked_mul(replacements)?)
    }
}

const MAX_EDIT_CANDIDATES: usize = 3;
const CANDIDATE_CONTEXT_LINES: usize = 2;
const CANDIDATE_MAX_CHARS: usize = 400;

/// Bounded line-numbered windows around exact or first-line probes.
/// Never used to authorize a fuzzy mutation.
pub(crate) fn candidate_regions(text: &str, needle: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (idx, _) in text.match_indices(needle).take(MAX_EDIT_CANDIDATES) {
        out.push(region_at(text, idx));
    }
    if !out.is_empty() {
        return out;
    }
    let probe = needle
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or(needle);
    let probe = if probe.chars().count() > 48 {
        probe.chars().take(48).collect::<String>()
    } else {
        probe.to_string()
    };
    if probe.trim().is_empty() {
        return Vec::new();
    }
    for (index, line) in text.lines().enumerate() {
        if line.contains(&probe) {
            out.push(window_at(text, index));
            if out.len() >= MAX_EDIT_CANDIDATES {
                break;
            }
        }
    }
    out
}

fn region_at(text: &str, byte_index: usize) -> String {
    let before = text[..byte_index].lines().count().saturating_sub(1);
    window_at(text, before)
}

fn window_at(text: &str, center: usize) -> String {
    let start = center.saturating_sub(CANDIDATE_CONTEXT_LINES);
    let take = center
        .saturating_add(CANDIDATE_CONTEXT_LINES + 1)
        .saturating_sub(start);
    let mut block = String::new();
    for (offset, line) in text.lines().skip(start).take(take).enumerate() {
        let number = start + offset + 1;
        let clipped: String = line.chars().take(120).collect();
        block.push_str(&format!("{number:>6} | {clipped}\n"));
    }
    if block.chars().count() > CANDIDATE_MAX_CHARS {
        block.chars().take(CANDIDATE_MAX_CHARS).collect()
    } else {
        block
    }
}

/// Context lines shown around the changed region of an after-edit echo.
const EDIT_ECHO_CONTEXT_LINES: usize = 3;
/// Hard char cap for one after-edit echo. The echo is transient
/// per-decision information — it replaces a confirm `fs.read` round, and
/// a later same-path echo supersedes it — so the bound keeps even a
/// whole-file rewrite from turning the success line into a second file
/// dump. `fs.read` stays the full-body path.
pub(crate) const EDIT_ECHO_MAX_CHARS: usize = 1200;

/// Exact UTF-8 at the receipt's revision, encoded as one JSON string so EOF,
/// CRLF, quotes and trailing spaces remain unambiguous. Never truncate a
/// literal that claims completeness. This is content evidence, not a test
/// result, a freshness lease or permission to skip an explicit recheck.
pub(crate) fn full_text_snapshot(text: &str, max_chars: usize) -> Option<String> {
    // Avoid allocating an encoded copy of a large file just to discard it.
    if text.len() > max_chars {
        return None;
    }
    let snapshot = format!("full_text_utf8={}", model_json_string(text));
    (snapshot.chars().count() <= max_chars).then_some(snapshot)
}

/// Describe the literal rendered from these trusted file bytes. The caller
/// owns both the bytes and the formatter; consumers never search arbitrary
/// tool text to infer an observation. Multi-file blocks supply their header.
pub(crate) fn rendered_file_body(
    path: &str,
    revision: &str,
    text: &str,
    content: &str,
    block_header: &str,
) -> Option<agent_contracts::RenderedFileBody> {
    let snapshot = full_text_snapshot(text, EDIT_ECHO_MAX_CHARS)?;
    let needle = format!("{block_header}{snapshot}");
    let mut matches = content.match_indices(&needle);
    let (start, _) = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    let json_start = start + block_header.len() + agent_contracts::FILE_BODY_LITERAL_PREFIX.len();
    let body = agent_contracts::RenderedFileBody {
        path: path.into(),
        revision: revision.into(),
        json_start: json_start.try_into().ok()?,
        json_end: (start + needle.len()).try_into().ok()?,
    };
    body.literal(content)?;
    Some(body)
}

pub(crate) fn edit_content_observation(original: &str, updated: &str, max_chars: usize) -> String {
    const COMPLETE: &str = "content_coverage=complete_utf8\n";
    const PARTIAL: &str = "content_coverage=partial_preview\n";
    if let Some(snapshot) = full_text_snapshot(updated, max_chars.saturating_sub(COMPLETE.len()))
        && COMPLETE.len() + snapshot.chars().count() <= max_chars
    {
        return format!("{COMPLETE}{snapshot}");
    }
    if max_chars < PARTIAL.len() {
        return String::new();
    }
    format!(
        "{PARTIAL}{}",
        edit_echo(original, updated, max_chars - PARTIAL.len()).trim_end_matches('\n')
    )
}

/// Keep a model-facing fragment inside a hard character budget, including
/// the truncation marker itself. Preserve both ends: edit receipts commonly
/// span several distant hunks, and a prefix-only bound can hide the final
/// changed hunk or a missing file terminator while still claiming to echo the
/// changed region. This is shared by single- and multi-file edit receipts so
/// adding files can never multiply an advertised cap.
pub(crate) fn bound_chars_with_marker(text: &str, max_chars: usize, marker: &str) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    if max_chars == 0 {
        return String::new();
    }
    let marker_len = marker.chars().count();
    if marker_len >= max_chars {
        return marker.chars().take(max_chars).collect();
    }
    let retained = max_chars - marker_len;
    let head_chars = retained.div_ceil(2);
    let tail_chars = retained - head_chars;
    let mut bounded: String = text.chars().take(head_chars).collect();
    bounded.push_str(marker);
    let mut tail: Vec<char> = text.chars().rev().take(tail_chars).collect();
    tail.reverse();
    bounded.extend(tail);
    bounded
}

/// Byte span `[start, end)` of the region that differs between the
/// original and the updated content, expressed in the updated text.
/// Common prefix/suffix, snapped to char boundaries.
fn changed_span(original: &str, updated: &str) -> (usize, usize) {
    let a = original.as_bytes();
    let b = updated.as_bytes();
    let mut prefix = a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count();
    let max_suffix = a.len().min(b.len()).saturating_sub(prefix);
    let mut suffix = 0usize;
    while suffix < max_suffix && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix] {
        suffix += 1;
    }
    while prefix > 0 && !updated.is_char_boundary(prefix) {
        prefix -= 1;
    }
    while suffix > 0 && !updated.is_char_boundary(updated.len() - suffix) {
        suffix -= 1;
    }
    (prefix, updated.len() - suffix)
}

/// Bounded after-edit echo: a line-numbered window of the *updated*
/// content covering everything the edit changed (plus context), rendered
/// like the refusal candidate windows. Long lines and the total window may
/// be partial and are explicitly marked. The preview can support a chained
/// edit, but is not whole-file coverage or task verification.
pub(crate) fn edit_echo(original: &str, updated: &str, max_chars: usize) -> String {
    let (span_start, span_end) = changed_span(original, updated);
    if updated.lines().next().is_none() {
        return "(file is now empty)".to_string();
    }
    let first_line = updated[..span_start].matches('\n').count();
    let last_line = if span_end > span_start {
        // Probe the byte just before the span end, snapped down to a
        // char boundary (the span end itself may sit mid-character).
        let mut probe = span_end - 1;
        while probe > 0 && !updated.is_char_boundary(probe) {
            probe -= 1;
        }
        updated[..probe].matches('\n').count()
    } else {
        first_line
    };
    let window_start = first_line.saturating_sub(EDIT_ECHO_CONTEXT_LINES);
    let take = last_line + 1 + EDIT_ECHO_CONTEXT_LINES - window_start;
    let marker = "… (middle of echo omitted at cap; fs.read the path for the full body)\n";
    let marker_len = marker.chars().count();
    if max_chars == 0 {
        return String::new();
    }
    if marker_len >= max_chars {
        return marker.chars().take(max_chars).collect();
    }
    let retained = max_chars - marker_len;
    let head_limit = retained.div_ceil(2);
    let tail_limit = retained - head_limit;
    let mut full = String::new();
    let mut full_chars = 0usize;
    let mut head = String::new();
    let mut head_chars = 0usize;
    let mut tail = std::collections::VecDeque::with_capacity(tail_limit);
    let mut truncated = false;
    for (index, line) in updated.lines().enumerate().skip(window_start).take(take) {
        let number = index + 1;
        let clipped = bound_chars_with_marker(line, 120, " … [line middle omitted] … ");
        let rendered = format!("{number:>6} | {clipped}\n");
        let rendered_chars = rendered.chars().count();
        if !truncated && full_chars.saturating_add(rendered_chars) <= max_chars {
            full.push_str(&rendered);
            full_chars += rendered_chars;
            continue;
        }
        if !truncated {
            truncated = true;
            for ch in full.chars().chain(rendered.chars()) {
                if head_chars < head_limit {
                    head.push(ch);
                    head_chars += 1;
                } else if tail_limit > 0 {
                    if tail.len() == tail_limit {
                        tail.pop_front();
                    }
                    tail.push_back(ch);
                }
            }
            full.clear();
            continue;
        }
        if tail_limit > 0 {
            for ch in rendered.chars() {
                if tail.len() == tail_limit {
                    tail.pop_front();
                }
                tail.push_back(ch);
            }
        }
    }
    if !truncated {
        return full;
    }
    head.push_str(marker);
    head.extend(tail);
    head
}

pub(crate) fn classify_process_outcome(
    outcome: &str,
    exit_ok: bool,
    _output_tail: &str,
    _command: Option<&str>,
    _dialect: Option<&ShellDialect>,
    _markers: &[String],
) -> Option<agent_contracts::ToolFailureClass> {
    use agent_contracts::ToolFailureClass;
    if outcome == "cancelled" {
        return Some(ToolFailureClass::Cancellation);
    }
    if outcome == "timed out" {
        return Some(ToolFailureClass::Timeout);
    }
    if exit_ok {
        return None;
    }
    // This seam is reached only AFTER a child was spawned. Arbitrary output
    // (HTTP "Not Found", nested commands, script syntax errors) cannot prove
    // no execution or no partial effects. Real pre-spawn refusals are minted
    // by the resolver/host policy before this seam, independently of stderr.
    Some(ToolFailureClass::ProcessExit)
}

pub(crate) fn required_project_marker(command: &str) -> Option<&'static str> {
    let tokens: Vec<&str> = command.split_whitespace().collect();
    let exe = normalize_exe(tokens.first()?)?;
    let sub = tokens
        .get(1)
        .map(|token| token.trim_matches('"').to_ascii_lowercase());
    match (exe.as_str(), sub.as_deref()) {
        ("cargo", Some("test" | "build" | "run" | "check" | "clippy" | "fmt" | "bench")) => {
            Some("Cargo.toml")
        }
        ("npm", Some("test" | "install" | "ci" | "run")) => Some("package.json"),
        ("yarn", Some("test" | "install" | "run")) => Some("package.json"),
        ("pnpm", Some("test" | "install" | "run")) => Some("package.json"),
        ("go", Some("test" | "build" | "run" | "mod")) => Some("go.mod"),
        ("mvn", Some("test" | "package" | "install")) => Some("pom.xml"),
        _ => None,
    }
}

fn normalize_exe(token: &str) -> Option<String> {
    let token = token.trim_matches('"');
    let token = token
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(token)
        .trim_end_matches(".exe")
        .trim_end_matches(".cmd")
        .trim_end_matches(".bat")
        .to_ascii_lowercase();
    if token.is_empty() { None } else { Some(token) }
}

/// Upper bound for reading a spilled snapshot back during cursor paging.
/// Snapshots are constructed under their own caps (fs.list ≤ 2000 entries,
/// search.grep ≤ 1000 hits), so this is a defensive ceiling, not a budget.
pub(crate) const MAX_SNAPSHOT_BYTES: u64 = 2 * 1024 * 1024;

/// Parse a snapshot paging cursor: `<artifact_ref>#<line_offset>`. Identity
/// locators never contain `#`, so the last `#` is the offset; a crafted
/// cursor with extra `#`s fails `ArtifactLocator::parse`.
pub(crate) fn parse_cursor(cursor: &str) -> AgentResult<(&str, usize)> {
    let (reference, offset) = cursor.rsplit_once('#').ok_or_else(|| {
        AgentError::InvalidRequest(format!(
            "malformed cursor (expected <artifact_ref>#<offset>): {cursor:?}; omit cursor for the first page and otherwise copy metadata.cursor verbatim"
        ))
    })?;
    let offset: usize = offset.parse().map_err(|_| {
        AgentError::InvalidRequest(format!(
            "malformed cursor offset: {cursor:?}; copy metadata.cursor verbatim"
        ))
    })?;
    agent_contracts::ArtifactLocator::parse(reference).map_err(|error| {
        AgentError::InvalidRequest(format!(
            "invalid cursor artifact identity: {error}; omit cursor for the first page and otherwise copy metadata.cursor verbatim"
        ))
    })?;
    Ok((reference, offset))
}

/// Read a run-owned sealed artifact (bounded) as raw bytes. The open
/// authenticates the run and the sealed digest, so a reference the model
/// invented cannot resolve.
pub(crate) async fn read_snapshot_bytes(
    workspace: &Workspace,
    run_id: RunId,
    reference: &str,
) -> AgentResult<Vec<u8>> {
    let (_normalized, confined) = workspace.open_artifact_for_run(reference, run_id).await?;
    let file = confined.into_tokio();
    let mut bytes = Vec::new();
    file.take(MAX_SNAPSHOT_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|e| AgentError::Io(format!("read snapshot artifact: {e}")))?;
    if bytes.len() as u64 > MAX_SNAPSHOT_BYTES {
        return Err(AgentError::InvalidRequest(format!(
            "snapshot artifact exceeds {MAX_SNAPSHOT_BYTES} bytes"
        )));
    }
    Ok(bytes)
}

/// Read a spilled snapshot artifact (bounded) and return its lines. Cursor
/// paging serves every page from the *same immutable snapshot*, so the
/// paging is consistent: changes to the underlying directory or file set
/// between pages cannot cause duplicates or gaps.
pub(crate) async fn read_snapshot_lines(
    workspace: &Workspace,
    run_id: RunId,
    reference: &str,
) -> AgentResult<Vec<String>> {
    let bytes = read_snapshot_bytes(workspace, run_id, reference).await?;
    Ok(String::from_utf8_lossy(&bytes)
        .lines()
        .map(String::from)
        .collect())
}

/// F04/CORE-3: the model-facing coverage footer for bounded results.
///
/// `TurnFrame` sends only `model_content` to the model — `summary` and
/// `metadata` never reach the request — so a bounded or incomplete result
/// must state that fact in the body itself. Every clause is generated from
/// typed scan values at the call site, never parsed back from prose; the
/// single line is prefixed `[coverage] ` so it reads as machine-generated
/// coverage, not result data.
pub(crate) fn coverage_footer(clauses: Vec<String>) -> Option<String> {
    let mut clauses = clauses;
    clauses.retain(|clause| !clause.is_empty());
    if clauses.is_empty() {
        return None;
    }
    Some(format!("[coverage] {}", clauses.join("; ")))
}

/// Append the coverage footer to a model body on its own final line.
pub(crate) fn with_coverage_footer(body: String, footer: Option<String>) -> String {
    match footer {
        Some(footer) => format!("{body}\n{footer}"),
        None => body,
    }
}

/// Synchronous tree-kill guard for one-shot process tools: armed right
/// after spawn, disarmed only after the direct child is reaped. Any
/// early return (artifact I/O failure, persistence error) then kills
/// the whole process tree instead of leaving descendants behind, which
/// is what `kill_on_drop` alone would do (it kills only the direct
/// child).
pub(crate) struct ProcessTreeGuard {
    pid: u32,
}

impl ProcessTreeGuard {
    pub(crate) fn new(pid: u32) -> Self {
        Self { pid }
    }

    pub(crate) fn disarm(&mut self) {
        self.pid = 0;
    }
}

impl Drop for ProcessTreeGuard {
    fn drop(&mut self) {
        if self.pid != 0 {
            kill_process_tree(self.pid);
        }
    }
}

/// spawn 成功后立刻记下 PID；没有 Core 身份时杀树并失败，避免留下无证据孩子。
pub(crate) fn persist_spawned_process(
    workspace: &Workspace,
    effect_context: &Option<OperationEffectContext>,
    child: &tokio::process::Child,
    expected_tool_name: &str,
) -> AgentResult<u32> {
    let pid = child
        .id()
        .ok_or_else(|| AgentError::Tool("spawned process has no pid".into()))?;
    match require_process_effect_context(effect_context, expected_tool_name) {
        Ok(context) => {
            workspace.record_process_spawn(context, pid)?;
            Ok(pid)
        }
        Err(error) => {
            kill_process_tree(pid);
            Err(error)
        }
    }
}

/// Non-transactional process tools may not spawn without Core-issued identity.
/// The identity's tool name must be this builtin; a fs.write lease cannot
/// authorize a shell child.
pub(crate) fn require_process_effect_context<'a>(
    effect_context: &'a Option<OperationEffectContext>,
    expected_tool_name: &str,
) -> AgentResult<&'a OperationEffectContext> {
    let Some(context) = effect_context.as_ref() else {
        return Err(AgentError::InvalidRequest(
            "non-transactional process tools cannot spawn without Core-issued effect identity"
                .into(),
        ));
    };
    context.validate().map_err(AgentError::InvalidRequest)?;
    if !is_non_transactional_process_tool(expected_tool_name) {
        return Err(AgentError::InvalidRequest(format!(
            "'{expected_tool_name}' is not a non-transactional process tool"
        )));
    }
    if context.identity.tool_name != expected_tool_name {
        return Err(AgentError::InvalidRequest(format!(
            "process spawn identity is for '{}' but this tool is '{expected_tool_name}'",
            context.identity.tool_name
        )));
    }
    Ok(context)
}

pub(crate) fn require_covered_process_spawn(
    tool_name: &str,
    arguments: &Value,
    actual: &agent_contracts::EffectIntent,
) -> AgentResult<()> {
    // 分发器自己的内置表就是它所分发名字的宿主授权映射。
    if process_spawn_is_covered(&crate::BuiltinToolPolicies, tool_name, arguments, actual) {
        Ok(())
    } else {
        Err(AgentError::InvalidRequest(
            "actual process command is not covered by the approved effect intent; the child was not started".into(),
        ))
    }
}

pub(crate) async fn persist_process_exit(
    workspace: &Workspace,
    context: &OperationEffectContext,
    pid: u32,
    exit_code: Option<i32>,
) -> AgentResult<()> {
    if workspace.process_exit_is_recorded(context, pid, exit_code)? {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match agent_process::process_group_is_empty_until(pid, deadline.into_std()) {
                Ok(true) => break,
                Err(error) => {
                    return Err(AgentError::RecoveryRequired(format!(
                        "process group {pid} cleanup could not be observed: {error}"
                    )));
                }
                Ok(false) if tokio::time::Instant::now() >= deadline => {
                    return Err(AgentError::RecoveryRequired(format!(
                        "process group {pid} still has live descendants; no exit acknowledgement was recorded"
                    )));
                }
                Ok(false) => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
            }
        }
    }
    workspace.record_process_exit(context, pid, exit_code)
}

pub(crate) fn abandon_spawned_process(child: &mut tokio::process::Child) {
    kill_process_tree(child.id().unwrap_or(0));
}

#[cfg(test)]
pub(crate) fn test_process_effect_context(
    run_id: RunId,
    call_id: &str,
    tool_name: &str,
    arguments: &Value,
) -> OperationEffectContext {
    use agent_contracts::{ArgumentDigest, EffectId, OperationId, ToolOperationIdentity, TurnId};
    OperationEffectContext {
        identity: ToolOperationIdentity {
            run_id,
            task_id: None,
            turn_id: TurnId::new(),
            scope_id: None,
            operation_id: OperationId::new(),
            generation: 1,
            call_id: call_id.into(),
            tool_name: tool_name.into(),
            argument_digest: ArgumentDigest::from_json(arguments),
        },
        effect_id: EffectId::new(),
    }
}

/// Process-tree helpers shared by the session and dispatcher tests: an
/// argv that writes its own pid and a descendant's pid before sleeping,
/// pid liveness checks and bounded waits. All platform-independent
/// enough for the Windows and Linux CI jobs.
#[cfg(test)]
pub(crate) mod test_procs {
    use std::path::Path;

    pub(crate) fn tree_pidfile_argv(
        dir: &Path,
    ) -> (Vec<String>, std::path::PathBuf, std::path::PathBuf) {
        let child_pidfile = dir.join("session.pid");
        let heir_pidfile = dir.join("heir.pid");
        #[cfg(windows)]
        let argv = vec![
            "powershell".into(),
            "-NoProfile".into(),
            "-Command".into(),
            format!(
                "$PID | Set-Content '{}'; Start-Process -WindowStyle Hidden -FilePath ping -ArgumentList '-n','20','127.0.0.1' -PassThru | ForEach-Object {{ $_.Id | Set-Content '{}' }}; Start-Sleep -Seconds 30",
                child_pidfile.display(),
                heir_pidfile.display()
            ),
        ];
        #[cfg(not(windows))]
        let argv = vec![
            "sh".into(),
            "-c".into(),
            format!(
                "echo $$ > {}; sleep 30 & echo $! > {}; wait",
                child_pidfile.display(),
                heir_pidfile.display()
            ),
        ];
        (argv, child_pidfile, heir_pidfile)
    }

    pub(crate) async fn wait_for_path(path: &Path) {
        // Cold-start of the pid-writing child (powershell on Windows CI
        // runners, sh elsewhere) can be slow under parallel test load; the
        // deadline is a sanity bound, not a timing assertion. A shell
        // redirect truncates (creates) the pid file before the pid is
        // written, so existence alone is not content: wait until the file
        // holds an integer `read_pid` can parse.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while std::time::Instant::now() < deadline {
            let content = std::fs::read_to_string(path).unwrap_or_default();
            if content.trim().parse::<u32>().is_ok() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!("expected {} to hold a pid", path.display());
    }

    pub(crate) fn read_pid(path: &Path) -> u32 {
        std::fs::read_to_string(path)
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
            .trim()
            .parse()
            .unwrap_or_else(|error| panic!("parse pid from {}: {error}", path.display()))
    }

    pub(crate) fn pid_alive(pid: u32) -> bool {
        #[cfg(target_os = "linux")]
        {
            Path::new(&format!("/proc/{pid}")).exists()
        }
        #[cfg(all(unix, not(target_os = "linux")))]
        {
            std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .status()
                .map(|status| status.success())
                .unwrap_or(true)
        }
        #[cfg(windows)]
        {
            // tasklist exits 0 for a filter that matches nothing (the
            // "no tasks" notice is localized), so liveness has to come
            // from the CSV: a matching line quotes the pid between two
            // separators, a no-match notice never carries it.
            std::process::Command::new("tasklist")
                .args(["/FO", "CSV", "/NH", "/FI", &format!("PID eq {pid}")])
                .output()
                .map(|output| {
                    let text = String::from_utf8_lossy(&output.stdout);
                    text.contains(&format!("\",\"{pid}\""))
                })
                .unwrap_or(true)
        }
    }

    pub(crate) async fn wait_for_all_dead(pids: &[u32], what: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        loop {
            let alive: Vec<u32> = pids.iter().copied().filter(|pid| pid_alive(*pid)).collect();
            if alive.is_empty() {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{what} still alive after the wait window: {alive:?}"
            );
            // Tokio owns SIGCHLD/reaping for dropped async children. Blocking
            // its only executor thread turns a killed child into an apparent
            // cleanup failure. Still require actual /proc disappearance.
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
}

#[async_trait]
pub(crate) trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    async fn execute(
        &self,
        run_id: RunId,
        call_id: &str,
        arguments: Value,
        effect_context: Option<OperationEffectContext>,
        cancel: CancellationToken,
    ) -> AgentResult<ToolOutcome>;
}

#[cfg(test)]
mod classify_tests {
    use super::*;
    use agent_contracts::ToolFailureClass;

    #[test]
    fn rustc_and_generic_tools_are_not_missing_project_marker() {
        assert_eq!(
            required_project_marker("rustc --test src/protocol.rs"),
            None
        );
        assert_eq!(required_project_marker("pytest"), None);
        assert_eq!(required_project_marker("pip install foo"), None);
        assert_eq!(required_project_marker("npx tsc"), None);
        assert_eq!(
            classify_process_outcome(
                "exited",
                false,
                "error: couldn't compile src/protocol.rs",
                Some("rustc --test src/protocol.rs"),
                None,
                &[],
            ),
            Some(ToolFailureClass::ProcessExit)
        );
    }

    #[test]
    fn started_cargo_failure_cannot_prove_a_no_execution_refusal() {
        assert_eq!(required_project_marker("cargo test"), Some("Cargo.toml"));
        assert_eq!(
            classify_process_outcome(
                "exited",
                false,
                "error: could not find `Cargo.toml` in `/tmp/x` or any parent directory",
                Some("cargo test"),
                None,
                &[],
            ),
            Some(ToolFailureClass::ProcessExit)
        );
        assert_eq!(
            classify_process_outcome(
                "exited",
                false,
                "error: test failed",
                Some("cargo test"),
                None,
                &[],
            ),
            Some(ToolFailureClass::ProcessExit)
        );
        assert_eq!(
            classify_process_outcome(
                "exited",
                false,
                "error: could not find `Cargo.toml`",
                Some("cargo test"),
                None,
                &["Cargo.toml".into()],
            ),
            Some(ToolFailureClass::ProcessExit)
        );
    }

    #[test]
    fn nested_or_application_not_found_output_is_still_a_started_process_failure() {
        assert_eq!(
            classify_process_outcome(
                "exited",
                false,
                "'cargo' is not recognized as an internal or external command",
                Some("cargo test"),
                None,
                &[],
            ),
            Some(ToolFailureClass::ProcessExit)
        );
    }
}

#[cfg(test)]
mod persist_tests {
    use super::*;
    use std::process::Stdio;
    use std::time::Duration;

    fn sleeper() -> tokio::process::Command {
        #[cfg(windows)]
        {
            let mut command = tokio::process::Command::new("ping");
            command.args(["-n", "20", "127.0.0.1"]);
            command.stdout(Stdio::null());
            command.stderr(Stdio::null());
            command
        }
        #[cfg(not(windows))]
        {
            let mut command = tokio::process::Command::new("sleep");
            command.arg("20");
            // Match the production spawn contract behind `kill_process_tree`:
            // the child must be its own process-group leader on Unix
            // (`process_group(0)`), or the group kill misses (ESRCH) and the
            // unmanaged child survives the rejection.
            command.process_group(0);
            command.stdout(Stdio::null());
            command.stderr(Stdio::null());
            command
        }
    }

    #[tokio::test]
    async fn old_exit_receipt_does_not_inspect_or_close_a_reused_live_group() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let mut child = sleeper().spawn().unwrap();
        let pid = child.id().unwrap();
        let old = test_process_effect_context(
            RunId::new(),
            "old",
            "process.session",
            &serde_json::json!({}),
        );
        let current = test_process_effect_context(
            RunId::new(),
            "current",
            "process.session",
            &serde_json::json!({}),
        );
        workspace.record_process_spawn(&old, pid).unwrap();
        workspace.record_process_exit(&old, pid, Some(0)).unwrap();
        workspace.record_process_spawn(&current, pid).unwrap();
        let result = tokio::time::timeout(
            Duration::from_millis(250),
            persist_process_exit(&workspace, &old, pid, Some(0)),
        )
        .await;
        let current_has_no_exit = !workspace
            .process_exit_is_recorded(&current, pid, Some(0))
            .unwrap();
        let alive = child.try_wait().unwrap().is_none();
        child.kill().await.unwrap();
        child.wait().await.unwrap();
        result.unwrap().unwrap();
        assert!(alive && current_has_no_exit);
    }

    #[tokio::test]
    async fn persist_without_identity_kills_the_child() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let mut child = sleeper().spawn().unwrap();
        let error = persist_spawned_process(&workspace, &None, &child, "shell.exec").unwrap_err();
        assert!(
            error
                .to_string()
                .contains("cannot spawn without Core-issued effect identity"),
            "{error}"
        );
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(
            child.try_wait().unwrap().is_some(),
            "an unmanaged child must not be left running"
        );
    }

    #[tokio::test]
    async fn persist_rejects_a_mismatched_tool_identity() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let mut child = sleeper().spawn().unwrap();
        let arguments = serde_json::json!({"argv": ["sleep", "1"]});
        let context = Some(test_process_effect_context(
            RunId::new(),
            "c",
            "process.run",
            &arguments,
        ));
        let error =
            persist_spawned_process(&workspace, &context, &child, "shell.exec").unwrap_err();
        assert!(
            error
                .to_string()
                .contains("process spawn identity is for 'process.run'"),
            "{error}"
        );
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(
            child.try_wait().unwrap().is_some(),
            "a mismatched-identity child must not be left running"
        );
    }
}

#[cfg(test)]
mod echo_tests {
    use super::*;

    #[tokio::test]
    async fn empty_directory_fanout_cannot_bypass_the_walk_budget() {
        let dir = tempfile::tempdir().unwrap();
        for index in 0..16 {
            std::fs::create_dir(dir.path().join(format!("empty-{index}"))).unwrap();
        }
        let mut files = Vec::new();
        let mut budget = 100;
        assert!(
            walk_files_bounded(
                dir.path(),
                &mut files,
                &mut budget,
                None,
                8,
                MAX_WALK_PATH_BYTES
            )
            .await
            .unwrap()
        );
        assert!(files.is_empty());
        assert_eq!(
            budget, 100,
            "directory entries must be bounded even without regular files"
        );
        assert!(
            walk_files_bounded(dir.path(), &mut files, &mut budget, None, 100, 1)
                .await
                .unwrap(),
            "path allocations also have an independent bound"
        );
    }

    #[test]
    fn model_protocol_strings_escape_header_breaks() {
        assert_eq!(
            model_json_string("dir/line\nrevision=fake\tfile.txt"),
            "\"dir/line\\nrevision=fake\\tfile.txt\""
        );
    }

    #[test]
    fn candidate_regions_keep_first_three_windows_in_newline_dense_text() {
        let gap = 64 * 1024;
        let labels = ["one", "two", "three", "four"];
        let mut text = String::with_capacity(labels.len() * (gap + 16));
        for label in labels {
            for _ in 0..gap {
                text.push('\n');
            }
            text.push_str("hit ");
            text.push_str(label);
            text.push('\n');
        }

        // Exercise both allocation sites from the old implementation: an
        // exact needle goes through `region_at`, while a missing multi-line
        // needle falls back to per-line probes in `candidate_regions`.
        let exact = candidate_regions(&text, "hit");
        let fallback = candidate_regions(&text, "hit\nnot-present");
        for candidates in [&exact, &fallback] {
            assert_eq!(candidates.len(), MAX_EDIT_CANDIDATES);
            for (index, label) in ["one", "two", "three"].iter().enumerate() {
                let line_number = (index + 1) * (gap + 1);
                assert!(
                    candidates[index].contains(&format!("{line_number:>6} | hit {label}")),
                    "candidate {index} lost its line-numbered hit: {}",
                    candidates[index]
                );
                assert!(
                    candidates[index].chars().count() <= CANDIDATE_MAX_CHARS,
                    "candidate windows must retain the existing hard cap"
                );
            }
            assert!(
                candidates
                    .iter()
                    .all(|candidate| !candidate.contains("hit four")),
                "only the first three candidates may be returned"
            );
        }
    }

    #[test]
    fn echo_covers_the_changed_region_with_context_and_numbers() {
        let original = "l1\nl2\nl3\nl4\nfn b() {}\nl6\nl7\nl8\nl9\nl10\n";
        let updated = original.replace("fn b() {}", "fn b() -> u8 { 1 }");
        let echo = edit_echo(original, &updated, EDIT_ECHO_MAX_CHARS);
        // The changed line (5) and its ±3 context appear, line-numbered
        // like the fs.read / refusal renderers.
        assert!(echo.contains("     2 | l2"), "{echo}");
        assert!(echo.contains("     5 | fn b() -> u8 { 1 }"), "{echo}");
        assert!(echo.contains("     8 | l8"), "{echo}");
        // Context is bounded: lines 1 and 9 stay out of the one-line edit.
        assert!(!echo.contains("     1 | l1"), "{echo}");
        assert!(!echo.contains("     9 | l9"), "{echo}");
    }

    #[test]
    fn long_line_echo_discloses_omission_and_keeps_the_changed_suffix() {
        let original = format!("{}OLD\n", "p".repeat(300));
        let updated = original.replace("OLD", "NEW");
        let echo = edit_echo(&original, &updated, EDIT_ECHO_MAX_CHARS);
        assert!(echo.contains("NEW"), "the changed suffix vanished: {echo}");
        assert!(
            echo.contains("line middle omitted"),
            "partial line looked complete: {echo}"
        );
        assert!(echo.chars().count() <= EDIT_ECHO_MAX_CHARS);
    }

    #[test]
    fn text_shape_distinguishes_utf8_eof_and_physical_newline_tokens() {
        for (text, bytes, chars, lines, eof, trailing) in [
            ("", 0, 0, 0, "none", 0),
            ("界", 3, 1, 1, "none", 0),
            ("界\n", 4, 2, 1, "lf", 1),
            ("e\u{301}🦀\r\n", 9, 5, 1, "crlf", 1),
            ("a\r\n\r\n", 5, 5, 2, "crlf", 2),
            ("a\r\n\n", 4, 4, 2, "lf", 2),
            ("a\n\r", 3, 3, 2, "cr", 2),
            ("first\nlast", 10, 10, 2, "none", 0),
            ("first\nlast\n", 11, 11, 2, "lf", 1),
            ("after  \n", 8, 8, 1, "lf", 1),
            ("after\n  ", 8, 8, 2, "none", 0),
        ] {
            assert_eq!(
                TextShape::new(text),
                TextShape {
                    bytes,
                    chars,
                    line_count: lines,
                    eof,
                    trailing_newlines: trailing
                },
                "{text:?}"
            );
        }
    }

    #[test]
    fn complete_text_observations_roundtrip_bytes_and_never_clip_their_literal() {
        for text in [
            "",
            "first\nlast",
            "last  \r\n",
            "mixed\r\nlf\n",
            "quote\"\\\t\0\n",
            "中🦀\n\n",
        ] {
            let observation = edit_content_observation("before", text, EDIT_ECHO_MAX_CHARS);
            assert!(observation.starts_with("content_coverage=complete_utf8\n"));
            let literal = observation
                .lines()
                .find_map(|line| line.strip_prefix("full_text_utf8="))
                .unwrap();
            let decoded: String = serde_json::from_str(literal).unwrap();
            assert_eq!(decoded.as_bytes(), text.as_bytes());
            assert!(full_text_snapshot(text, "full_text_utf8=".len()).is_none());
        }
        // Control characters can expand by six characters in JSON. The
        // actual encoded size, not the source size, governs completeness.
        assert!(full_text_snapshot(&"\0".repeat(300), EDIT_ECHO_MAX_CHARS).is_none());
        let original = format!("{}OLD\n", "p".repeat(3000));
        let updated = original.replace("OLD", "NEW");
        let observation = edit_content_observation(&original, &updated, EDIT_ECHO_MAX_CHARS);
        assert!(observation.starts_with("content_coverage=partial_preview\n"));
        assert!(observation.contains("NEW") && observation.contains("line middle omitted"));
        assert!(!observation.contains("full_text_utf8="));
        assert!(observation.chars().count() <= EDIT_ECHO_MAX_CHARS);
    }

    #[test]
    fn echo_marks_truncation_and_points_to_fs_read() {
        // One long line stays under a 200-char budget after the 120-char
        // per-line clip, so truncation needs many changed lines to bite.
        let original = "one\n";
        let updated = original.replace(
            "one",
            &(0..60)
                .map(|index| format!("line {index} padding padding padding\n"))
                .collect::<String>(),
        );
        let echo = edit_echo(original, &updated, 200);
        assert!(
            echo.contains("fs.read the path for the full body"),
            "a capped echo must point at the full-body path: {echo}"
        );
        assert!(
            echo.chars().count() <= 200,
            "the hard cap must hold: {} chars",
            echo.chars().count()
        );
        assert!(
            echo.contains("line 0"),
            "the first changed lines stay visible: {echo}"
        );
        assert!(
            echo.contains("line 59"),
            "the last changed lines stay visible: {echo}"
        );
        assert!(
            echo.contains("middle of echo omitted"),
            "the marker must describe middle omission: {echo}"
        );
    }

    #[test]
    fn echo_handles_deletion_insertion_and_empty_results() {
        // Deletion: the window centers on the point where text vanished.
        let echo = edit_echo("a\nXX\nb\n", "a\nb\n", EDIT_ECHO_MAX_CHARS);
        assert!(echo.contains("     2 | b"), "{echo}");

        // Insertion into an empty file shows the new line.
        let echo = edit_echo("", "hello\n", EDIT_ECHO_MAX_CHARS);
        assert!(echo.contains("     1 | hello"), "{echo}");

        // Everything deleted: no lines to show, say so.
        let echo = edit_echo("gone\n", "", EDIT_ECHO_MAX_CHARS);
        assert_eq!(echo, "(file is now empty)");
    }

    #[test]
    fn echo_spans_multi_line_changes_and_multibyte_boundaries() {
        // A multi-line replacement is covered end to end.
        let original = "header\nbody-1\nbody-2\nbody-3\nfooter\n";
        let updated = original.replace("body-1\nbody-2\nbody-3", "body-A\nbody-B");
        let echo = edit_echo(original, &updated, EDIT_ECHO_MAX_CHARS);
        assert!(echo.contains("body-A"), "{echo}");
        assert!(echo.contains("body-B"), "{echo}");
        assert!(echo.contains("footer"), "{echo}");

        // Multibyte content never panics on char boundaries.
        let original = "ααα\nβββ\n";
        let updated = original.replace("βββ", "βγδ");
        let echo = edit_echo(original, &updated, EDIT_ECHO_MAX_CHARS);
        assert!(echo.contains("βγδ"), "{echo}");
    }

    #[test]
    fn line_ending_normalization_is_exact_and_preserves_uniform_targets() {
        assert_eq!(LineEnding::detect("a\r\nb\r\n"), LineEnding::CrLf);
        assert_eq!(LineEnding::detect("a\nb\n"), LineEnding::Lf);
        assert_eq!(LineEnding::detect("a\r\nb\n"), LineEnding::Mixed);
        assert_eq!(LineEnding::detect("plain"), LineEnding::None);

        assert_eq!(
            normalize_edit_line_endings("a\nb\n", LineEnding::CrLf),
            "a\r\nb\r\n"
        );
        assert_eq!(
            normalize_edit_line_endings("a\r\nb\r\n", LineEnding::Lf),
            "a\nb\n"
        );
        // Mixed targets have no global style; per-match reconstruction owns
        // their explicit newline-token adaptation.
        assert!(matches!(
            normalize_edit_line_endings("a\nb", LineEnding::Mixed),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn exact_match_uses_constant_state_and_keeps_ambiguity_explicit() {
        assert_eq!(
            exact_match("a b a", "a", Some(2)).unwrap(),
            ExactMatch {
                start: 4,
                end: 5,
                count: 2
            }
        );
        assert_eq!(
            exact_match("a b a", "a", None),
            Err(ExactMatchError::Ambiguous { count: 2 })
        );
        assert_eq!(
            exact_match("abc", "z", None),
            Err(ExactMatchError::NoMatch { count: 0 })
        );
    }

    #[test]
    fn mixed_eol_token_match_maps_raw_utf8_offsets_and_keeps_lone_cr_literal() {
        let text = "你\r\n好\n世界\r\n";
        let found = exact_edit_match(text, "你\n好\n世界", LineEnding::Mixed, None).unwrap();
        assert_eq!(&text[found.start..found.end], "你\r\n好\n世界");
        assert!(text.is_char_boundary(found.start));
        assert!(text.is_char_boundary(found.end));

        assert_eq!(
            exact_edit_match("a\rb\n", "a\nb", LineEnding::Mixed, None),
            Err(ExactMatchError::NoMatch { count: 0 }),
            "a lone CR is literal content, not a logical newline"
        );
        assert_eq!(
            exact_edit_match("a\r\nb\n", "\r", LineEnding::Mixed, None),
            Err(ExactMatchError::NoMatch { count: 0 }),
            "the CR half of a CRLF token is not a standalone literal CR"
        );
        assert_eq!(
            exact_edit_match("a\r\nb\r\n", "\r", LineEnding::CrLf, None),
            Err(ExactMatchError::NoMatch { count: 0 }),
            "uniform CRLF text has the same token boundary"
        );
        let legacy = "\r\r\n";
        let found = exact_edit_match(legacy, "\r\n", LineEnding::Mixed, None).unwrap();
        assert_eq!((found.start, found.end), (1, 3));
        let literal = exact_edit_match(legacy, "\r", LineEnding::Mixed, None).unwrap();
        assert_eq!((literal.start, literal.end), (0, 1));
    }

    #[test]
    fn mixed_eol_logical_ambiguity_and_occurrence_stay_explicit() {
        let text = "x\r\ny\n--\nx\ny\r\n";
        assert_eq!(
            exact_edit_match(text, "x\ny", LineEnding::Mixed, None),
            Err(ExactMatchError::Ambiguous { count: 2 })
        );
        let second = exact_edit_match(text, "x\r\ny", LineEnding::Mixed, Some(2)).unwrap();
        assert_eq!(&text[second.start..second.end], "x\ny");
        assert_eq!(second.count, 2);
    }

    #[test]
    fn mixed_eol_replacement_preserves_matched_styles_by_ordinal() {
        let text = "head\r\nA\r\nB\nC\r\ntail\n";
        let found = exact_edit_match(text, "A\nB\nC", LineEnding::Mixed, None).unwrap();
        let replacement = adapt_edit_replacement(text, found, "A1\nB1\nC1\nD", LineEnding::Mixed);
        assert_eq!(replacement, "A1\r\nB1\nC1\nD");

        let single = exact_edit_match(text, "tail", LineEnding::Mixed, None).unwrap();
        let replacement = adapt_edit_replacement(text, single, "u\nv", LineEnding::Mixed);
        assert_eq!(
            replacement, "u\r\nv",
            "a new newline inherits the nearest preceding local style"
        );
    }

    #[test]
    fn mixed_eol_replace_all_preserves_each_occurrences_local_style() {
        let text = "x\r\ny\n--\nx\ny\r\n";
        let result = replace_all_logical_eol(text, "x\ny", "u\nv\nw", 1024).unwrap();
        assert_eq!(result.count, 2);
        assert!(result.line_endings_adapted);
        assert_eq!(result.updated.unwrap(), "u\r\nv\r\nw\n--\nu\nv\nw\r\n");

        assert!(replace_all_logical_eol(text, "x\ny", &"z".repeat(1024), 1024).is_err());
        let missing = replace_all_logical_eol(text, "missing", "value", 1024).unwrap();
        assert_eq!(missing.count, 0);
        assert!(missing.updated.is_none());

        let literal_cr = replace_all_logical_eol("\r\r\nx\n", "\r", "R", 1024).unwrap();
        assert_eq!(literal_cr.count, 1);
        assert_eq!(literal_cr.updated.unwrap(), "R\r\nx\n");

        let crlf_half = replace_all_logical_eol("a\r\nb\r\n", "\r", "R", 1024).unwrap();
        assert_eq!(crlf_half.count, 0, "lone CR cannot split a CRLF token");
        assert!(crlf_half.updated.is_none());
    }

    #[test]
    fn projected_replacement_size_is_checked_before_allocation() {
        assert_eq!(projected_replacement_len(10, 1, 3, 2), Some(14));
        assert_eq!(projected_replacement_len(10, 3, 1, 2), Some(6));
        assert_eq!(
            projected_replacement_len(usize::MAX, 1, usize::MAX, 2),
            None
        );
    }
}
