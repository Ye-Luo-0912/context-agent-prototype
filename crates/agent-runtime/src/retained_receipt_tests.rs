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

fn final_review_fixture() -> (TurnFrame, TaskProgressView) {
    use agent_contracts::*;
    let run = RunId::new();
    let call = ToolCall {
        id: "runner".into(),
        name: "verify.run".into(),
        arguments: json!({"recipe_id":"python.unittest"}),
    };
    let probe = VerificationProbe {
        recipe_id: "python.unittest".into(),
        recipe_revision: "python-unittest-v2".into(),
        definition_digest: format!("sha256-{}", ContentDigest::sha256_bytes(b"definition")),
    };
    let invocation = NativeInvocation {
        identity: ToolOperationIdentity {
            run_id: run,
            task_id: None,
            turn_id: TurnId::new(),
            scope_id: None,
            operation_id: OperationId::new(),
            generation: 1,
            call_id: call.id.clone(),
            tool_name: call.name.clone(),
            argument_digest: ArgumentDigest::from_json(&call.arguments),
        },
        resolved_program: "python".into(),
        cwd: ".".into(),
        paths_partial: false,
    };
    let body = "test_totals (test_calc.Calc.test_totals) ... ok\nRan 1 test in 0.002s\nunittest selection: .\nunittest counts: collected=1, executed=1, skipped=0";
    let artifact =
        ArtifactLocator::sealed(run, "process", ContentDigest::sha256_bytes(body.as_bytes()))
            .unwrap()
            .to_string();
    let output = ToolOutput {
        model_content: format!("{body}\n\nFull output: {artifact}"),
        artifact_ref: Some(artifact.clone()),
        metadata: json!({"pipes_drained":true,"artifact_truncated":false}),
        ..receipt(&call.name, &call.id)
    };
    let facts = ToolExecutionFacts::empty()
        .with_mutation_bound(false)
        .with_invocation(Some(invocation))
        .with_verification_probe(probe.clone())
        .with_verification_source_digest(Some(ContentDigest::sha256_bytes(b"source")))
        .with_process_outcome(ExecutionProcessOutcome {
            state: ExecutionProcessState::Exited,
            exit_code: Some(0),
            success: Some(true),
            output_pending: false,
        });
    let mut turn = TurnFrame::new("Report the Python verification");
    turn.push_tool_calls(vec![call.clone()]);
    turn.push_tool_result(output, None, facts);
    turn.push_model_response("Draft answer".into(), vec![], None);
    let progress = TaskProgressView {
        autonomous_execution: Some(Box::new(serde_json::from_value(json!({
            "decisions_used":3,"decision_limit":8,"reviews_used":1,"review_limit":1,"remaining_ms":30000,
            "final_review_pending":true,"reported_disposition":null
        })).unwrap())),
        decision_state: Some(ExecutionDecisionView {
            last_result: Some(DecisionResultView {tool:call.name, call_id:call.id, evidence_ref:Some(artifact),ok:true,..Default::default()}),
            ..Default::default()
        }),
        task_verification: Some(Box::new(TaskVerificationView { criteria: vec![], recipes: vec![RecipeVerificationView {
            recipe_id:probe.recipe_id, revision:probe.recipe_revision, purpose:None,domain:None,state:VerificationProgressState::Current,
            role:RecipeVerificationRole::Requested, condition:None,current_exact_pass:false,
        }]})),
        ..Default::default()
    };
    (turn, progress)
}

