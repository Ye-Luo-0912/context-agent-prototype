use agent_contracts::{
    ArgumentDigest, ContextEngine, ContextIngress, ContextKind, ContextMaintenanceTrigger,
    ContextRetention, ContextSearchQuery, ExecutionProcessOutcome, ExecutionProcessState,
    NativeInvocation, OperationId, RunId, SemanticState, TaskId, ToolExecutionFacts,
    ToolOperationIdentity, ToolOutput, TurnId,
};

use crate::{SimpleContextConfig, SimpleContextEngine};

use super::harness::{open_focus, verify_failure_observation};

fn invocation(task_id: TaskId) -> NativeInvocation {
    NativeInvocation {
        identity: ToolOperationIdentity {
            run_id: RunId::new(),
            task_id: Some(task_id),
            turn_id: TurnId::new(),
            scope_id: None,
            operation_id: OperationId::new(),
            generation: 1,
            call_id: "background-start".into(),
            tool_name: "process.session".into(),
            argument_digest: ArgumentDigest::from_json(&serde_json::json!({})),
        },
        resolved_program: "python3".into(),
        cwd: ".".into(),
        paths_partial: false,
    }
}

fn outcome(state: ExecutionProcessState, success: Option<bool>) -> ExecutionProcessOutcome {
    ExecutionProcessOutcome {
        state,
        exit_code: success.map(|ok| if ok { 0 } else { 7 }),
        success,
        output_pending: false,
    }
}

async fn ingest(engine: &SimpleContextEngine, tool: &str, body: &str, facts: ToolExecutionFacts) {
    engine
        .ingest(ContextIngress::ToolObservation {
            output: ToolOutput {
                call_id: "poll-call".into(),
                tool_name: tool.into(),
                ok: true,
                summary: "tool API succeeded".into(),
                model_content: body.into(),
                artifact_ref: None,
                metadata: serde_json::json!({}),
            },
            scope_id: None,
            facts: Some(Box::new(facts)),
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn execution_observations_child_failure_is_searchable_working_evidence() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    let task = open_focus(&engine, "repair background replication").await;
    ingest(
        &engine,
        "process.session",
        "replication catchup timeout after snapshot",
        ToolExecutionFacts::empty()
            .with_invocation(Some(invocation(task)))
            .with_process_outcome(outcome(ExecutionProcessState::Exited, Some(false))),
    )
    .await;
    engine
        .maintain(ContextMaintenanceTrigger::AfterModel)
        .await
        .unwrap();
    let hits = engine
        .search_external(ContextSearchQuery::new("catchup timeout", 10))
        .await
        .unwrap();
    assert_eq!(
        hits.len(),
        1,
        "API success must not hide the failed child's evidence"
    );
    let item = engine
        .fetch_external(hits[0].item_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(item.kind, ContextKind::Error);
    assert_eq!(item.retention, ContextRetention::Working);
    assert_eq!(item.semantic, SemanticState::Live);
}

#[tokio::test]
async fn execution_observations_incomplete_or_failed_child_cannot_fix_a_host_error() {
    for process in [
        outcome(ExecutionProcessState::Running, None),
        outcome(ExecutionProcessState::Exited, Some(false)),
    ] {
        let engine = SimpleContextEngine::new(SimpleContextConfig::default());
        open_focus(&engine, "repair background replication").await;
        verify_failure_observation(&engine, "failure", "replication failed", "auth.tests").await;
        let failed = engine
            .search_external(ContextSearchQuery::new("replication failed", 10))
            .await
            .unwrap()[0]
            .item_id;
        let facts = super::harness::verification_facts("auth.tests", "v1", "definition-v1")
            .with_process_outcome(process);
        ingest(&engine, "verify.run", "probe API returned", facts).await;
        engine
            .maintain(ContextMaintenanceTrigger::AfterTool)
            .await
            .unwrap();
        assert_eq!(
            engine
                .fetch_external(failed)
                .await
                .unwrap()
                .unwrap()
                .semantic,
            SemanticState::Live,
            "starting/polling a child is not a successful host check"
        );
    }
}

#[tokio::test]
async fn execution_observations_native_operation_identity_is_retrievable_without_indexing_stdout() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    let task = open_focus(&engine, "inspect background work").await;
    let invocation = invocation(task);
    let operation = invocation.identity.operation_id;
    ingest(
        &engine,
        "process.session",
        "opaque-secret-log-token",
        ToolExecutionFacts::empty()
            .with_invocation(Some(invocation))
            .with_process_outcome(outcome(ExecutionProcessState::Running, None)),
    )
    .await;
    let hits = engine
        .search_external(ContextSearchQuery::new(operation.to_string(), 10))
        .await
        .unwrap();
    assert_eq!(
        hits.len(),
        1,
        "exact execution identities must survive directory projection"
    );
    assert_eq!(
        engine
            .search_external(ContextSearchQuery::new("poll-call", 10))
            .await
            .unwrap()[0]
            .item_id,
        hits[0].item_id,
        "poll call and stable start operation must reach the same observation"
    );
    assert!(
        engine
            .search_external(ContextSearchQuery::new("opaque-secret-log-token", 10))
            .await
            .unwrap()
            .is_empty(),
        "navigation must not index successful raw stdout"
    );
}

#[tokio::test]
async fn execution_observations_session_navigation_survives_cold_storage_and_restore() {
    let dir = tempfile::tempdir().unwrap();
    let config = SimpleContextConfig {
        context_store_dir: Some(dir.path().to_path_buf()),
        ..SimpleContextConfig::default()
    };
    let engine = SimpleContextEngine::new(config.clone());
    let task = open_focus(&engine, "inspect background work").await;
    let session = agent_contracts::ContextItemId::new();
    ingest(
        &engine,
        "process.session",
        "captured child failure",
        ToolExecutionFacts::empty()
            .with_invocation(Some(invocation(task)))
            .with_process_session_id(&session.to_string())
            .with_process_outcome(outcome(ExecutionProcessState::Exited, Some(false))),
    )
    .await;
    let query = ContextSearchQuery::new(session.to_string(), 10);
    let id = engine.search_external(query.clone()).await.unwrap()[0].item_id;
    {
        let mut state = engine.state.lock().await;
        let mut item = state
            .items
            .iter()
            .find(|item| item.id == id)
            .unwrap()
            .clone();
        state.items.items_mut().retain(|item| item.id != id);
        item.residency = agent_contracts::ContextResidency::Cold;
        let reference = crate::store::externalize(dir.path(), &item).unwrap();
        let tick = state.event_seq;
        state.external.push(crate::store::to_external_entry(
            &item, reference, tick, 1, None,
        ));
    }
    let restored = SimpleContextEngine::new(config);
    restored
        .restore(engine.checkpoint().await.unwrap())
        .await
        .unwrap();
    let hits = restored.search_external(query.clone()).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].item_id, id);
    assert_eq!(
        restored.fetch_external(id).await.unwrap().unwrap().content,
        "captured child failure"
    );
    let mut wrong = query;
    wrong.task_id = Some(TaskId::new());
    assert!(restored.search_external(wrong).await.unwrap().is_empty());
    let explicit = ContextSearchQuery::new(format!("context://run/{session}"), 10);
    assert!(
        restored.search_external(explicit).await.unwrap().is_empty(),
        "an explicit item reference cannot alias a session"
    );
}

