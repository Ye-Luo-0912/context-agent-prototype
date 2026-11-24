//! Request-local User text prices affect packing without replacing the
//! original event, its required identity, or the stored evidence.

use agent_contracts::{
    AnchorRootClaim, AnchorRootStrength, ContextEngine, ContextHints, ContextIngress, ContextItem,
    ContextItemId, ContextKind, ContextMaterializationMissReason, ContextQuery, ContextResidency,
    ContextRetention, ContextScope, ContextUserTextProjectionCost, DependencyEdge, RootReason,
    SemanticState,
};

use crate::engine::{SimpleContextConfig, SimpleContextEngine};

use super::harness::open_focus;

fn original() -> String {
    format!(
        "Keep the release API and audit trail unchanged.\n{}\n末尾约束：不要删除现有测试。",
        "scope-specific-original-requirement; ".repeat(120)
    )
}

fn price(content: &str) -> ContextUserTextProjectionCost {
    ContextUserTextProjectionCost::for_projection(
        content,
        "user_text_reference={\"same_exact_text_in_this_request\":true,\"witness\":{\"location\":\"current_turn_user\"}}",
    )
    .unwrap()
}

fn query(
    required_id: ContextItemId,
    budget_tokens: usize,
    costs: Vec<ContextUserTextProjectionCost>,
) -> ContextQuery {
    ContextQuery {
        current_input: "continue".into(),
        budget_tokens,
        hints: ContextHints {
            user_text_projection_costs: costs,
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

async fn user_item(engine: &SimpleContextEngine, content: &str) -> ContextItem {
    let state = engine.state.lock().await;
    crate::item::make_item(
        &state,
        &engine.config,
        content.into(),
        ContextKind::UserMessage,
        ContextScope::Session,
        ContextRetention::Working,
        0.9,
        Some("user:audit-event".into()),
    )
}

#[tokio::test]
async fn required_original_uses_request_price_and_leaves_room_for_independent_evidence() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "maintain the release API and its audit trail").await;
    let original = original();
    assert_eq!(original.len(), 4_531);
    engine
        .ingest(ContextIngress::UserMessage {
            content: original.clone(),
        })
        .await
        .unwrap();
    let original_id = engine
        .inspect(100)
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.kind == ContextKind::UserMessage)
        .unwrap()
        .id;
    let original_item = engine
        .state
        .lock()
        .await
        .items
        .iter()
        .find(|item| item.id == original_id)
        .unwrap()
        .clone();
    engine
        .ingest(ContextIngress::UserMessage {
            content: "continue".into(),
        })
        .await
        .unwrap();
    let useful =
        "Independent verification: the API compatibility test and audit replay test passed.\n"
            .repeat(10);
    let evidence_id = {
        let mut state = engine.state.lock().await;
        let evidence = crate::item::make_item(
            &state,
            &engine.config,
            useful.clone(),
            ContextKind::Note,
            ContextScope::Task,
            ContextRetention::Working,
            0.9,
            Some("test:independent-verification".into()),
        );
        let id = evidence.id;
        state.items.push(evidence);
        id
    };
    let raw_tokens = crate::item::approx_tokens(&original);
    let cost = price(&original);
    let projected_tokens = cost.projected_tokens;
    assert!(raw_tokens > 512);
    assert!(projected_tokens + crate::item::approx_tokens(&useful) <= 512);

    let baseline = engine
        .materialize(query(original_item.id, 512, Vec::new()))
        .await
        .unwrap();
    assert!(
        baseline
            .items
            .iter()
            .all(|item| item.item_id != original_item.id)
    );
    assert!(baseline.required_misses.as_slice().iter().any(|miss| {
        miss.identity.item_id == Some(original_item.id)
            && miss.reason == ContextMaterializationMissReason::BudgetExcluded
    }));
    assert!(
        baseline
            .items
            .iter()
            .any(|item| item.item_id == evidence_id)
    );

    let projected = engine
        .materialize(query(original_item.id, 512, vec![cost]))
        .await
        .unwrap();
    println!(
        "4531-byte required user body: raw={raw_tokens} projected={projected_tokens} budget=512; misses {} -> {}; independent evidence selected={}",
        baseline.required_misses.total(),
        projected.required_misses.total(),
        projected
            .items
            .iter()
            .any(|item| item.item_id == evidence_id)
    );
    assert!(projected.required_misses.is_empty());
    assert!(projected.required_item_ids.contains(&original_item.id));
    assert!(
        projected
            .items
            .iter()
            .any(|item| item.item_id == evidence_id)
    );
    let selected = projected
        .items
        .iter()
        .find(|item| item.item_id == original_item.id)
        .unwrap();
    assert_eq!(selected.content, original);
    assert_eq!(selected.source, original_item.source);
    assert_eq!(selected.semantic, original_item.semantic);
    assert_eq!(selected.retention, original_item.retention);
    assert!(!selected.partial_body);
    assert_eq!(
        projected
            .selected
            .iter()
            .find(|item| item.item_id == original_item.id)
            .unwrap()
            .approx_tokens,
        projected_tokens
    );
    assert!(projected.approx_tokens <= 512);
    assert_eq!(
        engine
            .state
            .lock()
            .await
            .items
            .iter()
            .find(|item| item.id == original_item.id)
            .unwrap()
            .content,
        original
    );

    // The hint is scoped to one materialization; it never rewrites the next
    // request's original-price accounting or makes a source permanently free.
    let next = engine
        .materialize(query(original_item.id, 512, Vec::new()))
        .await
        .unwrap();
    assert!(next.required_misses.as_slice().iter().any(|miss| {
        miss.identity.item_id == Some(original_item.id)
            && miss.reason == ContextMaterializationMissReason::BudgetExcluded
    }));
}

