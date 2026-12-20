//! Acquire the reviewer packet through the normal confined read-only tool.
use agent_contracts::{
    AgentError, AgentResult, COUNTEREXAMPLE_TOOL, CancellationToken, ContentDigest,
    CounterexampleObservation, CounterexampleRequest, CounterexampleSource,
    MAX_COUNTEREXAMPLE_PATHS, MAX_COUNTEREXAMPLE_SOURCE_BYTES, MAX_RESOURCE_PATH_CHARS,
    OperationEffectContext, RunId, RuntimeDirective, ToolExecutionFacts, ToolOutcome, ToolOutput,
    ToolRisk, ToolSpec,
};
use agent_workspace::Workspace;
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

pub(crate) struct CounterexampleTool {
    workspace: Workspace,
    explore: bool,
}

impl CounterexampleTool {
    pub(crate) fn new(workspace: Workspace, explore: bool) -> Self {
        Self { workspace, explore }
    }

    async fn snapshot(&self, path: &str) -> Option<CounterexampleSource> {
        if super::ordinary_view_blocked(path) {
            return None;
        }
        let file = self.workspace.confined_open_read(path).await.ok()?;
        let metadata = file.metadata().ok()?;
        let cap = MAX_COUNTEREXAMPLE_SOURCE_BYTES as u64;
        if !metadata.is_file() || metadata.len() > cap {
            return None;
        }
        let mut bytes = Vec::new();
        file.into_tokio()
            .take(cap + 1)
            .read_to_end(&mut bytes)
            .await
            .ok()?;
        if bytes.len() > MAX_COUNTEREXAMPLE_SOURCE_BYTES || bytes.contains(&0) {
            return None;
        }
        let text = String::from_utf8(bytes).ok()?;
        let revision = ContentDigest::sha256_bytes(text.as_bytes());
        Some(CounterexampleSource {
            path: path.into(),
            revision,
            text,
        })
    }
}

#[async_trait]
impl super::Tool for CounterexampleTool {
    fn spec(&self) -> ToolSpec {
        let mut spec = ToolSpec {
            name: COUNTEREXAMPLE_TOOL.into(),
            description: "Delegate a claim to a fresh reviewer to find a concrete counterexample. Supply up to four relevant small text files, including ones you have not read. The reviewer returns excerpt-backed findings.".into(),
            input_schema: json!({
                "type": "object", "additionalProperties": false, "required": ["claim", "paths"],
                "properties": {
                    "claim": {"type": "string", "minLength": 1, "maxLength": 400},
                    "paths": {"type": "array", "minItems": 1, "maxItems": MAX_COUNTEREXAMPLE_PATHS,
                              "items": {"type": "string", "minLength": 1, "maxLength": MAX_RESOURCE_PATH_CHARS}}
                }
            }),
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            roles: Vec::new(),
        };
        if self.explore {
            spec.description = "Independent check of a proposed conclusion or action against small files. A reviewer can select further evidence before you deliver. Four files total, 2048 bytes each.".into();
            spec.input_schema["properties"]["candidates"] = json!({
                "type":"array","maxItems":agent_contracts::MAX_COUNTEREXAMPLE_CANDIDATES,
                "description":"Optional additional file names for the reviewer to choose from after reading paths. A second review decision and separate read approval may be needed.",
                "items":{"type":"string","minLength":1,"maxLength":MAX_RESOURCE_PATH_CHARS}
            });
        }
        spec
    }

    async fn execute(
        &self,
        _run: RunId,
        call_id: &str,
        arguments: Value,
        _effect_context: Option<OperationEffectContext>,
        cancel: CancellationToken,
    ) -> AgentResult<ToolOutcome> {
        let request: CounterexampleRequest = serde_json::from_value(arguments)
            .map_err(|err| AgentError::InvalidRequest(format!("review.counterexample: {err}")))?;
        request.validate().map_err(AgentError::InvalidRequest)?;
        if !self.explore && !request.candidates.is_empty() {
            return Err(AgentError::InvalidRequest(
                "independent selection disabled".into(),
            ));
        }
        let mut sources = Vec::new();
        for path in &request.paths {
            let source = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(AgentError::Cancelled),
                source = self.snapshot(path) => source,
            };
            sources.extend(source);
        }
        let mut output = ToolOutput {
            call_id: call_id.into(),
            tool_name: COUNTEREXAMPLE_TOOL.into(),
            ok: !sources.is_empty(),
            summary: "Counterexample review requested".into(),
            model_content: String::new(),
            artifact_ref: None,
            metadata: json!({"available_paths": sources.iter().map(|source| &source.path).collect::<Vec<_>>() }),
        };
        output.set_native_execution_facts(ToolExecutionFacts::empty().with_mutation_bound(false));
        if sources.is_empty() {
            output.summary = "No eligible text files in the selected scope".into();
            output.model_content = format!(
                "Choose explicit workspace text files of at most {MAX_COUNTEREXAMPLE_SOURCE_BYTES} bytes."
            );
            return Ok(ToolOutcome::Value(output));
        }
        Ok(ToolOutcome::RuntimeDirective {
            output,
            directive: RuntimeDirective::CounterexampleReview(CounterexampleObservation {
                request,
                sources,
            }),
        })
    }
}
