//! Native render reuse remains behind the real Core surface/approval path.
//! No supplier, model, process, or application probe is used.
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use agent_contracts::{
    AgentResult, ApprovalDecision, ApprovalGate, ArgumentDigest, CancellationToken, OperationId,
    ToolCall, ToolDispatcher, ToolFailureClass, ToolOperationIdentity, ToolOutcome, ToolOutput,
    ToolSpec, ToolSurfaceSnapshot, TurnId,
};
use agent_core::{CoreAuthorityConfig, CorePort, ToolOperationAdmission, build_core_port};
use agent_workspace::Workspace;
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::json;

#[derive(Default)]
struct CurrentReadGate {
    deny: AtomicBool,
    calls: AtomicUsize,
}

#[async_trait::async_trait]
impl ApprovalGate for CurrentReadGate {
    async fn authorize(
        &self,
        _call: &ToolCall,
        _spec: &ToolSpec,
        _cancel: &CancellationToken,
    ) -> AgentResult<ApprovalDecision> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(if self.deny.load(Ordering::SeqCst) {
            ApprovalDecision::Deny
        } else {
            ApprovalDecision::Allow
        })
    }
}

async fn read(port: &dyn CorePort, surface: &ToolSurfaceSnapshot, id: &str) -> ToolOutput {
    let call = ToolCall {
        id: id.into(),
        name: "fs.read".into(),
        arguments: json!({"path":"notes.txt"}),
    };
    let argument_digest = ArgumentDigest::from_json(&call.arguments);
    let generation = port.current_authority_epoch();
    let operation_id = OperationId::new();
    let identity = ToolOperationIdentity {
        run_id: port.run_id(),
        task_id: None,
        turn_id: TurnId::new(),
        scope_id: None,
        operation_id,
        generation,
        call_id: call.id.clone(),
        tool_name: call.name.clone(),
        argument_digest,
    };
    let ToolOperationAdmission::Accepted { permit, .. } = port
        .admit_tool_operation(identity, &call, generation)
        .unwrap()
    else {
        panic!("fresh operation")
    };
    let permit = port.publish_tool_operation(permit, &call).await.unwrap();
    let execution = port
        .execute_published_tool(permit, call, CancellationToken::new(), surface)
        .await;
    if execution.value_completion_pending {
        port.finish_value_operation(operation_id, argument_digest, generation)
            .unwrap();
    }
    let ToolOutcome::Value(output) = execution.outcome else {
        panic!("read is a value")
    };
    output
}

#[tokio::test]
async fn cached_native_read_still_requires_current_core_surface_and_approval() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("notes.txt"), "fixture bytes\n").unwrap();
    let workspace = Workspace::open(dir.path()).await.unwrap();
    let tools = Arc::new(tool_runtime::BuiltinToolDispatcher::new(workspace).unwrap());
    let gate = Arc::new(CurrentReadGate::default());
    let port = build_core_port(
        CoreAuthorityConfig::default(),
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        tools.clone(),
        gate.clone(),
        None,
    );
    let surface = ToolSurfaceSnapshot {
        specs: tools.specs(),
        ..Default::default()
    };
    let first = read(port.as_ref(), &surface, "first").await;
    assert!(first.ok);
    assert_eq!(first.metadata["read_reuse"]["rendered_page_reused"], false);
    let cached = read(port.as_ref(), &surface, "cached").await;
    assert_eq!(cached.metadata["read_reuse"]["rendered_page_reused"], true);
    assert_eq!(cached.call_id, "cached");
    assert_eq!(gate.calls.load(Ordering::SeqCst), 2);

    gate.deny.store(true, Ordering::SeqCst);
    let denied = read(port.as_ref(), &surface, "denied").await;
    assert!(!denied.ok);
    assert_eq!(
        denied.failure_class(),
        Some(ToolFailureClass::ApprovalDenied)
    );
    assert!(denied.metadata.get("read_reuse").is_none());
    assert!(!denied.model_content.contains("fixture bytes"));
    assert_eq!(gate.calls.load(Ordering::SeqCst), 3);

    gate.deny.store(false, Ordering::SeqCst);
    let off_surface = read(
        port.as_ref(),
        &ToolSurfaceSnapshot::default(),
        "off-surface",
    )
    .await;
    assert!(!off_surface.ok);
    assert!(off_surface.metadata.get("read_reuse").is_none());
    assert_eq!(
        gate.calls.load(Ordering::SeqCst),
        3,
        "surface admission happens before approval or memo"
    );
    let current = read(port.as_ref(), &surface, "allowed-again").await;
    assert!(current.ok);
    assert_eq!(current.metadata["read_reuse"]["rendered_page_reused"], true);
    assert_eq!(gate.calls.load(Ordering::SeqCst), 4);
}
