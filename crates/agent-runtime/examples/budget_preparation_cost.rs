//! Paired local measurements of old allocation paths and production estimates.
//! All pairs assert identical costs/retention before timing. No provider calls.
use agent_contracts::*;
use agent_runtime::budget::{model_message_tokens, retained_turn_exchanges};
use serde_json::json;
use std::{hint::black_box, time::Instant};

fn legacy_layer(value: &impl serde::Serialize) -> usize {
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    agent_contracts::tokens::approx_tokens(&String::from_utf8_lossy(&bytes))
}
fn legacy_state(state: &ModelResponseState) -> usize {
    let Some(estimate) = state.estimated_input_tokens else {
        return legacy_layer(&state.items);
    };
    let mut items = state.items.clone();
    for item in &mut items {
        if item["type"] == "reasoning"
            && let Some(map) = item.as_object_mut()
        {
            map.remove("encrypted_content");
        }
    }
    legacy_layer(&items).max(
        usize::try_from(estimate.min((MAX_MODEL_RESPONSE_STATE_BYTES as u64) * 4))
            .unwrap_or(MAX_MODEL_RESPONSE_STATE_BYTES * 4),
    )
}
fn legacy_messages(messages: &[ModelMessage]) -> usize {
    let mut copy = messages.to_vec();
    let mut continuation = 0usize;
    for message in &mut copy {
        if let Some(state) = &mut message.response_state
            && state.estimated_input_tokens.is_some()
            && !state.items.is_empty()
        {
            continuation = continuation.saturating_add(legacy_state(state));
            state.items.clear();
        }
    }
    legacy_layer(&copy).saturating_add(continuation)
}
fn legacy_projection(frame: &TurnFrame, keep: usize) -> Vec<ModelMessage> {
    let (tail, checkpoint) = frame.checkpoint(keep);
    let mut messages = tail.messages();
    if checkpoint.compacted_exchanges > 0 {
        messages.insert(
            1,
            ModelMessage::user(turn_checkpoint_note_with_receipts(&checkpoint)),
        );
    }
    messages
}
fn legacy_retention(frame: &TurnFrame, headroom: usize) -> usize {
    if headroom == 0 {
        return TURN_FRAME_KEEP_EXCHANGES;
    }
    let total = frame
        .steps
        .iter()
        .filter(|step| matches!(step, TurnFrameStep::AssistantToolCalls { .. }))
        .count();
    let limit = legacy_messages(&legacy_projection(frame, TURN_FRAME_KEEP_EXCHANGES))
        .saturating_add(headroom);
    let mut keep = TURN_FRAME_KEEP_EXCHANGES;
    while keep < total {
        if legacy_messages(&legacy_projection(frame, keep + 1)) > limit {
            break;
        }
        keep += 1;
    }
    keep
}
// The immediately preceding production path already used streaming budgets,
// but still rendered every candidate. Isolate indexing from that earlier gain.
fn linear_retention(frame: &TurnFrame, headroom: usize) -> usize {
    if headroom == 0 {
        return TURN_FRAME_KEEP_EXCHANGES;
    }
    let total = frame
        .steps
        .iter()
        .filter(|step| matches!(step, TurnFrameStep::AssistantToolCalls { .. }))
        .count();
    let limit = model_message_tokens(&frame.checkpointed_messages(TURN_FRAME_KEEP_EXCHANGES))
        .saturating_add(headroom);
    let mut keep = TURN_FRAME_KEEP_EXCHANGES;
    while keep < total {
        if model_message_tokens(&frame.checkpointed_messages(keep + 1)) > limit {
            break;
        }
        keep += 1;
    }
    keep
}
fn fixture(bytes: usize, kind: &str) -> Vec<ModelMessage> {
    let content = if kind == "unicode" {
        "汉🙂\u{2003}\"\\".repeat(bytes / 12)
    } else {
        "x".repeat(bytes)
    };
    let mut message = ModelMessage::assistant(content);
    if kind.contains("opaque") {
        message.content = "public message".into();
        message.response_state = Some(ModelResponseState {
            protocol: "fixture".into(),
            provider_key: "scope".into(),
            items: vec![
                json!({"type":"reasoning","encrypted_content":"x".repeat(bytes),"summary":["public reasoning summary"]}),
            ],
            estimated_input_tokens: (kind == "known_opaque").then_some(256),
            phase: Some("commentary".into()),
            omitted_reason: None,
        });
    }
    vec![
        ModelMessage::system("standing policy"),
        message,
        ModelMessage::user("current input"),
    ]
}
fn sample(mut operation: impl FnMut() -> usize, iterations: usize) -> u128 {
    let start = Instant::now();
    for _ in 0..iterations {
        black_box(operation());
    }
    start.elapsed().as_nanos() / iterations as u128
}
fn paired(
    mut old: impl FnMut() -> usize,
    mut new: impl FnMut() -> usize,
    iterations: usize,
) -> (u128, u128) {
    assert_eq!(old(), new());
    for _ in 0..10 {
        black_box(old());
        black_box(new());
    }
    let (mut a, mut b) = (Vec::new(), Vec::new());
    for batch in 0..7 {
        if batch % 2 == 0 {
            a.push(sample(&mut old, iterations));
            b.push(sample(&mut new, iterations));
        } else {
            b.push(sample(&mut new, iterations));
            a.push(sample(&mut old, iterations));
        }
    }
    a.sort();
    b.sort();
    (a[3], b[3])
}
fn main() {
    let mut rows = Vec::new();
    for bytes in [8192, 65536, 262144] {
        for kind in ["ascii", "unicode", "known_opaque", "unknown_opaque"] {
            let messages = fixture(bytes, kind);
            let (old, new) = paired(
                || legacy_messages(black_box(&messages)),
                || model_message_tokens(black_box(&messages)),
                100,
            );
            rows.push(json!({"scope":"message_budget","nominal_bytes":bytes,"kind":kind,"legacy_median_ns":old,"optimized_median_ns":new,"estimated_tokens":model_message_tokens(&messages),"samples":7,"iterations_per_sample":100}));
        }
    }
    for groups in [12, 48, 96, 192] {
        let mut frame = TurnFrame::new("keep current requirements and exact source identities");
        for index in 0..groups {
            let id = format!("c{index}");
            frame.push_tool_calls(vec![ToolCall {
                id: id.clone(),
                name: "fixture.read".into(),
                arguments: json!({"index":index}),
            }]);
            frame.push_tool_result(
                ToolOutput {
                    call_id: id,
                    tool_name: "fixture.read".into(),
                    ok: true,
                    summary: "receipt".into(),
                    model_content: "evidence ".repeat(128),
                    artifact_ref: None,
                    metadata: json!({"audit-only":"m".repeat(1024)}),
                },
                None,
                ToolExecutionFacts::empty(),
            );
        }
        assert_eq!(
            legacy_retention(&frame, 100000),
            linear_retention(&frame, 100000)
        );
        let iterations = if groups >= 192 { 5 } else { 10 };
        let (old, new) = paired(
            || linear_retention(black_box(&frame), 100000),
            || retained_turn_exchanges(black_box(&frame), 100000),
            iterations,
        );
        rows.push(json!({"scope":"history_selection","baseline":"tb209_linear_streaming","groups":groups,"body_chars_per_group":1152,"linear_median_ns":old,"indexed_median_ns":new,"retained":retained_turn_exchanges(&frame,100000),"samples":7,"iterations_per_sample":iterations}));
    }
    println!("{}",serde_json::to_string_pretty(&json!({"supplier_calls":0,"debug_assertions":cfg!(debug_assertions),"scope":"local budget preparation only","rows":rows})).unwrap());
}
