//! Bounded external-ref candidate collection must start from recent history.
//! These checks retain the existing 32-row/512-token policy; they do not
//! require globally optimal ranking over every historical entry.

use agent_contracts::{
    ContextEngine, ContextHints, ContextIngress, ContextItemId, ContextKind, ContextQuery,
    ContextRef, ContextResidency, ContextRetention, ContextScope, CoreLabel, Label,
    MaterializedContext,
};

use crate::engine::{SimpleContextConfig, SimpleContextEngine};

const HOT_PATH: &str = "CacheStore.rs";

async fn seed_external_refs(
    engine: &SimpleContextEngine,
    count: usize,
    file_bodies: bool,
    newest_open_loop: bool,
) -> Vec<ContextItemId> {
    let mut state = engine.state.lock().await;
    let mut ids = Vec::new();
    for index in 0..count {
        let kind = if file_bodies {
            ContextKind::ToolObservation
        } else {
            ContextKind::Note
        };
        let mut item = crate::item::make_item(
            &state,
            &engine.config,
            format!("historical fact {index}"),
            kind,
            ContextScope::Session,
            ContextRetention::Working,
            0.5,
            None,
        );
        item.scope_id = None;
        item.entities = vec![HOT_PATH.into()];
        item.created_tick = index as u64 + 1;
        item.last_access_tick = index as u64 + 1;
        if file_bodies {
            item.file_path = Some(HOT_PATH.into());
            item.file_revision = Some(format!("revision-{index}"));
        }
        if newest_open_loop && index + 1 == count {
            item.tags.push(Label::core(CoreLabel::OpenLoop));
        }
        let reference = crate::store::make_context_ref(&item);
        state.external.push(crate::store::to_external_entry(
            &item,
            reference,
            index as u64 + 1,
            0,
            None,
        ));
        ids.push(item.id);
    }
    ids
}

async fn materialize(engine: &SimpleContextEngine, hints: ContextHints) -> MaterializedContext {
    engine
        .materialize(ContextQuery {
            current_input: "continue".into(),
            budget_tokens: 4096,
            hints,
        })
        .await
        .unwrap()
}

fn assert_bounded_refs(frame: &MaterializedContext) {
    assert!(frame.external.len() <= agent_contracts::CONTEXT_MAP_VIEW_CAP);
    let tokens: usize = frame
        .external
        .iter()
        .map(|entry| {
            crate::item::approx_tokens(&entry.context_ref.uri)
                + crate::item::approx_tokens(&entry.context_ref.summary)
        })
        .sum();
    assert!(tokens <= 512, "external refs cost {tokens} tokens");
    assert!(frame.approx_tokens >= tokens);
}

#[tokio::test]
async fn saturated_hot_bucket_keeps_its_newest_ref_and_new_open_loop() {
    for newest_open_loop in [false, true] {
        let engine = SimpleContextEngine::new(SimpleContextConfig::default());
        let ids = seed_external_refs(&engine, 40, false, newest_open_loop).await;
        engine
            .ingest(ContextIngress::UserMessage {
                content: format!("check {HOT_PATH}"),
            })
            .await
            .unwrap();

        let frame = materialize(&engine, ContextHints::default()).await;
        let newest = frame
            .external
            .iter()
            .find(|entry| entry.item_id == ids[39])
            .expect("the oldest 32 matches must not hide the newest matching ref");
        if newest_open_loop {
            assert!(
                newest
                    .tags
                    .iter()
                    .any(|tag| tag.is_core(CoreLabel::OpenLoop))
            );
        }
        assert_bounded_refs(&frame);
    }
}

