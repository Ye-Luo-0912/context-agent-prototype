//! A trivial model transport used by the interactive composition root when
//! no provider key is configured: echoes the latest user request and
//! exercises one canned `fs.list` tool call for the "demo: list files"
//! prompt. Replace with a real provider adapter to evaluate model quality.

use agent_contracts::{
    AgentResult, ModelCapabilities, ModelOutput, ModelRequest, ModelRole, ModelTransport, ToolCall,
};
use serde_json::json;

pub struct MockModelTransport;

#[async_trait::async_trait]
impl ModelTransport for MockModelTransport {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            streaming: true,
            tool_calls: true,
            max_output_tokens: 4096,
            context_window: None,
        }
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let (turn, current) = match &request.turn_message_range {
            Some(range) => {
                let turn = request.messages.get(range.clone()).unwrap_or(&[]);
                (
                    turn,
                    turn.first()
                        .filter(|message| message.role == ModelRole::User),
                )
            }
            None => {
                // Hand-built requests predate the packed turn provenance.
                let messages = request.messages.as_slice();
                let current = messages.iter().rev().find(|message| {
                    message.role == ModelRole::User
                        && !matches!(
                            message.name.as_deref(),
                            Some(
                                agent_contracts::TOOL_CATALOG_MESSAGE_NAME
                                    | agent_contracts::RUNTIME_STATE_MESSAGE_NAME
                            )
                        )
                });
                (messages, current)
            }
        };
        let current = current
            .map(|message| message.content.as_str())
            .unwrap_or("");
        let answered = |id: &str| {
            turn.iter().any(|message| {
                message.role == ModelRole::Tool && message.tool_call_id.as_deref() == Some(id)
            })
        };
        // This transport is local and performs no supplier request.
        let usage = agent_contracts::ModelUsage {
            input_tokens: Some(0),
            output_tokens: Some(0),
            ..Default::default()
        };

        if current.trim().eq_ignore_ascii_case("demo: list files") && !answered("mock-list-1") {
            return Ok(ModelOutput {
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: "mock-list-1".into(),
                    name: "fs.list".into(),
                    arguments: json!({"path": "", "limit": 80}),
                }],
                usage,
                response_state: None,
            });
        }

        // The write half of the demo flow: one bounded workspace write,
        // then a plain-text completion once the tool result is in the
        // turn frame. Together with "demo: list files" this exercises the
        // read -> mutate path end to end without a model vendor.
        if current.trim().eq_ignore_ascii_case("demo: write hello") {
            if !answered("mock-write-1") {
                return Ok(ModelOutput {
                    content: String::new(),
                    tool_calls: vec![ToolCall {
                        id: "mock-write-1".into(),
                        name: "fs.write".into(),
                        arguments: json!({
                            "path": "hello.txt",
                            "content": "hello from the demo agent",
                        }),
                    }],
                    usage,
                    response_state: None,
                });
            }
            return Ok(ModelOutput {
                content: "[mock model] The hello.txt write attempt returned a tool result.".into(),
                tool_calls: Vec::new(),
                usage,
                response_state: None,
            });
        }

        let context_blocks = request
            .messages
            .iter()
            .filter(|m| m.content.starts_with("SELECTED WORKING CONTEXT"))
            .count();
        Ok(ModelOutput {
            content: format!(
                "[mock model] current focus request: {current}\n\nworking-context blocks supplied: {context_blocks}.\nReplace MockModelTransport with a real provider adapter to evaluate model quality."
            ),
            tool_calls: Vec::new(),
            usage,
            response_state: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{ModelInput, ModelMessage, PromptLayout, TurnCheckpoint, TurnFrame};

    fn request(user: &str, with_tool_result: bool) -> ModelRequest {
        let mut messages = vec![ModelMessage {
            role: ModelRole::User,
            content: user.into(),
            name: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            response_state: None,
        }];
        if with_tool_result {
            messages.push(ModelMessage {
                role: ModelRole::Tool,
                content: "[tool result]".into(),
                name: None,
                tool_calls: Vec::new(),
                tool_call_id: Some("mock-write-1".into()),
                response_state: None,
            });
        }
        ModelRequest {
            messages,
            tools: Vec::new(),
            metadata: serde_json::json!({}),
            cancel: agent_contracts::CancellationToken::new(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn demo_write_emits_one_fs_write_then_a_plain_completion() {
        let mock = MockModelTransport;
        let first = mock
            .complete(request("demo: write hello", false))
            .await
            .unwrap();
        assert_eq!(first.tool_calls.len(), 1);
        assert_eq!(first.tool_calls[0].name, "fs.write");
        assert_eq!(first.tool_calls[0].arguments["path"], json!("hello.txt"),);

        let second = mock
            .complete(request("demo: write hello", true))
            .await
            .unwrap();
        assert!(second.tool_calls.is_empty());
        assert!(second.content.contains("hello.txt"));
    }

    #[tokio::test]
    async fn demo_list_keeps_its_canned_listing_call() {
        let mock = MockModelTransport;
        let output = mock
            .complete(request("demo: list files", false))
            .await
            .unwrap();
        assert_eq!(output.tool_calls.len(), 1);
        assert_eq!(output.tool_calls[0].name, "fs.list");
    }

    #[tokio::test]
    async fn demo_ignores_named_runtime_data_when_selecting_the_user_request() {
        let mut request = request("demo: list files", false);
        for (name, body) in [
            (
                agent_contracts::TOOL_CATALOG_MESSAGE_NAME,
                "tool_catalog/v1\navailable\tfs.read",
            ),
            (
                agent_contracts::RUNTIME_STATE_MESSAGE_NAME,
                "WORKING SET STATE",
            ),
        ] {
            let mut data = ModelMessage::user(body);
            data.name = Some(name.into());
            request.messages.push(data);
        }
        let output = MockModelTransport.complete(request).await.unwrap();
        assert_eq!(output.tool_calls.len(), 1);
        assert_eq!(output.tool_calls[0].name, "fs.list");
    }

    #[tokio::test]
    async fn packed_demo_uses_only_the_current_turn_across_prompt_layouts() {
        for layout in [
            PromptLayout::Legacy,
            PromptLayout::CurrentStateLast,
            PromptLayout::ProtocolBeforeContext,
            PromptLayout::ProtocolBeforeContextData,
        ] {
            let request = ModelInput {
                layout,
                turn_frame: TurnFrame::new("demo: write hello"),
                turn_checkpoint: Some(TurnCheckpoint {
                    compacted_exchanges: 1,
                    receipts: Vec::new(),
                }),
                current_state_frame: vec![ModelMessage::user("MODEL OUTPUT BUDGET")],
                context_frame: vec![
                    ModelMessage::user("demo: list files"),
                    ModelMessage::tool_result("mock-write-1", "fs.write", "old result"),
                ],
                ..Default::default()
            }
            .into_request(json!({}), Default::default());
            assert!(
                serde_json::to_value(&request)
                    .unwrap()
                    .get("turn_message_range")
                    .is_none()
            );
            let output = MockModelTransport.complete(request).await.unwrap();
            assert_eq!(output.tool_calls.len(), 1, "{layout:?}");
            assert_eq!(output.tool_calls[0].name, "fs.write", "{layout:?}");
        }
    }
}
