use agent_contracts::{ModelRole, ToolCall, ToolExecutionFacts, ToolOutput, TurnFrame};
use serde_json::json;

#[test]
fn trusted_readonly_failure_keeps_prior_body_but_not_the_failure_hidden() {
    for known_readonly in [false, true] {
        let body = "EXACT_COMPLETE_SOURCE\n".repeat(200);
        let mut frame = TurnFrame::new("inspect without redundant payloads");
        push(&mut frame, read("old", "rev1", 1, 200, &body));
        let output = agent_contracts::tool_failure_output(
            "inspect",
            "capability.manage",
            agent_contracts::ToolFailureClass::NoSearchMatch,
            "unknown tool",
            "unknown tool",
            json!({"mutates_workspace":false}),
        );
        let mut facts = ToolExecutionFacts::empty();
        if known_readonly {
            facts = facts.with_mutation_bound(false).with_verification(false);
        }
        frame.push_tool_calls(vec![ToolCall {
            id: "inspect".into(),
            name: "capability.manage".into(),
            arguments: json!({"op":"inspect","name":"missing"}),
        }]);
        frame.push_tool_result(output, None, facts);
        push(&mut frame, read("new", "rev1", 1, 200, &body));
        let before = serde_json::to_value(&frame).unwrap();
        let messages = frame.messages();
        assert_eq!(
            messages
                .iter()
                .find(|m| m.tool_call_id.as_deref() == Some("inspect"))
                .unwrap()
                .content,
            "unknown tool"
        );
        let last = &messages.last().unwrap().content;
        assert_eq!(last.contains("fs_read_body_reference"), known_readonly);
        if !known_readonly {
            assert_eq!(last, &body);
        }
        assert_eq!(serde_json::to_value(&frame).unwrap(), before);
    }
}

#[test]
fn unconfirmed_approval_check_still_breaks_body_sharing() {
    let body = "FULL_SOURCE\n".repeat(200);
    let mut frame = TurnFrame::new("retain uncertainty");
    push(&mut frame, read("old", "rev1", 1, 200, &body));
    let output = agent_contracts::tool_failure_output(
        "check",
        "edit.patch",
        agent_contracts::ToolFailureClass::ApprovalDenied,
        "approval check failed",
        "approval check failed",
        json!({}),
    );
    let facts = ToolExecutionFacts::empty()
        .with_mutation_bound(false)
        .with_approval_refusal(agent_contracts::ApprovalRefusalObservation {
            kind: agent_contracts::ApprovalRefusalKind::CheckFailed,
            write_target: None,
            write_batch: None,
        });
    frame.push_tool_calls(vec![ToolCall {
        id: "check".into(),
        name: "edit.patch".into(),
        arguments: json!({}),
    }]);
    frame.push_tool_result(output, None, facts);
    push(&mut frame, read("new", "rev1", 1, 200, &body));
    assert_eq!(frame.messages().last().unwrap().content, body);
}

fn read(id: &str, revision: &str, start: u32, end: u32, body: &str) -> ToolOutput {
    ToolOutput {
        call_id: id.into(),
        tool_name: "fs.read".into(),
        ok: true,
        summary: "read fixture".into(),
        model_content: body.into(),
        artifact_ref: None,
        metadata: json!({"path":"source.txt","revision":revision,"start_line":start,"end_line":end,"covers_file":false}),
    }
}

fn push(frame: &mut TurnFrame, output: ToolOutput) {
    let facts = ToolExecutionFacts::from_resource_touches([(
        "source.txt",
        output.file_revision().map(str::to_owned),
    )])
    .with_mutation_bound(false)
    .with_verification(false);
    frame.push_tool_calls(vec![ToolCall {
        id: output.call_id.clone(),
        name: output.tool_name.clone(),
        arguments: json!({"path":"source.txt"}),
    }]);
    frame.push_tool_result(output, None, facts);
}

#[test]
fn repeated_complete_body_has_one_copy_and_preserves_every_protocol_pair_and_raw_receipt() {
    let body = "UNIQUE_SOURCE_LINE\n".repeat(200);
    let mut frame = TurnFrame::new("inspect source accurately");
    for n in 0..12 {
        push(
            &mut frame,
            read(&format!("call-{n}"), "rev1", 1, 200, &body),
        );
    }
    let raw = serde_json::to_value(&frame).unwrap();
    let messages = frame.messages();
    let results: Vec<_> = messages
        .iter()
        .filter(|m| m.role == ModelRole::Tool)
        .collect();
    assert_eq!(results.len(), 12);
    assert_eq!(results.iter().filter(|m| m.content == body).count(), 1);
    for (n, message) in results.iter().enumerate() {
        assert_eq!(
            message.tool_call_id.as_deref(),
            Some(format!("call-{n}").as_str())
        );
        if n > 0 {
            let value: serde_json::Value = serde_json::from_str(&message.content).unwrap();
            assert_eq!(
                value["fs_read_body_reference"]["body_source_call_id"],
                "call-0"
            );
            assert_eq!(value["fs_read_body_reference"]["revision"], "rev1");
        }
    }
    assert_eq!(serde_json::to_value(&frame).unwrap(), raw);
    assert!(results.iter().map(|m| m.content.len()).sum::<usize>() < body.len() * 4);
}

