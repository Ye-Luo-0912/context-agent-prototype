//! Layout invariants: selection, content, roles, budgets and focus survive
//! the move of current state. No provider-cache hit is inferred here.
use super::*;
use agent_contracts::{
    AttentionState, ContextItemId, ContextRetention, ContextScope, ModelRole, SemanticState,
    ToolCall, ToolExecutionFacts, ToolLifecycle, ToolOutput, ToolRisk,
};
use serde_json::{Value, json};

fn evidence(body: &str, attention: AttentionState) -> MaterializedItem {
    MaterializedItem {
        item_id: ContextItemId::new(),
        kind: ContextKind::Note,
        scope: ContextScope::Task,
        attention,
        semantic: SemanticState::Live,
        retention: ContextRetention::Working,
        content: body.into(),
        source: None,
        file_path: None,
        file_revision: None,
        file_start_line: None,
        file_end_line: None,
        partial_body: false,
    }
}

fn assembler(layout: PromptLayout) -> PromptAssembler {
    PromptAssembler::new("policy: preserve user constraints")
        .with_runtime_facts(RuntimeFactsView::new("fixture-os", "fixture-arch", vec![]))
        .with_layout(layout)
}

fn tools() -> Vec<ToolSpec> {
    ["z.read", "a.read"]
        .into_iter()
        .map(|name| ToolSpec {
            name: name.into(),
            description: "read an exact bounded resource".into(),
            input_schema: json!({"type":"object", "properties":{"path":{"type":"string"}}}),
            ..Default::default()
        })
        .collect()
}

fn catalog(state: ToolLifecycle) -> Vec<ToolCatalogEntry> {
    vec![ToolCatalogEntry {
        name: "other.inspect".into(),
        state,
        owner: "builtin".into(),
        description: "inspect a resource".into(),
        risk: ToolRisk::ReadOnly,
        roles: vec![],
    }]
}

#[test]
fn data_layout_keeps_dynamic_observations_out_of_fixed_policy_with_the_same_protocol() {
    let frame = turn(3);
    let focus = FocusState::for_task(TaskId::new(), "work on the current task");
    let build = |layout, world| {
        assembler(layout).assemble(
            Some(&focus),
            None,
            Some(&TaskProgressView {
                workspace_revision: world,
                ..Default::default()
            }),
            &MaterializedContext::default(),
            &frame,
            Vec::new(),
        )
    };
    let before = build(PromptLayout::ProtocolBeforeContext, 1).into_messages();
    let input = build(PromptLayout::ProtocolBeforeContextData, 1);
    let data = input.into_messages();
    let next = build(PromptLayout::ProtocolBeforeContextData, 2).into_messages();
    assert_eq!(before.last().unwrap().role, ModelRole::User);
    assert_eq!(data.last().unwrap().role, ModelRole::User);
    assert_eq!(data.last().unwrap().name.as_deref(), Some("runtime_state"));
    assert_eq!(data.last().unwrap().content, before.last().unwrap().content);
    assert_eq!(data.len(), next.len());
    assert_eq!(
        value(&data[..data.len() - 1]),
        value(&next[..next.len() - 1])
    );
    let mut normalized = data.clone();
    normalized.last_mut().unwrap().name = None;
    assert_eq!(value(&normalized), value(&before));
    let request = input.into_request(json!({}), Default::default());
    assert!(request.metadata["protocol_reuse_boundary"].is_object());
    assert!(
        data.iter()
            .filter(|m| m.role == ModelRole::System)
            .all(|m| !m.content.contains("TASK PROGRESS"))
    );
}

fn turn(groups: usize) -> TurnFrame {
    let mut turn = TurnFrame::new(format!(
        "{}\n最后约束：保留焦点与取消语义。",
        "完整指令 ".repeat(500)
    ));
    for n in 0..groups {
        let id = format!("call-{n}");
        turn.push_tool_calls(vec![ToolCall {
            id: id.clone(),
            name: "z.read".into(),
            arguments: json!({"path":format!("file-{n}")}),
        }]);
        turn.push_tool_result(
            ToolOutput {
                call_id: id,
                tool_name: "z.read".into(),
                ok: true,
                summary: format!("read {n}"),
                model_content: format!("body-{n}"),
                artifact_ref: None,
                metadata: json!({}),
            },
            None,
            ToolExecutionFacts::default(),
        );
    }
    turn
}

fn message_set(input: &ModelInput) -> Vec<String> {
    let mut rows: Vec<_> = input
        .into_messages()
        .iter()
        .map(|message| serde_json::to_string(message).unwrap())
        .collect();
    rows.sort();
    rows
}

fn value(value: &(impl serde::Serialize + ?Sized)) -> Value {
    serde_json::to_value(value).unwrap()
}