#[tokio::test]
async fn wrong_kind_partial_and_any_file_metadata_keep_the_original_price() {
    for case in 0..12 {
        let engine = SimpleContextEngine::new(SimpleContextConfig::default());
        let mut candidate = user_item(&engine, &original()).await;
        match case {
            0 => candidate.kind = ContextKind::Summary,
            1 => candidate.kind = ContextKind::Note,
            2 => candidate.kind = ContextKind::AssistantMessage,
            3 => candidate.kind = ContextKind::ToolObservation,
            4 => candidate.kind = ContextKind::Error,
            5 => candidate.content.push_str(crate::item::ENGINE_CLIP_MARK),
            6 => candidate
                .content
                .push_str(crate::item::INCOMPLETE_BODY_MARK),
            7 => candidate
                .content
                .push_str(crate::item::INEXACT_FILE_IDENTITY_MARK),
            8 => candidate.file_path = Some("user.txt".into()),
            9 => candidate.file_revision = Some("rev-user".into()),
            10 => candidate.file_start_line = Some(1),
            11 => candidate.file_end_line = Some(20),
            _ => unreachable!(),
        }
        // Bind even the partial marker exactly: the content digest alone
        // must not bypass the renderer's eligibility constraints.
        let cost = price(&candidate.content);
        let id = candidate.id;
        engine.state.lock().await.items.push(candidate);
        let frame = engine
            .materialize(query(id, 512, vec![cost]))
            .await
            .unwrap();
        assert!(
            frame.items.iter().all(|item| item.item_id != id),
            "case {case}"
        );
        assert!(
            frame.required_misses.as_slice().iter().any(|miss| {
                miss.identity.item_id == Some(id)
                    && miss.reason == ContextMaterializationMissReason::BudgetExcluded
            }),
            "case {case}"
        );
    }
}

