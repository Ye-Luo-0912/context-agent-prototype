use agent_contracts::{
    AgentError, AgentResult, CancellationToken, MAX_RESEARCH_DECISIONS, MAX_RESEARCH_PATH_BYTES,
    MAX_RESEARCH_QUESTION_CHARS, MAX_RESEARCH_REQUEST_PATHS, OperationEffectContext,
    RESEARCH_REQUEST_TOOL, ResearchRequest, RunId, RuntimeDirective, ToolOutcome, ToolOutput,
    ToolRisk, ToolSpec,
};
use serde_json::{Value, json};

pub(crate) struct ResearchRequestTool;

#[async_trait::async_trait]
impl super::Tool for ResearchRequestTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: RESEARCH_REQUEST_TOOL.into(),
            description: "Optionally delegate one independent read-only question per turn. Call alone. Choose files from research_scope. The child sees only your question and selected paths, shares the task budget and cannot write. Skip if you can answer directly.".into(),
            input_schema: json!({
                "type":"object","additionalProperties":false,"required":["question","paths"],
                "properties":{
                    "question":{"type":"string","minLength":1,"maxLength":MAX_RESEARCH_QUESTION_CHARS},
                    "paths":{"type":"array","minItems":1,"maxItems":MAX_RESEARCH_REQUEST_PATHS,
                        "items":{"type":"string","minLength":1,"maxLength":MAX_RESEARCH_PATH_BYTES}},
                    "max_decisions":{"type":"integer","minimum":2,"maximum":MAX_RESEARCH_DECISIONS,
                        "description":"Optional ceiling including the child's answer. Budget may shorten the investigation."}
                }
            }),
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            roles: Vec::new(),
        }
    }

    async fn execute(
        &self,
        _run: RunId,
        call_id: &str,
        arguments: Value,
        _effect_context: Option<OperationEffectContext>,
        _cancel: CancellationToken,
    ) -> AgentResult<ToolOutcome> {
        let request: ResearchRequest = serde_json::from_value(arguments)
            .map_err(|_| AgentError::InvalidRequest("invalid research.request arguments".into()))?;
        request.validate().map_err(AgentError::InvalidRequest)?;
        Ok(ToolOutcome::RuntimeDirective {
            output: ToolOutput {
                call_id: call_id.into(),
                tool_name: RESEARCH_REQUEST_TOOL.into(),
                ok: true,
                summary: "Read-only research request awaits admission".into(),
                model_content: String::new(),
                artifact_ref: None,
                metadata: json!({}),
            },
            directive: RuntimeDirective::RequestResearch(request),
        })
    }
}
