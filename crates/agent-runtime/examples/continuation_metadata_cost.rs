//! Compare the old and borrowed diagnostic traversal with identical results.
use agent_contracts::{
    ModelInput, ModelMessage, ModelResponseState, PromptLayout, ToolCall, ToolExecutionFacts,
    ToolOutput, TurnFrame,
};
use serde_json::json;
use std::{hint::black_box, time::Instant};

fn summarize(states: &[&ModelResponseState]) -> [usize; 4] {
    [
        states.len(),
        states.iter().map(|state| state.items.len()).sum(),
        states
            .iter()
            .map(|state| serde_json::to_vec(&state.items).unwrap().len())
            .sum(),
        states
            .iter()
            .filter(|state| state.omitted_reason.is_some())
            .count(),
    ]
}
fn legacy(input: &ModelInput) -> [usize; 4] {
    let messages = input.into_messages();
    let states = messages
        .iter()
        .filter_map(|message| message.response_state.as_ref())
        .collect::<Vec<_>>();
    summarize(&states)
}
fn borrowed(input: &ModelInput) -> [usize; 4] {
    summarize(&input.response_state_carriers().collect::<Vec<_>>())
}
fn fixture(bytes: usize, has_state: bool) -> ModelInput {
    let mut turn = TurnFrame::new("continue the task");
    for index in 0..6 {
        let call_id = format!("call-{index}");
        let state = (has_state && index == 5).then(|| ModelResponseState {
            protocol: "responses".into(),
            provider_key: "fixture".into(),
            items: vec![json!({"type":"reasoning","encrypted_content":"x".repeat(512)})],
            estimated_input_tokens: Some(128),
            phase: None,
            omitted_reason: None,
        });
        turn.push_model_response(
            String::new(),
            vec![ToolCall {
                id: call_id.clone(),
                name: "fixture.read".into(),
                arguments: json!({"index":index}),
            }],
            state,
        );
        turn.push_tool_result(
            ToolOutput {
                call_id,
                tool_name: "fixture.read".into(),
                ok: true,
                summary: "read".into(),
                model_content: "x".repeat(bytes / 12),
                artifact_ref: None,
                metadata: json!({}),
            },
            None,
            ToolExecutionFacts::empty(),
        );
    }
    ModelInput {
        layout: PromptLayout::ProtocolBeforeContext,
        system_policy: vec![ModelMessage::system("standing rules")],
        context_frame: vec![ModelMessage::user("y".repeat(bytes / 2))],
        turn_frame: turn,
        ..Default::default()
    }
}
fn elapsed(input: &ModelInput, operation: fn(&ModelInput) -> [usize; 4]) -> u128 {
    let start = Instant::now();
    for _ in 0..1000 {
        black_box(operation(black_box(input)));
    }
    start.elapsed().as_nanos() / 1000
}
fn main() {
    let mut rows = Vec::new();
    for bytes in [8192, 65536, 262144] {
        for has_state in [false, true] {
            let input = fixture(bytes, has_state);
            assert_eq!(legacy(&input), borrowed(&input));
            for _ in 0..20 {
                black_box(legacy(&input));
                black_box(borrowed(&input));
            }
            let mut old = Vec::new();
            let mut new = Vec::new();
            for batch in 0..7 {
                if batch % 2 == 0 {
                    old.push(elapsed(&input, legacy));
                    new.push(elapsed(&input, borrowed));
                } else {
                    new.push(elapsed(&input, borrowed));
                    old.push(elapsed(&input, legacy));
                }
            }
            old.sort();
            new.sort();
            rows.push(json!({"body_bytes":bytes,"opaque_state":has_state,"iterations_per_sample":1000,
                "samples":7,"legacy_median_ns":old[3],"borrowed_median_ns":new[3],"statistics":borrowed(&input)}));
        }
    }
    println!("{}",serde_json::to_string_pretty(&json!({"scope":"continuation metadata traversal only","debug_assertions":cfg!(debug_assertions),"rows":rows})).unwrap());
}
