use super::*;
use RejectedNoteHistory::{Changes, Deduplicate, Full};
use agent_contracts::{
    ArgumentSchemaRepair, MAX_TASK_NOTE_TEXT, ToolExecutionFacts, ToolFailureClass,
    tool_failure_output,
};

fn attempt(frame: &mut TurnFrame, id: &str, body: &str) {
    let call = ToolCall {
        id: id.into(),
        name: "task.notes".into(),
        arguments: json!({"op":"put","id":"question","kind":"finding","text":body,"expected_revision":1,"evidence_paths":["a.txt"]}),
    };
    let facts = ToolExecutionFacts::empty()
        .with_mutation_bound(false)
        .with_argument_schema_repair(ArgumentSchemaRepair {
            pointer: "/text".into(),
            expected: "bounded text".into(),
            actual: "too long".into(),
            max_length: Some(MAX_TASK_NOTE_TEXT as u64),
            max_items: None,
        });
    let output = tool_failure_output(
        id,
        "task.notes",
        ToolFailureClass::SchemaMismatch,
        "oversized",
        "field over limit",
        json!({"executed":false}),
    )
    .with_native_execution_facts(facts.clone());
    frame.push_tool_calls(vec![call]);
    frame.push_tool_result(output, None, facts);
}

fn call(frame: &TurnFrame, i: usize) -> &ToolCall {
    let TurnFrameStep::AssistantToolCalls { calls, .. } = &frame.steps[i * 2] else {
        panic!()
    };
    &calls[0]
}

fn original(frame: &TurnFrame, i: usize) -> String {
    let text = &call(frame, i).arguments["text"];
    if let Some(t) = text.as_str() {
        return t.to_string();
    }
    let base = if let Some(origin) = text["same_rejected_text_as_call"].as_str() {
        (0..i)
            .map(|j| call(frame, j))
            .find(|c| c.id == origin)
            .unwrap()
            .arguments["text"]
            .as_str()
            .unwrap()
    } else {
        assert!(
            text["same_as_next_full_rejected_text"] == true
                || text["from_next_full_rejected_text"] == true
        );
        (i + 1..frame.steps.len() / 2)
            .find_map(|j| call(frame, j).arguments["text"].as_str())
            .unwrap()
    };
    let Some(parts) = text["old_parts_literal_or_char_start_count"].as_array() else {
        return base.to_string();
    };
    let mut restored = String::new();
    for part in parts {
        if let Some(s) = part.as_str() {
            restored.push_str(s);
        } else {
            restored.extend(
                base.chars()
                    .skip(part[0].as_u64().unwrap() as usize)
                    .take(part[1].as_u64().unwrap() as usize),
            );
        }
    }
    restored
}

#[test]
fn repeated_tail_preserves_the_earlier_projection_and_a_literal_fallback_is_an_anchor() {
    let mut turn = TurnFrame::new("revisit");
    let a = "a".repeat(420);
    let b = "b".repeat(420);
    for (id, text) in [("v1", &a), ("v2", &a), ("v3", &b), ("v4", &b)] {
        attempt(&mut turn, id, text);
    }
    let mut first = turn.clone();
    project(&mut first, Changes);
    attempt(&mut turn, "v5", &b);
    project(&mut turn, Changes);
    for i in 0..3 {
        assert_eq!(call(&first, i).arguments, call(&turn, i).arguments);
    }
    assert!(call(&turn, 1).arguments["text"].is_string());
    for (i, value) in [&a, &a, &b, &b, &b].into_iter().enumerate() {
        assert_eq!(&original(&turn, i), value);
    }
}

