//! Bounded materialization probes must advance past a stable nonmatching
//! prefix without treating a prior preview as proof of current absence.
use std::sync::{Arc, atomic::Ordering};

use agent_contracts::{
    AnchorRootClaim, AnchorRootStrength, ContextEngine, ContextHints, ContextItemId, ContextKind,
    ContextMaterializationMissReason, ContextQuery, ContextResidency, ContextRetention,
    ContextScope, ResourceKey, RootReason,
};

use crate::engine::{IoBoundaryPause, SimpleContextConfig, SimpleContextEngine};

use super::harness::open_focus;

fn required_query(key: &str) -> ContextQuery {
    ContextQuery {
        current_input: "continue the task".into(),
        budget_tokens: 4_096,
        hints: ContextHints {
            anchor_roots: vec![AnchorRootClaim {
                item_ref: key.into(),
                strength: AnchorRootStrength::PromptRequired,
                source_field_id: "working_refs".into(),
                anchor_revision: 1,
                reason: RootReason::HardConstraint,
            }],
            ..ContextHints::default()
        },
    }
}

fn foreground_query(path: &str) -> ContextQuery {
    ContextQuery {
        current_input: "continue the task".into(),
        budget_tokens: 4_096,
        hints: ContextHints {
            foreground_resources: vec![ResourceKey {
                path: path.into(),
                revision: None,
            }],
            ..ContextHints::default()
        },
    }
}

async fn fixture(
    extra_keys: &[&str],
) -> (
    tempfile::TempDir,
    SimpleContextEngine,
    Vec<ContextItemId>,
    serde_json::Value,
) {
    let dir = tempfile::tempdir().unwrap();
    let config = SimpleContextConfig {
        context_store_dir: Some(dir.path().into()),
        gc_buffer_capacity: 0,
        external_checkpoint_inline_target: 0,
        external_restore_card_batch: 1,
        external_hydrate_max_items: 1,
        external_checkpoint_io_budget_ms: 60_000,
        ..SimpleContextConfig::default()
    };
    let writer = SimpleContextEngine::new(config.clone());
    open_focus(&writer, "cold materialization progress").await;
    let mut ids = Vec::new();
    for key in ["restored-filler", "unrelated-prefix"]
        .into_iter()
        .chain(extra_keys.iter().copied())
    {
        let id = {
            let mut state = writer.state.lock().await;
            let is_file = key.ends_with(".rs");
            let mut item = crate::item::make_item(
                &state,
                &writer.config,
                format!("{key}\nbody for {key}"),
                if is_file {
                    ContextKind::ToolObservation
                } else {
                    ContextKind::Note
                },
                ContextScope::Task,
                ContextRetention::Working,
                0.5,
                is_file.then(|| "tool:fs.read".into()),
            );
            item.scope_id = None;
            item.residency = ContextResidency::Warm;
            item.evicted_at_tick = Some(0);
            item.entities = vec![key.into()];
            if is_file {
                item.file_path = Some(key.into());
            }
            let id = item.id;
            state.eviction_buffer.push(item);
            id
        };
        writer.gc().await.unwrap();
        writer
            .state
            .lock()
            .await
            .external
            .get_mut(id)
            .unwrap()
            .residency = ContextResidency::External;
        ids.push(id);
    }
    let checkpoint = writer.checkpoint().await.unwrap();
    let engine = SimpleContextEngine::new(config);
    engine.restore(checkpoint.clone()).await.unwrap();
    assert_eq!(
        engine.state.lock().await.pending_external_cards.len(),
        ids.len() - 1
    );
    (dir, engine, ids, checkpoint)
}

#[tokio::test]
async fn repeated_required_path_or_entity_queries_reach_the_cold_tail() {
    for key in ["src/target.rs", "target-entity"] {
        let (_dir, engine, ids, _) = fixture(&[key]).await;
        let first = engine.materialize(required_query(key)).await.unwrap();
        assert!(!first.items.iter().any(|item| item.item_id == ids[2]));
        assert_eq!(
            first.required_misses.as_slice()[0].reason,
            ContextMaterializationMissReason::UnreadColdPage
        );
        let next = engine.materialize(required_query(key)).await.unwrap();
        assert!(next.items.iter().any(|item| item.item_id == ids[2]));
        assert_eq!(next.required_misses.total(), 0);
    }
}

