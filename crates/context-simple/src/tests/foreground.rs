use agent_contracts::{
    ContextConsumptionAck, ContextEngine, ContextHints, ContextIngress, ContextKind, ContextQuery,
    ContextRetention, ContextScope, MAX_FOREGROUND_RESOURCES, OperationId, ResourceKey, ToolOutput,
    TurnId, tokens,
};
use std::sync::Arc;
use tokio::sync::Notify;

use crate::engine::{IoBoundaryPause, SimpleContextConfig, SimpleContextEngine};

use super::harness::*;

fn fs_read(call_id: &str, path: &str) -> ToolOutput {
    ToolOutput {
        call_id: call_id.into(),
        tool_name: "fs.read".into(),
        ok: true,
        summary: "read".into(),
        model_content: "     1 | fn body() {}".into(),
        artifact_ref: None,
        metadata: serde_json::json!({"path": path}),
    }
}

#[tokio::test]
async fn review_foreground_cannot_displace_pinned_or_duplicate_selected_bodies() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "inspect a file").await;
    engine
        .ingest(ContextIngress::UserMessage {
            content: "read src/a.rs".into(),
        })
        .await
        .unwrap();
    let mut output = fs_read("review", "src/a.rs");
    output.model_content = "a".repeat(4000);
    output.metadata = serde_json::json!({"path":"src/a.rs","revision":"rev-1","start_line":1,"end_line":1,"covers_file":true});
    engine
        .ingest(ContextIngress::ToolObservation {
            output,
            scope_id: None,
            facts: None,
        })
        .await
        .unwrap();
    engine
        .ingest(ContextIngress::Pin {
            content: "IMPORTANT_CONSTRAINT".into(),
            kind: ContextKind::Note,
        })
        .await
        .unwrap();
    for budget_tokens in [32, 10_000] {
        let preview = engine
            .materialize(ContextQuery {
                current_input: "inspect src/a.rs".into(),
                budget_tokens,
                hints: ContextHints {
                    foreground_resources: vec![ResourceKey {
                        path: "src/a.rs".into(),
                        revision: Some("rev-1".into()),
                    }],
                    ..Default::default()
                },
            })
            .await
            .unwrap();
        assert!(
            preview
                .items
                .iter()
                .any(|item| item.content.contains("IMPORTANT_CONSTRAINT"))
        );
        assert!(preview.required_misses.is_empty());
        let tokens: usize = preview
            .items
            .iter()
            .chain(preview.foreground.iter())
            .map(|item| tokens::approx_tokens(&item.content))
            .sum();
        assert!(
            tokens <= budget_tokens,
            "optional foreground exceeded the complete preview budget: {tokens}>{budget_tokens}"
        );
        let body_count = preview
            .items
            .iter()
            .chain(preview.foreground.iter())
            .filter(|item| item.content == "a".repeat(4000))
            .count();
        assert!(body_count <= 1, "one file body was delivered twice");
    }
}

fn visible_whole_file(path: &str, revision: &str) -> agent_contracts::FileBodyWindow {
    agent_contracts::FileBodyWindow {
        path: path.into(),
        revision: Some(revision.into()),
        start_line: None,
        end_line: None,
        covers_file: true,
        complete: true,
    }
}

#[derive(Clone, Copy, Debug)]
enum ForegroundBodyOwner {
    Resident,
    Warm,
    Retry,
    Stored,
}

async fn move_foreground_observations(
    engine: &SimpleContextEngine,
    dir: &std::path::Path,
    owner: ForegroundBodyOwner,
) {
    if matches!(owner, ForegroundBodyOwner::Resident) {
        return;
    }
    let mut state = engine.state.lock().await;
    let mut resident = Vec::new();
    for mut item in state.items.take_all() {
        if item.file_path.as_deref() != Some("src/a.rs") {
            resident.push(item);
            continue;
        }
        item.residency = agent_contracts::ContextResidency::Warm;
        match owner {
            ForegroundBodyOwner::Warm => state.eviction_buffer.push(item),
            ForegroundBodyOwner::Retry => state.pending_externalize_retry.push(item),
            ForegroundBodyOwner::Stored => {
                let context_ref = crate::store::externalize(dir, &item).unwrap();
                state.external.push(crate::store::to_external_entry(
                    &item,
                    context_ref,
                    0,
                    0,
                    None,
                ));
            }
            ForegroundBodyOwner::Resident => unreachable!(),
        }
    }
    state.items.replace_all(resident);
}