#[tokio::test]
async fn saturated_checked_path_bucket_keeps_the_latest_revision_descriptor() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    let ids = seed_external_refs(&engine, 40, true, false).await;
    let frame = materialize(
        &engine,
        ContextHints {
            checked_files: vec![format!("{HOT_PATH}@revision-39")],
            ..ContextHints::default()
        },
    )
    .await;

    let newest = frame
        .external
        .iter()
        .find(|entry| entry.item_id == ids[39])
        .expect("a saturated checked-path bucket must retain its latest descriptor");
    assert_eq!(newest.file_revision.as_deref(), Some("revision-39"));
    assert_eq!(
        newest.context_ref.summary,
        format!("{HOT_PATH}@revision-39")
    );
    assert!(frame.items.is_empty(), "descriptors do not admit bodies");
    assert_bounded_refs(&frame);
}

#[tokio::test]
async fn saturated_warm_bucket_keeps_the_newest_matching_ref() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    let newest_id = {
        let mut state = engine.state.lock().await;
        let mut newest_id = ContextItemId::new();
        for index in 0..40 {
            let mut item = crate::item::make_item(
                &state,
                &engine.config,
                format!("historical warm fact {index}"),
                ContextKind::Note,
                ContextScope::Session,
                ContextRetention::Working,
                0.5,
                None,
            );
            item.scope_id = None;
            item.entities = vec![HOT_PATH.into()];
            item.residency = ContextResidency::Warm;
            item.created_tick = index + 1;
            item.last_access_tick = index + 1;
            newest_id = item.id;
            state.eviction_buffer.push(item);
        }
        newest_id
    };
    engine
        .ingest(ContextIngress::UserMessage {
            content: format!("check {HOT_PATH}"),
        })
        .await
        .unwrap();
    let frame = materialize(&engine, ContextHints::default()).await;

    assert!(
        frame
            .external
            .iter()
            .any(|entry| entry.item_id == newest_id),
        "old Warm matches must not fill the candidate window before recent ones"
    );
    assert!(frame.items.is_empty(), "refs do not reactivate Warm bodies");
    assert_eq!(engine.state.lock().await.eviction_buffer.len(), 40);
    assert_bounded_refs(&frame);
}

#[tokio::test]
async fn newest_first_collection_keeps_the_existing_row_and_token_caps() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    let ids = seed_external_refs(&engine, 2000, false, false).await;
    engine
        .ingest(ContextIngress::UserMessage {
            content: format!("check {HOT_PATH}"),
        })
        .await
        .unwrap();
    let frame = materialize(&engine, ContextHints::default()).await;

    assert!(!frame.external.is_empty());
    assert!(
        frame
            .external
            .iter()
            .any(|entry| entry.item_id == ids[1999])
    );
    assert_eq!(engine.state.lock().await.external.len(), 2000);
    assert_bounded_refs(&frame);
}

#[tokio::test]
async fn an_oversized_first_ref_does_not_hide_a_later_ref_that_fits() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    let (large_id, small_id) = {
        let mut state = engine.state.lock().await;
        let mut ids = Vec::new();
        for (index, summary) in ["s".repeat(2100), "small reachable ref".into()]
            .into_iter()
            .enumerate()
        {
            let item = crate::item::make_item(
                &state,
                &engine.config,
                "stored note body".into(),
                ContextKind::Note,
                ContextScope::Session,
                ContextRetention::Working,
                0.5,
                None,
            );
            let reference = ContextRef {
                uri: format!("context://run/{}", item.id),
                item_id: item.id,
                kind: item.kind,
                scope: item.scope,
                summary,
                created_tick: 0,
            };
            // Restored metadata may retain a summary longer than current
            // producers emit. Ranking still puts the larger entry first.
            state.external.push(crate::store::to_external_entry(
                &item,
                reference,
                2 - index as u64,
                0,
                None,
            ));
            ids.push(item.id);
        }
        (ids[0], ids[1])
    };
    let frame = materialize(&engine, ContextHints::default()).await;

    assert_eq!(frame.external.len(), 1);
    assert_eq!(frame.external.as_slice()[0].item_id, small_id);
    assert!(frame.external.iter().all(|entry| entry.item_id != large_id));
    assert_bounded_refs(&frame);
}
