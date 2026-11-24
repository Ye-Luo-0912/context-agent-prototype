//! Reread attribution measures the exact successful final frame: one
//! revision's line 1 cannot prove line 2 was visible, nor can a preview or
//! an incomplete body prove consumption.

use agent_contracts::{
    ContextConsumptionAck, ContextEngine, ContextHints, ContextIngress, ContextQuery,
    FileBodyWindow, FsRereadClass, MaterializedContext, OperationId, TurnId,
};

use super::harness::{fs_read_window, open_focus};
use crate::engine::{SimpleContextConfig, SimpleContextEngine};

async fn read(engine: &SimpleContextEngine, id: &str, rev: &str, start: u32, end: u32) {
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            output: fs_read_window(
                id,
                "src/a.rs",
                &format!("{start:6} | exact body {id}"),
                rev,
                Some((start, end)),
            ),
            scope_id: None,
        })
        .await
        .unwrap();
}

async fn preview(engine: &SimpleContextEngine, hints: ContextHints) -> MaterializedContext {
    engine
        .materialize(ContextQuery {
            current_input: "inspect src/a.rs".into(),
            budget_tokens: 10_000,
            hints,
        })
        .await
        .unwrap()
}

async fn ack(
    engine: &SimpleContextEngine,
    frame: &MaterializedContext,
    windows: Vec<FileBodyWindow>,
) {
    engine
        .acknowledge_consumption(ContextConsumptionAck {
            turn_id: TurnId::new(),
            operation_id: OperationId::new(),
            model_round: 1,
            materialization_id: frame.materialization_id,
            item_ids: frame.items.iter().map(|item| item.item_id).collect(),
            external_item_ids: frame.external.iter().map(|entry| entry.item_id).collect(),
            foreground_item_ids: frame.foreground.iter().map(|item| item.item_id).collect(),
            file_body_windows: windows,
        })
        .await
        .unwrap();
}

fn window(start: u32, end: u32, complete: bool) -> FileBodyWindow {
    FileBodyWindow {
        path: "src/a.rs".into(),
        revision: Some("rev-a".into()),
        start_line: Some(start),
        end_line: Some(end),
        covers_file: false,
        complete,
    }
}

#[tokio::test]
async fn acknowledged_interval_never_exposes_disjoint_lines_or_another_revision() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "inspect src/a.rs").await;
    read(&engine, "one", "rev-a", 1, 1).await;
    let frame = preview(&engine, ContextHints::default()).await;
    assert_eq!(
        engine
            .fs_read_residency_for("src/a.rs", Some("rev-a"), Some((1, 1)))
            .await
            .unwrap(),
        FsRereadClass::ResidentUnselected,
        "preview selection is not consumption"
    );
    ack(&engine, &frame, vec![]).await;
    assert_eq!(
        engine
            .fs_read_residency_for("src/a.rs", Some("rev-a"), Some((1, 1)))
            .await
            .unwrap(),
        FsRereadClass::PreviouslySelected
    );
    assert_eq!(
        engine
            .fs_read_residency_for("src/a.rs", Some("rev-a"), Some((2, 2)))
            .await
            .unwrap(),
        FsRereadClass::FirstRead,
        "same path and revision are insufficient for a new interval"
    );
    assert_eq!(
        engine
            .fs_read_residency_for("src/a.rs", Some("rev-b"), Some((1, 1)))
            .await
            .unwrap(),
        FsRereadClass::FirstRead
    );
    assert_ne!(
        engine
            .fs_read_residency_for("src/a.rs", None, Some((1, 1)))
            .await
            .unwrap(),
        FsRereadClass::PreviouslySelected
    );
    assert_ne!(
        engine
            .fs_read_residency_for("src/a.rs", Some("rev-a"), None)
            .await
            .unwrap(),
        FsRereadClass::PreviouslySelected
    );
    read(&engine, "two", "rev-a", 2, 2).await;
    let state = engine.state.lock().await;
    assert_eq!(state.reread_first_read, 2);
    assert_eq!(state.reread_previously_selected, 0);
}

#[tokio::test]
async fn contiguous_acknowledged_windows_cover_union_but_never_a_gap() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "inspect src/a.rs").await;
    read(&engine, "first", "rev-a", 1, 5).await;
    read(&engine, "second", "rev-a", 6, 10).await;
    let frame = preview(&engine, ContextHints::default()).await;
    ack(&engine, &frame, vec![]).await;
    assert_eq!(
        engine
            .fs_read_residency_for("src/a.rs", Some("rev-a"), Some((1, 10)))
            .await
            .unwrap(),
        FsRereadClass::PreviouslySelected
    );
    assert_ne!(
        engine
            .fs_read_residency_for("src/a.rs", Some("rev-a"), Some((1, 11)))
            .await
            .unwrap(),
        FsRereadClass::PreviouslySelected
    );
    let checkpoint = engine.checkpoint().await.unwrap();
    let restored = SimpleContextEngine::new(SimpleContextConfig::default());
    restored.restore(checkpoint).await.unwrap();
    assert_eq!(
        restored
            .fs_read_residency_for("src/a.rs", Some("rev-a"), Some((1, 10)))
            .await
            .unwrap(),
        FsRereadClass::PreviouslySelected
    );
}