async fn foreground_error_history(
    engine: &SimpleContextEngine,
    include_success: bool,
    error_has_revision: bool,
) -> agent_contracts::ContextItemId {
    open_focus(engine, "inspect src/a.rs").await;
    if include_success {
        engine
            .ingest(ContextIngress::ToolObservation {
                output: fs_read_window(
                    "body",
                    "src/a.rs",
                    &"body actual data ".repeat(100),
                    "rev-a",
                    Some((1, 20)),
                ),
                scope_id: None,
                facts: None,
            })
            .await
            .unwrap();
    }
    let mut error = fs_read_window(
        "failed",
        "src/a.rs",
        "TEMPORARY_READ_FAILURE",
        "rev-a",
        Some((1, 20)),
    );
    error.ok = false;
    if !error_has_revision {
        error.metadata.as_object_mut().unwrap().remove("revision");
    }
    engine
        .ingest(ContextIngress::ToolObservation {
            output: error,
            scope_id: None,
            facts: None,
        })
        .await
        .unwrap();
    engine
        .state
        .lock()
        .await
        .items
        .iter()
        .find(|item| item.kind == ContextKind::Error)
        .unwrap()
        .id
}

fn foreground_error_query() -> ContextQuery {
    ContextQuery {
        current_input: "inspect src/a.rs".into(),
        budget_tokens: 100,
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
async fn newer_error_does_not_replace_a_successful_foreground_body_in_any_owner() {
    for owner in [
        ForegroundBodyOwner::Resident,
        ForegroundBodyOwner::Warm,
        ForegroundBodyOwner::Retry,
        ForegroundBodyOwner::Stored,
    ] {
        for error_has_revision in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let engine = SimpleContextEngine::new(SimpleContextConfig {
                context_store_dir: Some(dir.path().to_path_buf()),
                ..Default::default()
            });
            let error_id = foreground_error_history(&engine, true, error_has_revision).await;
            move_foreground_observations(&engine, dir.path(), owner).await;
            let frame = engine.materialize(foreground_error_query()).await.unwrap();
            assert_eq!(frame.foreground.len(), 1, "owner={owner:?}");
            let body = &frame.foreground[0];
            assert_eq!(body.kind, ContextKind::ToolObservation, "owner={owner:?}");
            assert!(body.content.contains("body actual data"));
            assert!(
                body.partial_body,
                "100 tokens cannot expose the complete stored body"
            );
            assert_eq!(
                (body.file_start_line, body.file_end_line),
                (Some(1), Some(20))
            );
            assert!(frame.optional_misses.is_empty());
            acknowledge_all(&engine, &frame).await;
            assert_ne!(
                engine
                    .fs_read_residency_for("src/a.rs", Some("rev-a"), Some((1, 20)))
                    .await
                    .unwrap(),
                agent_contracts::FsRereadClass::PreviouslySelected,
                "a clipped foreground preview must not claim full-range exposure"
            );
            let error = engine.fetch_external(error_id).await.unwrap().unwrap();
            assert_eq!(error.kind, ContextKind::Error);
            assert_eq!(error.content, "TEMPORARY_READ_FAILURE");
            assert!(error.semantic.is_live());
            if matches!(owner, ForegroundBodyOwner::Resident) {
                let frame = engine
                    .materialize(ContextQuery {
                        hints: ContextHints::default(),
                        ..foreground_error_query()
                    })
                    .await
                    .unwrap();
                assert!(
                    frame
                        .items
                        .iter()
                        .any(|item| item.item_id == error_id && item.kind == ContextKind::Error)
                );
            }
        }
    }
}

#[tokio::test]
async fn read_error_alone_is_a_foreground_miss_and_remains_retrievable() {
    for owner in [
        ForegroundBodyOwner::Resident,
        ForegroundBodyOwner::Warm,
        ForegroundBodyOwner::Retry,
        ForegroundBodyOwner::Stored,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let engine = SimpleContextEngine::new(SimpleContextConfig {
            context_store_dir: Some(dir.path().to_path_buf()),
            ..Default::default()
        });
        let error_id = foreground_error_history(&engine, false, false).await;
        move_foreground_observations(&engine, dir.path(), owner).await;
        let frame = engine.materialize(foreground_error_query()).await.unwrap();
        assert!(frame.foreground.is_empty(), "owner={owner:?}");
        assert_eq!(frame.optional_misses.total(), 1);
        assert_eq!(
            frame.optional_misses.as_slice()[0].reason,
            agent_contracts::ContextMaterializationMissReason::Missing
        );
        let error = engine.fetch_external(error_id).await.unwrap().unwrap();
        assert_eq!(error.kind, ContextKind::Error);
        assert_eq!(error.content, "TEMPORARY_READ_FAILURE");
    }
}

#[tokio::test]
async fn failed_read_cannot_pass_foreground_realization_from_memory_or_store() {
    for stored in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let engine = SimpleContextEngine::new(SimpleContextConfig {
            context_store_dir: Some(dir.path().to_path_buf()),
            ..Default::default()
        });
        let error_id = foreground_error_history(&engine, false, true).await;
        let error = engine.fetch_external(error_id).await.unwrap().unwrap();
        let identity = agent_contracts::ContextMaterializationIdentity::new(
            "src/a.rs@rev-a",
            None,
            "foreground_resources",
            0,
        );
        let source = if stored {
            let context_ref = crate::store::externalize(dir.path(), &error).unwrap();
            let owner = crate::store::to_external_entry(&error, context_ref, 0, 0, None);
            crate::materializer::ForegroundPlanItem::Store {
                item_id: error_id,
                checksum: None,
                identity,
                owner: Box::new(owner),
            }
        } else {
            crate::materializer::ForegroundPlanItem::Ready {
                item: Box::new(error),
                identity,
            }
        };
        let plan = crate::materializer::ForegroundPlan {
            items: vec![source],
            misses: Default::default(),
        };
        let (bodies, misses) = crate::materializer::realize_foreground(plan, dir.path(), 100).await;
        assert!(bodies.is_empty());
        assert_eq!(misses.total(), 1);
        assert_eq!(
            misses.as_slice()[0].reason,
            agent_contracts::ContextMaterializationMissReason::PolicyExcluded
        );
    }
}

