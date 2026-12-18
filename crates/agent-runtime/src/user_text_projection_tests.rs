//! Required user evidence keeps its identity while sharing exact visible text.
use super::*;
use agent_contracts::{
    AnchorRootClaim, AnchorRootStrength, AttentionState, ContextEngine, ContextHints,
    ContextIngress, ContextItemId, ContextQuery, ContextRetention, ContextScope, ModelRole,
    RootReason, RuntimeInputId, SemanticState, UserDirectiveHistoryView, UserDirectiveView,
};
use context_simple::{SimpleContextConfig, SimpleContextEngine};

fn body() -> String {
    format!(
        "Keep the release API and audit trail unchanged.\n{}\n末尾约束：不要删除现有测试。",
        "scope-specific-original-requirement; ".repeat(120)
    )
}
fn item(body: &str) -> MaterializedItem {
    MaterializedItem {
        item_id: ContextItemId::new(),
        kind: ContextKind::UserMessage,
        scope: ContextScope::Task,
        attention: AttentionState::Active,
        semantic: SemanticState::Live,
        retention: ContextRetention::Pinned,
        content: body.into(),
        source: Some("user:audit-event".into()),
        file_path: None,
        file_revision: None,
        file_start_line: None,
        file_end_line: None,
        partial_body: false,
    }
}
fn anchor(body: &str) -> TaskAnchorView {
    TaskAnchorView {
        user_directives: Some(Box::new(UserDirectiveHistoryView {
            committed_reply_ids: Vec::new(),
            task_id: TaskId::new(),
            complete: true,
            explicitly_edited: false,
            prior: vec![UserDirectiveView {
                input_id: RuntimeInputId::new(),
                content: body.into(),
            }],
        })),
        original_goal: "maintain a release policy".into(),
        ..Default::default()
    }
}
fn assemble(item: MaterializedItem, task: Option<&TaskAnchorView>, current: &str) -> ModelInput {
    let id = item.item_id;
    PromptAssembler::new("test policy").assemble(
        None,
        task,
        None,
        &MaterializedContext {
            items: vec![item],
            required_item_ids: vec![id],
            ..Default::default()
        },
        &TurnFrame::new(current),
        vec![],
    )
}

#[tokio::test]
async fn tb160_required_user_context_has_one_exact_body_and_keeps_required_identity() {
    let body = body();
    let task = anchor(&body);
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    engine
        .ingest(ContextIngress::FocusChanged {
            focus: FocusState::for_task(
                task.user_directives.as_ref().unwrap().task_id,
                "maintain release policy",
            ),
        })
        .await
        .unwrap();
    engine
        .ingest(ContextIngress::UserMessage {
            content: body.clone(),
        })
        .await
        .unwrap();
    let id = engine
        .inspect(10)
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.kind == ContextKind::UserMessage)
        .unwrap()
        .id;
    engine
        .ingest(ContextIngress::UserMessage {
            content: "continue".into(),
        })
        .await
        .unwrap();
    let history = engine
        .materialize(ContextQuery {
            current_input: "continue".into(),
            budget_tokens: 12000,
            hints: ContextHints {
                task: Some(task.context_hint()),
                anchor_roots: vec![AnchorRootClaim {
                    item_ref: id.to_string(),
                    strength: AnchorRootStrength::PromptRequired,
                    source_field_id: "evidence_refs".into(),
                    anchor_revision: 1,
                    reason: RootReason::CompletionEvidence,
                }],
                ..Default::default()
            },
        })
        .await
        .unwrap();
    assert!(history.required_item_ids.contains(&id) && history.required_misses.is_empty());
    assert!(
        history
            .items
            .iter()
            .any(|item| item.item_id == id && item.content == body)
    );
    let input = PromptAssembler::new("test policy").assemble(
        None,
        Some(&task),
        None,
        &history,
        &TurnFrame::new("continue"),
        vec![],
    );
    let copies = input
        .into_messages()
        .iter()
        .map(|message| message.content.matches(&body).count())
        .sum::<usize>();
    println!(
        "TB160_USER_TEXT={}",
        serde_json::json!({"literal_copies":copies,"original_bytes":body.len(),"context_bytes":input.context_frame.iter().map(|m|m.content.len()).sum::<usize>(),"supplier_calls":0})
    );
    assert_eq!(
        copies, 1,
        "the required Context item must share the actual retained User text"
    );
    let context = input
        .context_frame
        .iter()
        .find(|m| m.content.contains(&id.to_string()))
        .unwrap();
    assert!(context.content.contains("user_text_reference="));
    let reference: serde_json::Value = serde_json::from_str(
        context
            .content
            .split_once("user_text_reference=")
            .unwrap()
            .1
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(reference["same_exact_text_in_this_request"], true);
    assert_eq!(reference["bytes"], body.len());
    assert_eq!(
        reference["sha256"],
        ContentDigest::sha256_bytes(body.as_bytes()).to_string()
    );
    assert_eq!(reference["witness"]["location"], "retained_user_input");
    assert_eq!(
        reference["witness"]["input_id"],
        task.user_directives.as_ref().unwrap().prior[0]
            .input_id
            .to_string()
    );
    assert!(!context.content.contains(&body));
    assert_eq!(context.role, ModelRole::User);
    assert!(
        input
            .system_policy
            .iter()
            .any(|m| m.role == ModelRole::User && m.content.contains(&body))
    );
}

#[test]
fn tb160_current_user_text_can_witness_required_context_without_prior_sources() {
    let body = body();
    let original = item(&body);
    let input = assemble(original.clone(), None, &body);
    assert_eq!(
        input
            .into_messages()
            .iter()
            .map(|m| m.content.matches(&body).count())
            .sum::<usize>(),
        1
    );
    assert!(
        input
            .context_frame
            .iter()
            .any(|m| m.content.contains(&original.item_id.to_string())
                && m.content.contains("user_text_reference="))
    );
}

#[test]
fn tb160_partial_file_summary_changed_or_absent_user_text_stays_literal() {
    let body = body();
    let task = anchor(&body);
    for case in 0..6 {
        let mut evidence = item(&body);
        match case {
            0 => evidence.partial_body = true,
            1 => evidence.kind = ContextKind::Summary,
            2 => evidence.file_path = Some("user.txt".into()),
            3 => evidence.content.push('!'),
            4 => {}
            5 => evidence.content = "small original".into(),
            _ => unreachable!(),
        }
        let input = assemble(
            evidence.clone(),
            if case == 4 { None } else { Some(&task) },
            "independent current input",
        );
        assert!(
            input
                .context_frame
                .iter()
                .any(|m| m.content.contains(&evidence.content)),
            "case {case}"
        );
        assert!(
            !input
                .context_frame
                .iter()
                .any(|m| m.content.contains("user_text_reference=")),
            "case {case}"
        );
    }
}
