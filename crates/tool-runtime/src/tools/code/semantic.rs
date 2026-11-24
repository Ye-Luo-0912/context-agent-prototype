//! Read-only SCIP navigation from an operator-selected, revision-bound export.

mod basis;
mod index;

use std::{collections::BTreeSet, path::PathBuf, time::Instant};

use agent_contracts::{
    AgentError, AgentResult, CancellationToken, ContentDigest, RunId, ToolOutcome, ToolOutput,
    ToolRisk, ToolSemanticRole, ToolSpec,
};
use agent_workspace::Workspace;
use async_trait::async_trait;
use basis::BasisResult;
use index::{IndexSource, SourcePosition, SymbolAt};
use serde::Deserialize;
use serde_json::{Value, json};

use super::display_source_path;
use crate::tools::{Tool, builtin_bound, read_confined_utf8};

pub const SEMANTIC_INDEX_ENV: &str = "AGENT_SEMANTIC_INDEX";
pub(crate) const SEMANTIC_TOOL_NAME: &str = "code.navigate";
const MAX_RESULTS: usize = 64;
const MAX_INLINE_ROWS: usize = 12;
const MAX_INLINE_CHARS: usize = 4_500;
const MAX_SOURCE_BYTES: usize = super::MAX_BYTES_PER_FILE as usize;

pub(crate) struct CodeNavigateTool {
    workspace: Workspace,
    index: IndexSource,
}

impl CodeNavigateTool {
    pub(crate) fn new(workspace: Workspace, path: PathBuf) -> AgentResult<Self> {
        let index = IndexSource::new(path, workspace.root())?;
        Ok(Self { workspace, index })
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Query {
    Definition,
    References,
}

impl Query {
    fn label(self) -> &'static str {
        match self {
            Self::Definition => "definition",
            Self::References => "references",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    line: u32,
    column: u32,
    base_revision: ContentDigest,
    op: Query,
    limit: Option<usize>,
}

struct ResultRow<'a> {
    path: &'a str,
    position: SourcePosition,
    revision: ContentDigest,
}

async fn read_source(
    workspace: &Workspace,
    path: &str,
    cap: usize,
    cancel: &CancellationToken,
) -> AgentResult<Option<String>> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(AgentError::Cancelled),
        result = read_confined_utf8(workspace, path, cap as u64) => result,
    }
}

impl ResultRow<'_> {
    fn render(&self) -> String {
        format!(
            "{}:{}:{} revision={}",
            display_source_path(self.path),
            u64::from(self.position.line) + 1,
            u64::from(self.position.column) + 1,
            self.revision,
        )
    }
}

fn status(call_id: &str, kind: &str, detail: &str, revision: Option<ContentDigest>) -> ToolOutcome {
    ToolOutcome::Value(
        ToolOutput {
            call_id: call_id.into(),
            tool_name: SEMANTIC_TOOL_NAME.into(),
            ok: false,
            summary: format!("semantic navigation {kind}"),
            model_content: format!("{detail}\nUse code.symbols or search.grep for lexical navigation."),
            artifact_ref: None,
            metadata: json!({"status":kind,"source":"scip","coverage":"unavailable","current_revision":revision}),
        }
        .with_native_execution_facts(builtin_bound(false)),
    )
}