#[tokio::test]
async fn legacy_unsourced_replay_body_keeps_its_foreground_contract() {
    for owner in [ForegroundBodyOwner::Resident, ForegroundBodyOwner::Stored] {
        for (kind, source, serves_body) in [
            (ContextKind::Note, None, true),
            (ContextKind::Note, Some("note:derived"), false),
            (ContextKind::Note, Some("tool:fs.read"), false),
            (ContextKind::Error, None, false),
            (ContextKind::Error, Some("tool:fs.read"), false),
            (ContextKind::ToolObservation, Some("tool:fs.read"), true),
            (ContextKind::FileObservation, None, true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let engine = SimpleContextEngine::new(SimpleContextConfig {
                context_store_dir: Some(dir.path().to_path_buf()),
                ..Default::default()
            });
            {
                let mut state = engine.state.lock().await;
                let mut item = crate::item::make_item(
                    &state,
                    &engine.config,
                    format!("src/a.rs\n{}", "legacy file body ".repeat(100)),
                    kind,
                    ContextScope::Session,
                    ContextRetention::Working,
                    0.9,
                    source.map(str::to_owned),
                );
                item.file_path = Some("src/a.rs".into());
                item.file_revision = Some("rev-a".into());
                item.file_start_line = Some(1);
                item.file_end_line = Some(20);
                state.items.push(item);
            }
            move_foreground_observations(&engine, dir.path(), owner).await;
            let frame = engine.materialize(foreground_error_query()).await.unwrap();
            assert_eq!(
                !frame.foreground.is_empty(),
                serves_body,
                "owner={owner:?} kind={kind:?} source={source:?}"
            );
            if serves_body {
                assert!(frame.foreground[0].content.contains("legacy file body"));
                assert!(frame.foreground[0].partial_body);
                assert!(frame.optional_misses.is_empty());
            } else {
                assert_eq!(frame.optional_misses.total(), 1);
                assert_eq!(
                    frame.optional_misses.as_slice()[0].reason,
                    agent_contracts::ContextMaterializationMissReason::Missing
                );
            }
        }
    }
}

#[tokio::test]
async fn already_visible_foreground_body_is_not_reported_missing() {
    // The Runtime keeps the just-completed fs.read in the TurnFrame while
    // this engine preview still has no corresponding ToolObservation. The
    // final request nevertheless carries the complete body window, so a
    // second foreground lookup would be both redundant and a false miss.
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    let materialized = engine
        .materialize(ContextQuery {
            current_input: "inspect src/task.rs".into(),
            budget_tokens: 10_000,
            hints: ContextHints {
                foreground_resources: vec![ResourceKey {
                    path: "src/task.rs".into(),
                    revision: Some("rev-1".into()),
                }],
                visible_body_windows: vec![visible_whole_file("src/task.rs", "rev-1")],
                ..ContextHints::default()
            },
        })
        .await
        .unwrap();

    assert!(materialized.foreground.is_empty());
    assert!(
        materialized.optional_misses.is_empty(),
        "an exact complete body already in this request is not a miss: {:?}",
        materialized.optional_misses
    );
}

#[tokio::test]
async fn partial_or_stale_visible_body_does_not_hide_foreground_miss() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    for window in [
        agent_contracts::FileBodyWindow {
            path: "src/task.rs".into(),
            revision: Some("rev-1".into()),
            start_line: Some(1),
            end_line: Some(10),
            covers_file: false,
            complete: true,
        },
        visible_whole_file("src/task.rs", "rev-2"),
    ] {
        let materialized = engine
            .materialize(ContextQuery {
                current_input: "inspect src/task.rs".into(),
                budget_tokens: 10_000,
                hints: ContextHints {
                    foreground_resources: vec![ResourceKey {
                        path: "src/task.rs".into(),
                        revision: Some("rev-1".into()),
                    }],
                    visible_body_windows: vec![window],
                    ..ContextHints::default()
                },
            })
            .await
            .unwrap();
        assert_eq!(materialized.foreground.len(), 0);
        assert_eq!(materialized.optional_misses.total(), 1);
        assert_eq!(
            materialized.optional_misses.as_slice()[0].reason,
            agent_contracts::ContextMaterializationMissReason::Missing
        );
    }
}

