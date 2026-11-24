//! Request-local receipt sharing keeps the actual tool payload as evidence.
use super::*;
use agent_contracts::{
    AttentionState, CancellationToken, ContextEngine, ContextIngress, ContextItemId, ContextQuery,
    ContextRetention, ContextScope, ModelRole, RunId, SemanticState, ToolCall, ToolDispatcher,
    ToolExecutionFacts, ToolExecutionRequest, ToolOutcome, ToolOutput,
};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;

fn receipt(tool: &str, call_id: &str) -> ToolOutput {
    ToolOutput {
        call_id: call_id.into(),
        tool_name: tool.into(),
        ok: true,
        summary: "observed".into(),
        model_content: (0..100)
            .map(|i| format!("receipt_entry_{i:03}_unique_payload.txt"))
            .collect::<Vec<_>>()
            .join("\n"),
        artifact_ref: None,
        metadata: json!({}),
    }
}

fn selected(output: &ToolOutput) -> MaterializedItem {
    MaterializedItem {
        item_id: ContextItemId::new(),
        kind: ContextKind::ToolObservation,
        scope: ContextScope::Turn,
        attention: AttentionState::Active,
        semantic: SemanticState::Live,
        retention: ContextRetention::Ephemeral,
        content: output.model_content.clone(),
        source: Some(format!("tool:{}", output.tool_name)),
        file_path: None,
        file_revision: None,
        file_start_line: None,
        file_end_line: None,
        partial_body: false,
    }
}

fn append(turn: &mut TurnFrame, output: ToolOutput) {
    turn.push_tool_calls(vec![ToolCall {
        id: output.call_id.clone(),
        name: output.tool_name.clone(),
        arguments: json!({}),
    }]);
    turn.push_tool_result(
        output,
        None,
        ToolExecutionFacts::empty().with_mutation_bound(false),
    );
}

fn assemble(item: MaterializedItem, turn: &TurnFrame, keep: usize) -> ModelInput {
    PromptAssembler::new("receipt fixture")
        .assemble_with_catalog_stats_keep(
            None,
            None,
            None,
            &MaterializedContext {
                items: vec![item],
                ..Default::default()
            },
            turn,
            vec![],
            &[],
            &[],
            keep,
        )
        .0
}

