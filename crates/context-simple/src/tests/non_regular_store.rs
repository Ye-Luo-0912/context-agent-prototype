use crate::{SimpleContextConfig, SimpleContextEngine};
use agent_contracts::*;
use serde_json::json;
use std::{ffi::CString, io::Write, os::unix::fs::OpenOptionsExt, time::Duration};

#[tokio::test]
async fn rejected_fifo_fetch_leaves_checkpoint_available() {
    let directory = tempfile::tempdir().unwrap();
    let store = directory.path().to_path_buf();
    let engine = SimpleContextEngine::new(SimpleContextConfig {
        gc_buffer_capacity: 1,
        context_store_dir: Some(store.clone()),
        ..Default::default()
    });
    engine
        .ingest(ContextIngress::FocusChanged {
            focus: FocusState::for_task(TaskId::new(), "service layer"),
        })
        .await
        .unwrap();
    engine
        .ingest(ContextIngress::UserMessage {
            content: "work on AuthService.rs".into(),
        })
        .await
        .unwrap();
    for i in 0..3 {
        engine
            .ingest(ContextIngress::ToolObservation {
                facts: None,
                scope_id: None,
                output: ToolOutput {
                    call_id: format!("step-{i}"),
                    tool_name: "shell.exec".into(),
                    ok: true,
                    summary: "ok".into(),
                    model_content: format!("step {i}: fix AuthService.rs {}", "x".repeat(160)),
                    artifact_ref: None,
                    metadata: json!({"path":"AuthService.rs"}),
                },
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
    let target = refs[0].item_id;
    assert!(engine.fetch_external(target).await.unwrap().is_some());
    let path = std::fs::read_dir(&store)
        .unwrap()
        .filter_map(Result::ok)
        .map(|x| x.path())
        .find(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(&format!("{target}."))
        })
        .unwrap();
    let original = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let encoded = CString::new(path.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(encoded.as_ptr(), 0o600) }, 0);
    let mut fetch = Box::pin(engine.fetch_external(target));
    let fetch_blocked = tokio::time::timeout(Duration::from_millis(250), &mut fetch)
        .await
        .is_err();
    let checkpoint_blocked = tokio::time::timeout(Duration::from_millis(150), engine.checkpoint())
        .await
        .is_err();
    // Explicitly unblock the controlled FIFO before exiting the Tokio runtime.
    let mut release = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&path)
        .unwrap();
    release.write_all(b"{}").unwrap();
    // Release the writer before inspecting a pending operation. This also
    // unblocks a regressed open on Tokio's blocking worker.
    tokio::time::sleep(Duration::from_millis(30)).await;
    drop(release);
    if fetch_blocked {
        tokio::time::timeout(Duration::from_secs(2), &mut fetch)
            .await
            .expect("controlled FIFO release")
            .ok();
    }
    drop(fetch);
    std::fs::remove_file(&path).unwrap();
    std::fs::write(&path, original).unwrap();
    assert!(engine.fetch_external(target).await.unwrap().is_some());
    engine.checkpoint().await.unwrap();
    assert!(
        !fetch_blocked,
        "special-file fetch must refuse without waiting for a peer"
    );
    assert!(!checkpoint_blocked, "rejected fetch must not pin op_gate");
}