#[tokio::test]
async fn visible_foreground_body_is_skipped_before_the_foreground_cap() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    let materialized = engine
        .materialize(ContextQuery {
            current_input: "inspect a.rs b.rs c.rs".into(),
            budget_tokens: 10_000,
            hints: ContextHints {
                foreground_resources: ["a.rs", "b.rs", "c.rs"]
                    .into_iter()
                    .map(|path| ResourceKey {
                        path: path.into(),
                        revision: Some("rev-1".into()),
                    })
                    .collect(),
                visible_body_windows: vec![visible_whole_file("c.rs", "rev-1")],
                ..ContextHints::default()
            },
        })
        .await
        .unwrap();

    assert_eq!(materialized.optional_misses.total(), 2);
    assert!(
        materialized
            .optional_misses
            .iter()
            .all(|miss| miss.identity.item_ref != "c.rs@rev-1")
    );
    assert!(
        materialized.optional_misses.iter().all(|miss| {
            miss.reason == agent_contracts::ContextMaterializationMissReason::Missing
        })
    );
}

#[tokio::test]
async fn warm_body_is_projected_without_residency_change() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "append notes").await;
    engine
        .ingest(ContextIngress::UserMessage {
            content: "inspect src/scratch.md".into(),
        })
        .await
        .unwrap();
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            output: fs_read("1", "src/scratch.md"),
            scope_id: None,
        })
        .await
        .unwrap();
    {
        let mut state = engine.state.lock().await;
        let mut items = state.items.take_all();
        let Some(pos) = items
            .iter()
            .position(|item| item.file_path.as_deref() == Some("src/scratch.md"))
        else {
            panic!("the read must be resident");
        };
        let item = items.remove(pos);
        state.items.replace_all(items);
        state.eviction_buffer.push(item);
    }
    let materialized = engine
        .materialize(ContextQuery {
            current_input: "Append to src/scratch.md".into(),
            budget_tokens: 10_000,
            hints: ContextHints {
                checked_files: vec!["src/scratch.md@rev".into()],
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
    assert!(
        materialized.foreground[0].content.contains("fn body"),
        "foreground must carry the warm body, not path@rev: {}",
        materialized.foreground[0].content
    );
    let state = engine.state.lock().await;
    assert!(
        state
            .eviction_buffer
            .iter()
            .any(|item| item.file_path.as_deref() == Some("src/scratch.md")),
        "Warm stays Warm; projection is not reactivation"
    );
    assert!(
        state
            .items
            .iter()
            .all(|item| item.file_path.as_deref() != Some("src/scratch.md")),
        "must not Admit or promote into the resident heap"
    );
}

#[tokio::test]
async fn unmentioned_known_path_is_not_foreground() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "append notes").await;
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            output: fs_read("1", "src/util.py"),
            scope_id: None,
        })
        .await
        .unwrap();
    let materialized = engine
        .materialize(ContextQuery {
            current_input: "Append to src/scratch.md".into(),
            budget_tokens: 10_000,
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
    assert!(
        materialized.foreground.is_empty(),
        "engine trusts hints; util.py was not named"
    );
}

#[tokio::test]
async fn foreground_caps_at_two_resources() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "append notes").await;
    for (id, path) in [("1", "src/a.md"), ("2", "src/b.md"), ("3", "src/c.md")] {
        engine
            .ingest(ContextIngress::ToolObservation {
                facts: None,
                output: fs_read(id, path),
                scope_id: None,
            })
            .await
            .unwrap();
    }
    let materialized = engine
        .materialize(ContextQuery {
            current_input: "see a.md b.md c.md".into(),
            budget_tokens: 10_000,
            hints: ContextHints {
                checked_files: vec![
                    "src/a.md@r".into(),
                    "src/b.md@r".into(),
                    "src/c.md@r".into(),
                ],
                foreground_resources: ["src/a.md", "src/b.md", "src/c.md"]
                    .into_iter()
                    .map(|path| ResourceKey {
                        path: path.into(),
                        revision: None,
                    })
                    .collect(),
                ..ContextHints::default()
            },
        })
        .await
        .unwrap();
    assert_eq!(materialized.foreground.len(), MAX_FOREGROUND_RESOURCES);
    assert_eq!(
        materialized.foreground[0].file_path.as_deref(),
        Some("src/a.md")
    );
    assert_eq!(
        materialized.foreground[1].file_path.as_deref(),
        Some("src/b.md")
    );
}

