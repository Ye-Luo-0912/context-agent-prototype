//! Bounded source locations from compiler and test output.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use agent_contracts::{
    AgentError, AgentResult, CancellationToken, RunId, ToolOutcome, ToolOutput, ToolRisk,
    ToolSemanticRole, ToolSpec,
};
use agent_workspace::Workspace;
use async_trait::async_trait;
use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::display_source_path;
use crate::tools::{Tool, content_digest, ordinary_view_blocked, read_confined_utf8};

pub(super) const MAX_DIAG_MODEL_CHARS: usize = 12_000;
const MAX_DIAG_LINE_CHARS: usize = 200;
const MAX_DIAG_INPUT_CHARS: usize = 100_000;
const MAX_DIAG_PATH_BYTES: usize = 1_024;
const MAX_DIAG_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_DIAG_POSITIONS: usize = 50;
const MAX_VERIFY_POSITIONS: usize = 8;
const MAX_VERIFY_LOCATION_CHARS: usize = 1_800;
const MAX_FAILURE_EXCERPT_CHARS: usize = 120;

static POSITION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:^|[ \t(>])(?P<path>(?:[a-z]:)?[a-z0-9_./\\-]+\.(?:rs|py|js|jsx|mjs|cjs|ts|tsx|go|c|h|cpp|hpp|cc|hh|cxx|hxx|java|cs|kt|kts|scala|swift|zig|toml|json|md|txt|sh|bat|ps1|sql|xml|yml|yaml|css|html)):(?P<line>[0-9]+)(?::(?P<column>[0-9]+))?",
    )
    .expect("diagnostic position regex")
});
static COMPILER_ARROW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:-->|:::)\s+(?P<path>.+?):(?P<line>[0-9]+)(?::(?P<column>[0-9]+))?\s*$")
        .expect("compiler diagnostic arrow regex")
});
static PYTHON_FRAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^\s*File "(?P<path>[^"]+)", line (?P<line>[0-9]+)(?:,|$)"#)
        .expect("Python traceback frame regex")
});
static SPECIFIC_FAILURE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:error\[[a-zA-Z0-9]+\]:|[a-zA-Z][a-zA-Z0-9_.]*(?:Error|Exception)(?::|$)|assertion (?:.* )?failed)")
        .expect("specific failure line regex")
});

#[derive(Clone, Eq, Hash, PartialEq, Serialize)]
struct Position {
    path: String,
    line: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    column: Option<usize>,
}

impl Position {
    fn from_captures(captures: Captures<'_>) -> Option<Self> {
        let path = captures.name("path")?.as_str();
        let line = captures.name("line")?.as_str().parse().ok()?;
        if path.len() > MAX_DIAG_PATH_BYTES || line == 0 {
            return None;
        }
        Some(Self {
            path: path.to_owned(),
            line,
            column: captures
                .name("column")
                .and_then(|column| column.as_str().parse().ok())
                .filter(|column| *column > 0),
        })
    }

    fn label(&self) -> String {
        let path = display_source_path(&self.path);
        match self.column {
            Some(column) => format!("{path}:{}:{column}", self.line),
            None => format!("{path}:{}", self.line),
        }
    }
}

fn positions(input: &str, limit: usize) -> (Vec<Position>, bool) {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for line in input.lines() {
        let dedicated = PYTHON_FRAME
            .captures(line)
            .or_else(|| COMPILER_ARROW.captures(line));
        let generic = dedicated.is_none().then(|| POSITION.captures_iter(line));
        let captures = dedicated.into_iter().chain(generic.into_iter().flatten());
        for position in captures.filter_map(Position::from_captures) {
            if !seen.insert((position.path.clone(), position.line)) {
                continue;
            }
            if found.len() == limit {
                return (found, true);
            }
            found.push(position);
        }
    }
    (found, false)
}

fn workspace_path(root: &Path, cwd: &Path, reported: &str) -> Option<String> {
    let path = Path::new(reported);
    let relative = if path.is_absolute() {
        path.strip_prefix(root).ok()?.to_path_buf()
    } else {
        cwd.strip_prefix(root).ok()?.join(path)
    };
    let mut clean = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::Normal(name) => clean.push(name),
            Component::CurDir => {}
            _ => return None,
        }
    }
    let clean = clean.to_str()?.replace('\\', "/");
    (!clean.is_empty() && !ordinary_view_blocked(&clean)).then_some(clean)
}