#[test]
fn layouts_preserve_focus_selected_order_content_roles_and_checkpoint() {
    let mut focus = FocusState::for_task(TaskId::new(), "repair the worker");
    focus.current_query = "只修改 worker；必须保留取消语义".into();
    focus.phase = "verify".into();
    focus.active_entities = vec!["worker".into(), "cancellation".into()];
    let task = TaskAnchorView {
        revision: 7,
        original_goal: "repair the worker".into(),
        constraints: vec!["do not alter public behavior".into()],
        acceptance_criteria: vec!["cancellation remains observable".into()],
        ..Default::default()
    };
    let progress = TaskProgressView {
        anchor_revision: 7,
        workspace_revision: 3,
        checked_files: vec!["src/worker.rs@rev-3".into()],
        ..Default::default()
    };
    let mut required = evidence("REQUIRED-BODY\nexact source", AttentionState::Active);
    required.retention = ContextRetention::Pinned;
    let history = MaterializedContext {
        required_item_ids: vec![required.item_id],
        items: vec![
            required,
            evidence("LOWER-FOCUS-BODY", AttentionState::Cooling),
        ],
        foreground: vec![evidence("FOREGROUND-BODY", AttentionState::Active)],
        ..Default::default()
    };
    let history_before = value(&history);
    let full_turn = turn(8);
    let build = |layout| {
        assembler(layout).assemble_with_catalog(
            Some(&focus),
            Some(&task),
            Some(&progress),
            &history,
            &full_turn,
            tools(),
            &catalog(ToolLifecycle::Available),
            &[],
        )
    };
    let legacy = build(PromptLayout::Legacy);
    let current = build(PromptLayout::CurrentStateLast);
    assert_eq!(
        value(&history),
        history_before,
        "selection and eligibility are not rewritten"
    );
    assert_eq!(value(&legacy.context_frame), value(&current.context_frame));
    assert_eq!(legacy.focus_frame, current.focus_frame);
    assert_eq!(value(&legacy.tool_schemas), value(&current.tool_schemas));
    assert_eq!(
        current
            .tool_schemas
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        vec!["z.read", "a.read"]
    );
    assert_eq!(value(&legacy.turn_frame), value(&current.turn_frame));
    assert_eq!(legacy.turn_checkpoint, current.turn_checkpoint);
    assert_eq!(
        current
            .turn_checkpoint
            .as_ref()
            .unwrap()
            .compacted_exchanges,
        2
    );
    assert_eq!(current.turn_frame.user_message, full_turn.user_message);
    assert_eq!(
        message_set(&legacy),
        message_set(&current),
        "every byte and role survives exactly once"
    );
    assert_eq!(
        crate::budget::approx_layer_tokens(&legacy.into_messages()),
        crate::budget::approx_layer_tokens(&current.into_messages()),
        "same packing cost"
    );
    let messages = current.into_messages();
    let last = messages.last().unwrap();
    assert_eq!(last.role, ModelRole::User);
    assert_eq!(Some(&last.content), current.focus_frame.as_ref());
    assert!(last.content.contains("只修改 worker"));
    assert!(last.content.contains("Phase: verify"));
    assert!(last.content.contains("worker, cancellation"));
    assert!(last.content.contains("do not alter public behavior"));
    assert!(messages.iter().filter(|m| m.role == ModelRole::System)
        .all(|m| !m.content.contains("REQUIRED-BODY") && !m.content.contains("FOREGROUND-BODY")));
    let selected = messages
        .iter()
        .find(|m| m.content.starts_with("SELECTED WORKING CONTEXT"))
        .unwrap();
    assert!(
        selected.content.find("REQUIRED-BODY").unwrap()
            < selected.content.find("LOWER-FOCUS-BODY").unwrap()
    );
}

#[test]
fn progress_changes_only_the_last_message_when_evidence_is_unchanged() {
    let history = MaterializedContext {
        items: vec![evidence(
            &"unchanged evidence\n".repeat(100),
            AttentionState::Active,
        )],
        ..Default::default()
    };
    let before = TaskProgressView {
        anchor_revision: 1,
        checked_files: vec!["src/unchanged.rs@rev-1".into()],
        ..Default::default()
    };
    let mut after = before.clone();
    after.checked_files.push("src/worker.rs@rev-1".into());
    let turn = turn(2);
    let a = PromptAssembler::new("policy").assemble(
        None,
        None,
        Some(&before),
        &history,
        &turn,
        tools(),
    );
    let b =
        PromptAssembler::new("policy").assemble(None, None, Some(&after), &history, &turn, tools());
    assert_eq!(a.layout, PromptLayout::CurrentStateLast);
    let a = a.into_messages();
    let b = b.into_messages();
    assert_eq!(a.len(), b.len());
    assert_eq!(value(&a[..a.len() - 1]), value(&b[..b.len() - 1]));
    assert_ne!(a.last().unwrap().content, b.last().unwrap().content);
    assert!(b.last().unwrap().content.contains("src/worker.rs@rev-1"));
}