#[tokio::test]
async fn protocol_descriptor_keeps_dedup_but_needs_final_window_ack_for_body_proof() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "inspect src/a.rs").await;
    read(&engine, "body", "rev-a", 1, 20).await;
    let hints = ContextHints {
        visible_body_windows: vec![window(1, 20, true)],
        ..Default::default()
    };
    let frame = preview(&engine, hints.clone()).await;
    let descriptor = frame
        .items
        .iter()
        .find(|item| item.source.as_deref() == Some("tool:fs.read"))
        .unwrap();
    assert_eq!(
        descriptor.content, "src/a.rs@rev-a",
        "interval-aware protocol dedup stays enabled"
    );
    ack(&engine, &frame, vec![]).await;
    assert_eq!(
        engine
            .fs_read_residency_for("src/a.rs", Some("rev-a"), Some((1, 20)))
            .await
            .unwrap(),
        FsRereadClass::SelectedDescriptor
    );
    let frame = preview(&engine, hints).await;
    ack(&engine, &frame, vec![window(1, 20, true)]).await;
    assert_eq!(
        engine
            .fs_read_residency_for("src/a.rs", Some("rev-a"), Some((1, 20)))
            .await
            .unwrap(),
        FsRereadClass::PreviouslySelected
    );
    assert_eq!(
        engine
            .fs_read_residency_for("src/a.rs", Some("rev-a"), Some((21, 21)))
            .await
            .unwrap(),
        FsRereadClass::FirstRead
    );
}

#[tokio::test]
async fn broker_and_engine_clipping_never_upgrade_declared_interval_to_exposure() {
    for broker_clip in [false, true] {
        let engine = SimpleContextEngine::new(SimpleContextConfig {
            max_item_chars: if broker_clip { 16_000 } else { 32 },
            ..Default::default()
        });
        open_focus(&engine, "inspect src/a.rs").await;
        let mut output = fs_read_window(
            "partial",
            "src/a.rs",
            &"x".repeat(300),
            "rev-a",
            Some((1, 20)),
        );
        if broker_clip {
            output.metadata["window_truncated"] = serde_json::json!(true);
        }
        engine
            .ingest(ContextIngress::ToolObservation {
                facts: None,
                output,
                scope_id: None,
            })
            .await
            .unwrap();
        let frame = preview(&engine, ContextHints::default()).await;
        assert!(
            frame
                .items
                .iter()
                .any(|item| item.source.as_deref() == Some("tool:fs.read") && item.partial_body)
        );
        ack(&engine, &frame, vec![]).await;
        assert_ne!(
            engine
                .fs_read_residency_for("src/a.rs", Some("rev-a"), Some((1, 20)))
                .await
                .unwrap(),
            FsRereadClass::PreviouslySelected
        );
    }
}

#[tokio::test]
async fn failed_reads_do_not_increment_successful_exposure_metrics() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "inspect src/a.rs").await;
    let mut output = fs_read_window(
        "failed",
        "src/a.rs",
        "failed to read",
        "rev-a",
        Some((1, 20)),
    );
    output.ok = false;
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            output,
            scope_id: None,
        })
        .await
        .unwrap();
    let frame = preview(&engine, ContextHints::default()).await;
    ack(&engine, &frame, vec![]).await;
    let diagnostics = engine.diagnostics().await.unwrap();
    assert_eq!(diagnostics.reread_first_read, 0);
    assert_eq!(diagnostics.reread_previously_selected, 0);
    assert_ne!(
        engine
            .fs_read_residency_for("src/a.rs", Some("rev-a"), Some((1, 20)))
            .await
            .unwrap(),
        FsRereadClass::PreviouslySelected
    );
}

#[tokio::test]
async fn switching_task_clears_final_exposure_without_deleting_historical_owners() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    let first_task = open_focus(&engine, "inspect src/a.rs").await;
    read(&engine, "task-one-body", "rev-a", 1, 20).await;
    let frame = preview(&engine, ContextHints::default()).await;
    ack(&engine, &frame, vec![]).await;
    let count = engine.diagnostics().await.unwrap().total_items;
    assert_eq!(
        engine
            .fs_read_residency_for("src/a.rs", Some("rev-a"), Some((1, 20)))
            .await
            .unwrap(),
        FsRereadClass::PreviouslySelected
    );
    let second_task = open_focus(&engine, "an independent task").await;
    assert_ne!(first_task, second_task);
    assert_ne!(
        engine
            .fs_read_residency_for("src/a.rs", Some("rev-a"), Some((1, 20)))
            .await
            .unwrap(),
        FsRereadClass::PreviouslySelected
    );
    assert_eq!(
        engine.diagnostics().await.unwrap().total_items,
        count,
        "changing exposure is not information deletion"
    );
}