#[test]
fn final_review_references_the_packed_suite_and_recovers_omitted_evidence() {
    let (turn, mut progress) = final_review_fixture();
    let pack = |p: &TaskProgressView, keep| {
        PromptAssembler::new("policy")
            .assemble_with_protocol_body_limit(
                None,
                None,
                Some(p),
                &MaterializedContext::default(),
                &turn,
                vec![],
                &[],
                keep,
                0,
                None,
                None,
            )
            .0
    };
    let note = |input: &ModelInput| {
        let message = input
            .current_state_frame
            .iter()
            .find(|m| m.content.starts_with("Project runner observation"))
            .unwrap();
        assert_eq!(message.role, ModelRole::User);
        message.content.clone()
    };
    let decision = |input: &ModelInput| {
        input
            .current_state_frame
            .iter()
            .any(|m| m.content.starts_with("DECISION OBSERVATIONS"))
    };
    let full = pack(&progress, 2);
    let compact = note(&full);
    assert!(
        compact.contains("runner")
            && compact.contains("\"executed\":1")
            && compact.contains("\"reported_selection\":\".\"")
    );
    assert!(!compact.contains("test_totals") && !decision(&full));
    assert!(
        full.turn_frame
            .messages()
            .iter()
            .any(|m| m.role == ModelRole::Tool && m.content.contains("test_totals"))
    );
    let dropped = pack(&progress, 1);
    assert!(note(&dropped).contains("test_totals") && decision(&dropped));
    assert!(
        dropped
            .turn_frame
            .messages()
            .iter()
            .all(|m| m.role != ModelRole::Tool)
    );
    progress.workspace_revision += 1;
    let stale = pack(&progress, 2);
    assert!(note(&stale).contains("test_totals") && decision(&stale));
    progress.workspace_revision -= 1;
    progress
        .decision_state
        .as_mut()
        .unwrap()
        .reported_plan_round = Some(1);
    assert!(decision(&pack(&progress, 2)));
    let state = progress.decision_state.as_mut().unwrap();
    state.reported_plan_round = None;
    state
        .unapplied_edits
        .push(agent_contracts::DecisionResultView {
            tool: "fs.write".into(),
            call_id: "refused".into(),
            ..Default::default()
        });
    assert!(decision(&pack(&progress, 2)));
}

#[test]
fn parent_quote_shares_current_receipt_before_final_review() {
    use agent_contracts::{ContinuationVerification, TaskContinuationView};

    let (mut turn, mut progress) = final_review_fixture();
    progress
        .autonomous_execution
        .as_mut()
        .unwrap()
        .final_review_pending = false;
    let earlier = match &mut turn.steps[1] {
        TurnFrameStep::ToolResult {
            output,
            facts: Some(facts),
            ..
        } => {
            output.summary = "VERIFICATION SUMMARY COPY".into();
            ContinuationVerification {
                tool: output.tool_name.clone(),
                call_id: output.call_id.clone(),
                observed_world: progress.workspace_revision,
                process: facts.process_outcome().cloned(),
                host_verification: true,
                recipe_outcome: Some(output.summary.clone()),
                evidence_ref: output.artifact_ref.clone(),
            }
        }
        _ => unreachable!(),
    };
    // A second read-only result in the same batch can be the last decision
    // observation. It does not replace the exact verification receipt.
    let draft = turn.steps.pop().unwrap();
    let TurnFrameStep::AssistantToolCalls { calls, .. } = &mut turn.steps[0] else {
        unreachable!()
    };
    calls.push(ToolCall {
        id: "sibling".into(),
        name: "fs.read".into(),
        arguments: json!({"path":"rationale.txt"}),
    });
    turn.push_tool_result(
        receipt("fs.read", "sibling"),
        None,
        ToolExecutionFacts::empty().with_mutation_bound(false),
    );
    turn.steps.push(draft);
    progress.decision_state.as_mut().unwrap().last_result =
        Some(agent_contracts::DecisionResultView {
            tool: "fs.read".into(),
            call_id: "sibling".into(),
            ok: true,
            ..Default::default()
        });
    let task = TaskAnchorView {
        continuation: Some(Box::new(TaskContinuationView {
            comparison_failures: vec![],
            additional_comparison_cases: 0,
            workspace_revision: progress.workspace_revision,
            next_action_needs_review: false,
            recent_edits: vec![],
            verification: Some(earlier),
            verification_due: false,
        })),
        ..Default::default()
    };
    let pack = |turn: &TurnFrame, task: &TaskAnchorView, keep| {
        PromptAssembler::new("policy")
            .assemble_with_protocol_body_limit(
                None,
                Some(task),
                Some(&progress),
                &MaterializedContext::default(),
                turn,
                vec![],
                &[],
                keep,
                0,
                None,
                None,
            )
            .0
    };
    let same = pack(&turn, &task, 2);
    assert!(
        !same
            .focus_frame
            .as_deref()
            .unwrap()
            .contains("VERIFICATION SUMMARY COPY")
    );
    assert!(same.turn_frame.messages().iter().any(|m| {
        m.tool_call_id.as_deref() == Some("runner") && m.content.contains("test_totals")
    }));
    assert!(
        !same
            .current_state_frame
            .iter()
            .any(|m| m.content.starts_with("Project runner observation"))
    );
    assert!(
        pack(&turn, &task, 1)
            .focus_frame
            .unwrap()
            .contains("VERIFICATION SUMMARY COPY")
    );

    let mut different_world = task.clone();
    different_world
        .continuation
        .as_mut()
        .unwrap()
        .verification
        .as_mut()
        .unwrap()
        .observed_world += 1;
    assert!(
        pack(&turn, &different_world, 2)
            .focus_frame
            .unwrap()
            .contains("VERIFICATION SUMMARY COPY")
    );
    let TurnFrameStep::ToolResult { output, .. } = &mut turn.steps[1] else {
        unreachable!()
    };
    output.metadata["artifact_truncated"] = json!(true);
    assert!(
        pack(&turn, &task, 2)
            .focus_frame
            .unwrap()
            .contains("VERIFICATION SUMMARY COPY")
    );
}