#[tokio::test]
async fn retained_receipt_native_listing_has_one_payload_and_no_new_body_fact() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("reports")).unwrap();
    for i in 0..120 {
        std::fs::write(
            dir.path()
                .join(format!("reports/receipt_entry_{i:03}_unique_payload.txt")),
            "data\n",
        )
        .unwrap();
    }
    let workspace = agent_workspace::Workspace::open(dir.path()).await.unwrap();
    let tools = tool_runtime::BuiltinToolDispatcher::new(workspace).unwrap();
    let call = ToolCall {
        id: "list-reports".into(),
        name: "fs.list".into(),
        arguments: json!({"path":"reports"}),
    };
    let outcome = tools
        .execute(ToolExecutionRequest {
            run_id: RunId::new(),
            call: call.clone(),
            effect_context: None,
            cancel: CancellationToken::new(),
        })
        .await
        .unwrap();
    let ToolOutcome::Value(output) = outcome else {
        panic!("readonly listing")
    };
    assert!(output.ok && output.artifact_ref.is_none());
    let facts = tools.execution_facts(&output);
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    let focus = FocusState::for_task(TaskId::new(), "inspect reports");
    engine
        .ingest(ContextIngress::FocusChanged {
            focus: focus.clone(),
        })
        .await
        .unwrap();
    engine
        .ingest(ContextIngress::ToolObservation {
            output: output.clone(),
            scope_id: None,
            facts: Some(Box::new(facts.clone())),
        })
        .await
        .unwrap();
    let history = engine
        .materialize(ContextQuery {
            current_input: "inspect reports".into(),
            budget_tokens: 10_000,
            hints: Default::default(),
        })
        .await
        .unwrap();
    let original = history
        .items
        .iter()
        .find(|i| i.source.as_deref() == Some("tool:fs.list"))
        .expect("default engine selects fresh listing");
    assert_eq!(original.content, output.model_content);
    let mut turn = TurnFrame::new("inspect reports");
    turn.push_tool_calls(vec![call]);
    turn.push_tool_result(output.clone(), None, facts);
    let (input, stats) = PromptAssembler::new("receipt fixture").assemble_with_catalog_stats(
        Some(&focus),
        None,
        None,
        &history,
        &turn,
        vec![],
        &[],
        &[],
    );
    let messages = input.into_messages();
    let wire = messages
        .iter()
        .find(|m| m.role == ModelRole::Tool && m.tool_call_id.as_deref() == Some("list-reports"))
        .unwrap();
    let encoded: serde_json::Value = serde_json::from_str(&wire.content).unwrap();
    let data = &encoded["fs_list_lossless_v1"];
    let decoded = data["middles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|middle| {
            format!(
                "{}{}{}",
                data["prefix"].as_str().unwrap(),
                middle.as_str().unwrap(),
                data["suffix"].as_str().unwrap()
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        decoded, output.model_content,
        "every entry and byte must survive the wire projection"
    );
    assert!(wire.content.len() < output.model_content.len() / 2);
    let copies = messages
        .iter()
        .filter(|m| m.content.contains("fs_list_lossless_v1"))
        .count();
    let context_bytes = input
        .context_frame
        .iter()
        .map(|m| m.content.len())
        .sum::<usize>();
    println!(
        "RETAINED_RECEIPT_NATIVE_LISTING={}",
        json!({
            "payload_copies": copies, "receipt_bytes":output.model_content.len(),"wire_receipt_bytes":wire.content.len(),
            "context_bytes":context_bytes, "file_body_windows":stats.file_body_windows.len(),
            "supplier_calls":0,
        })
    );
    assert!(
        stats.file_body_windows.is_empty(),
        "a listing is not a file body"
    );
    assert!(
        !messages
            .iter()
            .any(|m| m.content.contains(&output.model_content))
    );
    assert_eq!(
        copies, 1,
        "selected Context must reference the actual retained receipt"
    );
    assert!(
        input
            .context_frame
            .iter()
            .any(|m| m.content.contains(&original.item_id.to_string()))
    );
    assert!(
        input
            .context_frame
            .iter()
            .any(|m| m.content.contains("tool_receipt_reference="))
    );
    assert!(
        input
            .context_frame
            .iter()
            .any(|m| m.content.contains("same_lossless_receipt_in_this_request"))
    );
    let prefix = serde_json::to_value(turn.messages()).unwrap();
    append(&mut turn, receipt("status.read", "later"));
    let later = turn.messages();
    assert_eq!(
        serde_json::to_value(&later[..prefix.as_array().unwrap().len()]).unwrap(),
        prefix,
        "later consumption must preserve the first listing representation and prefix"
    );
    assert_eq!(
        original.content, output.model_content,
        "stored/materialized evidence stays unchanged"
    );
}

#[test]
fn retained_receipt_does_not_hide_different_or_partial_evidence() {
    let output = receipt("fs.list", "list");
    let mut turn = TurnFrame::new("work");
    append(&mut turn, output.clone());
    for case in 0..6 {
        let mut item = selected(&output);
        match case {
            0 => item.kind = ContextKind::Error,
            1 => item.partial_body = true,
            2 => item.source = Some("tool:other".into()),
            3 => item.content.push_str("\nextra required evidence"),
            4 => item.kind = ContextKind::Note,
            _ => item.source = None,
        }
        let input = assemble(item.clone(), &turn, 6);
        assert!(
            input
                .context_frame
                .iter()
                .any(|m| m.content.contains(&item.content)),
            "case {case}"
        );
        assert!(
            !input
                .context_frame
                .iter()
                .any(|m| m.content.contains("tool_receipt_reference=")),
            "case {case}"
        );
    }
}

#[test]
fn retained_receipt_requires_one_successful_present_source() {
    for case in 0..5 {
        let mut output = receipt("fs.list", "list");
        let item = selected(&output);
        let mut turn = TurnFrame::new("work");
        match case {
            0 => output.ok = false,
            1 => output.call_id.clear(),
            2 => output.artifact_ref = Some("artifact://listing".into()),
            _ => {}
        }
        append(&mut turn, output.clone());
        if case == 3 {
            append(&mut turn, output);
        }
        let input = assemble(item.clone(), &turn, if case == 4 { 0 } else { 6 });
        assert!(
            input
                .context_frame
                .iter()
                .any(|m| m.content.contains(&item.content)),
            "case {case}"
        );
        assert!(
            !input
                .context_frame
                .iter()
                .any(|m| m.content.contains("tool_receipt_reference=")),
            "case {case}"
        );
    }
}