#[tokio::test]
async fn foreground_uses_the_spare_query_budget_for_unequal_files_in_either_order() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "inspect both files").await;
    let large = format!("{}END_OF_FILE", "0123456789".repeat(1200));
    let small = "s".repeat(200);
    let files = [("a.rs", large.as_str()), ("b.rs", small.as_str())];
    for (path, body) in files {
        engine
            .ingest(ContextIngress::ToolObservation {
                output: fs_read_window(path, path, body, "v1", Some((1, 1))),
                scope_id: None,
                facts: None,
            })
            .await
            .unwrap();
    }
    let large_tokens = tokens::approx_tokens(&large);
    let total = large_tokens + tokens::approx_tokens(&small);
    for reversed in [false, true] {
        for (budget_tokens, short_by) in [(total + 100, 0), (total, 0), (total - 1, 1)] {
            let mut foreground_resources: Vec<_> = files
                .iter()
                .map(|(path, _)| ResourceKey {
                    path: (*path).into(),
                    revision: Some("v1".into()),
                })
                .collect();
            if reversed {
                foreground_resources.reverse();
            }
            let frame = engine
                .materialize(ContextQuery {
                    current_input: "inspect both files".into(),
                    budget_tokens,
                    hints: ContextHints {
                        foreground_resources: foreground_resources.clone(),
                        ..Default::default()
                    },
                })
                .await
                .unwrap();
            assert_eq!(frame.foreground.len(), 2);
            for (item, key) in frame.foreground.iter().zip(foreground_resources) {
                assert_eq!(item.file_path.as_ref(), Some(&key.path));
                if key.path == "b.rs" {
                    assert_eq!(item.content, small);
                    assert!(!item.partial_body);
                } else {
                    assert_eq!(item.partial_body, short_by != 0);
                    assert_eq!(
                        item.content,
                        &large[..large.len().min((large_tokens - short_by) * 4)]
                    );
                }
            }
            assert!(frame.approx_tokens <= budget_tokens);
        }
    }
}

