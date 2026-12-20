//! Consumption truth: the ack and miss ledger derive from the exact final
//! rendered frame. Runtime-trimmed bodies stop counting as previously
//! selected, foreground-only bodies the model consumed are attributed as
//! consumed on their next reread, and a clipped foreground body is an
//! explicit partial projection that cannot stand for the full revision.

use agent_contracts::{
    ContextConsumptionAck, ContextEngine, ContextHints, ContextIngress, ContextQuery, OperationId,
    ResourceKey, TurnId,
};

use crate::engine::{SimpleContextConfig, SimpleContextEngine};

use super::harness::*;

#[tokio::test]
async fn ack_trimmed_item_stops_being_previously_selected() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "fix files").await;
    engine
        .ingest(ContextIngress::UserMessage {
            content: "inspect src/a.rs".into(),
        })
        .await
        .unwrap();
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            output: fs_read_touching("1", "src/a.rs", "     1 | fn body() {}"),
            scope_id: None,
        })
        .await
        .unwrap();
    let snapshot = engine
        .materialize(ContextQuery {
            current_input: "inspect src/a.rs".into(),
            budget_tokens: 10_000,
            hints: ContextHints::default(),
        })
        .await
        .unwrap();
    assert!(
        snapshot
            .selected
            .iter()
            .any(|sel| sel.source.as_deref() == Some("tool:fs.read")),
        "the read must be selected before the trim"
    );
    {
        let state = engine.state.lock().await;
        assert!(
            !state.selected_body_paths.contains("src/a.rs"),
            "an unacknowledged preview must not mutate live exposure before ack"
        );
    }

    // The runtime trimmed the body out of the final request: the ack
    // confirms it was never rendered.
    engine
        .acknowledge_consumption(ContextConsumptionAck {
            file_body_windows: Vec::new(),
            turn_id: TurnId::new(),
            operation_id: OperationId::new(),
            model_round: 1,
            materialization_id: snapshot.materialization_id,
            item_ids: vec![],
            external_item_ids: vec![],
            foreground_item_ids: vec![],
        })
        .await
        .unwrap();
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            output: fs_read_touching("2", "src/a.rs", "     1 | fn body() {}"),
            scope_id: None,
        })
        .await
        .unwrap();
    let state = engine.state.lock().await;
    assert!(
        !state.selected_body_paths.contains("src/a.rs"),
        "the trimmed body no longer counts as selected"
    );
    assert_eq!(
        state.reread_previously_selected, 0,
        "a body that never reached the model is not previously-selected"
    );
    assert_eq!(
        state.reread_resident_unselected, 1,
        "it reads back as a resident body the model has not consumed"
    );
}

#[tokio::test]
async fn acked_foreground_body_reads_back_as_previously_selected() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "append notes").await;
    engine
        .ingest(ContextIngress::UserMessage {
            content: "append notes".into(),
        })
        .await
        .unwrap();
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            output: fs_read_touching("bg-body", "src/bg.md", "     1 | fn body() {}"),
            scope_id: None,
        })
        .await
        .unwrap();
    // Demote the body to warm so it is not picked up by scored selection:
    // only the foreground projection exposes it.
    {
        let mut state = engine.state.lock().await;
        let mut items = state.items.take_all();
        let Some(pos) = items
            .iter()
            .position(|item| item.file_path.as_deref() == Some("src/bg.md"))
        else {
            panic!("the read must be resident");
        };
        let item = items.remove(pos);
        state.items.replace_all(items);
        state.eviction_buffer.push(item);
    }
    let snapshot = engine
        .materialize(ContextQuery {
            current_input: "append notes".into(),
            budget_tokens: 10_000,
            hints: ContextHints {
                foreground_resources: vec![ResourceKey {
                    path: "src/bg.md".into(),
                    revision: None,
                }],
                ..ContextHints::default()
            },
        })
        .await
        .unwrap();
    assert_eq!(snapshot.foreground.len(), 1, "the warm body is projected");
    let foreground_id = snapshot.foreground[0].item_id;
    {
        let state = engine.state.lock().await;
        assert!(
            !state.selected_body_paths.contains("src/bg.md"),
            "a foreground-only body is not in the items-layer exposure"
        );
    }

    // The model consumed the foreground body; the ack carries only that id.
    engine
        .acknowledge_consumption(ContextConsumptionAck {
            file_body_windows: Vec::new(),
            turn_id: TurnId::new(),
            operation_id: OperationId::new(),
            model_round: 1,
            materialization_id: snapshot.materialization_id,
            item_ids: vec![],
            external_item_ids: vec![],
            foreground_item_ids: vec![foreground_id],
        })
        .await
        .unwrap();
    {
        let state = engine.state.lock().await;
        assert!(
            state.selected_body_paths.contains("src/bg.md"),
            "the acked foreground body enters the final-frame exposure"
        );
    }
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            output: fs_read_touching("bg-reread", "src/bg.md", "     1 | fn body() {}"),
            scope_id: None,
        })
        .await
        .unwrap();
    let state = engine.state.lock().await;
    assert_eq!(
        state.reread_previously_selected, 1,
        "a body the model consumed reads back as previously-selected"
    );
}