#[test]
fn retained_receipt_costs_follow_exact_bytes_source_and_retained_tail() {
    let output = receipt("fs.list", "list");
    let mut turn = TurnFrame::new("work");
    append(&mut turn, output.clone());
    let costs = receipt_projection_costs_for_request_keep(&turn, None, &[], 6);
    let price = agent_contracts::projected_receipt_tokens(
        &costs,
        Some("tool:fs.list"),
        &output.model_content,
    )
    .expect("large exact retained listing receives projected price");
    assert!(price < agent_contracts::tokens::approx_tokens(&output.model_content));
    assert!(
        agent_contracts::projected_receipt_tokens(
            &costs,
            Some("tool:other"),
            &output.model_content
        )
        .is_none()
    );
    assert!(
        agent_contracts::projected_receipt_tokens(
            &costs,
            Some("tool:fs.list"),
            &(output.model_content.clone() + "x")
        )
        .is_none()
    );
    assert!(receipt_projection_costs_for_request_keep(&turn, None, &[], 0).is_empty());
}

#[test]
fn retained_receipt_same_content_from_distinct_tools_keeps_both_sources() {
    let first = receipt("fs.list", "list");
    let second = receipt("search.grep", "search");
    let mut turn = TurnFrame::new("work");
    append(&mut turn, first.clone());
    append(&mut turn, second.clone());
    for output in [first, second] {
        let input = assemble(selected(&output), &turn, 6);
        let context = input
            .context_frame
            .iter()
            .map(|m| m.content.as_str())
            .collect::<String>();
        assert!(context.contains("tool_receipt_reference="));
        assert!(context.contains(&format!("\"source_call_id\":\"{}\"", output.call_id)));
        assert!(!context.contains("receipt_entry_000_unique_payload"));
    }
}

#[test]
fn retained_receipt_tiny_output_stays_literal() {
    let mut output = receipt("fs.list", "list");
    output.model_content = "one.txt\ntwo.txt".into();
    let mut turn = TurnFrame::new("work");
    append(&mut turn, output.clone());
    let input = assemble(selected(&output), &turn, 6);
    assert!(
        input
            .context_frame
            .iter()
            .any(|m| m.content.contains(&output.model_content))
    );
    assert!(receipt_projection_costs_for_request_keep(&turn, None, &[], 6).is_empty());
}

#[test]
fn retained_receipt_reference_uses_the_read_whose_full_bytes_survive_rendering() {
    let mut first = receipt("fs.read", "read-a");
    first.metadata = json!({"path":"a.txt","revision":"same", "start_line":1,
        "end_line":100,"covers_file":true});
    let mut second = first.clone();
    second.call_id = "read-b".into();
    let facts = ToolExecutionFacts::from_resource_touches([("a.txt", Some("same".into()))])
        .with_mutation_bound(false);
    let mut turn = TurnFrame::new("work");
    for output in [first.clone(), second] {
        turn.push_tool_calls(vec![ToolCall {
            id: output.call_id.clone(),
            name: output.tool_name.clone(),
            arguments: json!({}),
        }]);
        turn.push_tool_result(output, None, facts.clone());
    }
    let wire = turn.messages();
    assert!(
        wire.iter()
            .any(|m| m.tool_call_id.as_deref() == Some("read-b")
                && m.content.contains("fs_read_body_reference"))
    );
    // No item-side path/range proof: exercise exact whole-receipt sharing,
    // whose source must remain the first full rendered tool payload.
    let input = assemble(selected(&first), &turn, 6);
    let context = input
        .context_frame
        .iter()
        .map(|m| m.content.as_str())
        .collect::<String>();
    assert!(context.contains("tool_receipt_reference="));
    assert!(context.contains("\"source_call_id\":\"read-a\""));
    assert!(!context.contains("\"source_call_id\":\"read-b\""));
}

#[test]
fn retained_receipt_candidate_and_identity_caps_fail_closed() {
    for (count, expected) in [
        (65, agent_contracts::MAX_RECEIPT_PROJECTION_COSTS),
        (513, 0),
    ] {
        let mut turn = TurnFrame::new("work");
        for n in 0..count {
            let mut output = receipt("fs.list", &format!("list-{n}"));
            output.model_content.push_str(&format!("\nlisting-{n}"));
            append(&mut turn, output);
        }
        let costs = receipt_projection_costs_for_request_keep(&turn, None, &[], count);
        assert_eq!(costs.len(), expected, "count {count}");
        assert_eq!(
            costs,
            receipt_projection_costs_for_request_keep(&turn, None, &[], count),
            "bounded selection must remain deterministic"
        );
    }
}
