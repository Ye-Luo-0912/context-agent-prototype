use super::harness::observation_touching;
use crate::{SimpleContextConfig, SimpleContextEngine, store};
use agent_contracts::{
    ContextAction, ContextEngine, ContextIngress, ContextKind, ContextMaintenanceTrigger,
    ContextSearchQuery, FocusState, TaskId,
};

#[tokio::test]
async fn readmission_and_gc_keep_the_old_checkpoint_body_version() {
    roundtrip(1).await;
}

#[tokio::test]
async fn default_gc_preserves_captured_body_bytes_across_reexternalization() {
    roundtrip(SimpleContextConfig::default().gc_buffer_capacity).await;
}

async fn roundtrip(buffer: usize) {
    let dir = tempfile::tempdir().unwrap();
    let config = SimpleContextConfig {
        gc_buffer_capacity: buffer,
        context_store_dir: Some(dir.path().into()),
        ..Default::default()
    };
    let engine = SimpleContextEngine::new(config.clone());
    let task = TaskId::new();
    engine
        .ingest(ContextIngress::FocusChanged {
            focus: FocusState::for_task(task, "service layer"),
        })
        .await
        .unwrap();
    engine
        .ingest(ContextIngress::UserMessage {
            content: "work on AuthService.rs".into(),
        })
        .await
        .unwrap();
    for i in 0..buffer + 2 {
        engine
            .ingest(ContextIngress::ToolObservation {
                facts: None,
                scope_id: None,
                output: observation_touching(
                    &format!("step-{i}"),
                    true,
                    &format!("step {i}: AuthService.rs {}", "x".repeat(160)),
                    Some("AuthService.rs"),
                ),
            })
            .await
            .unwrap();
    }
    engine
        .maintain(ContextMaintenanceTrigger::AfterModel)
        .await
        .unwrap();
    engine.gc().await.unwrap();
    let refs = engine
        .search_external(ContextSearchQuery {
            query: "AuthService".into(),
            kind: Some(ContextKind::ToolObservation),
            limit: 16,
            ..Default::default()
        })
        .await
        .unwrap();
    let target = refs.first().expect("an external body exists").item_id;
    let checksum = engine
        .state
        .lock()
        .await
        .external
        .get(target)
        .unwrap()
        .blob_checksum
        .clone()
        .unwrap();
    let path = store::body_file_path(dir.path(), target, Some(&checksum));
    let original_bytes = std::fs::read(&path).unwrap();
    let original: agent_contracts::ContextItem = serde_json::from_slice(&original_bytes).unwrap();
    let checkpoint = engine.checkpoint().await.unwrap();
    let roots = engine
        .checkpoint_recovery_item_ids(&checkpoint)
        .await
        .unwrap();
    engine
        .ingest(ContextIngress::ContextDirective {
            action: ContextAction::Admit {
                item_id: target,
                reason: "inspect the original evidence".into(),
            },
        })
        .await
        .unwrap();
    engine
        .ingest(ContextIngress::FocusChanged {
            focus: FocusState::for_task(TaskId::new(), "other work"),
        })
        .await
        .unwrap();
    let prefix = format!("{target}.");
    let mut reexternalized = false;
    for i in 0..buffer + 80 {
        engine
            .ingest(ContextIngress::UserMessage {
                content: format!("unrelated module step {i}"),
            })
            .await
            .unwrap();
        engine
            .maintain(ContextMaintenanceTrigger::UserInput)
            .await
            .unwrap();
        engine
            .ingest(ContextIngress::ToolObservation {
                facts: None,
                scope_id: None,
                output: observation_touching(
                    &format!("new-{i}"),
                    true,
                    &format!("unrelated result {i} {}", "z".repeat(160)),
                    Some("OtherService.rs"),
                ),
            })
            .await
            .unwrap();
        engine
            .maintain(ContextMaintenanceTrigger::AfterModel)
            .await
            .unwrap();
        engine.gc().await.unwrap();
        if std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
            .count()
            >= 2
        {
            reexternalized = true;
            break;
        }
    }
    assert!(
        reexternalized,
        "the regression must really externalize the same id a second time"
    );
    engine
        .reconcile_store_protecting(&roots, true)
        .await
        .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), original_bytes);
    let restored = SimpleContextEngine::new(config);
    restored.restore(checkpoint).await.unwrap();
    let fetched = restored.fetch_external(target).await.unwrap().unwrap();
    assert_eq!(fetched.content, original.content);
    assert_eq!(
        restored.state.lock().await.focus.as_ref().unwrap().task_id,
        task
    );
}