#[tokio::test]
async fn lossy_raw_path_cannot_promote_body_coverage_or_supersede_another_file() {
    for (first_path, raw_path) in [
        ("src/a.rs".to_owned(), "src/a.rs ".to_owned()),
        (
            format!("{}left/a.rs", "segment/".repeat(32)),
            format!("{}right/a.rs", "segment/".repeat(32)),
        ),
    ] {
        let engine = SimpleContextEngine::new(SimpleContextConfig::default());
        open_focus(&engine, "inspect files").await;
        assert_ne!(first_path, raw_path);
        assert_eq!(
            agent_contracts::normalize_resource_path(&first_path),
            agent_contracts::normalize_resource_path(&raw_path),
            "fixture names must expose a lossy identity collision"
        );
        let old = fs_read_window(
            "safe-first",
            &first_path,
            "     1 | SAFE_SOURCE",
            "rev-a",
            Some((1, 1)),
        );
        engine
            .ingest(ContextIngress::ToolObservation {
                facts: None,
                output: old,
                scope_id: None,
            })
            .await
            .unwrap();
        let old_id = engine
            .inspect(20)
            .await
            .unwrap()
            .into_iter()
            .find(|item| item.source.as_deref() == Some("tool:fs.read"))
            .unwrap()
            .id;
        let unsafe_read = fs_read_window(
            "unsafe-second",
            &raw_path,
            "     1 | SAFE_SOURCE",
            "rev-a",
            Some((1, 1)),
        );
        engine
            .ingest(ContextIngress::ToolObservation {
                facts: None,
                output: unsafe_read,
                scope_id: None,
            })
            .await
            .unwrap();
        let frame = preview(&engine, ContextHints::default()).await;
        assert!(
            frame
                .items
                .iter()
                .any(|item| item.source.as_deref() == Some("tool:fs.read") && item.partial_body),
            "an output with a lossy identity must stay explicitly unproven: {raw_path:?}"
        );
        ack(&engine, &frame, vec![]).await;
        assert_eq!(
            engine
                .fs_read_residency_for(&raw_path, Some("rev-a"), Some((1, 1)))
                .await
                .unwrap(),
            FsRereadClass::FirstRead,
            "raw unsafe identities remain unmeasured, even if a safe alias was selected"
        );
        engine
            .maintain(agent_contracts::ContextMaintenanceTrigger::AfterModel)
            .await
            .unwrap();
        let snapshot = engine.checkpoint().await.unwrap();
        let old_row = snapshot["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == old_id.to_string())
            .unwrap();
        assert_eq!(
            old_row["semantic"],
            serde_json::json!("Live"),
            "a lossy identity is never supersession proof for a different file"
        );
    }
}

#[tokio::test]
async fn required_inexact_source_stays_unproven_body_even_when_safe_alias_is_protocol_visible() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "inspect files").await;
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            scope_id: None,
            output: fs_read_window(
                "ambiguous-source",
                "src/a.rs ",
                "     1 | RETAINED_UNSAFE_SOURCE_BODY",
                "rev-a",
                Some((1, 1)),
            ),
        })
        .await
        .unwrap();
    let id = engine
        .inspect(20)
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.source.as_deref() == Some("tool:fs.read"))
        .unwrap()
        .id;
    let frame = preview(
        &engine,
        ContextHints {
            visible_body_windows: vec![window(1, 1, true)],
            anchor_roots: vec![agent_contracts::AnchorRootClaim {
                item_ref: id.to_string(),
                strength: agent_contracts::AnchorRootStrength::PromptRequired,
                source_field_id: "evidence_refs".into(),
                anchor_revision: 1,
                reason: agent_contracts::RootReason::CompletionEvidence,
            }],
            ..Default::default()
        },
    )
    .await;
    let exposure = frame.items.iter().find(|item| item.item_id == id).unwrap();
    assert!(
        exposure.partial_body,
        "inexact source is not an identity-only descriptor or complete revision proof"
    );
    assert!(
        exposure.content.contains("RETAINED_UNSAFE_SOURCE_BODY"),
        "body must not be elided behind the wrong source's protocol identity"
    );
    assert_eq!(
        frame.items.iter().filter(|item| item.item_id == id).count(),
        1
    );
    assert!(
        frame.required_item_ids.contains(&id),
        "the stored evidence remains available to the explicit requirement"
    );
    ack(&engine, &frame, vec![]).await;
    assert_eq!(
        engine
            .fs_read_residency_for("src/a.rs ", Some("rev-a"), Some((1, 1)))
            .await
            .unwrap(),
        FsRereadClass::FirstRead
    );
}