#[test]
fn unsurfaced_catalog_state_does_not_change_the_model_input() {
    let assembler = assembler(PromptLayout::CurrentStateLast);
    let history = MaterializedContext::default();
    let turn = turn(1);
    let a = assembler.assemble_with_catalog(
        None,
        None,
        None,
        &history,
        &turn,
        tools(),
        &catalog(ToolLifecycle::Available),
        &[],
    );
    let b = assembler.assemble_with_catalog(
        None,
        None,
        None,
        &history,
        &turn,
        tools(),
        &catalog(ToolLifecycle::Warm),
        &[],
    );
    assert_eq!(value(&a.tool_schemas), value(&b.tool_schemas));
    let a = a.into_messages();
    let b = b.into_messages();
    assert_eq!(value(&a), value(&b));
    assert!(
        a.iter()
            .all(|message| !message.content.contains("other.inspect"))
    );
}

#[test]
fn committed_reply_annotation_is_local_to_the_retained_input() {
    use agent_contracts::{RuntimeInputId, UserDirectiveHistoryView, UserDirectiveView};
    let answered = RuntimeInputId::new();
    let pending = RuntimeInputId::new();
    let mut anchor = TaskAnchorView {
        user_directives: Some(Box::new(UserDirectiveHistoryView {
            task_id: TaskId::new(),
            complete: true,
            explicitly_edited: false,
            prior: vec![UserDirectiveView {
                input_id: answered,
                content: "原文\n保留这个约束。".into(),
            }],
            committed_reply_ids: vec![answered],
        })),
        ..Default::default()
    };
    let prefix = render_user_directives(Some(&anchor));
    assert_eq!(
        prefix[1].content,
        format!("[user input {answered}]\n原文\n保留这个约束。\n[assistant replied]")
    );
    anchor
        .user_directives
        .as_mut()
        .unwrap()
        .prior
        .push(UserDirectiveView {
            input_id: pending,
            content: "another task".into(),
        });
    let next = render_user_directives(Some(&anchor));
    assert_eq!(value(&prefix), value(&next[..prefix.len()]));
    assert_eq!(
        next[2].content,
        format!("[user input {pending}]\nanother task")
    );
    assert!(
        anchor
            .context_hint()
            .user_directives
            .unwrap()
            .committed_reply_ids
            .is_empty()
    );
    assert_eq!(
        user_directive_tokens(Some(&anchor)),
        next.iter()
            .map(|m| agent_contracts::tokens::approx_tokens(&m.content))
            .sum::<usize>()
    );
}

#[test]
fn retained_user_sources_preserve_role_append_boundaries_and_focus_fallback() {
    use agent_contracts::{RuntimeInputId, UserDirectiveHistoryView, UserDirectiveView};
    let mut anchor = TaskAnchorView {
        user_directives: Some(Box::new(UserDirectiveHistoryView {
            committed_reply_ids: Vec::new(),
            task_id: TaskId::new(),
            complete: true,
            explicitly_edited: false,
            prior: vec![UserDirectiveView {
                input_id: RuntimeInputId::new(),
                content: "Never change the public API.".into(),
            }],
        })),
        ..Default::default()
    };
    assert!(
        anchor.is_empty(),
        "the separate user prefix must not suppress focus fallback"
    );
    let focus = FocusState::for_task(
        anchor.user_directives.as_ref().unwrap().task_id,
        "keep the focus goal",
    );
    let turn = turn(1);
    let assembler = assembler(PromptLayout::CurrentStateLast);
    let before = assembler.assemble(
        Some(&focus),
        Some(&anchor),
        None,
        &MaterializedContext::default(),
        &turn,
        tools(),
    );
    assert!(
        before
            .into_messages()
            .iter()
            .any(|m| m.content.contains("keep the focus goal"))
    );
    let old_messages = before.system_policy.clone();
    assert!(
        old_messages.iter().any(
            |m| m.role == ModelRole::User && m.content.contains("Never change the public API.")
        )
    );
    assert!(
        !before
            .into_messages()
            .iter()
            .any(|m| m.role == ModelRole::System
                && m.content.contains("Never change the public API."))
    );
    anchor
        .user_directives
        .as_mut()
        .unwrap()
        .prior
        .push(UserDirectiveView {
            input_id: RuntimeInputId::new(),
            content: "Keep all existing tests.".into(),
        });
    let after = assembler.assemble(
        Some(&focus),
        Some(&anchor),
        Some(&TaskProgressView {
            checked_files: vec!["new.txt@r2".into()],
            ..Default::default()
        }),
        &MaterializedContext::default(),
        &turn,
        tools(),
    );
    assert_eq!(
        value(&after.system_policy[..old_messages.len()]),
        value(&old_messages)
    );
    let hint = anchor.context_hint();
    assert!(hint.user_directives.unwrap().prior.is_empty());
    assert_eq!(anchor.user_directives.as_ref().unwrap().prior.len(), 2);
    anchor.user_directives.as_mut().unwrap().prior.remove(0);
    anchor.user_directives.as_mut().unwrap().explicitly_edited = true;
    anchor.user_directives.as_mut().unwrap().complete = false;
    let edited = render_user_directives(Some(&anchor));
    assert!(
        edited[0]
            .content
            .contains("does not retire unknown legacy requirements")
    );
    assert!(
        !edited
            .iter()
            .any(|m| m.content.contains("Never change the public API."))
    );
    assert_ne!(value(&edited), value(&old_messages[2..]));

    for layout in [
        PromptLayout::CurrentStateLast,
        PromptLayout::ProtocolBeforeContext,
    ] {
        let input = PromptAssembler::new("policy").with_layout(layout).assemble(
            Some(&focus),
            Some(&anchor),
            None,
            &MaterializedContext::default(),
            &turn,
            tools(),
        );
        let mut request = input.into_request(json!({}), agent_contracts::CancellationToken::new());
        if layout == PromptLayout::ProtocolBeforeContext {
            assert!(request.protocol_reuse_boundary().is_some());
        } else {
            assert!(request.prompt_reuse_boundary().is_some());
        }
        request.messages[3].content.push_str(" altered source");
        assert!(request.protocol_reuse_boundary().is_none());
        assert!(request.prompt_reuse_boundary().is_none());
    }
}

