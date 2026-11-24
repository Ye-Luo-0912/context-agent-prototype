//! Request-local receipt prices change packing, never stored evidence,
//! body exposure, semantic state or the next request's cost.

use agent_contracts::{
    AnchorRootClaim, AnchorRootStrength, ContextEngine, ContextHints, ContextItem, ContextKind,
    ContextQuery, ContextReceiptProjectionCost, ContextResidency, ContextRetention, ContextScope,
    DependencyEdge, DependencyKind, RootReason,
};

use crate::engine::{SimpleContextConfig, SimpleContextEngine};

const SOURCE: &str = "tool:edit.patch";

fn receipt() -> String {
    format!("applied patch\nfile_body_json={}\n", "x".repeat(4_000))
}

fn price(content: &str) -> ContextReceiptProjectionCost {
    ContextReceiptProjectionCost::for_projection(
        SOURCE,
        content,
        "applied patch\nfile_body_reference={\"source_call_id\":\"edit-1\"}",
    )
    .unwrap()
}

fn discounted_tokens(content: &str, cost: &ContextReceiptProjectionCost) -> usize {
    agent_contracts::projected_receipt_tokens(std::slice::from_ref(cost), Some(SOURCE), content)
        .unwrap()
}

async fn item(
    engine: &SimpleContextEngine,
    kind: ContextKind,
    source: Option<&str>,
    content: &str,
) -> ContextItem {
    let state = engine.state.lock().await;
    crate::item::make_item(
        &state,
        &engine.config,
        content.into(),
        kind,
        ContextScope::Session,
        ContextRetention::Working,
        0.9,
        source.map(str::to_owned),
    )
}

fn query(budget_tokens: usize, costs: Vec<ContextReceiptProjectionCost>) -> ContextQuery {
    ContextQuery {
        current_input: "continue authorized work".into(),
        budget_tokens,
        hints: ContextHints {
            receipt_projection_costs: costs,
            ..Default::default()
        },
    }
}

#[tokio::test]
async fn exact_receipt_price_admits_other_evidence_without_rewriting_the_receipt() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    let original = receipt();
    let cost = price(&original);
    let discounted = discounted_tokens(&original, &cost);
    let useful = "independent verification evidence ".repeat(24);
    let budget = discounted + crate::item::approx_tokens(&useful);
    let receipt = item(
        &engine,
        ContextKind::ToolObservation,
        Some(SOURCE),
        &original,
    )
    .await;
    let evidence = item(&engine, ContextKind::Note, Some("test:evidence"), &useful).await;
    {
        let mut state = engine.state.lock().await;
        state.items.push(receipt.clone());
        state.items.push(evidence.clone());
    }

    let baseline = engine.materialize(query(budget, Vec::new())).await.unwrap();
    assert!(baseline.items.iter().all(|row| row.item_id != receipt.id));
    assert!(baseline.items.iter().any(|row| row.item_id == evidence.id));

    let projected = engine.materialize(query(budget, vec![cost])).await.unwrap();
    assert_eq!(projected.items.len(), 2);
    assert_eq!(projected.approx_tokens, budget);
    let selected = projected
        .selected
        .iter()
        .find(|row| row.item_id == receipt.id)
        .unwrap();
    assert_eq!(selected.approx_tokens, discounted);
    assert!(selected.reason.contains("original preserved"));
    assert_eq!(
        projected
            .items
            .iter()
            .find(|row| row.item_id == receipt.id)
            .unwrap()
            .content,
        original
    );
    assert_eq!(
        engine
            .state
            .lock()
            .await
            .items
            .iter()
            .find(|row| row.id == receipt.id)
            .unwrap()
            .content,
        original
    );

    let next = engine.materialize(query(budget, Vec::new())).await.unwrap();
    assert!(next.items.iter().all(|row| row.item_id != receipt.id));
    assert!(next.items.iter().any(|row| row.item_id == evidence.id));
}