#[tokio::test]
async fn clipped_foreground_is_an_explicit_partial_body() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "append notes").await;
    {
        let mut state = engine.state.lock().await;
        let mut body = crate::item::make_item(
            &state,
            &engine.config,
            "x".repeat(12_000),
            agent_contracts::ContextKind::ToolObservation,
            agent_contracts::ContextScope::Session,
            agent_contracts::ContextRetention::Working,
            0.5,
            Some("tool:fs.read".into()),
        );
        body.scope_id = None;
        body.file_path = Some("src/scratch.md".into());
        state.items.push(body);
    }
    let materialized = engine
        .materialize(ContextQuery {
            current_input: "Append to src/scratch.md".into(),
            budget_tokens: 1024,
            hints: ContextHints {
                foreground_resources: vec![ResourceKey {
                    path: "src/scratch.md".into(),
                    revision: None,
                }],
                ..ContextHints::default()
            },
        })
        .await
        .unwrap();
    assert_eq!(materialized.foreground.len(), 1);
    let body = &materialized.foreground[0];
    assert!(
        body.partial_body,
        "a clipped foreground body must be marked partial"
    );
    assert!(
        body.content.len() == 4096,
        "the projected body is a prefix, not the full revision"
    );
    assert_eq!(
        body.file_path.as_deref(),
        Some("src/scratch.md"),
        "partial bodies keep their identity for display"
    );
}

/// RANGE-PARTIAL: a selected body the engine clipped at ingest is an
/// explicit partial too — the selected path embeds the stored body verbatim,
/// so the exposure must not claim full-revision coverage for it.
#[tokio::test]
async fn ingest_clipped_selected_body_is_an_explicit_partial_body() {
    let engine = SimpleContextEngine::new(SimpleContextConfig {
        max_item_chars: 64,
        ..SimpleContextConfig::default()
    });
    open_focus(&engine, "append notes").await;
    {
        let mut state = engine.state.lock().await;
        let mut note = crate::item::make_item(
            &state,
            &engine.config,
            format!("long decision record {}", "detail ".repeat(40)),
            agent_contracts::ContextKind::Note,
            agent_contracts::ContextScope::Session,
            agent_contracts::ContextRetention::Working,
            0.9,
            Some("derived".into()),
        );
        note.scope_id = None;
        assert!(
            crate::item::content_was_clipped(&note.content),
            "the stored body must be an ingest-time partial for this regression"
        );
        state.items.push(note);
    }
    let materialized = engine
        .materialize(ContextQuery {
            current_input: "continue".into(),
            budget_tokens: 10_000,
            hints: ContextHints::default(),
        })
        .await
        .unwrap();
    let exposure = materialized
        .items
        .iter()
        .find(|item| crate::item::content_was_clipped(&item.content))
        .expect("the clipped note is selected into the frame");
    assert!(
        exposure.partial_body,
        "an ingest-clipped selected body must be marked partial"
    );
}

