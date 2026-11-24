use super::*;
use agent_contracts::{
    AgentResult, ContextDiagnostics, ContextEngine, ContextIngress, ContextItemSummary,
    ContextMaintenanceReport, ContextMaintenanceTrigger, ContextQuery, ContextStateTransition,
    MaterializedContext, ScopeId, ScopeKind,
};
use tokio::sync::Notify;

#[derive(Default)]
struct SlowCheckpoint {
    block_once: AtomicBool,
    entered: Notify,
    release: Notify,
}

#[async_trait::async_trait]
impl ContextEngine for SlowCheckpoint {
    async fn ingest(&self, _: ContextIngress) -> AgentResult<()> {
        Ok(())
    }

    async fn maintain(
        &self,
        trigger: ContextMaintenanceTrigger,
    ) -> AgentResult<ContextMaintenanceReport> {
        if matches!(trigger, ContextMaintenanceTrigger::Checkpoint)
            && self.block_once.swap(false, Ordering::SeqCst)
        {
            self.entered.notify_one();
            self.release.notified().await;
        }
        Ok(ContextMaintenanceReport::default())
    }

    async fn materialize(&self, _: ContextQuery) -> AgentResult<MaterializedContext> {
        Ok(MaterializedContext::default())
    }

    async fn open_scope(&self, _: ScopeKind, _: Option<ScopeId>) -> AgentResult<ScopeId> {
        Ok(ScopeId::new())
    }

    async fn close_scope(&self, _: ScopeId) -> AgentResult<Vec<ContextStateTransition>> {
        Ok(Vec::new())
    }

    async fn diagnostics(&self) -> AgentResult<ContextDiagnostics> {
        Ok(ContextDiagnostics::default())
    }

    async fn inspect(&self, _: usize) -> AgentResult<Vec<ContextItemSummary>> {
        Ok(Vec::new())
    }

    async fn checkpoint(&self) -> AgentResult<serde_json::Value> {
        Ok(serde_json::Value::Null)
    }

    async fn restore(&self, _: serde_json::Value) -> AgentResult<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn same_connection_can_query_state_while_checkpoint_is_held() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let workspace = agent_workspace::Workspace::open(dir.path()).await?;
    let lock = SingleInstance::acquire(workspace.state_dir())?;
    let gate = Arc::new(SlowCheckpoint::default());
    let fixture = compose_fixture_with_context(
        workspace,
        lock,
        gate.clone(),
        Arc::new(agent_compose::MockModelTransport),
    )
    .await?;
    fixture.composed.instance.start().await?;
    #[cfg(windows)]
    let endpoint = LocalEndpoint::NamedPipe(format!("focus-duplex-{}", uuid_like()));
    #[cfg(unix)]
    let endpoint = LocalEndpoint::UnixSocket(dir.path().join("duplex.sock"));
    let server = start_server(&fixture, endpoint, true).await?;
    let mut stream = connect(&server.endpoint).await;
    gate.block_once.store(true, Ordering::SeqCst);
    let capture = request("work", "checkpoint", WorkCheckpointRequest {});
    agent_host::write_frame(&mut stream, &serde_json::to_vec(&capture)?)?;
    tokio::time::timeout(std::time::Duration::from_secs(3), gate.entered.notified()).await?;
    let status = request("work", "snapshot", WorkSnapshotRequest {});
    agent_host::write_frame(&mut stream, &serde_json::to_vec(&status)?)?;
    let result = agent_host::read_frame(&mut stream)?.expect("status response");
    gate.release.notify_one();
    let first: PlatformEnvelope<PlatformResponse<WorkSnapshotResponse>> =
        serde_json::from_slice(&result)?;
    assert_eq!(first.request_id, status.request_id);
    assert!(expect_value(first.payload).run_started);
    let result = agent_host::read_frame(&mut stream)?.expect("checkpoint response");
    let second: PlatformEnvelope<PlatformResponse<WorkCheckpointResponse>> =
        serde_json::from_slice(&result)?;
    assert_eq!(second.request_id, capture.request_id);
    assert!(expect_value(second.payload).payload_bytes > 0);
    drop(stream);
    stop_and_join_bounded(server, std::time::Duration::from_secs(6)).await?;
    fixture.composed.shutdown().await?;
    Ok(())
}