#[tokio::test]
async fn receipt_discount_rejects_wrong_identity_errors_and_clipped_observations() {
    let original = receipt();
    let mut same_length_changed = original.clone();
    same_length_changed.replace_range(0..1, "A");
    let cases = [
        (
            ContextKind::ToolObservation,
            Some("tool:edit.replace"),
            original.clone(),
            false,
        ),
        (ContextKind::ToolObservation, None, original.clone(), false),
        (
            ContextKind::ToolObservation,
            Some(SOURCE),
            same_length_changed,
            false,
        ),
        (
            ContextKind::ToolObservation,
            Some(SOURCE),
            format!("{original}\nartifact: artifact://run/a"),
            false,
        ),
        (ContextKind::Error, Some(SOURCE), original.clone(), false),
        (ContextKind::Note, Some(SOURCE), original.clone(), false),
        (
            ContextKind::ToolObservation,
            Some(SOURCE),
            format!("{original}{}", crate::item::ENGINE_CLIP_MARK),
            true,
        ),
        (
            ContextKind::ToolObservation,
            Some(SOURCE),
            format!("{original}{}", crate::item::INCOMPLETE_BODY_MARK),
            true,
        ),
    ];
    for (kind, source, content, bind_exact_content) in cases {
        let engine = SimpleContextEngine::new(SimpleContextConfig::default());
        let cost = price(if bind_exact_content {
            &content
        } else {
            &original
        });
        let budget = discounted_tokens(
            if bind_exact_content {
                &content
            } else {
                &original
            },
            &cost,
        );
        let candidate = item(&engine, kind, source, &content).await;
        engine.state.lock().await.items.push(candidate.clone());
        let materialized = engine.materialize(query(budget, vec![cost])).await.unwrap();
        assert!(
            materialized
                .items
                .iter()
                .all(|row| row.item_id != candidate.id),
            "kind={kind:?} source={source:?} must keep its original cost"
        );
    }
}

#[tokio::test]
async fn required_warm_receipt_uses_projection_price_without_displacing_other_evidence() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    let original = receipt();
    let cost = price(&original);
    let discounted = discounted_tokens(&original, &cost);
    let useful = "unrelated useful evidence ".repeat(20);
    let budget = discounted + crate::item::approx_tokens(&useful);
    let mut required = item(
        &engine,
        ContextKind::ToolObservation,
        Some(SOURCE),
        &original,
    )
    .await;
    required.residency = ContextResidency::Warm;
    let evidence = item(&engine, ContextKind::Note, Some("test:evidence"), &useful).await;
    {
        let mut state = engine.state.lock().await;
        state.eviction_buffer.push(required.clone());
        state.items.push(evidence.clone());
    }
    let mut request = query(budget, vec![cost]);
    request.hints.anchor_roots.push(AnchorRootClaim {
        item_ref: required.id.to_string(),
        strength: AnchorRootStrength::PromptRequired,
        source_field_id: "evidence_refs".into(),
        anchor_revision: 7,
        reason: RootReason::CompletionEvidence,
    });
    let materialized = engine.materialize(request).await.unwrap();
    assert!(materialized.required_misses.is_empty());
    assert!(materialized.required_item_ids.contains(&required.id));
    assert!(
        materialized
            .items
            .iter()
            .any(|row| row.item_id == evidence.id)
    );
    assert_eq!(materialized.approx_tokens, budget);
    let state = engine.state.lock().await;
    assert!(state.items.iter().all(|row| row.id != required.id));
    assert!(
        state
            .eviction_buffer
            .iter()
            .any(|row| row.id == required.id)
    );
}

#[tokio::test]
async fn pinned_receipt_and_continuation_expansion_share_the_same_discount() {
    for pinned in [false, true] {
        let engine = SimpleContextEngine::new(SimpleContextConfig::default());
        let original = receipt();
        let cost = price(&original);
        let discounted = discounted_tokens(&original, &cost);
        let mut receipt = item(
            &engine,
            ContextKind::ToolObservation,
            Some(SOURCE),
            &original,
        )
        .await;
        let mut parent = item(
            &engine,
            ContextKind::Note,
            Some("test:parent"),
            "continue this work",
        )
        .await;
        if pinned {
            receipt.retention = ContextRetention::Pinned;
        } else {
            receipt.importance = 0.1;
            parent.importance = 1.0;
            parent.dependencies.push(DependencyEdge {
                target: receipt.id,
                kind: DependencyKind::Continuation,
            });
        }
        {
            let mut state = engine.state.lock().await;
            state.items.push(parent.clone());
            state.items.push(receipt.clone());
        }
        // Continuation reserves 1024 tokens before primary packing, leaving
        // enough for the parent but too little for the receipt itself.
        let budget = if pinned {
            discounted + crate::item::approx_tokens(&parent.content)
        } else {
            1050
        };
        let materialized = engine.materialize(query(budget, vec![cost])).await.unwrap();
        assert!(materialized.required_misses.is_empty());
        assert!(
            materialized
                .items
                .iter()
                .any(|row| row.item_id == parent.id)
        );
        let receipt_selection = materialized
            .selected
            .iter()
            .find(|row| row.item_id == receipt.id)
            .unwrap();
        assert_eq!(receipt_selection.approx_tokens, discounted);
        if pinned {
            assert!(materialized.required_item_ids.contains(&receipt.id));
        } else {
            assert!(receipt_selection.reason.contains("dependency"));
        }
        assert_eq!(
            materialized.approx_tokens,
            materialized
                .selected
                .iter()
                .map(|row| row.approx_tokens)
                .sum::<usize>()
        );
    }
}
