use agent_contracts::{
    AnchorRootClaim, AnchorRootStrength, ContextConsumptionAck, ContextEngine, ContextHints,
    ContextIngress, ContextItemId, ContextKind, ContextQuery, ContextRetention, ContextScope,
    DependencyEdge, OperationId, ResourceKey, RootReason, TurnId, tokens,
};

use crate::engine::{SimpleContextConfig, SimpleContextEngine};

use super::harness::{acknowledge_all, fs_read_window, observation_output, open_focus};

async fn body_and_companion() -> (SimpleContextEngine, ContextItemId, String) {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "inspect src/a.rs").await;
    engine
        .ingest(ContextIngress::ToolObservation {
            output: fs_read_window("body", "src/a.rs", &"a".repeat(1600), "rev-a", Some((1, 1))),
            scope_id: None,
            facts: None,
        })
        .await
        .unwrap();
    let body_id = engine.inspect(10).await.unwrap()[0].id;
    let companion = "IMPORTANT_ANALYSIS_EVIDENCE ".repeat(30);
    engine
        .ingest(ContextIngress::ToolObservation {
            output: observation_output("companion", true, &companion),
            scope_id: None,
            facts: None,
        })
        .await
        .unwrap();
    (engine, body_id, companion)
}

fn query() -> ContextQuery {
    ContextQuery {
        current_input: "inspect src/a.rs".into(),
        budget_tokens: 900,
        hints: ContextHints {
            foreground_resources: vec![ResourceKey {
                path: "src/a.rs".into(),
                revision: Some("rev-a".into()),
            }],
            ..Default::default()
        },
    }
}

#[tokio::test]
async fn complete_foreground_does_not_spend_optional_budget_or_item_cap_twice() {
    for max in [None, Some(1)] {
        let (engine, body_id, companion) = body_and_companion().await;
        let mut query = query();
        query.hints.max_selected_items = max;
        let frame = engine.materialize(query).await.unwrap();
        assert_eq!(frame.foreground.len(), 1);
        assert_eq!(frame.foreground[0].item_id, body_id);
        assert_eq!(frame.items.len(), 1);
        assert_eq!(frame.items[0].content, companion);
        assert!(frame.required_misses.is_empty());
        assert_eq!(frame.approx_tokens, 400 + tokens::approx_tokens(&companion));
        // Only the transient copy was served. It must not become a normal
        // selected/consumed identity just because its resident owner exists.
        assert!(
            engine
                .acknowledge_consumption(ContextConsumptionAck {
                    file_body_windows: Vec::new(),
                    turn_id: TurnId::new(),
                    operation_id: OperationId::new(),
                    model_round: 1,
                    materialization_id: frame.materialization_id,
                    item_ids: vec![body_id],
                    external_item_ids: Vec::new(),
                    foreground_item_ids: Vec::new(),
                })
                .await
                .is_err()
        );
        acknowledge_all(&engine, &frame).await;
    }
}

#[tokio::test]
async fn a_foreground_continuation_target_does_not_reclaim_its_budget() {
    let (engine, body_id, companion) = body_and_companion().await;
    let seed_id = {
        let mut state = engine.state.lock().await;
        let mut seed = crate::item::make_item(
            &state,
            &engine.config,
            "seed ".repeat(80),
            ContextKind::Note,
            ContextScope::Session,
            ContextRetention::Working,
            1.0,
            None,
        );
        seed.dependencies
            .push(DependencyEdge::continuation(body_id));
        let id = seed.id;
        state.items.push(seed);
        id
    };
    let frame = engine.materialize(query()).await.unwrap();
    assert_eq!(frame.foreground.len(), 1);
    assert!(frame.items.iter().any(|item| item.item_id == seed_id));
    assert!(frame.items.iter().any(|item| item.content == companion));
    assert!(frame.items.iter().all(|item| item.item_id != body_id));
    assert_eq!(frame.approx_tokens, 710);
}

#[tokio::test]
async fn foreground_cannot_satisfy_a_partial_or_different_rendering_identity() {
    let (engine, body_id, _) = body_and_companion().await;
    let full = engine.materialize(query()).await.unwrap().foreground[0].clone();
    for mismatch in 0..11 {
        let mut foreground = full.clone();
        match mismatch {
            0 => foreground.partial_body = true,
            1 => foreground.kind = ContextKind::Error,
            2 => foreground.scope = ContextScope::Message,
            3 => foreground.source = Some("tool:other.read".into()),
            4 => foreground.file_path = Some("src/other.rs".into()),
            5 => foreground.file_revision = Some("rev-b".into()),
            6 => foreground.file_start_line = Some(2),
            7 => foreground.content.push_str(" extra evidence"),
            8 => foreground.semantic = agent_contracts::SemanticState::Tombstoned,
            9 => foreground.file_end_line = Some(2),
            10 => foreground.retention = ContextRetention::Pinned,
            _ => unreachable!(),
        }
        let mut state = engine.state.lock().await;
        let frame =
            crate::materializer::materialize(&mut state, &engine.config, &query(), &[foreground]);
        assert!(
            frame.items.iter().any(|item| item.item_id == body_id),
            "mismatch={mismatch} must retain the ordinary complete evidence"
        );
    }
}