fn failure_excerpt(output: &str) -> Option<String> {
    let line = output
        .lines()
        .map(str::trim)
        .filter_map(|line| {
            if SPECIFIC_FAILURE.is_match(line) {
                Some((2, line))
            } else if line.starts_with("error:")
                || line.starts_with("fatal error:")
                || (line.starts_with("thread '") && line.contains(" panicked at "))
            {
                Some((1, line))
            } else {
                None
            }
        })
        .max_by_key(|(rank, _)| *rank)?
        .1;
    let mut chars = line.chars().filter(|ch| !ch.is_control());
    let mut excerpt: String = chars.by_ref().take(MAX_FAILURE_EXCERPT_CHARS).collect();
    if chars.next().is_some() {
        excerpt.push('…');
    }
    Some(excerpt)
}

/// Project navigation hints from the captured tail of a settled failed
/// recipe. The process's output cannot attest to a source revision.
pub(crate) fn append_verification_diagnostics(
    workspace: &Workspace,
    cwd: &Path,
    metadata: &mut Value,
    model_content: &mut String,
) {
    let (reported, mut more) = positions(model_content, MAX_DIAG_POSITIONS);
    let mut seen = HashSet::new();
    let mut locations = Vec::new();
    let mut labels = Vec::new();
    let mut chars = 0;
    for mut position in reported {
        let Some(path) = workspace_path(workspace.root(), cwd, &position.path) else {
            continue;
        };
        if !seen.insert((path.clone(), position.line)) {
            continue;
        }
        position.path = path;
        let label = position.label();
        let label_chars = label.chars().count() + 1;
        if locations.len() == MAX_VERIFY_POSITIONS
            || chars + label_chars > MAX_VERIFY_LOCATION_CHARS
        {
            more = true;
            break;
        }
        chars += label_chars;
        labels.push(label);
        locations.push(position);
    }
    if locations.is_empty() {
        return;
    }
    let excerpt = failure_excerpt(model_content);
    if let Some(excerpt) = &excerpt {
        // Retained failure evidence keeps a bounded head and tail across
        // restart. Put the location and failure signature together in the head.
        labels[0].push_str("\nFailure excerpt: ");
        labels[0].push_str(excerpt);
    }
    let labels = labels.join("\n");
    let omitted = if more {
        "\nMore locations may be present in the output artifact."
    } else {
        ""
    };
    model_content.insert_str(
        0,
        &format!("Failure locations reported in the captured tail:\n{labels}{omitted}\n\n"),
    );
    metadata["verification_diagnostics"] = json!({
        "source": "captured_tail", "locations": locations, "more_locations": more,
        "failure_excerpt": excerpt,
    });
}

pub struct CodeDiagnosticsTool {
    workspace: Workspace,
}

impl CodeDiagnosticsTool {
    pub fn new(workspace: Workspace) -> Self {
        Self { workspace }
    }
}

#[derive(Deserialize)]
struct DiagnosticsArgs {
    input: String,
    context: Option<usize>,
    limit: Option<usize>,
}

struct SourceFile {
    revision: String,
    text: String,
    lines: usize,
}

impl SourceFile {
    fn new(text: String) -> Self {
        Self {
            revision: content_digest(text.as_bytes()),
            lines: text.lines().count(),
            text,
        }
    }

    fn block(
        &self,
        position: &Position,
        path: &str,
        context: usize,
    ) -> Result<String, &'static str> {
        if position.line > self.lines {
            return Err("line is outside the current source");
        }
        let start = position.line.saturating_sub(context + 1);
        let end = (position.line + context).min(self.lines);
        let label = Position {
            path: path.to_owned(),
            ..position.clone()
        }
        .label();
        let mut block = format!("== {label} ==\nrevision={}\n", self.revision);
        for (index, line) in self.text.lines().enumerate().skip(start).take(end - start) {
            let number = index + 1;
            let marker = if number == position.line { "=>" } else { "  " };
            let clipped: String = line.chars().take(MAX_DIAG_LINE_CHARS).collect();
            block.push_str(&format!("{marker} {number:>5} | {clipped}\n"));
        }
        Ok(block)
    }
}

