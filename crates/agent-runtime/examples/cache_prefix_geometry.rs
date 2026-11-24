//! Logical prefix geometry for cache design, without provider calls or tools.
//! Complete-message bytes are not provider tokens or reported cache hits.
use agent_contracts::{
    ModelInput, ModelMessage, PromptLayout, TURN_FRAME_KEEP_EXCHANGES, ToolCall,
    ToolExecutionFacts, ToolOutput, ToolSpec, TurnCheckpoint, TurnFrame,
};
use serde_json::json;

fn request(round: usize, layout: PromptLayout) -> agent_contracts::ModelRequest {
    let mut full = TurnFrame::new("Read the requested files and preserve exact evidence.");
    for index in 0..round {
        let call_id = format!("read-{index}");
        full.push_tool_calls(vec![ToolCall {
            id: call_id.clone(),
            name: "fs.read".into(),
            arguments: json!({"path":format!("source-{index}.txt")}),
        }]);
        full.push_tool_result(
            ToolOutput {
                call_id,
                tool_name: "fs.read".into(),
                ok: true,
                summary: "observed".into(),
                model_content: format!(
                    "file-{index}\n{}",
                    "stable exact file evidence\n".repeat(128)
                ),
                artifact_ref: None,
                metadata: json!({}),
            },
            None,
            ToolExecutionFacts::empty(),
        );
    }
    let (tail, compacted) = full.checkpoint_tail(TURN_FRAME_KEEP_EXCHANGES);
    ModelInput {
        layout,
        system_policy: vec![ModelMessage::system("Standing runtime rules.\n".repeat(96))],
        context_frame: vec![ModelMessage::user(format!(
            "Selected current evidence {round}"
        ))],
        current_state_frame: vec![ModelMessage::system(format!(
            "Current catalog state {round}"
        ))],
        focus_frame: Some(format!("Current budget and progress {round}")),
        turn_frame: tail,
        turn_checkpoint: Some(TurnCheckpoint {
            compacted_exchanges: compacted,
            receipts: vec![format!("Retained compaction receipt {round}")],
        }),
        tool_schemas: vec![ToolSpec {
            name: "fs.read".into(),
            ..Default::default()
        }],
        ..Default::default()
    }
    .into_request(json!({}), Default::default())
}

fn main() {
    let mut layouts = Vec::new();
    for layout in [
        PromptLayout::CurrentStateLast,
        PromptLayout::ProtocolBeforeContext,
    ] {
        let requests = (1..=12)
            .map(|round| request(round, layout))
            .collect::<Vec<_>>();
        let mut rows = Vec::new();
        for (index, pair) in requests.windows(2).enumerate() {
            let previous = &pair[0];
            let current = &pair[1];
            assert_eq!(
                serde_json::to_value(&previous.tools).unwrap(),
                serde_json::to_value(&current.tools).unwrap()
            );
            let prior = previous
                .messages
                .iter()
                .map(|message| serde_json::to_vec(message).unwrap())
                .collect::<Vec<_>>();
            let next = current
                .messages
                .iter()
                .map(|message| serde_json::to_vec(message).unwrap())
                .collect::<Vec<_>>();
            let prefix_bytes = prior
                .iter()
                .zip(&next)
                .take_while(|(a, b)| a == b)
                .map(|(message, _)| message.len())
                .sum::<usize>();
            rows.push(
                json!({"round":index+2,"shared_complete_message_bytes":prefix_bytes,
                "input_message_bytes":next.iter().map(Vec::len).sum::<usize>(),
                "rolling_tail":index+2>TURN_FRAME_KEEP_EXCHANGES}),
            );
        }
        if layout == PromptLayout::ProtocolBeforeContext {
            assert!(
                rows[4]["shared_complete_message_bytes"].as_u64().unwrap()
                    > rows[5]["shared_complete_message_bytes"].as_u64().unwrap()
            );
        }
        layouts.push(json!({"layout":layout,"transitions":rows}));
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "schema":"agent.cache_prefix_geometry.v1", "supplier_calls":0,
            "metric":"complete_message_bytes_before_first_change",
        "scenario":"six_exchange_tail_under_no_extra_send_headroom",
            "reported_cache_hits":null, "provider_tokens":null,
            "retained_exchange_limit":TURN_FRAME_KEEP_EXCHANGES,"layouts":layouts
        }))
        .unwrap()
    );
}