#[async_trait]
impl Tool for CodeNavigateTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SEMANTIC_TOOL_NAME.into(),
            description:
                "Find semantic definitions and references at a revision-checked source position."
                    .into(),
            input_schema: json!({
                "type":"object",
                "required":["path","line","column","base_revision","op"],
                "additionalProperties":false,
                "properties":{
                    "path":{"type":"string","minLength":1,"maxLength":512,"description":"Workspace-relative source file"},
                    "line":{"type":"integer","minimum":1,"maximum":4294967295_u64},
                    "column":{"type":"integer","minimum":1,"maximum":4294967295_u64,"description":"1-based Unicode scalar column"},
                    "base_revision":{"type":"string","pattern":"^[0-9a-f]{64}$","description":"Exact revision from fs.read or code.symbols"},
                    "op":{"type":"string","enum":["definition","references"]},
                    "limit":{"type":"integer","minimum":1,"maximum":MAX_RESULTS}
                }
            }),
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            roles: vec![ToolSemanticRole::Search],
        }
    }

    async fn execute(
        &self,
        run_id: RunId,
        call_id: &str,
        arguments: Value,
        _effect_context: Option<agent_contracts::OperationEffectContext>,
        cancel: CancellationToken,
    ) -> AgentResult<ToolOutcome> {
        let args: Args = serde_json::from_value(arguments).map_err(|error| {
            AgentError::InvalidRequest(format!("{SEMANTIC_TOOL_NAME} args: {error}"))
        })?;
        let path = args.path.as_str();
        let (Some(line), Some(column)) = (args.line.checked_sub(1), args.column.checked_sub(1))
        else {
            return Err(AgentError::InvalidRequest(
                "line and column must be 1-based".into(),
            ));
        };
        if !index::ordinary_source_path(path) {
            return Err(AgentError::InvalidRequest(
                "expected an ordinary workspace-relative source path".into(),
            ));
        }
        let loaded = match self.index.load(&cancel).await {
            Ok(loaded) => loaded,
            Err(error) if cancel.is_cancelled() => return Err(error),
            Err(_) => {
                return Ok(status(
                    call_id,
                    "index_unavailable",
                    "The configured semantic index could not be read or validated.",
                    None,
                ));
            }
        };
        let snapshot = &loaded.snapshot;
        let Some(document) = snapshot.documents.get(path) else {
            return Ok(status(
                call_id,
                "not_indexed",
                "This file is outside the configured index coverage.",
                None,
            ));
        };
        let Some(origin) = read_source(&self.workspace, path, MAX_SOURCE_BYTES, &cancel).await?
        else {
            return Ok(status(
                call_id,
                "source_unavailable",
                "The indexed source is unavailable through the workspace.",
                None,
            ));
        };
        let actual = ContentDigest::sha256_bytes(origin.as_bytes());
        if actual != args.base_revision {
            return Ok(status(
                call_id,
                "stale_source",
                "The source moved since the supplied revision. Read its current position and revision.",
                Some(actual),
            ));
        }
        if actual != snapshot.inputs[path] {
            return Ok(status(
                call_id,
                "stale_index",
                "The configured index was built from a different revision of this source. Refresh the index.",
                Some(actual),
            ));
        }
        let current = SourcePosition { line, column };
        let Some(position) = document.encoding.encode_position(&origin, current) else {
            return Ok(status(
                call_id,
                "position_out_of_range",
                "This position is outside the current source.",
                Some(actual),
            ));
        };
        let symbol = match document.symbol_at(path, position) {
            SymbolAt::Resolved(symbol) => symbol,
            SymbolAt::Missing => {
                return Ok(status(
                    call_id,
                    "unresolved_symbol",
                    "The index has no symbol at this source position.",
                    Some(actual),
                ));
            }
            SymbolAt::Ambiguous => {
                return Ok(status(
                    call_id,
                    "ambiguous_symbol",
                    "The index has multiple distinct symbols at this position. Choose a more specific source location.",
                    Some(actual),
                ));
            }
        };
        let lookup_started = Instant::now();
        let limit = args.limit.unwrap_or(24).clamp(1, MAX_RESULTS);
        let mut selected = Vec::new();
        let mut candidates = snapshot.symbol_documents(&symbol);
        candidates.sort_unstable();
        'documents: for candidate_path in candidates {
            if cancel.is_cancelled() {
                return Err(AgentError::Cancelled);
            }
            let candidate = &snapshot.documents[candidate_path];
            let mut previous = None;
            for item in &candidate.occurrences {
                if item.is_definition != matches!(args.op, Query::Definition)
                    || item.identity(candidate_path) != symbol
                {
                    continue;
                }
                if previous == Some(item.range.start) {
                    continue;
                }
                previous = Some(item.range.start);
                selected.push((candidate_path, item));
                if selected.len() > limit {
                    break 'documents;
                }
            }
        }
        let lookup = lookup_started.elapsed();
        let retained = selected
            .iter()
            .map(|(path, _)| (*path).to_owned())
            .collect::<BTreeSet<_>>();
        let verified = match basis::verify(
            &self.workspace,
            snapshot,
            path,
            origin.len(),
            retained,
            &cancel,
        )
        .await?
        {
            BasisResult::Verified(verified) => verified,
            BasisResult::Changed(path) => {
                return Ok(status(
                    call_id,
                    "stale_index",
                    &format!(
                        "Index input {} changed. Refresh the index.",
                        display_source_path(&path)
                    ),
                    None,
                ));
            }
            BasisResult::Unavailable(path) => {
                return Ok(status(
                    call_id,
                    "index_basis_unavailable",
                    &format!(
                        "Could not verify index input {} within the workspace read budget.",
                        display_source_path(&path)
                    ),
                    None,
                ));
            }
        };
        let mut rows = Vec::new();
        let more = selected.len() > limit;
        for (candidate_path, item) in selected {
            let encoding = snapshot.documents[candidate_path].encoding;
            let source = if candidate_path == path {
                origin.as_str()
            } else {
                &verified.sources[candidate_path]
            };
            let (Some(position), Some(_)) = (
                encoding.scalar_position(source, item.range.start),
                encoding.scalar_position(source, item.range.end),
            ) else {
                return Ok(status(
                    call_id,
                    "index_unavailable",
                    "The semantic index contains a position outside its source revision.",
                    None,
                ));
            };
            if rows.len() == limit {
                break;
            }
            rows.push(ResultRow {
                path: candidate_path,
                position,
                revision: snapshot.inputs[candidate_path],
            });
        }
        let current_origin = read_source(&self.workspace, path, MAX_SOURCE_BYTES, &cancel)
            .await?
            .map(|text| ContentDigest::sha256_bytes(text.as_bytes()));
        if current_origin != Some(actual) {
            return Ok(status(
                call_id,
                "stale_source",
                "The source changed during navigation. Read its current revision.",
                None,
            ));
        }
        if cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        let coverage = if more {
            "result_limit"
        } else {
            "indexed_files"
        };
        let full = rows.iter().map(ResultRow::render).collect::<Vec<_>>();
        let inline: Vec<_> = full
            .iter()
            .take(MAX_INLINE_ROWS)
            .scan(MAX_INLINE_CHARS, |left, row| {
                *left = left.checked_sub(row.chars().count() + 1)?;
                Some(row.as_str())
            })
            .collect();
        let artifact_ref = if inline.len() < full.len() {
            let mut listing = full.join("\n");
            listing.push('\n');
            Some(
                self.workspace
                    .write_artifact(run_id, "code-navigation", "txt", listing.as_bytes())
                    .await?,
            )
        } else {
            None
        };
        let mut model_content = format!(
            "SCIP {} at {}:{}:{} revision={} index={} coverage={coverage}\n",
            args.op.label(),
            display_source_path(path),
            args.line,
            args.column,
            actual,
            snapshot.digest,
        );
        if rows.is_empty() {
            model_content.push_str("No matching locations in the indexed files.");
        } else {
            model_content.push_str(&inline.join("\n"));
        }
        if let Some(reference) = &artifact_ref {
            model_content.push_str(&format!(
                "\nMore returned locations: artifact.read reference={reference} start_line={}",
                inline.len() + 1
            ));
        }
        if more {
            model_content.push_str("\nMore matching locations exist beyond the result limit.");
        }
        Ok(ToolOutcome::Value(ToolOutput {
            call_id: call_id.into(), tool_name: SEMANTIC_TOOL_NAME.into(), ok: true,
            summary: format!("{} indexed {}", rows.len(), args.op.label()),
            model_content, artifact_ref,
            metadata: json!({
                "status": "ok", "source":"scip", "coverage": coverage, "index_revision":snapshot.digest,
                "returned":rows.len(), "indexed_files":snapshot.documents.len(),
                "verified_input_files":snapshot.inputs.len(),
                "results_over_limit":more,
                "navigation_metrics":{
                    "parsed_cache_hit":loaded.parse.is_none(),
                    "pinned_bundle_cache_hit":loaded.pinned_cache_hit,
                    "index_read_and_hash_us":loaded.read_and_hash.as_micros(),
                    "index_parse_us":loaded.parse.map(|elapsed| elapsed.as_micros()),
                    "symbol_lookup_us":lookup.as_micros(),
                    "source_verification_us":verified.elapsed.as_micros(),
                    "source_verified_bytes":verified.bytes,
                }
            }),
        }.with_native_execution_facts(builtin_bound(false))))
    }
}

#[cfg(test)]
mod tests;