#[tokio::test]
async fn stored_body_is_projected_without_admit() {
    let dir = tempfile::tempdir().unwrap();
    let engine = SimpleContextEngine::new(SimpleContextConfig {
        context_store_dir: Some(dir.path().to_path_buf()),
        ..SimpleContextConfig::default()
    });
    open_focus(&engine, "append notes").await;
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            output: fs_read("1", "src/scratch.md"),
            scope_id: None,
        })
        .await
        .unwrap();
    let external_before;
    {
        let mut state = engine.state.lock().await;
        let mut items = state.items.take_all();
        let Some(pos) = items
            .iter()
            .position(|item| item.file_path.as_deref() == Some("src/scratch.md"))
        else {
            panic!("the read must be resident");
        };
        let item = items.remove(pos);
        state.items.replace_all(items);
        let context_ref = crate::store::externalize(dir.path(), &item).unwrap();
        let entry = crate::store::to_external_entry(&item, context_ref, 0, 0, None);
        state.external.push(entry);
        external_before = state.external.iter().count();
    }
    let materialized = engine
        .materialize(ContextQuery {
            current_input: "Append to src/scratch.md".into(),
            budget_tokens: 10_000,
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
    assert!(
        materialized.foreground[0].content.contains("fn body"),
        "{}",
        materialized.foreground[0].content
    );
    let state = engine.state.lock().await;
    assert_eq!(
        state.external.iter().count(),
        external_before,
        "Stored is not Admitted"
    );
    assert!(
        state
            .items
            .iter()
            .all(|item| item.file_path.as_deref() != Some("src/scratch.md"))
    );
}

#[tokio::test]
async fn concurrent_restore_waits_for_stored_materialization_and_clears_its_preview() {
    let dir = tempfile::tempdir().unwrap();
    let config = SimpleContextConfig {
        context_store_dir: Some(dir.path().to_path_buf()),
        ..SimpleContextConfig::default()
    };
    let engine = Arc::new(SimpleContextEngine::new(config.clone()));
    open_focus(&engine, "append notes").await;
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            output: fs_read("1", "src/stale.md"),
            scope_id: None,
        })
        .await
        .unwrap();
    let old_id = {
        let mut state = engine.state.lock().await;
        let mut items = state.items.take_all();
        let position = items
            .iter()
            .position(|item| item.file_path.as_deref() == Some("src/stale.md"))
            .expect("the file body is resident");
        let item = items.remove(position);
        let item_id = item.id;
        state.items.replace_all(items);
        let context_ref = crate::store::externalize(dir.path(), &item).unwrap();
        state.external.push(crate::store::to_external_entry(
            &item,
            context_ref,
            0,
            0,
            None,
        ));
        item_id
    };

    // The replacement has no ownership of the old body. Its checkpoint is
    // made before the in-flight preview, as a real rollback/cold restore can
    // be, and pending previews are intentionally not serialized.
    let replacement = SimpleContextEngine::new(config);
    let replacement_checkpoint = replacement.checkpoint().await.unwrap();

    let planned = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    *engine
        .materialize_io_pause
        .lock()
        .expect("materialize test pause mutex poisoned") = Some(IoBoundaryPause {
        planned: Arc::clone(&planned),
        release: Arc::clone(&release),
    });

    let materialize = {
        let engine = Arc::clone(&engine);
        tokio::spawn(async move {
            engine
                .materialize(ContextQuery {
                    current_input: "append src/stale.md".into(),
                    budget_tokens: 10_000,
                    hints: ContextHints {
                        foreground_resources: vec![ResourceKey {
                            path: "src/stale.md".into(),
                            revision: None,
                        }],
                        ..ContextHints::default()
                    },
                })
                .await
        })
    };
    tokio::time::timeout(std::time::Duration::from_secs(2), planned.notified())
        .await
        .expect("materialize reached the plan/I/O boundary");

    let restore = {
        let engine = Arc::clone(&engine);
        tokio::spawn(async move { engine.restore(replacement_checkpoint).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(
        !restore.is_finished(),
        "restore must not replace state while a stored-body plan is in flight"
    );

    release.notify_one();
    let preview = materialize.await.unwrap().unwrap();
    assert_eq!(
        preview
            .foreground
            .iter()
            .map(|item| item.item_id)
            .collect::<Vec<_>>(),
        vec![old_id],
        "the preview is wholly from the pre-restore state"
    );
    restore.await.unwrap().unwrap();

    {
        let state = engine.state.lock().await;
        assert!(state.items.iter().all(|item| item.id != old_id));
        assert!(state.eviction_buffer.iter().all(|item| item.id != old_id));
        assert!(state.external.iter().all(|entry| entry.item_id != old_id));
        assert!(
            state.pending_materialization.is_none(),
            "restore must not retain the old preview as pending in the replacement state"
        );
    }
    let stale_ack = ContextConsumptionAck {
        file_body_windows: Vec::new(),
        turn_id: TurnId::new(),
        operation_id: OperationId::new(),
        model_round: 1,
        materialization_id: preview.materialization_id,
        item_ids: preview.items.iter().map(|item| item.item_id).collect(),
        external_item_ids: preview.external.iter().map(|entry| entry.item_id).collect(),
        foreground_item_ids: preview.foreground.iter().map(|item| item.item_id).collect(),
    };
    assert!(
        engine.acknowledge_consumption(stale_ack).await.is_err(),
        "a pre-restore preview cannot be acknowledged against the replacement state"
    );
}

#[tokio::test]
async fn restore_never_reuses_a_materialization_id_for_a_delayed_ack() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    let checkpoint = engine.checkpoint().await.unwrap();
    let query = ContextQuery {
        current_input: "empty preview".into(),
        budget_tokens: 1_000,
        hints: ContextHints::default(),
    };
    let old_preview = engine.materialize(query.clone()).await.unwrap();

    engine.restore(checkpoint).await.unwrap();
    let new_preview = engine.materialize(query).await.unwrap();
    assert!(
        new_preview.materialization_id > old_preview.materialization_id,
        "restore must preserve the process-lifetime materialization nonce"
    );

    let stale_ack = ContextConsumptionAck {
        file_body_windows: Vec::new(),
        turn_id: TurnId::new(),
        operation_id: OperationId::new(),
        model_round: 1,
        materialization_id: old_preview.materialization_id,
        item_ids: Vec::new(),
        external_item_ids: Vec::new(),
        foreground_item_ids: Vec::new(),
    };
    assert!(
        engine.acknowledge_consumption(stale_ack).await.is_err(),
        "an old empty preview must not alias the new empty preview after restore"
    );
}

#[tokio::test]
async fn foreground_deducts_actual_tokens_from_the_historical_budget() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "append notes").await;
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            output: fs_read("1", "src/scratch.md"),
            scope_id: None,
        })
        .await
        .unwrap();
    {
        let mut state = engine.state.lock().await;
        let mut note = crate::item::make_item(
            &state,
            &engine.config,
            "historical ".repeat(20),
            ContextKind::Note,
            ContextScope::Session,
            ContextRetention::Working,
            0.9,
            Some("note:history".into()),
        );
        note.scope_id = None;
        state.items.push(note);
    }
    let fg_tokens = tokens::approx_tokens("     1 | fn body() {}");
    let historical_tokens = tokens::approx_tokens("historical ".repeat(20).as_str());
    assert!(
        historical_tokens > 10,
        "the historical note must be large enough to miss a leftover after foreground"
    );
    let budget = fg_tokens + 8;
    assert!(
        historical_tokens > budget.saturating_sub(fg_tokens),
        "historical must not fit after actual foreground is charged"
    );
    let materialized = engine
        .materialize(ContextQuery {
            current_input: "Append to src/scratch.md".into(),
            budget_tokens: budget,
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
    assert!(
        materialized.foreground[0].content.contains("fn body"),
        "foreground packs first: {}",
        materialized.foreground[0].content
    );
    assert!(
        materialized
            .items
            .iter()
            .all(|item| !item.content.contains("historical historical")),
        "historical working set must see leftover after actual foreground, not a 2K reserve; selected={:?}",
        materialized
            .items
            .iter()
            .map(|item| item.content.chars().take(40).collect::<String>())
            .collect::<Vec<_>>()
    );
}

/// EXEC-1: the actor cancels a parked materialization by aborting its
/// spawned future. Against the REAL engine, an abort while the store read
/// is parked must (a) end the wait under the bounded join, (b) release the
/// engine gate — a follow-up materialize succeeds immediately — and
/// (c) commit nothing: a preview is a read, so the event clock is untouched
/// and no pending preview survives.
#[tokio::test]
async fn an_aborted_materialize_wait_releases_the_engine_and_commits_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let config = SimpleContextConfig {
        context_store_dir: Some(dir.path().to_path_buf()),
        ..SimpleContextConfig::default()
    };
    let engine = Arc::new(SimpleContextEngine::new(config));
    open_focus(&engine, "append notes").await;
    engine
        .ingest(ContextIngress::ToolObservation {
            facts: None,
            output: fs_read("1", "src/stale.md"),
            scope_id: None,
        })
        .await
        .unwrap();
    {
        let mut state = engine.state.lock().await;
        let mut items = state.items.take_all();
        let position = items
            .iter()
            .position(|item| item.file_path.as_deref() == Some("src/stale.md"))
            .expect("the file body is resident");
        let item = items.remove(position);
        let context_ref = crate::store::externalize(dir.path(), &item).unwrap();
        state.external.push(crate::store::to_external_entry(
            &item,
            context_ref,
            0,
            0,
            None,
        ));
    }
    let before = engine.diagnostics().await.unwrap();

    let planned = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    *engine
        .materialize_io_pause
        .lock()
        .expect("materialize test pause mutex poisoned") = Some(IoBoundaryPause {
        planned: Arc::clone(&planned),
        release: Arc::clone(&release),
    });

    let materialize = {
        let engine = Arc::clone(&engine);
        tokio::spawn(async move {
            engine
                .materialize(ContextQuery {
                    current_input: "append src/stale.md".into(),
                    budget_tokens: 10_000,
                    hints: ContextHints {
                        foreground_resources: vec![ResourceKey {
                            path: "src/stale.md".into(),
                            revision: None,
                        }],
                        ..ContextHints::default()
                    },
                })
                .await
        })
    };
    tokio::time::timeout(std::time::Duration::from_secs(2), planned.notified())
        .await
        .expect("materialize reached the plan/I/O boundary");

    // The actor's cancellation: cancel token (ignored by the engine) plus a
    // hard abort of the spawned future — the documented safe failure for a
    // non-consuming preview.
    materialize.abort();
    tokio::time::timeout(std::time::Duration::from_secs(2), materialize)
        .await
        .expect("the aborted materialize wait ends under the bounded join")
        .expect_err("an aborted future reports cancellation");

    // The gate and state locks are released: a follow-up materialize
    // succeeds immediately (release was never fired, so no pause is armed
    // for it — the pause field was consumed by the parked call).
    *engine
        .materialize_io_pause
        .lock()
        .expect("materialize test pause mutex poisoned") = None;
    let followup = {
        let engine = Arc::clone(&engine);
        tokio::spawn(async move {
            engine
                .materialize(ContextQuery {
                    current_input: "append src/stale.md again".into(),
                    budget_tokens: 10_000,
                    hints: ContextHints::default(),
                })
                .await
        })
    };
    let preview = tokio::time::timeout(std::time::Duration::from_secs(2), followup)
        .await
        .expect("the follow-up materialize is not blocked by the aborted one")
        .unwrap()
        .expect("the follow-up preview succeeds");
    let _ = preview;

    // Nothing was consumed: a preview is a read, so the event clock is
    // exactly where it was, and no pending preview survives the abort.
    let after = engine.diagnostics().await.unwrap();
    assert_eq!(
        after.event_seq, before.event_seq,
        "an aborted preview must not advance the engine clock"
    );
    let state = engine.state.lock().await;
    if let Some(pending) = &state.pending_materialization {
        assert_eq!(
            pending.id, preview.materialization_id,
            "the only pending preview is the follow-up's own — the aborted wait left nothing"
        );
    }
}
