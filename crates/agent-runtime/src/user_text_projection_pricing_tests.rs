//! The selection estimate is produced by the actual renderer and checked
//! against a real SimpleContext materialization and the final User message.

use super::*;
use agent_contracts::{
    AnchorRootClaim, AnchorRootStrength, AttentionState, ContextEngine, ContextHints,
    ContextIngress, ContextItemId, ContextMaterializationMissReason, ContextQuery,
    ContextRetention, ContextScope, ModelRole, RootReason, RuntimeInputId, SemanticState,
    ToolOutput, UserDirectiveHistoryView, UserDirectiveView, tokens,
};
use context_simple::{SimpleContextConfig, SimpleContextEngine};

fn original() -> String {
    format!(
        "Keep the release API and audit trail unchanged.\n{}\n末尾约束：不要删除现有测试。",
        "scope-specific-original-requirement; ".repeat(120)
    )
}

fn task_with_sources(sources: Vec<UserDirectiveView>) -> TaskAnchorView {
    TaskAnchorView {
        original_goal: "maintain the release policy".into(),
        user_directives: Some(Box::new(UserDirectiveHistoryView {
            committed_reply_ids: Vec::new(),
            task_id: TaskId::new(),
            complete: true,
            explicitly_edited: false,
            prior: sources,
        })),
        ..Default::default()
    }
}

fn query(task: &TaskAnchorView, turn: &TurnFrame, required_id: ContextItemId) -> ContextQuery {
    ContextQuery {
        current_input: turn.user_message.clone(),
        budget_tokens: 512,
        hints: ContextHints {
            task: Some(task.context_hint()),
            user_text_projection_costs: user_text_projection_costs(Some(task), turn),
            anchor_roots: vec![AnchorRootClaim {
                item_ref: required_id.to_string(),
                strength: AnchorRootStrength::PromptRequired,
                source_field_id: "evidence_refs".into(),
                anchor_revision: 1,
                reason: RootReason::CompletionEvidence,
            }],
            ..Default::default()
        },
    }
}

#[tokio::test]
async fn actual_renderer_prices_admit_required_user_and_independent_evidence_at_512() {
    for current_witness in [false, true] {
        let original = original();
        let source = UserDirectiveView {
            input_id: RuntimeInputId::new(),
            content: original.clone(),
        };
        let task = task_with_sources(if current_witness {
            Vec::new()
        } else {
            vec![source.clone()]
        });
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
                content: original.clone(),
            })
            .await
            .unwrap();
        let required_id = engine
            .inspect(100)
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
        if current_witness {
            engine
                .ingest(ContextIngress::UserMessage {
                    content: original.clone(),
                })
                .await
                .unwrap();
        }
        let useful =
            "Independent verification: the API compatibility test and audit replay test passed.\n"
                .repeat(10);
        engine
            .ingest(ContextIngress::ToolObservation {
                scope_id: None,
                facts: None,
                output: ToolOutput {
                    call_id: "verified-independent".into(),
                    tool_name: "shell.exec".into(),
                    ok: true,
                    summary: "independent verification".into(),
                    model_content: useful.clone(),
                    artifact_ref: None,
                    metadata: serde_json::json!({}),
                },
            })
            .await
            .unwrap();
        let turn = TurnFrame::new(if current_witness {
            original.as_str()
        } else {
            "continue"
        });
        let request = query(&task, &turn, required_id);
        let cost = request
            .hints
            .user_text_projection_costs
            .iter()
            .find(|cost| cost.content_sha256 == ContentDigest::sha256_bytes(original.as_bytes()))
            .unwrap()
            .clone();
        assert_eq!(cost.original_content_bytes, 4_531);
        assert_eq!(cost.original_tokens, tokens::approx_tokens(&original));
        assert!(cost.projected_tokens + tokens::approx_tokens(&useful) <= 512);

        let mut raw_request = request.clone();
        raw_request.hints.user_text_projection_costs.clear();
        let baseline = engine.materialize(raw_request).await.unwrap();
        assert!(
            baseline
                .required_misses
                .as_slice()
                .iter()
                .any(|miss| miss.identity.item_id == Some(required_id)
                    && miss.reason == ContextMaterializationMissReason::BudgetExcluded)
        );
        let history = engine.materialize(request).await.unwrap();
        assert!(history.required_misses.is_empty());
        assert!(history.required_item_ids.contains(&required_id));
        assert!(
            history
                .items
                .iter()
                .any(|item| item.item_id == required_id && item.content == original)
        );
        assert!(
            history
                .items
                .iter()
                .any(|item| item.kind == ContextKind::ToolObservation && item.content == useful)
        );
        assert_eq!(
            history
                .selected
                .iter()
                .find(|item| item.item_id == required_id)
                .unwrap()
                .approx_tokens,
            cost.projected_tokens
        );
        assert!(history.approx_tokens <= 512);

        let input = PromptAssembler::new("test policy").assemble(
            None,
            Some(&task),
            None,
            &history,
            &turn,
            vec![],
        );
        let context = input
            .context_frame
            .iter()
            .find(|message| {
                message.content.contains(&required_id.to_string())
                    && message.content.contains("user_text_reference=")
            })
            .unwrap();
        assert_eq!(context.role, ModelRole::User);
        assert!(!context.content.contains(&original));
        let reference = context
            .content
            .split_once("user_text_reference=")
            .unwrap()
            .1
            .lines()
            .next()
            .unwrap();
        let rendered_reference = format!("user_text_reference={reference}");
        assert_eq!(
            cost.projected_tokens,
            tokens::approx_tokens(&rendered_reference) + 64
        );
        let data: serde_json::Value = serde_json::from_str(reference).unwrap();
        assert_eq!(data["same_exact_text_in_this_request"], true);
        assert_eq!(data["bytes"], original.len());
        assert_eq!(
            data["sha256"],
            ContentDigest::sha256_bytes(original.as_bytes()).to_string()
        );
        assert_eq!(
            data["witness"]["location"],
            if current_witness {
                "current_turn_user"
            } else {
                "retained_user_input"
            }
        );
        if !current_witness {
            assert_eq!(data["witness"]["input_id"], source.input_id.to_string());
        }
        let messages = input.into_messages();
        assert_eq!(
            messages
                .iter()
                .map(|message| message.content.matches(&original).count())
                .sum::<usize>(),
            1
        );
        assert!(
            messages
                .iter()
                .filter(|message| message.content.contains(&original))
                .all(|message| message.role == ModelRole::User)
        );
        println!(
            "TB161_ACTUAL_USER_PRICE={}",
            serde_json::json!({"current_witness":current_witness,"original_bytes":original.len(),"raw_tokens":cost.original_tokens,"actual_projected_tokens":cost.projected_tokens,"reference_bytes":rendered_reference.len(),"selected_tokens":history.approx_tokens,"required_misses":history.required_misses.total(),"literal_copies":1,"supplier_calls":0})
        );
    }
}

