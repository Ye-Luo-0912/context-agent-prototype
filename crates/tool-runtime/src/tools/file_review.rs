use agent_contracts::{
    AgentError, AgentResult, CancellationToken, FileReviewRequest, MAX_RESOURCE_PATH_CHARS,
    OperationEffectContext, REVIEW_FILE_TOOL, RunId, RuntimeDirective, ToolOutcome, ToolOutput,
    ToolRisk, ToolSpec,
};
use async_trait::async_trait;
use serde_json::{Value, json};

pub(crate) struct FileReviewTool;

#[async_trait]
impl super::Tool for FileReviewTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: REVIEW_FILE_TOOL.into(),
            description: "Ask an independent reviewer about the latest observation of a file read in this turn. Useful when another interpretation could change your conclusion.".into(),
            input_schema: json!({
                "type": "object", "additionalProperties": false, "required": ["path", "question"],
                "properties": {
                    "path": {"type": "string", "minLength": 1, "maxLength": MAX_RESOURCE_PATH_CHARS},
                    "question": {"type": "string", "minLength": 1, "maxLength": 400}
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
        let request: FileReviewRequest = serde_json::from_value(arguments)
            .map_err(|err| AgentError::InvalidRequest(format!("review.file: {err}")))?;
        request.validate().map_err(AgentError::InvalidRequest)?;
        Ok(ToolOutcome::RuntimeDirective {
            output: ToolOutput {
                call_id: call_id.into(),
                tool_name: REVIEW_FILE_TOOL.into(),
                ok: true,
                summary: "File review requested".into(),
                model_content: String::new(),
                artifact_ref: None,
                metadata: json!({}),
            },
            directive: RuntimeDirective::ReviewFile(request),
        })
    }
}