#[test]
fn final_review_falls_back_on_uncertain_or_ambiguous_retained_results() {
    let (turn, progress) = final_review_fixture();
    let suite = latest_reported_suite(&turn, progress.task_verification.as_deref()).unwrap();
    let mut changed = turn.clone();
    let TurnFrameStep::ToolResult { output, .. } = &mut changed.steps[1] else {
        unreachable!()
    };
    output.model_content = "older comparison reference".into();
    assert!(!suite.retained_current(&changed, &progress));
    let mut partial = turn.clone();
    let TurnFrameStep::ToolResult { output, .. } = &mut partial.steps[1] else {
        unreachable!()
    };
    output.metadata["artifact_truncated"] = json!(true);
    assert!(!suite.retained_current(&partial, &progress));
    let mut other_source = turn.clone();
    let TurnFrameStep::ToolResult {
        facts: Some(facts), ..
    } = &mut other_source.steps[1]
    else {
        unreachable!()
    };
    **facts = (**facts)
        .clone()
        .with_verification_source_digest(Some(ContentDigest::sha256_bytes(b"changed")));
    assert!(!suite.retained_current(&other_source, &progress));
    let mut wrong_call = turn.clone();
    let TurnFrameStep::AssistantToolCalls { calls, .. } = &mut wrong_call.steps[0] else {
        unreachable!()
    };
    calls[0].arguments = json!({"recipe_id":"another-suite"});
    assert!(!suite.retained_current(&wrong_call, &progress));
    let mut reused = turn.clone();
    reused.steps.splice(0..0, turn.steps[..2].iter().cloned());
    assert!(!suite.retained_current(&reused, &progress));
    let mut interrupted = turn.clone();
    append(&mut interrupted, receipt("status.read", "later"));
    assert!(!suite.retained_current(&interrupted, &progress));
    for counts in [
        "collected=0, executed=0, skipped=0",
        "collected=1, executed=0, skipped=1",
    ] {
        let mut no_cases = turn.clone();
        let TurnFrameStep::ToolResult { output, .. } = &mut no_cases.steps[1] else {
            unreachable!()
        };
        output.model_content = output
            .model_content
            .replace("collected=1, executed=1, skipped=0", counts);
        let skipped =
            latest_reported_suite(&no_cases, progress.task_verification.as_deref()).unwrap();
        assert!(!skipped.retained_current(&no_cases, &progress));
    }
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