#[test]
fn final_renderer_rechecks_the_user_witness_after_pricing() {
    let original = original();
    let source = UserDirectiveView {
        input_id: RuntimeInputId::new(),
        content: original.clone(),
    };
    let task = task_with_sources(vec![source]);
    let turn = TurnFrame::new("continue");
    let costs = user_text_projection_costs(Some(&task), &turn);
    assert_eq!(costs.len(), 1);
    let selected = MaterializedItem {
        item_id: ContextItemId::new(),
        kind: ContextKind::UserMessage,
        scope: ContextScope::Task,
        attention: AttentionState::Active,
        semantic: SemanticState::Live,
        retention: ContextRetention::Pinned,
        content: original.clone(),
        source: Some("user:original-audit-event".into()),
        file_path: None,
        file_revision: None,
        file_start_line: None,
        file_end_line: None,
        partial_body: false,
    };
    let history = MaterializedContext {
        items: vec![selected.clone()],
        required_item_ids: vec![selected.item_id],
        ..Default::default()
    };
    for changed in [false, true] {
        let mut stale_task = task.clone();
        if changed {
            stale_task.user_directives.as_mut().unwrap().prior[0]
                .content
                .replace_range(0..1, "k");
        } else {
            stale_task.user_directives.as_mut().unwrap().prior.clear();
        }
        assert_eq!(
            agent_contracts::projected_user_text_tokens(&costs, &original),
            Some(costs[0].projected_tokens)
        );
        let input = PromptAssembler::new("test policy").assemble(
            None,
            Some(&stale_task),
            None,
            &history,
            &turn,
            vec![],
        );
        let context = input
            .context_frame
            .iter()
            .find(|message| message.content.contains(&selected.item_id.to_string()))
            .unwrap();
        assert!(context.content.contains(&original));
        assert!(!context.content.contains("user_text_reference="));
        assert_eq!(context.role, ModelRole::User);
    }
}

#[test]
fn runtime_costs_are_deterministic_deduplicated_and_bounded() {
    let source_body = original();
    let mut sources: Vec<_> = (0..70)
        .map(|index| UserDirectiveView {
            input_id: RuntimeInputId::new(),
            content: format!("source-{index:03}\n{source_body}"),
        })
        .collect();
    sources.push(sources[0].clone());
    let task = task_with_sources(sources);
    let turn = TurnFrame::new("continue");
    // Pure helper stress beyond normal retained-source capacity verifies the
    // 64-cost envelope without enlarging Runtime's authorization/capacity.
    let costs = user_text_projection_costs(Some(&task), &turn);
    assert_eq!(costs.len(), agent_contracts::MAX_USER_TEXT_PROJECTION_COSTS);
    let mut reversed = task.clone();
    reversed.user_directives.as_mut().unwrap().prior.reverse();
    assert_eq!(user_text_projection_costs(Some(&reversed), &turn), costs);
    assert!(
        costs
            .windows(2)
            .all(|pair| pair[0].content_sha256.to_string() < pair[1].content_sha256.to_string())
    );
    assert!(user_text_projection_costs(Some(&task.context_hint()), &turn).is_empty());
    assert!(user_text_projection_costs(None, &TurnFrame::new("short User text")).is_empty());
}