#[test]
fn tail_selection_rebuilds_references_inside_each_request() {
    let body = "BOUND_SOURCE\n".repeat(200);
    let mut frame = TurnFrame::new("long sequence");
    for n in 0..100 {
        push(
            &mut frame,
            read(&format!("call-{n}"), "rev1", 1, 200, &body),
        );
    }
    for keep in [1, 2, 6, 20, 100] {
        let messages = frame.checkpointed_messages(keep);
        let results: Vec<_> = messages
            .iter()
            .filter(|m| m.role == ModelRole::Tool)
            .collect();
        assert_eq!(results.len(), keep);
        assert_eq!(results.iter().filter(|m| m.content == body).count(), 1);
        for message in results.iter().skip(1) {
            let value: serde_json::Value = serde_json::from_str(&message.content).unwrap();
            assert_eq!(
                value["fs_read_body_reference"]["body_source_call_id"].as_str(),
                results[0].tool_call_id.as_deref()
            );
        }
    }
}

#[test]
fn changed_version_range_bytes_failure_or_clipping_never_share_a_body() {
    let body = "SENSITIVE_BOUNDARY\n".repeat(200);
    for variant in 0..6 {
        let mut frame = TurnFrame::new("no false reuse");
        push(&mut frame, read("old", "rev1", 1, 200, &body));
        let mut next = read("new", "rev1", 1, 200, &body);
        match variant {
            0 => next.metadata["revision"] = json!("rev2"),
            1 => next.metadata["start_line"] = json!(2),
            2 => next.model_content.push_str("DIFFERENT"),
            3 => next.ok = false,
            4 => next.metadata["truncated"] = json!(true),
            _ => next.metadata["window_truncated"] = json!(true),
        }
        let expected = next.model_content.clone();
        push(&mut frame, next);
        assert_eq!(frame.messages().last().unwrap().content, expected);
    }
}

#[test]
fn absent_native_identity_small_bodies_and_duplicate_call_ids_are_not_collapsed() {
    for variant in 0..4 {
        let body = if variant == 0 {
            "short".into()
        } else {
            "FULL_SOURCE\n".repeat(200)
        };
        let mut frame = TurnFrame::new("conservative projection");
        push(&mut frame, read("call-0", "rev1", 1, 200, &body));
        let mut output = read(
            if variant == 1 { "call-0" } else { "call-1" },
            "rev1",
            1,
            200,
            &body,
        );
        if variant == 2 {
            output
                .metadata
                .as_object_mut()
                .unwrap()
                .remove("start_line");
        }
        if variant == 3 {
            frame.push_tool_calls(vec![ToolCall {
                id: output.call_id.clone(),
                name: "fs.read".into(),
                arguments: json!({}),
            }]);
            frame.push_tool_result(output, None, ToolExecutionFacts::default());
        } else {
            push(&mut frame, output);
        }
        assert_eq!(frame.messages().last().unwrap().content, body);
    }
}

#[test]
fn uncertain_or_mutating_boundaries_keep_the_next_read_self_contained_after_restore() {
    let body = "SAME_BYTES_AFTER_BOUNDARY\n".repeat(120);
    for facts in [
        ToolExecutionFacts::default(),
        ToolExecutionFacts::default().with_mutation_bound(true),
    ] {
        let mut frame = TurnFrame::new("keep exact evidence across effect boundaries");
        push(&mut frame, read("before", "v1", 1, 120, &body));
        let mut boundary = read("effect", "v1", 1, 120, "effect receipt");
        boundary.tool_name = "process.run".into();
        frame.push_tool_calls(vec![ToolCall {
            id: "effect".into(),
            name: "process.run".into(),
            arguments: json!({}),
        }]);
        frame.push_tool_result(boundary, None, facts);
        push(&mut frame, read("after", "v1", 1, 120, &body));
        push(&mut frame, read("again", "v1", 1, 120, &body));
        let restored: TurnFrame =
            serde_json::from_slice(&serde_json::to_vec(&frame).unwrap()).unwrap();
        let messages = restored.messages();
        assert_eq!(
            messages
                .iter()
                .find(|m| m.tool_call_id.as_deref() == Some("after"))
                .unwrap()
                .content,
            body
        );
        let reference: serde_json::Value =
            serde_json::from_str(&messages.last().unwrap().content).unwrap();
        assert_eq!(
            reference["fs_read_body_reference"]["body_source_call_id"],
            "after"
        );
    }
}
