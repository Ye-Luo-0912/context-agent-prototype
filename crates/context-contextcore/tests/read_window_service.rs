//! Exact exposure crosses the existing sidecar pipe; no tool or store body
//! interface is exported by the read-only residency query.
use agent_contracts::{
    ContextConsumptionAck, ContextEngine, ContextHints, ContextIngress, ContextQuery, FocusState,
    FsRereadClass, OperationId, TaskId, ToolOutput, TurnId,
};
use context_contextcore::{ContextServiceAdapter, ContextServiceConfig};

#[tokio::test]
async fn exact_read_window_attribution_crosses_the_real_process_boundary() {
    let adapter = ContextServiceAdapter::connect(&ContextServiceConfig {
        program: Some(env!("CARGO_BIN_EXE_agent-context-service").into()),
        ..Default::default()
    })
    .await
    .unwrap();
    adapter
        .ingest(ContextIngress::FocusChanged {
            focus: FocusState::for_task(TaskId::new(), "inspect src/a.rs"),
        })
        .await
        .unwrap();
    adapter.ingest(ContextIngress::ToolObservation { facts: None, scope_id: None, output: ToolOutput {
        call_id: "read-first-line".into(), tool_name: "fs.read".into(), ok: true, summary: "line 1".into(),
        model_content: "     1 | seen line".into(), artifact_ref: None,
        metadata: serde_json::json!({"path":"src/a.rs", "revision":"rev-a", "start_line":1, "end_line":1}),
    }}).await.unwrap();
    let frame = adapter
        .materialize(ContextQuery {
            current_input: "inspect src/a.rs".into(),
            budget_tokens: 10_000,
            hints: ContextHints::default(),
        })
        .await
        .unwrap();
    assert_ne!(
        adapter
            .fs_read_residency_for("src/a.rs", Some("rev-a"), Some((1, 1)))
            .await
            .unwrap(),
        FsRereadClass::PreviouslySelected
    );
    adapter
        .acknowledge_consumption(ContextConsumptionAck {
            turn_id: TurnId::new(),
            operation_id: OperationId::new(),
            model_round: 1,
            materialization_id: frame.materialization_id,
            item_ids: frame.items.iter().map(|item| item.item_id).collect(),
            external_item_ids: vec![],
            foreground_item_ids: vec![],
            file_body_windows: vec![],
        })
        .await
        .unwrap();
    assert_eq!(
        adapter
            .fs_read_residency_for("src/a.rs", Some("rev-a"), Some((1, 1)))
            .await
            .unwrap(),
        FsRereadClass::PreviouslySelected
    );
    assert_eq!(
        adapter.fs_read_residency("src/a.rs").await.unwrap(),
        FsRereadClass::PreviouslySelected
    );
    assert_eq!(
        adapter
            .fs_read_residency_for("src/a.rs", Some("rev-a"), Some((2, 2)))
            .await
            .unwrap(),
        FsRereadClass::FirstRead
    );
    assert!(
        adapter
            .fs_read_residency_for("src/a.rs", Some("rev-a"), Some((2, 1)))
            .await
            .is_err()
    );
    assert!(
        adapter
            .fs_read_residency_for(&"x".repeat(1025), Some("rev-a"), Some((1, 1)))
            .await
            .is_err()
    );
    adapter.shutdown().await.unwrap();
}
