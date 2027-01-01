use agent_contracts::{
    AgentError, AgentResult, CancellationToken, MAX_PROJECT_MEMORY_CURSOR_CHARS,
    MAX_PROJECT_MEMORY_HITS, MAX_PROJECT_MEMORY_QUERY_CHARS, PROJECT_MEMORY_TOOL,
    ProjectMemoryRequest, RunId, RuntimeDirective, ToolOutcome, ToolOutput, ToolRisk, ToolSpec,
};
use serde_json::{Value, json};

pub(crate) struct ProjectMemoryTool {
    pub(crate) revise: bool,
    pub(crate) archive: bool,
}

#[async_trait::async_trait]
impl super::Tool for ProjectMemoryTool {
    fn spec(&self) -> ToolSpec {
        let mut spec = ToolSpec {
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
                    "view": {"type": "string", "enum": ["full", "summary", "previous"], "description": "Summary omits evidence. Full by memory_id includes it. Previous by memory_id reads only the retained superseded version."},
                    "id": {"type": "string", "minLength": 1, "maxLength": 64, "pattern": "^[A-Za-z0-9_-]+$", "description": "For publish and withdraw, the original note_id in this task. Use memory_id as a search query."},
                    "expected_revision": {"type": "integer", "minimum": 1, "description": "Required for publish and withdraw. Copy the exact note_revision."}
                }
            }),
            risk: ToolRisk::WorkspaceWrite,
            output_budget: None,
            roles: Vec::new(),
        };
        if self.revise {
            spec.description = "Search shared findings or revise one with id, text and evidence_paths. Withdraw unlists it.".into();
            let props = &mut spec.input_schema["properties"];
            props["op"]["enum"] = json!(["search", "publish", "withdraw", "revise"]);
            props["op"]["description"] = json!(
                "revise: replace a shared finding and its task note together. search: query. publish / withdraw: id and expected_revision. Claims are advisory."
            );
            props["id"]["description"] =
                json!("Original note_id of this task. Search by memory_id.");
            props["expected_revision"]["description"] = json!(
                "Required for publish and withdraw. For revise, defaults to the current turn's observed shared version."
            );
            props["text"] = json!({"type":"string","minLength":1,"maxLength":agent_contracts::MAX_TASK_NOTE_TEXT,
                "description":format!("New finding for revise (max {} characters).",agent_contracts::MAX_TASK_NOTE_TEXT)});
            props["evidence_paths"] = json!({"type":"array","minItems":1,"maxItems":agent_contracts::MAX_TASK_NOTE_SOURCES,
                "items":{"type":"string","maxLength":agent_contracts::MAX_RESOURCE_PATH_CHARS},
                "description":"For revise: exact source paths read in full this turn."});
        }
        if self.archive {
            let view = &mut spec.input_schema["properties"]["view"];
            view["enum"] = json!(["full", "summary", "previous", "history"]);
            view["description"] = json!(
                "Summary omits evidence. By exact memory_id, previous gives the prior publication. History pages through retained older versions (limit 1, newest first). Compare change_to_successor when retained. There may be gaps. Never current guidance."
            );
        }
        spec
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
        if !self.archive
            && matches!(&request,ProjectMemoryRequest::Search(q) if q.view==agent_contracts::ProjectMemoryView::History)
        {
            return Err(AgentError::InvalidRequest(
                "Project history is disabled".into(),
            ));
        }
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
