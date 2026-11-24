use super::*;
use crate::{ModelResponseState, ToolCall, ToolExecutionFacts, ToolOutput, ToolResultDisposition};
use serde_json::json;

fn frame(groups: usize, native: bool) -> TurnFrame {
    let mut frame = TurnFrame::new("current requirement 汉🙂\"\u{2003}");
    for group in 0..groups {
        let width = 1 + group % 3;
        let calls = (0..width)
            .map(|index| ToolCall {
                id: format!("g{group}-c{index}"),
                name: if native {
                    "fs.read".into()
                } else {
                    "fixture.read".into()
                },
                arguments: json!({"group":group,"index":index}),
            })
            .collect::<Vec<_>>();
        frame.push_tool_calls(calls.clone());
        for (index, call) in calls.into_iter().enumerate() {
            let path = format!("src/{group}-{index}.txt");
            let facts = if native {
                ToolExecutionFacts::from_resource_touches([(path.clone(), Some("r1".into()))])
                    .with_mutation_bound(false)
            } else {
                ToolExecutionFacts::empty()
            };
            frame.push_tool_result_with(ToolOutput{call_id:call.id,tool_name:call.name,ok:group%5!=0,summary:format!("receipt \n {} 汉",group%7),
                model_content:format!("{group}/{index}: {}","汉🙂 mixed \" text\n".repeat(10+group%4*12)),artifact_ref:None,
                metadata:json!({"path":path,"revision":"r1","start_line":1,"end_line":1,"covers_file":true})},None,
                if group%4==0 {ToolResultDisposition::TransientNoPersist} else {ToolResultDisposition::PersistObservation},facts);
        }
    }
    frame
}

#[test]
fn index_matches_every_exact_tail_with_unicode_receipts_failures_and_batches() {
    for native in [false, true] {
        for groups in [0, 1, 6, 12, 32, 96] {
            let frame = frame(groups, native);
            let before = serde_json::to_vec(&frame).unwrap();
            let index = TurnFrameBudgetIndex::new(&frame).expect("independent bounded projection");
            for keep in (0..=groups + 2).chain([usize::MAX]) {
                assert_eq!(
                    index.token_cost(keep),
                    Some(crate::model_messages_prompt_tokens(
                        &frame.checkpointed_messages(keep)
                    )),
                    "groups={groups} keep={keep} native={native}"
                );
            }
            assert_eq!(serde_json::to_vec(&frame).unwrap(), before);
        }
    }
}

#[test]
fn repeated_native_read_keys_fall_back_instead_of_reusing_an_evicted_body() {
    let mut frame = TurnFrame::new("read exact evidence");
    for n in 0..2 {
        let id = format!("read-{n}");
        frame.push_tool_calls(vec![ToolCall {
            id: id.clone(),
            name: "fs.read".into(),
            arguments: json!({"path":"same.txt"}),
        }]);
        frame.push_tool_result(ToolOutput{call_id:id,tool_name:"fs.read".into(),ok:true,summary:"same read".into(),model_content:"exact body ".repeat(200),artifact_ref:None,
            metadata:json!({"path":"same.txt","revision":"r1","start_line":1,"end_line":1,"covers_file":true})},None,
            ToolExecutionFacts::from_resource_touches([("same.txt",Some("r1".into()))]).with_mutation_bound(false));
    }
    assert!(
        frame
            .messages()
            .last()
            .unwrap()
            .content
            .contains("fs_read_body_reference")
    );
    assert!(TurnFrameBudgetIndex::new(&frame).is_none());
    assert!(
        !frame
            .checkpointed_messages(1)
            .last()
            .unwrap()
            .content
            .contains("fs_read_body_reference")
    );
}

#[test]
fn index_rejects_opaque_and_resource_overflow_without_changing_the_frame() {
    let mut small = frame(2, false);
    if let TurnFrameStep::AssistantToolCalls { response_state, .. } = &mut small.steps[0] {
        *response_state = Some(ModelResponseState {
            protocol: "fixture".into(),
            provider_key: "scope".into(),
            items: vec![],
            estimated_input_tokens: None,
            phase: None,
            omitted_reason: Some("omitted".into()),
        });
    }
    assert!(TurnFrameBudgetIndex::new(&small).is_none());
    let mut large = TurnFrame::new("x".repeat(MAX_FRAME_BYTES + 1));
    assert!(TurnFrameBudgetIndex::new(&large).is_none());
    assert_eq!(large.user_message.len(), MAX_FRAME_BYTES + 1);
    large.user_message.clear();
    for _ in 0..MAX_GROUPS + 1 {
        large.push_model_response(String::new(), Vec::new(), None);
    }
    assert!(TurnFrameBudgetIndex::new(&large).is_none());
}

#[test]
fn index_keeps_incomplete_and_orphan_protocol_projection_exact() {
    let mut frame = frame(8, false);
    let orphan = frame.steps[1].clone();
    frame.steps.insert(0, orphan);
    frame.push_tool_calls(vec![ToolCall {
        id: "pending".into(),
        name: "fixture.read".into(),
        arguments: json!({}),
    }]);
    let index = TurnFrameBudgetIndex::new(&frame).unwrap();
    for keep in 0..=10 {
        assert_eq!(
            index.token_cost(keep),
            Some(crate::model_messages_prompt_tokens(
                &frame.checkpointed_messages(keep)
            ))
        );
    }
}