#[tokio::test]
async fn foreground_does_not_replace_pinned_or_prompt_required_selection() {
    for pinned in [false, true] {
        let (engine, body_id, companion) = body_and_companion().await;
        let mut query = query();
        if pinned {
            let mut state = engine.state.lock().await;
            state
                .items
                .iter_mut()
                .find(|item| item.id == body_id)
                .unwrap()
                .retention = ContextRetention::Pinned;
        } else {
            query.hints.anchor_roots.push(AnchorRootClaim {
                item_ref: body_id.to_string(),
                strength: AnchorRootStrength::PromptRequired,
                source_field_id: "evidence_refs".into(),
                anchor_revision: 1,
                reason: RootReason::CompletionEvidence,
            });
        }
        let frame = engine.materialize(query).await.unwrap();
        assert!(frame.foreground.is_empty());
        assert!(frame.items.iter().any(|item| item.item_id == body_id));
        assert!(frame.items.iter().any(|item| item.content == companion));
        assert!(frame.required_item_ids.contains(&body_id));
        assert!(frame.required_misses.is_empty());
        acknowledge_all(&engine, &frame).await;
    }
}

#[tokio::test]
async fn complete_foreground_owner_keeps_its_outgoing_continuation_seed_role() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "inspect src/a.rs").await;
    engine
        .ingest(ContextIngress::ToolObservation {
            output: fs_read_window("body", "src/a.rs", &"a".repeat(1600), "rev-a", Some((1, 1))),
            scope_id: None,
            facts: None,
        })
        .await
        .unwrap();
    let target_id = {
        let mut state = engine.state.lock().await;
        let mut target = crate::item::make_item(
            &state,
            &engine.config,
            "dependency ".repeat(36),
            ContextKind::Note,
            ContextScope::Task,
            ContextRetention::Working,
            0.5,
            None,
        );
        // This live target enters the frame only through its Continuation
        // edge. Ordinary scope/entity candidates deliberately cannot see it.
        target.scope_id = Some(agent_contracts::ScopeId::new());
        let id = target.id;
        state
            .items
            .iter_mut()
            .find(|item| item.source.as_deref() == Some("tool:fs.read"))
            .unwrap()
            .dependencies
            .push(DependencyEdge::continuation(id));
        state.items.push(target);
        id
    };
    let frame = engine.materialize(query()).await.unwrap();
    assert_eq!(frame.foreground.len(), 1);
    assert!(
        frame.items.iter().any(|item| item.item_id == target_id),
        "a served foreground owner keeps its prior outgoing Continuation seed behavior"
    );
    assert_eq!(frame.approx_tokens, 499);
}

#[tokio::test]
async fn retained_user_coverage_skips_only_optional_same_task_dialogue() {
    use agent_contracts::{TaskAnchorView, TaskId, UserDirectiveHistoryView};
    for case in 0..5 {
        let engine = SimpleContextEngine::new(SimpleContextConfig::default());
        let task = TaskId::new();
        let id = {
            let mut state = engine.state.lock().await;
            let mut item = crate::item::make_item(
                &state,
                &engine.config,
                "Preserve API compatibility.".into(),
                ContextKind::UserMessage,
                ContextScope::Session,
                ContextRetention::Working,
                1.0,
                None,
            );
            item.task_id = Some(task);
            if case == 2 {
                item.retention = ContextRetention::Pinned;
            }
            let id = item.id;
            state.items.push(item);
            id
        };
        let mut query = ContextQuery {
            current_input: "next step".into(),
            budget_tokens: 2000,
            hints: ContextHints {
                task: Some(TaskAnchorView {
                    user_directives: Some(Box::new(UserDirectiveHistoryView {
                        committed_reply_ids: Vec::new(),
                        task_id: if case == 4 { TaskId::new() } else { task },
                        complete: case != 1,
                        explicitly_edited: false,
                        prior: vec![],
                    })),
                    ..Default::default()
                }),
                ..Default::default()
            },
        };
        if case == 3 {
            query.hints.anchor_roots.push(AnchorRootClaim {
                item_ref: id.to_string(),
                strength: AnchorRootStrength::PromptRequired,
                source_field_id: "evidence_refs".into(),
                anchor_revision: 1,
                reason: RootReason::CompletionEvidence,
            });
        }
        let materialized = engine.materialize(query).await.unwrap();
        assert_eq!(
            materialized.items.iter().any(|item| item.item_id == id),
            case != 0,
            "coverage case {case}"
        );
        assert_eq!(
            engine.inspect(10).await.unwrap().len(),
            1,
            "projection must not delete stored evidence"
        );
        assert!(materialized.required_misses.is_empty());
    }
}