#[tokio::test]
async fn repeated_foreground_query_reaches_the_cold_tail() {
    let (_dir, engine, ids, _) = fixture(&["src/target.rs"]).await;
    let first = engine
        .materialize(foreground_query("src/target.rs"))
        .await
        .unwrap();
    assert!(first.foreground.is_empty());
    assert_eq!(
        first.optional_misses.as_slice()[0].reason,
        ContextMaterializationMissReason::UnreadColdPage
    );
    let next = engine
        .materialize(foreground_query("src/target.rs"))
        .await
        .unwrap();
    assert!(next.foreground.iter().any(|item| item.item_id == ids[2]));
    assert_eq!(next.optional_misses.total(), 0);
}

#[tokio::test]
async fn alternating_queries_keep_independent_progress() {
    let (_dir, engine, ids, _) = fixture(&["target-alpha", "target-beta"]).await;
    for key in ["target-alpha", "target-beta"] {
        let frame = engine.materialize(required_query(key)).await.unwrap();
        assert_eq!(
            frame.required_misses.as_slice()[0].reason,
            ContextMaterializationMissReason::UnreadColdPage
        );
    }
    let alpha = engine
        .materialize(required_query("target-alpha"))
        .await
        .unwrap();
    assert!(alpha.items.iter().any(|item| item.item_id == ids[2]));
    // Alpha's install removed beta's saved next locator. Its bounded walk
    // safely restarts once against the changed directory, then advances.
    let mut beta_found = false;
    for _ in 0..2 {
        let beta = engine
            .materialize(required_query("target-beta"))
            .await
            .unwrap();
        beta_found |= beta.items.iter().any(|item| item.item_id == ids[3]);
    }
    assert!(beta_found);
    assert_eq!(engine.required_cold_cursor_count(), 2);
}

#[tokio::test]
async fn equivalent_reordered_query_sets_share_one_cursor() {
    let (_dir, engine, ids, _) = fixture(&["target-entity"]).await;
    let mut first_query = required_query("target-entity");
    let mut missing = first_query.hints.anchor_roots[0].clone();
    missing.item_ref = "missing-entity".into();
    first_query.hints.anchor_roots.push(missing);
    let first = engine.materialize(first_query.clone()).await.unwrap();
    assert!(!first.items.iter().any(|item| item.item_id == ids[2]));
    first_query.hints.anchor_roots.reverse();
    let next = engine.materialize(first_query).await.unwrap();
    assert!(next.items.iter().any(|item| item.item_id == ids[2]));
    assert_eq!(engine.required_cold_cursor_count(), 1);
}

#[tokio::test]
async fn missing_queries_never_accumulate_false_absence_and_cursor_count_is_bounded() {
    let (_dir, engine, _, _) = fixture(&["target-entity"]).await;
    for index in 0..20 {
        let frame = engine
            .materialize(required_query(&format!("missing-{index}")))
            .await
            .unwrap();
        assert_eq!(
            frame.required_misses.as_slice()[0].reason,
            ContextMaterializationMissReason::UnreadColdPage
        );
        assert!(engine.required_cold_cursor_count() <= 8);
    }
    for _ in 0..6 {
        let frame = engine
            .materialize(required_query("missing-19"))
            .await
            .unwrap();
        assert_eq!(
            frame.required_misses.as_slice()[0].reason,
            ContextMaterializationMissReason::UnreadColdPage
        );
    }
    assert_eq!(engine.required_cold_cursor_count(), 8);
}

