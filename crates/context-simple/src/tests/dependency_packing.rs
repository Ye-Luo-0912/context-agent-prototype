use agent_contracts::{
    ContextEngine, ContextHints, ContextItem, ContextKind, ContextQuery, ContextRetention,
    ContextScope, DependencyEdge, ScopeId,
};

use crate::engine::{SimpleContextConfig, SimpleContextEngine};

async fn note(
    engine: &SimpleContextEngine,
    tokens: usize,
    importance: f32,
    hidden_scope: bool,
) -> ContextItem {
    let state = engine.state.lock().await;
    let mut item = crate::item::make_item(
        &state,
        &engine.config,
        "x".repeat(tokens * 4),
        ContextKind::Note,
        ContextScope::Session,
        ContextRetention::Working,
        importance,
        Some("test:dependency-budget".into()),
    );
    if hidden_scope {
        // Dependency expansion can reach a live item that is outside the
        // active scope's ordinary candidate set.
        item.scope_id = Some(ScopeId::new());
    }
    item
}

async fn preview(
    engine: &SimpleContextEngine,
    budget_tokens: usize,
) -> agent_contracts::MaterializedContext {
    engine
        .materialize(ContextQuery {
            current_input: "continue authorized work".into(),
            budget_tokens,
            hints: ContextHints::default(),
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn small_budget_selects_an_affordable_seed_and_its_live_continuation() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    let target = note(&engine, 3, 0.0, true).await;
    let mut seed = note(&engine, 5, 1.0, false).await;
    seed.dependencies
        .push(DependencyEdge::continuation(target.id));
    {
        let mut state = engine.state.lock().await;
        state.items.push(seed.clone());
        state.items.push(target.clone());
    }
    let frame = preview(&engine, 900).await;
    assert_eq!(frame.items.len(), 2);
    assert!(frame.items.iter().any(|item| item.item_id == seed.id));
    assert!(frame.items.iter().any(|item| item.item_id == target.id));
    assert_eq!(frame.approx_tokens, 8);
}

#[tokio::test]
async fn unselectable_seed_does_not_hide_affordable_independent_evidence() {
    for budget in [900, 1500] {
        let engine = SimpleContextEngine::new(SimpleContextConfig::default());
        let target = note(&engine, 1, 0.0, true).await;
        let mut seed = note(&engine, 3000, 1.0, false).await;
        seed.dependencies
            .push(DependencyEdge::continuation(target.id));
        let independent = note(&engine, 560, 0.9, false).await;
        {
            let mut state = engine.state.lock().await;
            state.items.push(seed);
            state.items.push(target);
            state.items.push(independent.clone());
        }
        let frame = preview(&engine, budget).await;
        assert_eq!(frame.items.len(), 1);
        assert_eq!(frame.items[0].item_id, independent.id);
        assert_eq!(frame.approx_tokens, 560);
    }
}

#[tokio::test]
async fn unused_continuation_reserve_returns_to_independent_primary_candidates() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    let target = note(&engine, 100, 0.9, false).await;
    let mut seed = note(&engine, 100, 1.0, false).await;
    seed.dependencies
        .push(DependencyEdge::continuation(target.id));
    let independent = note(&engine, 800, 0.8, false).await;
    {
        let mut state = engine.state.lock().await;
        state.items.push(seed);
        state.items.push(target);
        state.items.push(independent.clone());
    }
    let frame = preview(&engine, 1600).await;
    assert_eq!(frame.items.len(), 3);
    assert!(
        frame
            .items
            .iter()
            .any(|item| item.item_id == independent.id)
    );
    assert_eq!(frame.approx_tokens, 1000);
}

#[tokio::test]
async fn backfilled_seed_gets_direct_expansion_without_recursively_expanding_its_target() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    let first_target = note(&engine, 900, 0.0, true).await;
    let grandchild = note(&engine, 10, 0.0, true).await;
    let mut second_target = note(&engine, 50, 0.0, true).await;
    second_target
        .dependencies
        .push(DependencyEdge::continuation(grandchild.id));
    let mut first_seed = note(&engine, 1200, 1.0, false).await;
    first_seed
        .dependencies
        .push(DependencyEdge::continuation(first_target.id));
    let mut second_seed = note(&engine, 100, 0.9, false).await;
    second_seed
        .dependencies
        .push(DependencyEdge::continuation(second_target.id));
    {
        let mut state = engine.state.lock().await;
        for item in [
            first_seed,
            second_seed.clone(),
            first_target,
            second_target.clone(),
            grandchild.clone(),
        ] {
            state.items.push(item);
        }
    }
    let frame = preview(&engine, 2300).await;
    assert!(
        frame
            .items
            .iter()
            .any(|item| item.item_id == second_seed.id)
    );
    assert!(
        frame
            .items
            .iter()
            .any(|item| item.item_id == second_target.id)
    );
    assert!(frame.items.iter().all(|item| item.item_id != grandchild.id));
    assert_eq!(frame.approx_tokens, 2250);
    assert_eq!(
        frame
            .selected
            .iter()
            .filter(|item| item.reason.contains("included as dependency"))
            .count(),
        2
    );
}

#[tokio::test]
async fn both_expansion_phases_share_the_same_eight_item_cap() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    let mut first_seed = note(&engine, 1200, 1.0, false).await;
    let mut targets = Vec::new();
    for _ in 0..8 {
        let target = note(&engine, 100, 0.0, true).await;
        first_seed
            .dependencies
            .push(DependencyEdge::continuation(target.id));
        targets.push(target);
    }
    let second_target = note(&engine, 50, 0.0, true).await;
    let mut second_seed = note(&engine, 100, 0.9, false).await;
    second_seed
        .dependencies
        .push(DependencyEdge::continuation(second_target.id));
    {
        let mut state = engine.state.lock().await;
        state.items.push(first_seed);
        state.items.push(second_seed.clone());
        state.items.push(second_target.clone());
        for target in targets {
            state.items.push(target);
        }
    }
    let frame = preview(&engine, 2300).await;
    assert!(
        frame
            .items
            .iter()
            .any(|item| item.item_id == second_seed.id)
    );
    assert!(
        frame
            .items
            .iter()
            .all(|item| item.item_id != second_target.id)
    );
    assert_eq!(
        frame
            .selected
            .iter()
            .filter(|item| item.reason.contains("included as dependency"))
            .count(),
        8
    );
    assert_eq!(frame.approx_tokens, 2100);
}