#[tokio::test]
async fn unacknowledged_and_failed_previews_preserve_last_acked_exposure() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "inspect src/a.rs").await;
    engine
        .ingest(ContextIngress::UserMessage {
            content: "inspect src/a.rs".into(),
        })
        .await
        .unwrap();
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            output: fs_read_touching("1", "src/a.rs", "     1 | fn a() {}"),
            scope_id: None,
        })
        .await
        .unwrap();
    let acked_snapshot = engine
        .materialize(ContextQuery {
            current_input: "inspect src/a.rs".into(),
            budget_tokens: 10_000,
            hints: ContextHints::default(),
        })
        .await
        .unwrap();
    acknowledge_all(&engine, &acked_snapshot).await;
    assert_eq!(
        engine.fs_read_residency("src/a.rs").await.unwrap(),
        agent_contracts::FsRereadClass::PreviouslySelected
    );

    // Ingest a second file and run an unacknowledged preview (e.g. repack,
    // cancelled round, or side-lane preview). Live exposure must stay on the
    // last acknowledged frame until ack commits the new one.
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            output: fs_read_touching("2", "src/b.rs", "     1 | fn b() {}"),
            scope_id: None,
        })
        .await
        .unwrap();
    let preview = engine
        .materialize(ContextQuery {
            current_input: "inspect src/b.rs".into(),
            budget_tokens: 10_000,
            hints: ContextHints::default(),
        })
        .await
        .unwrap();
    assert!(
        preview
            .items
            .iter()
            .any(|item| item.file_path.as_deref() == Some("src/b.rs"))
    );
    {
        let state = engine.state.lock().await;
        assert!(state.selected_body_paths.contains("src/a.rs"));
        assert!(!state.selected_body_paths.contains("src/b.rs"));
    }
    assert_eq!(
        engine.fs_read_residency("src/a.rs").await.unwrap(),
        agent_contracts::FsRereadClass::PreviouslySelected
    );
    assert_eq!(
        engine.fs_read_residency("src/b.rs").await.unwrap(),
        agent_contracts::FsRereadClass::ResidentUnselected
    );

    // A rejected preview (zero budget failing budget validation) must also
    // leave the last acknowledged exposure untouched.
    let failed = engine
        .materialize(ContextQuery {
            current_input: "inspect src/b.rs".into(),
            budget_tokens: 0,
            hints: ContextHints {
                foreground_resources: vec![ResourceKey {
                    path: "src/b.rs".into(),
                    revision: None,
                }],
                ..ContextHints::default()
            },
        })
        .await;
    if failed.is_err() {
        let state = engine.state.lock().await;
        assert!(state.selected_body_paths.contains("src/a.rs"));
        assert!(!state.selected_body_paths.contains("src/b.rs"));
    }

    // Switching focus to an independent task clears legacy path exposure too.
    open_focus(&engine, "unrelated task").await;
    {
        let state = engine.state.lock().await;
        assert!(state.selected_body_paths.is_empty());
        assert!(state.selected_descriptor_paths.is_empty());
        assert!(state.external_descriptor_paths.is_empty());
    }
}

#[tokio::test]
async fn trimmed_descriptors_do_not_remain_exposed_after_ack() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "inspect src/a.rs").await;
    engine
        .ingest(ContextIngress::UserMessage {
            content: "inspect src/a.rs".into(),
        })
        .await
        .unwrap();
    let mut read = fs_read_touching("1", "src/a.rs", "     1 | fn a() {}");
    read.metadata["revision"] = serde_json::json!("rev-a");
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            output: read,
            scope_id: None,
        })
        .await
        .unwrap();
    let snapshot = engine
        .materialize(ContextQuery {
            current_input: "inspect src/a.rs".into(),
            budget_tokens: 10_000,
            hints: ContextHints {
                visible_body_windows: vec![agent_contracts::FileBodyWindow {
                    path: "src/a.rs".into(),
                    revision: Some("rev-a".into()),
                    start_line: None,
                    end_line: None,
                    covers_file: true,
                    complete: true,
                }],
                ..ContextHints::default()
            },
        })
        .await
        .unwrap();
    {
        let state = engine.state.lock().await;
        assert!(
            state.selected_descriptor_paths.is_empty(),
            "preview must not populate selected_descriptor_paths before ack"
        );
    }
    engine
        .acknowledge_consumption(ContextConsumptionAck {
            file_body_windows: Vec::new(),
            turn_id: TurnId::new(),
            operation_id: OperationId::new(),
            model_round: 1,
            materialization_id: snapshot.materialization_id,
            item_ids: vec![],
            external_item_ids: vec![],
            foreground_item_ids: vec![],
        })
        .await
        .unwrap();
    let state = engine.state.lock().await;
    assert!(
        state.selected_descriptor_paths.is_empty(),
        "trimmed descriptors must not linger in selected_descriptor_paths"
    );
    assert!(
        state.external_descriptor_paths.is_empty(),
        "trimmed external descriptors must not linger in external_descriptor_paths"
    );
}
