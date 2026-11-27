use agent_contracts::{
    AgentError, AgentResult, CancellationToken, MAX_PROJECT_MEMORY_CURSOR_CHARS,
    MAX_PROJECT_MEMORY_HITS, MAX_PROJECT_MEMORY_QUERY_CHARS, PROJECT_MEMORY_TOOL,
    ProjectMemoryRequest, RunId, RuntimeDirective, ToolOutcome, ToolOutput, ToolRisk, ToolSpec,
};
use serde_json::{Value, json};

pub(crate) struct ProjectMemoryTool;

#[async_trait::async_trait]
impl super::Tool for ProjectMemoryTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: PROJECT_MEMORY_TOOL.into(),
            description: "Recall shared project findings, earlier fixes and failures (项目发现、过往修复). With permission, publish or withdraw a saved note."
                .into(),
            input_schema: json!({
                "type": "object", "additionalProperties": false, "required": ["op"],
                "properties": {
                    "op": {"type": "string", "enum": ["search", "publish", "withdraw"]},
                    "query": {"type": "string", "minLength": 1, "maxLength": MAX_PROJECT_MEMORY_QUERY_CHARS},
                    "limit": {"type": "integer", "minimum": 1, "maximum": MAX_PROJECT_MEMORY_HITS},
                    "cursor": {"type": "string", "minLength": 1, "maxLength": MAX_PROJECT_MEMORY_CURSOR_CHARS, "description": "next_cursor from the preceding page. Keep query unchanged."},
                    "view": {"type": "string", "enum": ["full", "summary"], "description": "Summary omits evidence detail. A lookahead recommendation is a summary beyond the ranked page. Search its memory_id in full view for details at the same revision."},
                    "id": {"type": "string", "minLength": 1, "maxLength": 64, "pattern": "^[A-Za-z0-9_-]+$", "description": "For publish and withdraw, the original note_id in this task. Use memory_id as a search query."},
                    "expected_revision": {"type": "integer", "minimum": 1, "description": "Required for publish and withdraw. Copy the exact note_revision."}
                }
            }),
            risk: ToolRisk::WorkspaceWrite,
            output_budget: None,
            roles: Vec::new(),
        }
    }

    async fn execute(
        &self,
        _run: RunId,
        call_id: &str,
        arguments: Value,
        _effect: Option<agent_contracts::OperationEffectContext>,
        _cancel: CancellationToken,
    ) -> AgentResult<ToolOutcome> {
        let request = ProjectMemoryRequest::from_tool_arguments(&arguments)?;
        if !matches!(request, ProjectMemoryRequest::Search(_)) {
            return Err(AgentError::InvalidRequest(
                "project memory writes require an admitted task note operation".into(),
            ));
        }
        Ok(ToolOutcome::RuntimeDirective {
            output: ToolOutput {
                call_id: call_id.into(),
                tool_name: PROJECT_MEMORY_TOOL.into(),
                ok: true,
                summary: "project memory request awaits Runtime".into(),
                model_content: String::new(),
                artifact_ref: None,
                metadata: json!({}),
            },
            directive: RuntimeDirective::ProjectMemory(request),
        })
    }
}