#[tokio::test]
async fn absent_bad_stale_or_oversized_hint_sets_fall_back_to_raw_price() {
    let original = original();
    let valid = price(&original);
    let mut wrong_digest = valid.clone();
    let mut changed = original.clone();
    changed.replace_range(0..1, "k");
    assert_eq!(changed.len(), original.len());
    wrong_digest.content_sha256 = agent_contracts::ContentDigest::sha256_bytes(changed.as_bytes());
    let mut wrong_bytes = valid.clone();
    wrong_bytes.original_content_bytes += 1;
    let mut wrong_raw = valid.clone();
    wrong_raw.original_tokens += 1;
    let mut too_small = valid.clone();
    too_small.projected_tokens = 1;
    let mut no_discount = valid.clone();
    no_discount.projected_tokens = no_discount.original_tokens;
    let cases = [
        Vec::new(),
        vec![wrong_digest],
        vec![wrong_bytes],
        vec![wrong_raw],
        vec![too_small],
        vec![no_discount],
        vec![valid; agent_contracts::MAX_USER_TEXT_PROJECTION_COSTS + 1],
    ];
    for (case, costs) in cases.into_iter().enumerate() {
        let engine = SimpleContextEngine::new(SimpleContextConfig::default());
        let candidate = user_item(&engine, &original).await;
        let id = candidate.id;
        engine.state.lock().await.items.push(candidate);
        let frame = engine.materialize(query(id, 512, costs)).await.unwrap();
        assert!(
            frame.items.iter().all(|item| item.item_id != id),
            "case {case}"
        );
        assert!(
            frame.required_misses.as_slice().iter().any(|miss| {
                miss.identity.item_id == Some(id)
                    && miss.reason == ContextMaterializationMissReason::BudgetExcluded
            }),
            "case {case}"
        );
    }
}

#[tokio::test]
async fn conflicting_valid_prices_use_the_larger_estimate_for_every_exact_event() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    let original = original();
    let first = user_item(&engine, &original).await;
    let mut second = user_item(&engine, &original).await;
    second.source = Some("user:later-reaffirmation".into());
    let low = price(&original);
    let mut high = low.clone();
    high.projected_tokens += 100;
    let expected = high.projected_tokens;
    {
        let mut state = engine.state.lock().await;
        state.items.push(first.clone());
        state.items.push(second.clone());
    }
    let mut request = query(first.id, 2 * expected, vec![low, high]);
    request.hints.anchor_roots.push(AnchorRootClaim {
        item_ref: second.id.to_string(),
        strength: AnchorRootStrength::PromptRequired,
        source_field_id: "evidence_refs".into(),
        anchor_revision: 1,
        reason: RootReason::CompletionEvidence,
    });
    let frame = engine.materialize(request).await.unwrap();
    assert!(frame.required_misses.is_empty());
    assert_eq!(frame.items.len(), 2);
    assert_eq!(frame.approx_tokens, 2 * expected);
    for original_item in [first, second] {
        assert!(frame.required_item_ids.contains(&original_item.id));
        let item = frame
            .items
            .iter()
            .find(|item| item.item_id == original_item.id)
            .unwrap();
        assert_eq!(item.source, original_item.source);
        assert_eq!(item.content, original);
        assert_eq!(
            frame
                .selected
                .iter()
                .find(|item| item.item_id == original_item.id)
                .unwrap()
                .approx_tokens,
            expected
        );
    }
}

#[tokio::test]
async fn prices_never_restore_terminal_user_events() {
    for semantic in [
        SemanticState::Superseded {
            by: Some(ContextItemId::new()),
        },
        SemanticState::VerifiedFixed { by: None },
        SemanticState::Tombstoned,
    ] {
        let engine = SimpleContextEngine::new(SimpleContextConfig::default());
        let mut candidate = user_item(&engine, &original()).await;
        candidate.semantic = semantic;
        let cost = price(&candidate.content);
        let id = candidate.id;
        engine.state.lock().await.items.push(candidate);
        let frame = engine
            .materialize(query(id, 512, vec![cost]))
            .await
            .unwrap();
        assert!(frame.items.iter().all(|item| item.item_id != id));
        assert!(!frame.required_item_ids.contains(&id));
        assert!(frame.required_misses.as_slice().iter().any(|miss| {
            miss.identity.item_id == Some(id)
                && miss.reason == ContextMaterializationMissReason::PolicyExcluded
        }));
    }
}