#[test]
fn retained_windows_are_self_contained_and_reversible() {
    let mut turn = TurnFrame::new("用户原文");
    let shared = "甲🧾e\u{301}。".repeat(100);
    let a = format!("first {shared} v1\r\n");
    let b = format!("second {shared} v2\n");
    for (id, text) in [("a", &a), ("b", &b), ("c", &b), ("d", &a)] {
        attempt(&mut turn, id, text);
    }
    let before = serde_json::to_value(&turn).unwrap();
    for keep in 0..=4 {
        for mode in [Full, Deduplicate, Changes] {
            let (mut frame, _) = turn.checkpoint(keep);
            let prior = frame.clone();
            project(&mut frame, mode);
            assert_eq!(frame.user_message, turn.user_message);
            assert_eq!(prior.steps.len(), frame.steps.len());
            for i in 0..keep {
                let mut recovered = call(&frame, i).clone();
                recovered.arguments["text"] = json!(original(&frame, i));
                assert_eq!(
                    serde_json::to_value(recovered).unwrap(),
                    serde_json::to_value(call(&prior, i)).unwrap()
                );
                assert_eq!(
                    serde_json::to_value(&frame.steps[i * 2 + 1]).unwrap(),
                    serde_json::to_value(&prior.steps[i * 2 + 1]).unwrap()
                );
            }
            let full: Vec<_> = (0..keep)
                .filter(|&i| call(&frame, i).arguments["text"].is_string())
                .collect();
            if keep == 4 {
                assert_eq!(
                    full,
                    match mode {
                        Full => vec![0, 1, 2, 3],
                        Deduplicate => vec![0, 1],
                        Changes => vec![3],
                    }
                );
            }
            if keep == 1 {
                assert_eq!(full, vec![0]);
            }
        }
    }
    assert_eq!(serde_json::to_value(&turn).unwrap(), before);
}

#[test]
fn unrelated_effects_untrusted_results_or_opaque_state_are_not_projected() {
    let body = "x".repeat(420);
    for mode in [
        "different_id",
        "revision",
        "source",
        "unconfirmed",
        "executed",
        "no_facts",
        "wrong_field",
        "duplicate",
        "mismatch",
        "batch",
        "pending",
        "accepted",
        "opaque",
        "another_tool",
        "missing_result",
        "nonoverlap",
        "huge",
    ] {
        let mut frame = TurnFrame::new("keep");
        attempt(&mut frame, "a", &body);
        attempt(&mut frame, "b", &body);
        let TurnFrameStep::AssistantToolCalls {
            calls,
            response_state,
            ..
        } = &mut frame.steps[2]
        else {
            panic!()
        };
        match mode {
            "different_id" => calls[0].arguments["id"] = json!("two"),
            "revision" => calls[0].arguments["expected_revision"] = json!(2),
            "source" => calls[0].arguments["evidence_paths"] = json!(["other"]),
            "another_tool" => calls[0].name = "fs.write".into(),
            "nonoverlap" => calls[0].arguments["text"] = json!("y".repeat(420)),
            "huge" => calls[0].arguments["text"] = json!("x".repeat(MAX_CHARS + 1)),
            "opaque" => {
                *response_state = Some(agent_contracts::ModelResponseState {
                    protocol: "test".into(),
                    provider_key: "test".into(),
                    items: vec![json!("opaque")],
                    estimated_input_tokens: None,
                    phase: None,
                    omitted_reason: None,
                })
            }
            "batch" => {
                let mut second = calls[0].clone();
                second.id = "extra".into();
                calls.push(second);
            }
            "duplicate" => calls[0].id = "a".into(),
            "pending" => {
                frame.steps.pop();
            }
            "missing_result" => {
                frame.steps.remove(1);
            }
            _ => {
                let TurnFrameStep::ToolResult { output, facts, .. } = &mut frame.steps[1] else {
                    panic!()
                };
                match mode {
                    "unconfirmed" => output.metadata["executed"] = Value::Null,
                    "no_facts" => *facts = None,
                    "executed" => output.metadata["executed"] = json!(true),
                    "wrong_field" => {
                        *facts = Some(Box::new(
                            ToolExecutionFacts::empty().with_mutation_bound(false),
                        ))
                    }
                    "accepted" => output.ok = true,
                    "mismatch" => output.call_id = "different".into(),
                    _ => unreachable!(),
                }
            }
        }
        let before = serde_json::to_value(&frame).unwrap();
        for policy in [Deduplicate, Changes] {
            project(&mut frame, policy);
            assert_eq!(serde_json::to_value(&frame).unwrap(), before, "{mode}");
        }
    }
}