#[tokio::test]
async fn execution_observations_channel_empty_and_other_task_cannot_supply_navigation() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "inspect only this task").await;
    let foreign = invocation(TaskId::new());
    let op = foreign.identity.operation_id;
    ingest(
        &engine,
        "process.session",
        "unchanged",
        ToolExecutionFacts::empty().with_invocation(Some(foreign)),
    )
    .await;
    assert!(
        engine
            .search_external(ContextSearchQuery::new(op.to_string(), 10))
            .await
            .unwrap()
            .is_empty()
    );
    let session = agent_contracts::ContextItemId::new();
    let output = ToolOutput {
        call_id: "producer".into(),
        tool_name: "process.session".into(),
        ok: true,
        summary: "untrusted metadata".into(),
        model_content: format!("session {session} failed"),
        artifact_ref: None,
        metadata: serde_json::json!({"session_id":session,"status":"exited","exit_code":7}),
    };
    engine
        .ingest(ContextIngress::ToolObservation {
            output,
            scope_id: None,
            facts: Some(Box::new(ToolExecutionFacts::empty())),
        })
        .await
        .unwrap();
    assert!(
        engine
            .search_external(ContextSearchQuery::new(session.to_string(), 10))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn execution_observations_reported_failure_survives_exit_zero_without_becoming_a_pass() {
    let engine = SimpleContextEngine::new(SimpleContextConfig::default());
    open_focus(&engine, "inspect child self-check").await;
    let report = agent_contracts::ReportedValidation {
        reports: 1,
        failed: 1,
        ..Default::default()
    };
    ingest(
        &engine,
        "process.run",
        "self-check negative observation",
        ToolExecutionFacts::empty()
            .with_process_outcome(outcome(ExecutionProcessState::Exited, Some(true)))
            .with_reported_validation(Some(report)),
    )
    .await;
    let hits = engine
        .search_external(ContextSearchQuery::new("negative observation", 10))
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].kind, ContextKind::Error);
    assert_eq!(hits[0].semantic, SemanticState::Live);
}