#[tokio::test]
async fn required_warm_and_stored_user_bodies_use_the_same_price_without_admission() {
    for stored in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let engine = SimpleContextEngine::new(SimpleContextConfig {
            context_store_dir: Some(dir.path().to_path_buf()),
            ..SimpleContextConfig::default()
        });
        let original = original();
        let cost = price(&original);
        let expected = cost.projected_tokens;
        let mut candidate = user_item(&engine, &original).await;
        candidate.residency = if stored {
            ContextResidency::External
        } else {
            ContextResidency::Warm
        };
        if stored {
            let bytes = serde_json::to_vec(&candidate).unwrap();
            let checksum = crate::store::externalize_async(dir.path(), candidate.id, &bytes)
                .await
                .unwrap();
            let reference = crate::store::make_context_ref(&candidate);
            let entry =
                crate::store::to_external_entry(&candidate, reference, 1, 1, Some(checksum));
            engine.state.lock().await.external.push(entry);
        } else {
            engine
                .state
                .lock()
                .await
                .eviction_buffer
                .push(candidate.clone());
        }
        let frame = engine
            .materialize(query(candidate.id, 512, vec![cost]))
            .await
            .unwrap();
        assert!(frame.required_misses.is_empty(), "stored={stored}");
        assert!(frame.required_item_ids.contains(&candidate.id));
        assert_eq!(
            frame
                .items
                .iter()
                .find(|item| item.item_id == candidate.id)
                .unwrap()
                .content,
            original
        );
        assert_eq!(
            frame
                .selected
                .iter()
                .find(|item| item.item_id == candidate.id)
                .unwrap()
                .approx_tokens,
            expected
        );
        let state = engine.state.lock().await;
        assert!(state.items.iter().all(|item| item.id != candidate.id));
        if stored {
            assert!(
                state
                    .external
                    .iter()
                    .any(|item| item.item_id == candidate.id)
            );
        } else {
            assert!(
                state
                    .eviction_buffer
                    .iter()
                    .any(|item| item.id == candidate.id)
            );
        }
    }
}

#[tokio::test]
async fn pinned_primary_and_continuation_expansion_share_user_text_pricing() {
    for pinned in [false, true] {
        let engine = SimpleContextEngine::new(SimpleContextConfig::default());
        let original = original();
        let cost = price(&original);
        let expected = cost.projected_tokens;
        let mut candidate = user_item(&engine, &original).await;
        let mut seed = user_item(&engine, "independent continuation seed").await;
        seed.kind = ContextKind::Note;
        if pinned {
            candidate.retention = ContextRetention::Pinned;
        } else {
            candidate.importance = 0.1;
            seed.importance = 1.0;
            seed.dependencies
                .push(DependencyEdge::continuation(candidate.id));
        }
        {
            let mut state = engine.state.lock().await;
            state.items.push(seed.clone());
            state.items.push(candidate.clone());
        }
        // Do not claim PromptRequired: cover ordinary primary selection and
        // direct Continuation expansion independently from the overlay path.
        let frame = engine
            .materialize(ContextQuery {
                current_input: "continue".into(),
                budget_tokens: if pinned {
                    expected + crate::item::approx_tokens(&seed.content)
                } else {
                    512
                },
                hints: ContextHints {
                    user_text_projection_costs: vec![cost],
                    ..Default::default()
                },
            })
            .await
            .unwrap();
        assert!(frame.required_misses.is_empty());
        let selection = frame
            .selected
            .iter()
            .find(|item| item.item_id == candidate.id)
            .unwrap();
        assert_eq!(selection.approx_tokens, expected);
        assert!(frame.items.iter().any(|item| item.item_id == seed.id));
        if pinned {
            assert!(frame.required_item_ids.contains(&candidate.id));
        } else {
            assert!(selection.reason.contains("dependency"));
        }
    }
}