#[tokio::test]
async fn a_transient_prefix_failure_does_not_starve_later_evidence_or_drop_its_owner() {
    let (_dir, engine, ids, _) = fixture(&["target-entity"]).await;
    engine.card_read_failure_bomb.store(1, Ordering::Relaxed);
    let first = engine
        .materialize(required_query("target-entity"))
        .await
        .unwrap();
    assert_eq!(
        first.required_misses.as_slice()[0].reason,
        ContextMaterializationMissReason::UnreadColdPage
    );
    assert!(
        engine
            .state
            .lock()
            .await
            .pending_external_cards
            .iter()
            .any(|row| row.0 == ids[1])
    );
    let next = engine
        .materialize(required_query("target-entity"))
        .await
        .unwrap();
    assert!(next.items.iter().any(|item| item.item_id == ids[2]));
}

#[tokio::test]
async fn cancellation_advances_scheduling_only_and_restore_clears_progress() {
    let (_dir, engine, ids, checkpoint) = fixture(&["target-entity"]).await;
    let engine = Arc::new(engine);
    let pause = IoBoundaryPause {
        planned: Arc::new(tokio::sync::Notify::new()),
        release: Arc::new(tokio::sync::Notify::new()),
    };
    *engine.card_read_pause.lock().unwrap() = Some((pause.clone(), 0));
    let pending_engine = engine.clone();
    let task = tokio::spawn(async move {
        pending_engine
            .materialize(required_query("target-entity"))
            .await
    });
    pause.planned.notified().await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    *engine.card_read_pause.lock().unwrap() = None;
    assert_eq!(engine.state.lock().await.pending_external_cards.len(), 2);
    let next = engine
        .materialize(required_query("target-entity"))
        .await
        .unwrap();
    assert!(next.items.iter().any(|item| item.item_id == ids[2]));
    assert_eq!(engine.required_cold_cursor_count(), 1);
    assert!(engine.restore(serde_json::Value::Null).await.is_err());
    assert_eq!(
        engine.required_cold_cursor_count(),
        1,
        "rejected restore preserves the live cursor"
    );
    engine.restore(checkpoint).await.unwrap();
    assert_eq!(engine.required_cold_cursor_count(), 0);
    let first_again = engine
        .materialize(required_query("target-entity"))
        .await
        .unwrap();
    assert_eq!(
        first_again.required_misses.as_slice()[0].reason,
        ContextMaterializationMissReason::UnreadColdPage
    );
}

#[tokio::test]
async fn a_changed_card_version_invalidates_its_cursor_locator_safely() {
    let (dir, engine, ids, _) = fixture(&["target-entity"]).await;
    engine
        .materialize(required_query("target-entity"))
        .await
        .unwrap();
    let old = engine
        .state
        .lock()
        .await
        .pending_external_cards
        .iter()
        .find(|row| row.0 == ids[2])
        .unwrap()
        .clone();
    let old_path = crate::store::external_card_path(dir.path(), old.0, &old.1);
    let crate::store::ExternalCardRead::Found(mut entry) =
        crate::store::read_external_card_checked_async(&old_path, old.0, Some(&old.1)).await
    else {
        panic!("fixture card must read")
    };
    entry.context_ref.summary = "new descriptor version".into();
    let bytes = crate::store::external_card_bytes(&entry);
    let hash = crate::store::checksum_hex(&bytes)[..12].to_owned();
    let path = crate::store::external_card_path(dir.path(), old.0, &hash);
    crate::store::write_external_card_async(dir.path(), &path, &bytes)
        .await
        .unwrap();
    engine
        .state
        .lock()
        .await
        .pending_external_cards
        .iter_mut()
        .find(|row| row.0 == ids[2])
        .unwrap()
        .1 = hash;
    let restarted = engine
        .materialize(required_query("target-entity"))
        .await
        .unwrap();
    assert_eq!(
        restarted.required_misses.as_slice()[0].reason,
        ContextMaterializationMissReason::UnreadColdPage
    );
    let next = engine
        .materialize(required_query("target-entity"))
        .await
        .unwrap();
    assert!(next.items.iter().any(|item| item.item_id == ids[2]));
}