#[test]
fn focus_shares_only_the_exact_current_user_body_and_prices_the_actual_projection() {
    let body = format!(
        "  {}\n追加约束：API 与测试文件必须保留。\n ",
        "careful release audit; ".repeat(250)
    );
    for layout in [
        PromptLayout::Legacy,
        PromptLayout::CurrentStateLast,
        PromptLayout::ProtocolBeforeContext,
    ] {
        let mut focus = FocusState::for_task(TaskId::new(), "neutral persistent objective");
        focus.current_query = body.clone();
        focus.active_entities = vec!["api".into(), "tests".into()];
        let turn = TurnFrame::new(body.clone());
        let a = assembler(layout);
        let input = a.assemble(
            Some(&focus),
            None,
            None,
            &MaterializedContext::default(),
            &turn,
            vec![],
        );
        let frame = input.focus_frame.as_ref().unwrap();
        assert!(frame.starts_with("CURRENT FOCUS\n"));
        assert!(frame.contains("Phase:") && frame.contains("api, tests"));
        assert!(
            input
                .system_policy
                .iter()
                .any(|message| message.role == ModelRole::User
                    && message.content.contains("neutral persistent objective"))
        );
        assert!(!frame.contains(&body));
        let messages = input.into_messages();
        assert_eq!(
            messages
                .iter()
                .map(|m| m.content.matches(&body).count())
                .sum::<usize>(),
            1
        );
        assert!(
            messages
                .iter()
                .any(|m| m.role == ModelRole::User && m.content == body)
        );
        let cost = focus_frame_tokens_with_input(Some(&focus), None, None, &body);
        assert_eq!(
            cost,
            agent_contracts::tokens::approx_tokens(frame)
                + task_origin_tokens(Some(&focus), None, Some(&body))
        );
        assert!(focus_frame_tokens(Some(&focus), None, None) > cost + 1000);
        let layers = prompt_layer_costs_with_catalog(
            &a,
            Some(&focus),
            None,
            None,
            &MaterializedContext::default(),
            &turn,
            &[],
            &[],
            &[],
        );
        assert_eq!(
            layers.current_focus_tokens + layers.task_anchor_tokens,
            cost as u64
        );
        for different in [
            "independent focus query".to_owned(),
            body.trim().to_owned(),
            format!("{body} "),
        ] {
            focus.current_query = different.clone();
            let input = a.assemble(
                Some(&focus),
                None,
                None,
                &MaterializedContext::default(),
                &turn,
                vec![],
            );
            let frame = input.focus_frame.as_ref().unwrap();
            assert!(frame.contains("CURRENT DIRECTIVE") && frame.contains(&different));
            assert_eq!(
                focus_frame_tokens_with_input(Some(&focus), None, None, &body),
                agent_contracts::tokens::approx_tokens(frame)
                    + task_origin_tokens(Some(&focus), None, Some(&body))
            );
        }
    }
}
