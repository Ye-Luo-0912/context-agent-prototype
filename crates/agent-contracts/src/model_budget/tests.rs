use super::*;
use crate::{ToolExecutionFacts, ToolOutput, ToolResultDisposition, TurnFrame, TurnFrameStep};
use serde_json::json;

fn legacy_state(state: &ModelResponseState) -> usize {
    let Some(estimate) = state.estimated_input_tokens else {
        return crate::tokens::approx_tokens(&serde_json::to_string(&state.items).unwrap());
    };
    let mut items = state.items.clone();
    for item in &mut items {
        if item["type"] == "reasoning"
            && let Some(object) = item.as_object_mut()
        {
            object.remove("encrypted_content");
        }
    }
    crate::tokens::approx_tokens(&serde_json::to_string(&items).unwrap()).max(
        usize::try_from(estimate.min((MAX_MODEL_RESPONSE_STATE_BYTES as u64) * 4))
            .unwrap_or(MAX_MODEL_RESPONSE_STATE_BYTES * 4),
    )
}
fn state(estimate: Option<u64>) -> ModelResponseState {
    ModelResponseState {
        protocol: "fixture".into(),
        provider_key: "scope-汉".into(),
        items: vec![
            json!({"type":"reasoning","encrypted_content":"x".repeat(256000),"summary":["公开🧪"]}),
            json!({"type":"function_call","arguments":"public汉\"\\".repeat(2000),"encrypted_content":"must retain on other types"}),
            json!(null),
            json!(15),
            json!("ordinary text"),
        ],
        estimated_input_tokens: estimate,
        phase: Some("commentary".into()),
        omitted_reason: Some("preserve metadata".into()),
    }
}

#[test]
fn borrowed_message_budget_matches_legacy_and_preserves_every_serialized_field() {
    for estimate in [None, Some(0), Some(1), Some(26472), Some(u64::MAX)] {
        let mut messages = vec![
            ModelMessage::system("rules"),
            ModelMessage::user("current 汉\u{2003}🙂"),
        ];
        let mut assistant = ModelMessage::assistant_tool_calls(vec![ToolCall {
            id: "c1".into(),
            name: "fixture.read".into(),
            arguments: json!({"text":"public \"text\""}),
        }]);
        assistant.content = "public commentary".into();
        assistant.name = Some("assistant-name".into());
        assistant.response_state = Some(state(estimate));
        messages.push(assistant);
        messages.push(ModelMessage::tool_result(
            "c1",
            "fixture.read",
            "body \\ \n 汉",
        ));
        let untouched = serde_json::to_vec(&messages).unwrap();
        let mut old = messages.clone();
        let mut continuation = 0usize;
        for message in &mut old {
            if let Some(state) = &mut message.response_state
                && state.estimated_input_tokens.is_some()
                && !state.items.is_empty()
            {
                continuation = continuation.saturating_add(legacy_state(state));
                state.items.clear();
            }
        }
        assert_eq!(
            serde_json::to_vec(&MessagesView(&messages)).unwrap(),
            serde_json::to_vec(&old).unwrap()
        );
        assert_eq!(
            model_messages_prompt_tokens(&messages),
            crate::tokens::approx_tokens(&serde_json::to_string(&old).unwrap())
                .saturating_add(continuation)
        );
        assert_eq!(serde_json::to_vec(&messages).unwrap(), untouched);
    }
}

#[test]
fn continuation_keeps_public_floor_and_unknown_full_cost_without_copying_ciphertext() {
    for estimate in [None, Some(0), Some(1), Some(128), Some(u64::MAX)] {
        let state = state(estimate);
        assert_eq!(state.prompt_tokens(), legacy_state(&state));
        if estimate == Some(1) {
            assert!(state.prompt_tokens() > 5000);
        }
    }
    let mut empty = state(Some(128));
    empty.items.clear();
    let message = ModelMessage {
        response_state: Some(empty),
        ..ModelMessage::assistant("empty")
    };
    assert_eq!(
        model_messages_prompt_tokens(std::slice::from_ref(&message)),
        crate::tokens::approx_tokens(&serde_json::to_string(&vec![message]).unwrap())
    );
}

#[test]
fn borrowed_checkpoint_projection_matches_legacy_receipts_roles_and_pairs() {
    let mut frame = TurnFrame::new("current instruction 汉🙂");
    for index in 0..12 {
        let id = format!("call-{index}");
        frame.push_model_response(
            format!("commentary {index}"),
            vec![ToolCall {
                id: id.clone(),
                name: "fixture.read".into(),
                arguments: json!({"index":index}),
            }],
            None,
        );
        frame.push_tool_result_with(
            ToolOutput {
                call_id: id,
                tool_name: "fixture.read".into(),
                ok: index % 3 != 0,
                summary: format!("receipt {index}"),
                model_content: format!("body {index}: {}", "data 汉".repeat(200)),
                artifact_ref: None,
                metadata: json!({"private":"not projected"}),
            },
            None,
            if index % 2 == 0 {
                ToolResultDisposition::PersistObservation
            } else {
                ToolResultDisposition::TransientNoPersist
            },
            ToolExecutionFacts::empty(),
        );
    }
    // Include an unfinished trailing group and live state which may not enter
    // cold serialization, while keeping the original live carrier unchanged.
    frame.push_model_response(
        "pending".into(),
        vec![ToolCall {
            id: "pending".into(),
            name: "fixture.read".into(),
            arguments: json!({}),
        }],
        Some(state(Some(128))),
    );
    let before = frame.messages();
    for keep in [0, 1, 6, 8, 13, 20, usize::MAX] {
        let (tail, checkpoint) = frame.checkpoint(keep);
        let mut old = tail.messages();
        if checkpoint.compacted_exchanges > 0 {
            old.insert(
                1,
                ModelMessage::user(crate::turn_checkpoint_note_with_receipts(&checkpoint)),
            );
        }
        assert_eq!(frame.checkpointed_messages(keep), old);
    }
    assert_eq!(frame.messages(), before);
    assert!(matches!(
        frame.steps.last(),
        Some(TurnFrameStep::AssistantToolCalls {
            response_state: Some(_),
            ..
        })
    ));
}