#[async_trait]
impl Tool for CodeDiagnosticsTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "code.diagnostics".into(),
            description:
                "Expand compiler or test locations into workspace source with current revisions."
                    .into(),
            input_schema: json!({
                "type": "object",
                "required": ["input"],
                "properties": {
                    "input": {"type": "string", "description": "Raw diagnostic text with file:line:col or Python traceback frames"},
                    "context": {"type": "integer", "minimum": 0, "maximum": 10, "description": "Source lines around each position (default 3)"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 50, "description": "Max positions to expand (default 20)"}
                }
            }),
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            roles: vec![ToolSemanticRole::InspectDiff],
        }
    }

    async fn execute(
        &self,
        _run_id: RunId,
        call_id: &str,
        arguments: Value,
        _effect_context: Option<agent_contracts::OperationEffectContext>,
        cancel: CancellationToken,
    ) -> AgentResult<ToolOutcome> {
        let args: DiagnosticsArgs = serde_json::from_value(arguments).map_err(|error| {
            AgentError::InvalidRequest(format!("code.diagnostics args: {error}"))
        })?;
        let context = args.context.unwrap_or(3).min(10);
        let limit = args.limit.unwrap_or(20).clamp(1, MAX_DIAG_POSITIONS);
        let cutoff = args.input.char_indices().nth(MAX_DIAG_INPUT_CHARS);
        let input = cutoff.map_or(args.input.as_str(), |(byte, _)| &args.input[..byte]);
        let (positions, more) = positions(input, limit);
        let mut cache = HashMap::new();
        let mut blocks = Vec::new();
        let mut chars = 0;
        let mut expanded = 0;
        let mut unresolved = 0;
        for position in &positions {
            if cancel.is_cancelled() {
                return Err(AgentError::Cancelled);
            }
            let root = self.workspace.root();
            let result = match workspace_path(root, root, &position.path) {
                None => Err("path is outside the ordinary workspace view"),
                Some(path) => {
                    let source = match cache.entry(path.clone()) {
                        Entry::Occupied(entry) => entry.into_mut(),
                        Entry::Vacant(entry) => entry.insert(
                            read_confined_utf8(&self.workspace, &path, MAX_DIAG_FILE_BYTES)
                                .await?
                                .map(SourceFile::new),
                        ),
                    };
                    source
                        .as_ref()
                        .map_or(Err("source is missing, unreadable or oversized"), |file| {
                            file.block(position, &path, context)
                        })
                }
            };
            let ok = result.is_ok();
            let block = result
                .unwrap_or_else(|reason| format!("(unresolved) {}  {reason}", position.label()));
            let block_chars = block.chars().count() + usize::from(!blocks.is_empty());
            if chars + block_chars > MAX_DIAG_MODEL_CHARS {
                break;
            }
            chars += block_chars;
            expanded += usize::from(ok);
            unresolved += usize::from(!ok);
            blocks.push(block);
        }
        let skipped = positions.len() - expanded - unresolved;
        if skipped > 0 || more || cutoff.is_some() {
            blocks.push("Diagnostic expansion is partial. Narrow the input or reduce context to inspect more positions.".into());
        }
        Ok(ToolOutcome::Value(
            ToolOutput {
                call_id: call_id.into(),
                tool_name: "code.diagnostics".into(),
                ok: true,
                summary: format!("expanded {expanded} of {} positions ({unresolved} unresolved)", positions.len()),
                model_content: if blocks.is_empty() {
                    "no file:line:col positions found in the input".into()
                } else {
                    blocks.join("\n")
                },
                artifact_ref: None,
                metadata: json!({
                    "positions": positions.len(), "expanded": expanded, "unresolved": unresolved,
                    "skipped": skipped, "input_truncated": cutoff.is_some(), "position_limit_reached": more,
                }),
            }
            .with_native_execution_facts(crate::tools::builtin_bound(false)),
        ))
    }
}
