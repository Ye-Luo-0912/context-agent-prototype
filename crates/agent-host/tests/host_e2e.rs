//! P3+G2 end-to-end: a real composed runtime served by the host over a
//! local transport, exercised with the shared framing and the C0 wire
//! shapes — submit, idempotent retry, conflict, snapshot, approval respond,
//! cancel, unsupported route.
//!
//! Each transport gets its own test: UDS on Linux (CI), Named Pipe on
//! Windows (the desktop client's platform). The flow is identical, which is
//! the point: OS backends are isolated, everything above them is not.

use std::io::{Read, Write};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use agent_compose::{
    ComposeConfig, ContextPolicy, HostToolPolicyRegistry, build_context_engine, compose,
};
use agent_contracts::ApprovalGate as _;
use agent_core::{ApprovalBroker, InteractiveApprovalGate, TaskApprovalGate};
use agent_host::{
    HostPlane, HostServer, LocalEndpoint, SingleInstance, negotiated_profile, session_schema_digest,
};
use agent_platform_protocol::{
    ActiveFeatures, ApprovalRespondOutcome, ApprovalRespondRequest, ApprovalRespondResponse,
    Causality, EnvelopeKind, MessageId, PlatformEnvelope, PlatformResponse, ProtocolIdentity,
    ProtocolVersion, RequestId, Route, WorkActivateRequest, WorkActivateResponse,
    WorkArtifactRequest, WorkArtifactResponse, WorkCancelRequest, WorkCancelResponse,
    WorkChangesRequest, WorkChangesResponse, WorkCheckpointRequest, WorkCheckpointResponse,
    WorkContextRequest, WorkContextResponse, WorkContinueDisposition, WorkContinueReason,
    WorkContinueRequest, WorkContinueResponse, WorkEventNotification, WorkRestoreRequest,
    WorkRestoreResponse, WorkSnapshotRequest, WorkSnapshotResponse, WorkSteerDisposition,
    WorkSteerRejection, WorkSteerRequest, WorkSteerResponse, WorkSubmitDisposition,
    WorkSubmitRequest, WorkSubmitResponse, WorkSubmitResultDisposition, WorkSubmitResultRequest,
    WorkSubmitResultResponse, WorkSubscribeRequest, WorkSubscribeResponse, WorkSuspendDisposition,
    WorkSuspendRequest, WorkSuspendResponse, WorkTaskDetailRequest, WorkTaskDetailResponse,
    WorkTaskVerificationResponse,
};
use agent_runtime::{RuntimeHandle, WorkControlSessionRegistry};
use serde_json::json;

struct Composed {
    composed: agent_compose::ComposedRuntime,
    broker: Arc<ApprovalBroker>,
    gate: Arc<InteractiveApprovalGate>,
    _lock: SingleInstance,
}

async fn compose_workspace(root: &std::path::Path) -> anyhow::Result<Composed> {
    compose_workspace_with_model(root, Arc::new(agent_compose::MockModelTransport)).await
}

async fn compose_workspace_with_model(
    root: &std::path::Path,
    model: Arc<dyn agent_contracts::ModelTransport>,
) -> anyhow::Result<Composed> {
    let workspace = agent_workspace::Workspace::open(root).await?;
    let lock = SingleInstance::acquire(workspace.state_dir())?;
    let context_engine = build_context_engine(
        ContextPolicy::Rolling,
        workspace.state_dir(),
        Some(model.clone()),
        None,
        &agent_compose::MaintenanceBudget::default(),
        None,
    )
    .await?;
    compose_fixture_with_context(workspace, lock, context_engine, model).await
}

async fn compose_fixture_with_context(
    workspace: agent_workspace::Workspace,
    lock: SingleInstance,
    context_engine: Arc<dyn agent_contracts::ContextEngine>,
    model: Arc<dyn agent_contracts::ModelTransport>,
) -> anyhow::Result<Composed> {
    let verification_recipes = Arc::new(tool_runtime::VerificationRecipes::discover(&workspace)?);
    let host_policies = Arc::new(
        HostToolPolicyRegistry::with_builtins_and_verification(&verification_recipes)
            .map_err(anyhow::Error::msg)?,
    );
    let broker = ApprovalBroker::new();
    let gate = Arc::new(InteractiveApprovalGate::new(broker.clone()));
    let task_gate =
        Arc::new(TaskApprovalGate::new(gate.clone()).with_host_policies(host_policies.clone()));
    let base_tools = Arc::new(tool_runtime::BuiltinToolDispatcher::new(workspace.clone())?);
    let composed = compose(ComposeConfig {
        provider_profile_digest: None,
        cache_routing: None,
        defer_proof_refresh: false,
        shadow_context_frame: false,
        workspace: workspace.clone(),
        context_engine,
        model,
        approval: task_gate.clone() as Arc<dyn agent_contracts::ApprovalGate>,
        base_tools,
        capability_aware: true,
        journal: None,
        artifact_store: None,
        output_broker: None,
        max_tool_rounds: None,
        project_task_progress: true,
        project_settlement: false,
        settlement_projection_diagnostics: false,
        project_completion_opportunity: false,
        recovery_surface: false,
        host_policies: Some(host_policies),
        effect_reservation_journal: None,
        verification_recipes: Some(verification_recipes),
        project_proof_refresh: false,
        host_death_watchdog: false,
        mcp_servers: Vec::new(),
        plugins: None,
    })
    .await?;
    Ok(Composed {
        composed,
        broker,
        gate,
        _lock: lock,
    })
}

/// F5: the host-owned half of the reported run configuration. Mirrors what the
/// binary builds from its CLI/environment; the kernel-owned round budget is
/// filled by the runtime itself, so it is deliberately absent here.
fn test_run_config() -> agent_runtime::HostRunConfig {
    agent_runtime::HostRunConfig {
        context_policy: "rolling".into(),
        max_model_rounds_from_cli: false,
        maintenance_max_calls_per_maintain: 4,
        maintenance_max_tokens_per_maintain: None,
        maintenance_timeout_secs: None,
        provider_profile_digest: None,
        prompt_cache_mode: None,
        model_id: None,
        model_context_window: None,
        read_only: false,
    }
}

fn client_protocol() -> ProtocolIdentity {
    ProtocolIdentity {
        name: "focus-agent.platform".into(),
        version: ProtocolVersion { major: 1, minor: 0 },
        active_features: ActiveFeatures::default(),
        schema_digest: session_schema_digest(),
    }
}

fn request<P>(namespace: &str, operation: &str, payload: P) -> PlatformEnvelope<P> {
    let message_id = MessageId::new();
    PlatformEnvelope {
        protocol: client_protocol(),
        message_id,
        request_id: Some(RequestId::new()),
        kind: EnvelopeKind::Request,
        route: Route {
            namespace: namespace.into(),
            operation: operation.into(),
        },
        work: None,
        causality: Causality::root(message_id),
        payload,
    }
}

fn expect_value<T>(response: PlatformResponse<T>) -> T {
    match response {
        PlatformResponse::Success { value } => value,
        PlatformResponse::Error { error } => panic!("expected success, got error {error:?}"),
    }
}

/// One framed exchange: write a request, read and correlate the response.
fn exchange<S: Read + Write, P: serde::Serialize, R: serde::de::DeserializeOwned>(
    stream: &mut S,
    request: &PlatformEnvelope<P>,
) -> anyhow::Result<PlatformResponse<R>> {
    agent_host::write_frame(stream, &serde_json::to_vec(request)?)?;
    read_response(stream, &request.request_id)
}

/// Reads one framed response and checks it correlates with the request.
fn read_response<S: Read + Write, R: serde::de::DeserializeOwned>(
    stream: &mut S,
    request_id: &Option<RequestId>,
) -> anyhow::Result<PlatformResponse<R>> {
    let frame = agent_host::read_frame(stream)?
        .ok_or_else(|| anyhow::anyhow!("connection closed before response"))?;
    let envelope = serde_json::from_slice::<PlatformEnvelope<PlatformResponse<R>>>(&frame)?;
    assert_eq!(&envelope.request_id, request_id, "correlated response");
    assert_eq!(envelope.kind, EnvelopeKind::Response);
    Ok(envelope.payload)
}

/// One full work-plane drill over the given local endpoint. The stream type
/// comes from the per-platform [`connect`] helper, so the Windows named-pipe
/// and the Unix UDS backends run the identical flow.
async fn run_e2e(endpoint: LocalEndpoint, label: &str) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let fixture = compose_workspace(dir.path()).await?;
    let handle: RuntimeHandle = fixture.composed.handle().clone();
    let registry = WorkControlSessionRegistry::new(handle.run_id());
    let plane = HostPlane {
        profile: negotiated_profile()?,
        handle,
        broker: Arc::clone(&fixture.broker),
        gate: Arc::clone(&fixture.gate),
        registry,
        workspace: Arc::new(fixture.composed.workspace.clone()),
        // F5: the formal cross-plane checkpoint seam and the effective run
        // configuration are exactly what the product host serves.
        checkpoints: Some(fixture.composed.instance.checkpoint_plane()),
        run_config: Some(test_run_config()),
    };

    fixture.composed.instance.start().await?;

    let stop = Arc::new(AtomicBool::new(false));
    let server = HostServer {
        endpoint: endpoint.clone(),
        read_only: false,
        stop: Arc::clone(&stop),
    };
    let runtime = tokio::runtime::Handle::current();
    let serve_thread = std::thread::spawn(move || server.serve(plane, runtime));
    // Give the accept loop a beat to bind.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    let mut stream = connect(&endpoint).await;
    eprintln!("e2e[{label}]: connected");

    // 1. submit: acceptance receipt with task binding.
    let submitted = expect_value(exchange::<_, _, WorkSubmitResponse>(
        &mut stream,
        &request(
            "work",
            "submit",
            WorkSubmitRequest {
                goal: "host e2e: fix the flaky retry test".into(),
                client_request_id: "e2e-1".into(),
            },
        ),
    )?);
    assert_eq!(submitted.disposition, WorkSubmitDisposition::Accepted);
    let task_id = submitted.task_id.to_string();
    eprintln!("e2e[{label}]: submitted -> task {task_id}");

    // 2. idempotent retry: same client_request_id + same goal.
    let retry = expect_value(exchange::<_, _, WorkSubmitResponse>(
        &mut stream,
        &request(
            "work",
            "submit",
            WorkSubmitRequest {
                goal: "host e2e: fix the flaky retry test".into(),
                client_request_id: "e2e-1".into(),
            },
        ),
    )?);
    assert_eq!(retry.disposition, WorkSubmitDisposition::AlreadyAccepted);

    // 3. conflicting reuse: same id, different goal -> structured rejection.
    let conflict = exchange::<_, _, WorkSubmitResponse>(
        &mut stream,
        &request(
            "work",
            "submit",
            WorkSubmitRequest {
                goal: "host e2e: different goal".into(),
                client_request_id: "e2e-1".into(),
            },
        ),
    )?;
    match conflict {
        PlatformResponse::Error { error } => assert_eq!(error.code, "work.rejected"),
        PlatformResponse::Success { .. } => panic!("conflicting reuse must be rejected"),
    }

    // 4. snapshot: the focused task is visible.
    let snapshot = expect_value(exchange::<_, _, WorkSnapshotResponse>(
        &mut stream,
        &request("work", "snapshot", WorkSnapshotRequest {}),
    )?);
    assert!(snapshot.run_started);
    let focus = snapshot.focus.as_ref().expect("focus after submit");
    assert_eq!(focus.task_id.to_string(), task_id);
    // PLATFORM-3: the snapshot names the run and workspace that produced it,
    // so a reconnecting client can tell whose facts it is reading and
    // verify a shared default endpoint is bound to the workspace it meant.
    assert_eq!(
        snapshot.run_id.to_string(),
        fixture.composed.handle().run_id().to_string(),
        "the snapshot must carry the answering run's identity"
    );
    {
        // Mirror the host's display rule: canonical form, Windows verbatim
        // prefix stripped.
        let canonical = dir
            .path()
            .canonicalize()
            .unwrap_or_else(|_| dir.path().to_path_buf())
            .to_string_lossy()
            .into_owned();
        let display = match canonical.strip_prefix(r"\\?\UNC\") {
            Some(unc) => format!(r"\\{unc}"),
            None => canonical
                .strip_prefix(r"\\?\")
                .map(str::to_owned)
                .unwrap_or(canonical),
        };
        assert_eq!(
            snapshot.workspace_root, display,
            "the snapshot must name the bound workspace in its canonical form"
        );
    }

    // PLATFORM-1 (F06) 4c. submit_result: the exact-request receipt query
    // over the wire. The admitted id reports its task; the payload digest
    // confirms the exact content; a foreign payload under the same id is an
    // explicit conflict; an unseen id is unknown (never "not executed").
    let goal = "host e2e: fix the flaky retry test";
    let digest = agent_platform_protocol::submission_payload_digest(goal);
    let receipt = expect_value(exchange::<_, _, WorkSubmitResultResponse>(
        &mut stream,
        &request(
            "work",
            "submit_result",
            WorkSubmitResultRequest {
                client_request_id: "e2e-1".into(),
                payload_digest: Some(digest.clone()),
            },
        ),
    )?);
    assert_eq!(
        receipt.disposition,
        WorkSubmitResultDisposition::Accepted,
        "the admitted id must read back as accepted"
    );
    assert_eq!(
        receipt
            .task_id
            .expect("accepted names its task")
            .to_string(),
        task_id
    );
    assert_eq!(receipt.client_request_id, "e2e-1");
    assert_eq!(receipt.run_id, fixture.composed.handle().run_id());

    let foreign = expect_value(exchange::<_, _, WorkSubmitResultResponse>(
        &mut stream,
        &request(
            "work",
            "submit_result",
            WorkSubmitResultRequest {
                client_request_id: "e2e-1".into(),
                payload_digest: Some(agent_platform_protocol::submission_payload_digest(
                    "some other goal",
                )),
            },
        ),
    )?);
    assert_eq!(
        foreign.disposition,
        WorkSubmitResultDisposition::KnownRejected,
        "a different payload under a recorded id is a conflict"
    );
    assert_eq!(
        foreign.accepted_payload_digest.as_deref(),
        Some(digest.as_str()),
        "the conflict reports the digest the id was admitted for"
    );

    let unseen = expect_value(exchange::<_, _, WorkSubmitResultResponse>(
        &mut stream,
        &request(
            "work",
            "submit_result",
            WorkSubmitResultRequest {
                client_request_id: "e2e-never-seen".into(),
                payload_digest: None,
            },
        ),
    )?);
    assert_eq!(
        unseen.disposition,
        WorkSubmitResultDisposition::Unknown,
        "an unseen id is unknown, not a claim it never ran"
    );
    assert!(unseen.task_id.is_none());
    assert!(unseen.disposition.is_indeterminate());

    // B3 4a. task_detail: the full anchor card for the submitted task —
    // the plan/acceptance surface the GUI renders, read on demand.
    let detail = expect_value(exchange::<_, _, WorkTaskDetailResponse>(
        &mut stream,
        &request(
            "work",
            "task_detail",
            WorkTaskDetailRequest {
                task_id: agent_contracts::TaskId::from_str(&task_id).expect("task id"),
            },
        ),
    )?);
    assert_eq!(detail.task_id.to_string(), task_id);
    assert_eq!(detail.goal, "host e2e: fix the flaky retry test");
    assert_eq!(
        detail.status,
        agent_platform_protocol::TaskSnapshotStatus::Active
    );
    assert_eq!(
        detail.anchor.original_goal, "host e2e: fix the flaky retry test",
        "the anchor projection carries the submitted goal verbatim"
    );
    assert_eq!(
        detail.anchor.revision, detail.anchor_revision,
        "the response's anchor revision and the anchor view must agree"
    );
    let acceptance = expect_value(exchange::<_, _, WorkTaskVerificationResponse>(
        &mut stream,
        &request(
            "work",
            "task_verification",
            WorkTaskDetailRequest {
                task_id: detail.task_id,
            },
        ),
    )?);
    assert_eq!(acceptance.task_id, detail.task_id);
    assert!(acceptance.checks.is_empty());

    // B3 4b. changes: seed the real journal through the workspace's own
    // writer, then read it over the wire — newest first, bounded, cursor
    // filtered.
    let workspace = Arc::new(fixture.composed.workspace.clone());
    let run_id = fixture.composed.handle().run_id();
    for i in 0..3 {
        workspace
            .record_change(agent_workspace::ChangeRecord::MutationCommitted {
                tx_id: format!("e2e-tx-{i}"),
                timestamp_ms: 100 + i as u64,
            })
            .await?;
    }
    let listed = expect_value(exchange::<_, _, WorkChangesResponse>(
        &mut stream,
        &request(
            "work",
            "changes",
            WorkChangesRequest {
                limit: Some(10),
                after_tx: None,
            },
        ),
    )?);
    let tx_ids: Vec<&str> = listed
        .changes
        .iter()
        .map(|change| match change {
            agent_platform_protocol::ChangeSummary::MutationCommitted { tx_id, .. } => {
                tx_id.as_str()
            }
            other => panic!("unexpected change kind: {other:?}"),
        })
        .collect();
    assert!(
        tx_ids.windows(2).all(|pair| pair[0] > pair[1]),
        "changes must be newest first: {tx_ids:?}"
    );
    let filtered = expect_value(exchange::<_, _, WorkChangesResponse>(
        &mut stream,
        &request(
            "work",
            "changes",
            WorkChangesRequest {
                limit: Some(10),
                after_tx: Some("e2e-tx-1".into()),
            },
        ),
    )?);
    let filtered_ids: Vec<&str> = filtered
        .changes
        .iter()
        .map(|change| match change {
            agent_platform_protocol::ChangeSummary::MutationCommitted { tx_id, .. } => {
                tx_id.as_str()
            }
            other => panic!("unexpected change kind: {other:?}"),
        })
        .collect();
    assert!(
        !filtered_ids.contains(&"e2e-tx-1"),
        "the cursor's own record must be excluded"
    );
    assert!(
        filtered_ids.iter().all(|tx| tx > &"e2e-tx-1"),
        "only records newer than the cursor may be returned: {filtered_ids:?}"
    );

    // B3 4c. artifact: write a sealed artifact through the workspace store,
    // then read its bounded body back over the wire (run-scoped, digest
    // verified). A body that exceeds the route budget is honestly truncated.
    let sealed = workspace
        .write_artifact(run_id, "proof", "txt", b"b3 artifact body")
        .await?;
    let full = expect_value(exchange::<_, _, WorkArtifactResponse>(
        &mut stream,
        &request(
            "work",
            "artifact",
            WorkArtifactRequest {
                reference: sealed.clone(),
                max_bytes: Some(4096),
                offset: None,
            },
        ),
    )?);
    assert_eq!(full.size_bytes, "b3 artifact body".len() as u64);
    assert!(!full.truncated);
    assert_eq!(full.offset, 0);
    assert_eq!(full.next_offset, None, "eof carries no continuation cursor");
    use base64::Engine;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&full.content_base64)
        .expect("valid base64 body");
    assert_eq!(decoded, b"b3 artifact body");
    assert!(full.reference.contains("proof"), "canonical reference");

    // PLATFORM-2 (F08): the tiny read is page one of a paging sequence — its
    // cursor names the next unread byte, and following the cursors serves the
    // exact remainder until a page lands on eof with no cursor. Paging the
    // sealed artifact re-verifies the same identity, so the reassembled body
    // is byte-identical to the whole read above.
    let tiny = expect_value(exchange::<_, _, WorkArtifactResponse>(
        &mut stream,
        &request(
            "work",
            "artifact",
            WorkArtifactRequest {
                reference: sealed.clone(),
                max_bytes: Some(4),
                offset: None,
            },
        ),
    )?);
    assert!(tiny.truncated);
    assert_eq!(
        tiny.size_bytes,
        "b3 artifact body".len() as u64,
        "size_bytes is the on-disk truth, not the returned prefix"
    );
    let truncated_bytes = base64::engine::general_purpose::STANDARD
        .decode(&tiny.content_base64)
        .expect("valid base64 body");
    assert_eq!(truncated_bytes, b"b3 a", "exactly the requested budget");
    assert_eq!(
        tiny.next_offset,
        Some(truncated_bytes.len() as u64),
        "the continuation cursor is the first unread byte"
    );

    let mut paged = truncated_bytes;
    let mut cursor = tiny.next_offset;
    while let Some(next) = cursor {
        let page = expect_value(exchange::<_, _, WorkArtifactResponse>(
            &mut stream,
            &request(
                "work",
                "artifact",
                WorkArtifactRequest {
                    reference: sealed.clone(),
                    max_bytes: Some(4),
                    offset: Some(next),
                },
            ),
        )?);
        assert_eq!(page.offset, next, "each page starts at its cursor");
        let page_bytes = base64::engine::general_purpose::STANDARD
            .decode(&page.content_base64)
            .expect("valid base64 body");
        paged.extend_from_slice(&page_bytes);
        assert_eq!(
            page.truncated,
            page.next_offset.is_some(),
            "truncated and the cursor agree"
        );
        if page.truncated {
            assert_eq!(page.next_offset, Some(next + page_bytes.len() as u64));
        }
        cursor = page.next_offset;
    }
    assert_eq!(paged, decoded, "paged reassembly equals the whole read");

    // An offset beyond the artifact is a structured refusal, not a clamp.
    let beyond = exchange::<_, _, WorkArtifactResponse>(
        &mut stream,
        &request(
            "work",
            "artifact",
            WorkArtifactRequest {
                reference: sealed.clone(),
                max_bytes: Some(4),
                offset: Some(999),
            },
        ),
    )?;
    assert!(
        matches!(beyond, PlatformResponse::Error { .. }),
        "an offset past the end must be refused"
    );

    // B3 4d. context: the engine's read-only item summary — the submitted
    // goal reaches the engine, so the listing is non-empty and bounded.
    let context = expect_value(exchange::<_, _, WorkContextResponse>(
        &mut stream,
        &request("work", "context", WorkContextRequest { limit: Some(4) }),
    )?);
    assert!(
        !context.items.is_empty(),
        "the submitted goal must be visible in the engine's summary"
    );
    assert!(
        context.items.len() <= 4,
        "context listing must honor the requested bound"
    );

    // 5. approval flow: inject one pending request through the live broker,
    // see it in the snapshot, answer it, see the real delivery receipt.
    // The honest injector: a real tool call through the interactive gate,
    // exactly as Core would drive it. The authorize future stays parked
    // until the client's approval response resolves it.
    let gate = Arc::clone(&fixture.gate);
    let authorize = tokio::spawn(async move {
        gate.authorize(
            &agent_contracts::ToolCall {
                id: "call_e2e_1".into(),
                name: "fs.write".into(),
                arguments: json!({"path": "src/lib.rs"}),
            },
            &agent_contracts::ToolSpec {
                name: "fs.write".into(),
                description: "e2e".into(),
                input_schema: json!({}),
                risk: agent_contracts::ToolRisk::WorkspaceWrite,
                output_budget: None,
                roles: Vec::new(),
            },
            &agent_contracts::CancellationToken::new(),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let snapshot = expect_value(exchange::<_, _, WorkSnapshotResponse>(
        &mut stream,
        &request("work", "snapshot", WorkSnapshotRequest {}),
    )?);
    // The gate mints its own request id; the client takes the server-bound
    // id from the snapshot, exactly like the real approval card flow.
    assert!(
        !snapshot.pending_approvals.is_empty(),
        "pending approval must be visible in the snapshot"
    );
    let bound_id = snapshot.pending_approvals[0].request_id.clone();
    let answered = expect_value(exchange::<_, _, ApprovalRespondResponse>(
        &mut stream,
        &request(
            "approval",
            "respond",
            ApprovalRespondRequest {
                request_id: bound_id,
                decision: agent_contracts::ApprovalDecision::Allow,
            },
        ),
    )?);
    assert_eq!(answered.outcome, ApprovalRespondOutcome::Delivered);
    let gate_decision = authorize
        .await
        .expect("authorize task")
        .expect("gate result");
    assert_eq!(gate_decision, agent_contracts::ApprovalDecision::Allow);

    // 6. cancel: either truth is honest (no turn was started by submit).
    let cancel = expect_value(exchange::<_, _, WorkCancelResponse>(
        &mut stream,
        &request("work", "cancel", WorkCancelRequest::default()),
    )?);
    assert!(matches!(
        cancel.ack,
        agent_contracts::TurnCancelAck::Cancelled { .. }
            | agent_contracts::TurnCancelAck::NoActiveTurn
    ));

    // 7. unsupported route answers the structured error.
    match exchange::<_, _, WorkSnapshotResponse>(
        &mut stream,
        &request("work", "archive", WorkSnapshotRequest {}),
    )? {
        PlatformResponse::Error { error } => assert_eq!(error.code, "route.unsupported"),
        PlatformResponse::Success { .. } => panic!("unknown route must not succeed"),
    }

    drop(stream);
    fixture.composed.shutdown().await?;
    // Honest teardown: the serve loop must still be alive here, so its joined
    // result is a real assertion, not a discarded one. Set the stop flag,
    // wake the parked accept with one throwaway connection, then require the
    // thread to have exited `Ok` — a serve loop that died mid-test (masked
    // accept-loop failures included) fails this check.
    stop.store(true, Ordering::SeqCst);
    let _ = connect(&endpoint).await;
    let serve_result = serve_thread
        .join()
        .map_err(|_| anyhow::anyhow!("serve thread panicked"))?;
    serve_result?;
    eprintln!("e2e[{label}]: done");
    Ok(())
}

// ---------------------------------------------------------------------------
// F5: the long-flow control loop over the wire.
//
// One non-GUI client drives start -> steer -> suspend -> activate -> continue
// -> checkpoint -> restore -> verify against one RuntimeActor, and every
// precise operation names the identity it expects. The assertions are about
// typed facts only: no terminal text is parsed and no outcome is inferred from
// a second, racy query.
// ---------------------------------------------------------------------------

/// These active-task scenarios can proceed when the host reports Ready.
/// A cleanup fence can also occupy the interval between operations.
async fn wait_until_not_running<S: Read + Write>(
    stream: &mut S,
    what: &str,
) -> anyhow::Result<WorkSnapshotResponse> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let snapshot = expect_value(exchange::<_, _, WorkSnapshotResponse>(
            stream,
            &request("work", "snapshot", WorkSnapshotRequest {}),
        )?);
        let readiness = snapshot
            .continue_readiness
            .expect("F5: the snapshot reports why continuation is or is not available");
        if readiness.reason == WorkContinueReason::Ready {
            return Ok(snapshot);
        }
        anyhow::ensure!(
            std::time::Instant::now() < deadline,
            "the runtime never left the running state while waiting for {what}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

async fn long_flow_controls_close_the_loop(
    endpoint: LocalEndpoint,
    label: &str,
) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let fixture = compose_workspace(dir.path()).await?;
    fixture.composed.instance.start().await?;
    let run_id = fixture.composed.handle().run_id();
    let server = start_server(&fixture, endpoint.clone(), true).await?;
    let mut stream = connect(&endpoint).await;
    eprintln!("f5[{label}]: connected");

    // 1. start: a NEW submission creates and focuses its task.
    let first = expect_value(exchange::<_, _, WorkSubmitResponse>(
        &mut stream,
        &request(
            "work",
            "submit",
            WorkSubmitRequest {
                goal: "f5: migrate the retry table".into(),
                client_request_id: "f5-submit-1".into(),
            },
        ),
    )?);
    assert_eq!(first.disposition, WorkSubmitDisposition::Accepted);
    let task_a = first.task_id;

    // The effective configuration is readable without a GUI, and the round
    // budget it reports is the kernel's own — never an echo of a client string.
    let snapshot = wait_until_not_running(&mut stream, "the first submission").await?;
    let config = snapshot
        .effective_config
        .clone()
        .expect("F5: the snapshot reports the effective run configuration");
    assert_eq!(config.context_policy, "rolling");
    assert_eq!(config.max_model_rounds_source, "kernel_default");
    assert!(
        config.max_model_rounds >= 1,
        "the enforced model-round budget must be finite and positive"
    );
    assert!(!config.read_only);

    // 2. steer: an in-task correction lands on the task the caller named. It is
    //    a correction, not a submission — no new task appears.
    let steered = expect_value(exchange::<_, _, WorkSteerResponse>(
        &mut stream,
        &request(
            "work",
            "steer",
            WorkSteerRequest {
                instruction: "f5: keep the five second timeout while migrating".into(),
                expected_task_id: Some(task_a),
            },
        ),
    )?);
    assert!(
        matches!(
            steered.disposition,
            WorkSteerDisposition::Applied | WorkSteerDisposition::Queued
        ),
        "a correction for the active task must be admitted, got {:?}",
        steered.disposition
    );
    assert_eq!(
        steered.task_id,
        Some(task_a),
        "the correction names its task"
    );
    let after_steer = wait_until_not_running(&mut stream, "the correction").await?;
    assert_eq!(
        after_steer.tasks.len(),
        1,
        "steering must never create a second task"
    );

    // 3. a NEW submission is a different task: submit and steer stay distinct.
    let second = expect_value(exchange::<_, _, WorkSubmitResponse>(
        &mut stream,
        &request(
            "work",
            "submit",
            WorkSubmitRequest {
                goal: "f5: add the compatibility shim".into(),
                client_request_id: "f5-submit-2".into(),
            },
        ),
    )?);
    let task_b = second.task_id;
    assert_ne!(task_a, task_b, "a new goal is new work, not a correction");
    wait_until_not_running(&mut stream, "the second submission").await?;

    // 4. a correction aimed at the task that is no longer active is refused,
    //    and the refusal names what IS live instead of guessing a target.
    let stale = expect_value(exchange::<_, _, WorkSteerResponse>(
        &mut stream,
        &request(
            "work",
            "steer",
            WorkSteerRequest {
                instruction: "f5: this correction belongs to the first task".into(),
                expected_task_id: Some(task_a),
            },
        ),
    )?);
    assert_eq!(stale.disposition, WorkSteerDisposition::Rejected);
    assert_eq!(
        stale.rejection,
        Some(WorkSteerRejection::ExpectedTaskMismatch)
    );
    assert_eq!(stale.active_task_id, Some(task_b));
    assert_eq!(stale.task_id, None, "a refused correction landed nowhere");

    // 5. suspend: precise, and a second attempt with the same expectation is
    //    honestly a mismatch (nothing is active any more) rather than a repeat.
    let suspended = expect_value(exchange::<_, _, WorkSuspendResponse>(
        &mut stream,
        &request(
            "work",
            "suspend",
            WorkSuspendRequest {
                expected_task_id: Some(task_b),
            },
        ),
    )?);
    assert_eq!(suspended.disposition, WorkSuspendDisposition::Suspended);
    assert_eq!(suspended.task_id, Some(task_b));
    let idle = expect_value(exchange::<_, _, WorkSnapshotResponse>(
        &mut stream,
        &request("work", "snapshot", WorkSnapshotRequest {}),
    )?);
    assert!(idle.focus.is_none(), "a suspended run holds no focus");
    assert_eq!(
        idle.continue_readiness.map(|readiness| readiness.reason),
        Some(WorkContinueReason::NoActiveTask),
        "with nothing active the snapshot says so instead of offering a continuation"
    );

    let repeat = expect_value(exchange::<_, _, WorkSuspendResponse>(
        &mut stream,
        &request(
            "work",
            "suspend",
            WorkSuspendRequest {
                expected_task_id: Some(task_b),
            },
        ),
    )?);
    assert_eq!(
        repeat.disposition,
        WorkSuspendDisposition::ExpectedTaskMismatch
    );
    assert_eq!(repeat.active_task_id, None);

    // 6. activate: the same RuntimeActor owns the task table, so an existing
    //    task comes back by id — and a redundant activation says "nothing moved".
    let activated = expect_value(exchange::<_, _, WorkActivateResponse>(
        &mut stream,
        &request("work", "activate", WorkActivateRequest { task_id: task_a }),
    )?);
    assert_eq!(activated.task_id, task_a);
    assert!(!activated.already_active);
    let again = expect_value(exchange::<_, _, WorkActivateResponse>(
        &mut stream,
        &request("work", "activate", WorkActivateRequest { task_id: task_a }),
    )?);
    assert!(
        again.already_active,
        "re-activating the live task must report that nothing moved"
    );

    // 7. continue: naming the wrong task starts NO turn; naming the live task
    //    resumes its retained directive.
    let mismatched = expect_value(exchange::<_, _, WorkContinueResponse>(
        &mut stream,
        &request(
            "work",
            "continue",
            WorkContinueRequest {
                expected_task_id: Some(task_b),
            },
        ),
    )?);
    assert_eq!(
        mismatched.disposition,
        WorkContinueDisposition::ExpectedTaskMismatch
    );
    assert_eq!(mismatched.task_id, None);
    assert_eq!(mismatched.active_task_id, Some(task_a));

    let continued = expect_value(exchange::<_, _, WorkContinueResponse>(
        &mut stream,
        &request(
            "work",
            "continue",
            WorkContinueRequest {
                expected_task_id: Some(task_a),
            },
        ),
    )?);
    assert_eq!(continued.disposition, WorkContinueDisposition::Continued);
    assert_eq!(continued.task_id, Some(task_a));
    wait_until_not_running(&mut stream, "the continuation").await?;

    // 8. cancel: an expectation that no longer matches cancels nothing, and the
    //    answer proves it (a mismatch beside a no-active-turn ack).
    let stale_cancel = expect_value(exchange::<_, _, WorkCancelResponse>(
        &mut stream,
        &request(
            "work",
            "cancel",
            WorkCancelRequest {
                expected_task_id: Some(task_a),
                expected_turn_id: Some(agent_contracts::TurnId::new()),
            },
        ),
    )?);
    assert!(
        stale_cancel.identity_mismatch.is_some(),
        "an unmatched cancel expectation must report the live identity"
    );
    assert!(matches!(
        stale_cancel.ack,
        agent_contracts::TurnCancelAck::NoActiveTurn
    ));

    // 9. checkpoint: a FORMAL cross-plane artifact in the run's own store.
    let captured = expect_value(exchange::<_, _, WorkCheckpointResponse>(
        &mut stream,
        &request("work", "checkpoint", WorkCheckpointRequest {}),
    )?);
    assert_eq!(captured.run_id, run_id);
    assert!(captured.payload_bytes > 0);
    assert!(
        captured.artifact.starts_with("checkpoint-"),
        "the capture must land in the runtime's own store: {}",
        captured.artifact
    );
    assert!(
        dir.path()
            .join(".focus-agent")
            .join("checkpoints")
            .join(&captured.artifact)
            .exists()
            || fixture
                .composed
                .workspace
                .state_dir()
                .join("checkpoints")
                .join(&captured.artifact)
                .exists(),
        "the artifact exists on disk under the run's checkpoint store"
    );

    // An artifact name is not a path: a traversal attempt is refused by the
    // contract, before any file is opened.
    match exchange::<_, _, WorkRestoreResponse>(
        &mut stream,
        &request(
            "work",
            "restore",
            WorkRestoreRequest {
                artifact: Some("../outside.json".into()),
            },
        ),
    )? {
        PlatformResponse::Error { error } => {
            assert_eq!(error.code, "protocol.request_invalid")
        }
        PlatformResponse::Success { .. } => panic!("a path-like artifact must be refused"),
    }

    // 10. restore: the same cross-plane transaction every other entry point
    //     runs, then verify the task plane survived it.
    let restored = expect_value(exchange::<_, _, WorkRestoreResponse>(
        &mut stream,
        &request(
            "work",
            "restore",
            WorkRestoreRequest {
                artifact: Some(captured.artifact.clone()),
            },
        ),
    )?);
    assert_eq!(restored.artifact, captured.artifact);
    assert_eq!(restored.restored_run_id, run_id);

    let verified = wait_until_not_running(&mut stream, "the restore").await?;
    assert_eq!(
        verified.focus.as_ref().map(|focus| focus.task_id),
        Some(task_a),
        "the restored plane keeps the task that was active when it was captured"
    );
    let known: Vec<_> = verified.tasks.iter().map(|task| task.task_id).collect();
    assert!(
        known.contains(&task_a) && known.contains(&task_b),
        "both tasks survive the restore: {known:?}"
    );
    assert_eq!(
        verified
            .continue_readiness
            .map(|readiness| readiness.can_continue),
        Some(true),
        "after a restore the retained directive is continuable again"
    );

    drop(stream);
    fixture.composed.shutdown().await?;
    stop_and_join_bounded(server, BOUNDED_STOP).await?;
    eprintln!("f5[{label}]: done");
    Ok(())
}

#[cfg(windows)]
async fn connect(endpoint: &LocalEndpoint) -> std::fs::File {
    let LocalEndpoint::NamedPipe(name) = endpoint else {
        unreachable!("windows test uses the named pipe transport")
    };
    let path = format!(r"\\.\pipe\{name}");
    let started = std::time::Instant::now();
    while started.elapsed() < CONNECT_BUDGET {
        if let Ok(file) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
        {
            return file;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    panic!(
        "named pipe {path} never became connectable after {:?}",
        started.elapsed()
    );
}

#[cfg(unix)]
async fn connect(endpoint: &LocalEndpoint) -> std::os::unix::net::UnixStream {
    let LocalEndpoint::UnixSocket(path) = endpoint else {
        unreachable!("unix test uses the UDS transport")
    };
    let started = std::time::Instant::now();
    while started.elapsed() < CONNECT_BUDGET {
        if let Ok(stream) = std::os::unix::net::UnixStream::connect(path) {
            return stream;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    panic!(
        "uds socket {} never became connectable after {:?}",
        path.display(),
        started.elapsed()
    );
}

#[cfg(windows)]
fn connect_blocking(endpoint: &LocalEndpoint) -> anyhow::Result<std::fs::File> {
    let LocalEndpoint::NamedPipe(name) = endpoint else {
        unreachable!("windows test uses the named pipe transport")
    };
    let path = format!(r"\\.\pipe\{name}");
    for _ in 0..50 {
        if let Ok(file) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
        {
            return Ok(file);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    anyhow::bail!("named pipe {path} never became connectable")
}

#[cfg(unix)]
fn connect_blocking(endpoint: &LocalEndpoint) -> anyhow::Result<std::os::unix::net::UnixStream> {
    let LocalEndpoint::UnixSocket(path) = endpoint else {
        unreachable!("unix test uses the UDS transport")
    };
    for _ in 0..50 {
        if let Ok(stream) = std::os::unix::net::UnixStream::connect(path) {
            return Ok(stream);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    anyhow::bail!("uds socket {} never became connectable", path.display())
}

// ---------------------------------------------------------------------------
// N1: long-lived host — bounded stop, grant revocation, endpoint safety.
// ---------------------------------------------------------------------------

/// Upper bound for a full stop: the host itself bounds the wind-down at
/// 2 x SHUTDOWN_GRACE plus the router's per-request deadline; the assertion
/// here just needs to be comfortably above that.
const BOUNDED_STOP: std::time::Duration = std::time::Duration::from_secs(20);

/// One host serving one endpoint on a live composed runtime.
struct TestServer {
    endpoint: LocalEndpoint,
    stop: Arc<AtomicBool>,
    registry: Arc<WorkControlSessionRegistry>,
    serve: std::thread::JoinHandle<anyhow::Result<()>>,
}

async fn start_server(
    fixture: &Composed,
    endpoint: LocalEndpoint,
    probe: bool,
) -> anyhow::Result<TestServer> {
    let handle: RuntimeHandle = fixture.composed.handle().clone();
    let registry = WorkControlSessionRegistry::new(handle.run_id());
    let plane = HostPlane {
        profile: negotiated_profile()?,
        handle,
        broker: Arc::clone(&fixture.broker),
        gate: Arc::clone(&fixture.gate),
        registry: Arc::clone(&registry),
        workspace: Arc::new(fixture.composed.workspace.clone()),
        checkpoints: Some(fixture.composed.instance.checkpoint_plane()),
        run_config: Some(test_run_config()),
    };
    let stop = Arc::new(AtomicBool::new(false));
    let server = HostServer {
        endpoint: endpoint.clone(),
        read_only: false,
        stop: Arc::clone(&stop),
    };
    let runtime = tokio::runtime::Handle::current();
    let serve = std::thread::spawn(move || server.serve(plane, runtime));
    let server = TestServer {
        endpoint,
        stop,
        registry,
        serve,
    };
    if probe {
        // One throwaway connection proves the endpoint is bound before the
        // test proceeds; it is served and closed like any client. If the
        // serve loop died before binding (e.g. the endpoint could not be
        // created), fail right now with its actual error instead of
        // waiting out the full connect budget on a pipe that can never
        // appear.
        let started = std::time::Instant::now();
        let mut connected = false;
        while started.elapsed() < CONNECT_BUDGET {
            if server.serve.is_finished() {
                let error = match server.serve.join() {
                    Ok(Ok(())) => "exited cleanly without ever binding".to_string(),
                    Ok(Err(error)) => format!("failed: {error:#}"),
                    Err(_) => "panicked".to_string(),
                };
                anyhow::bail!(
                    "host serve loop died before the endpoint became connectable: {error}"
                );
            }
            if try_connect_once(&server.endpoint) {
                connected = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        assert!(
            connected,
            "endpoint {:?} never became connectable within {CONNECT_BUDGET:?} (waited {:?}); \
             the serve thread is {}",
            server.endpoint,
            started.elapsed(),
            if server.serve.is_finished() {
                "dead (see earlier failure)"
            } else {
                "alive but never bound"
            }
        );
    }
    Ok(server)
}

/// The connect budget for the readiness probe: comfortably above any slow
/// runner's scheduling jitter, so a real failure is never mistaken for
/// slowness.
const CONNECT_BUDGET: std::time::Duration = std::time::Duration::from_secs(30);

/// One immediate, allocation-free connection attempt; `false` when the
/// endpoint is not (yet) accepting.
#[cfg(windows)]
fn try_connect_once(endpoint: &LocalEndpoint) -> bool {
    let LocalEndpoint::NamedPipe(name) = endpoint else {
        unreachable!("windows test uses the named pipe transport")
    };
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(format!(r"\\.\pipe\{name}"))
        .is_ok()
}

#[cfg(unix)]
fn try_connect_once(endpoint: &LocalEndpoint) -> bool {
    let LocalEndpoint::UnixSocket(path) = endpoint else {
        unreachable!("unix test uses the UDS transport")
    };
    std::os::unix::net::UnixStream::connect(path).is_ok()
}

/// The stop-path assertion: set the cooperative stop flag, poke the parked
/// accept loop with throwaway connections (the same stop/wake mechanism
/// the real Ctrl-C path uses — msys cannot deliver CTRL_C), and require the
/// serve thread to have exited `Ok` within `bound`. Returns the elapsed
/// time and the registry so callers can assert post-shutdown facts.
///
/// The pokes are fire-and-forget on purpose: if the endpoint stops accepting
/// because the serve loop already exited on its own, the join below is the
/// referee and surfaces the thread's actual outcome — a poke must never
/// spin out a connect budget on a dead pipe and panic ahead of that verdict.
async fn stop_and_join_bounded(
    server: TestServer,
    bound: std::time::Duration,
) -> anyhow::Result<(std::time::Duration, Arc<WorkControlSessionRegistry>)> {
    let started = std::time::Instant::now();
    server.stop.store(true, Ordering::SeqCst);
    let poke = {
        let endpoint = server.endpoint.clone();
        tokio::spawn(async move {
            while !try_connect_once(&endpoint) {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        })
    };
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done_tx.send(server.serve.join());
    });
    let verdict = match done_rx.recv_timeout(bound) {
        Ok(joined) => joined
            .map_err(|_| anyhow::anyhow!("serve thread panicked"))?
            .map(|()| (started.elapsed(), server.registry)),
        Err(_) => Err(anyhow::anyhow!(
            "serve loop did not exit within {bound:?} (still running after {:?})",
            started.elapsed()
        )),
    };
    poke.abort();
    verdict
}

/// Polls until every installed session grant has been revoked (the
/// registry must return to its baseline) within the deadline.
async fn assert_registry_drained(registry: &WorkControlSessionRegistry) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while registry.live_sessions() > 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "session grants did not revoke: {} still installed",
            registry.live_sessions()
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(
        registry.live_sessions(),
        0,
        "registry must return to baseline"
    );
}

/// Criterion 1: two parallel clients are served concurrently, each
/// connection getting its own correlated answer on its own wire regardless
/// of order. The mutation goes through client A only — the runtime has a
/// single actor, so a second concurrent submit would be refused by design
/// ("a turn is already running"); B exercises the served read plane while
/// A's submit is in flight.
async fn two_clients_serve_independently(endpoint: LocalEndpoint) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let fixture = compose_workspace(dir.path()).await?;
    fixture.composed.instance.start().await?;
    let server = start_server(&fixture, endpoint, true).await?;

    let mut client_a = connect(&server.endpoint).await;
    let mut client_b = connect(&server.endpoint).await;
    let request_a = request(
        "work",
        "submit",
        WorkSubmitRequest {
            goal: "host e2e: client a".into(),
            client_request_id: "two-a".into(),
        },
    );
    let request_b = request("work", "snapshot", WorkSnapshotRequest {});
    agent_host::write_frame(&mut client_a, &serde_json::to_vec(&request_a)?)?;
    agent_host::write_frame(&mut client_b, &serde_json::to_vec(&request_b)?)?;
    // Read B first: B's snapshot answer must arrive on B's wire with B's
    // correlation even though A connected and wrote first — no cross-talk,
    // no queueing behind the other connection.
    let answered_b: PlatformResponse<WorkSnapshotResponse> =
        read_response(&mut client_b, &request_b.request_id)?;
    let answered_a: PlatformResponse<WorkSubmitResponse> =
        read_response(&mut client_a, &request_a.request_id)?;
    let snapshot_b = expect_value(answered_b);
    let submitted_a = expect_value(answered_a);
    assert_eq!(submitted_a.disposition, WorkSubmitDisposition::Accepted);
    assert!(snapshot_b.run_started, "B is served on the live run");

    // And in the other order: A's served read does not disturb B's wire.
    let follow_up_a = request("work", "snapshot", WorkSnapshotRequest {});
    let follow_up_b = request("work", "snapshot", WorkSnapshotRequest {});
    agent_host::write_frame(&mut client_a, &serde_json::to_vec(&follow_up_a)?)?;
    agent_host::write_frame(&mut client_b, &serde_json::to_vec(&follow_up_b)?)?;
    let second_b: PlatformResponse<WorkSnapshotResponse> =
        read_response(&mut client_b, &follow_up_b.request_id)?;
    let second_a: PlatformResponse<WorkSnapshotResponse> =
        read_response(&mut client_a, &follow_up_a.request_id)?;
    assert!(expect_value(second_b).run_started);
    assert!(expect_value(second_a).run_started);

    drop(client_a);
    drop(client_b);
    fixture.composed.shutdown().await?;
    stop_and_join_bounded(server, BOUNDED_STOP).await?;
    Ok(())
}

/// Criterion 2: sequential connect/disconnect past the old 64-slot cap —
/// every disconnect must revoke its session grant, so the registry returns
/// to its baseline instead of the 65th install panicking the accept loop.
async fn grants_revoke_on_disconnect(endpoint: LocalEndpoint) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let fixture = compose_workspace(dir.path()).await?;
    fixture.composed.instance.start().await?;
    // The first client also checks readiness. A throwaway probe could still
    // hold its grant when the baseline assertion runs.
    let server = start_server(&fixture, endpoint, false).await?;
    assert_eq!(
        server.registry.live_sessions(),
        0,
        "a fresh host starts at the baseline"
    );

    for _ in 0..70 {
        let mut stream = connect(&server.endpoint).await;
        let snapshot = expect_value(exchange::<_, _, WorkSnapshotResponse>(
            &mut stream,
            &request("work", "snapshot", WorkSnapshotRequest {}),
        )?);
        assert!(snapshot.run_started);
        drop(stream);
    }

    assert_registry_drained(&server.registry).await;
    fixture.composed.shutdown().await?;
    stop_and_join_bounded(server, BOUNDED_STOP).await?;
    Ok(())
}

/// Criterion 3a: with no client at all, the stop path exits in bounded time.
async fn stop_is_bounded_with_no_client(endpoint: LocalEndpoint) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let fixture = compose_workspace(dir.path()).await?;
    fixture.composed.instance.start().await?;
    let server = start_server(&fixture, endpoint, true).await?;
    let (elapsed, registry) = stop_and_join_bounded(server, BOUNDED_STOP).await?;
    eprintln!("stop with no client took {elapsed:?}");
    assert_registry_drained(&registry).await;
    fixture.composed.shutdown().await?;
    Ok(())
}

/// Criterion 3b: a half-frame client (parked mid-header read) and a
/// slow-read client (answered, then parked waiting for a frame that never
/// comes) must not hold the stop path past its bound. Both connections stay
/// open across the stop; the wind-down settles then cancels them.
async fn stop_is_bounded_with_hostile_clients(endpoint: LocalEndpoint) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let fixture = compose_workspace(dir.path()).await?;
    fixture.composed.instance.start().await?;
    let server = start_server(&fixture, endpoint, true).await?;

    // Half-frame: two bytes of the four-byte header, then silence.
    let mut half_frame = connect(&server.endpoint).await;
    half_frame.write_all(&[0x00, 0x00])?;
    // Slow reader: a full request whose response is never read.
    let mut slow_reader = connect(&server.endpoint).await;
    agent_host::write_frame(
        &mut slow_reader,
        &serde_json::to_vec(&request("work", "snapshot", WorkSnapshotRequest {}))?,
    )?;
    // Let both workers reach their parked reads.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    fixture.composed.shutdown().await?;
    let (elapsed, registry) = stop_and_join_bounded(server, BOUNDED_STOP).await?;
    eprintln!("stop with hostile clients took {elapsed:?}");
    // The shutdown-driven cancel path must release both grants too.
    assert_registry_drained(&registry).await;
    Ok(())
}

// ---------------------------------------------------------------------------
// N3: the subscribed event stream reaches the connection that asked for it.
// ---------------------------------------------------------------------------

/// One inbound frame, demultiplexed: server-initiated event notifications
/// are decoded straight into the typed [`WorkEventNotification`] DTO, while
/// responses keep their correlation id for the caller to match. Every frame
/// is decoded strictly, so a single interleaved or corrupted byte fails the
/// test instead of smuggling a wrong message through.
enum Incoming {
    Response {
        request_id: Option<RequestId>,
        payload: serde_json::Value,
    },
    Notification(Box<PlatformEnvelope<WorkEventNotification>>),
}

/// Upper bound for one parked read in the notification loops: a regression
/// that stops event delivery must fail the test, not hang it.
const NOTIFICATION_BOUND: std::time::Duration = std::time::Duration::from_secs(5);

/// The e2e stream types can each produce an independent handle to the same
/// connection, which is how a parked read gets bounded from the side.
trait TryCloneStream: Read + Write + Sized {
    // Windows-side event drills clone the stream; unix drills only need the
    // read deadline, so on unix this method is intentionally uncalled.
    #[allow(dead_code)]
    fn try_clone_stream(&self) -> anyhow::Result<Self>;

    /// Bounds the NEXT read on this connection so a silent peer fails the
    /// test instead of hanging it.
    fn arm_read_deadline(&self, bound: std::time::Duration) -> anyhow::Result<()>;
}

#[cfg(windows)]
impl TryCloneStream for std::fs::File {
    fn try_clone_stream(&self) -> anyhow::Result<Self> {
        Ok(self.try_clone()?)
    }

    fn arm_read_deadline(&self, _bound: std::time::Duration) -> anyhow::Result<()> {
        // std has no pipe read deadline; the CancelIoEx watchdog in
        // [`read_incoming_bounded`] provides the bound instead.
        Ok(())
    }
}

#[cfg(unix)]
impl TryCloneStream for std::os::unix::net::UnixStream {
    fn try_clone_stream(&self) -> anyhow::Result<Self> {
        Ok(self.try_clone()?)
    }

    fn arm_read_deadline(&self, bound: std::time::Duration) -> anyhow::Result<()> {
        self.set_read_timeout(Some(bound))?;
        Ok(())
    }
}

/// Reads one incoming frame with a bounded wait; `Ok(None)` when the bound
/// expired without a frame. On Windows the read is interrupted with
/// `CancelIoEx` through a duplicate of the pipe's file object (the same
/// file-object rule the host's request loop works around); on Unix a read
/// timeout is installed on the socket through the duplicate.
#[cfg(windows)]
fn read_incoming_bounded<S>(
    stream: &mut S,
    bound: std::time::Duration,
) -> anyhow::Result<Option<Incoming>>
where
    S: TryCloneStream + std::os::windows::io::AsRawHandle + Send + 'static,
{
    stream.arm_read_deadline(bound)?;
    let interrupt = stream.try_clone_stream()?;
    std::thread::spawn(move || {
        std::thread::sleep(bound);
        unsafe {
            windows_sys::Win32::System::IO::CancelIoEx(
                interrupt.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE,
                std::ptr::null(),
            );
        }
    });
    match read_incoming(stream) {
        Ok(incoming) => Ok(Some(incoming)),
        Err(error) => {
            let bounded = error.downcast_ref::<std::io::Error>().is_some_and(|io| {
                io.raw_os_error()
                    == Some(windows_sys::Win32::Foundation::ERROR_OPERATION_ABORTED as i32)
            });
            if bounded { Ok(None) } else { Err(error) }
        }
    }
}

#[cfg(unix)]
fn read_incoming_bounded<S: TryCloneStream>(
    stream: &mut S,
    bound: std::time::Duration,
) -> anyhow::Result<Option<Incoming>> {
    stream.arm_read_deadline(bound)?;
    match read_incoming(stream) {
        Ok(incoming) => Ok(Some(incoming)),
        Err(error) => {
            let bounded = error.downcast_ref::<std::io::Error>().is_some_and(|io| {
                matches!(
                    io.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                )
            });
            if bounded { Ok(None) } else { Err(error) }
        }
    }
}

fn read_incoming<S: Read + Write>(stream: &mut S) -> anyhow::Result<Incoming> {
    let frame = agent_host::read_frame(stream)?
        .ok_or_else(|| anyhow::anyhow!("connection closed before a frame"))?;
    let envelope = serde_json::from_slice::<PlatformEnvelope<serde_json::Value>>(&frame)?;
    if envelope.kind == EnvelopeKind::Notification {
        assert_eq!(
            (
                envelope.route.namespace.as_str(),
                envelope.route.operation.as_str()
            ),
            ("work", "event"),
            "notifications must arrive on the work/event route"
        );
        assert!(
            envelope.request_id.is_none(),
            "a notification must not carry request correlation"
        );
        let typed = serde_json::from_slice::<PlatformEnvelope<WorkEventNotification>>(&frame)
            .expect("notification frame must decode into the typed DTO");
        return Ok(Incoming::Notification(Box::new(typed)));
    }
    assert_eq!(
        envelope.kind,
        EnvelopeKind::Response,
        "unexpected frame kind"
    );
    Ok(Incoming::Response {
        request_id: envelope.request_id,
        payload: envelope.payload,
    })
}

/// Reads frames until the response matching `request_id` arrives,
/// collecting any event notifications seen along the way — the server may
/// legitimately interleave notifications between a request and its answer.
fn read_response_collecting<R: serde::de::DeserializeOwned>(
    stream: &mut (impl Read + Write),
    request_id: &Option<RequestId>,
    notifications: &mut Vec<PlatformEnvelope<WorkEventNotification>>,
) -> anyhow::Result<PlatformResponse<R>> {
    loop {
        match read_incoming(stream)? {
            Incoming::Notification(notification) => notifications.push(*notification),
            Incoming::Response {
                request_id: got,
                payload,
            } => {
                assert_eq!(&got, request_id, "correlated response");
                return Ok(serde_json::from_value(payload)?);
            }
        }
    }
}

/// Checks one notification against the subscribe handshake's contract:
/// typed envelope, this run, non-decreasing cursor, and the B1 kind split —
/// a durable fact is strictly above the snapshot watermark (no loss, no
/// double-count against the snapshot), while live-only progress repeats the
/// preceding durable cursor and may sit at or below it.
fn assert_notification(
    notification: &PlatformEnvelope<WorkEventNotification>,
    run_id: agent_contracts::RunId,
    watermark: u64,
    previous_seq: Option<u64>,
) {
    assert_eq!(notification.kind, EnvelopeKind::Notification);
    assert!(notification.route.is_work_event());
    assert!(notification.request_id.is_none());
    let envelope = &notification.payload.envelope;
    assert_eq!(envelope.run_id, run_id, "events must carry this run's id");
    assert!(
        envelope.seq > watermark || envelope.event.is_live_only(),
        "durable event seq {} must be above the handshake watermark {watermark}",
        envelope.seq
    );
    if let Some(previous_seq) = previous_seq {
        assert!(
            envelope.seq >= previous_seq,
            "the forwarded stream must be cursor-ordered ({} after {previous_seq})",
            envelope.seq
        );
    }
}

/// N3 criterion 1: subscribe on a live host, drive real work through the
/// runtime, and receive typed runtime-event notifications on the same
/// connection — responses and notifications interleaved on one wire without
/// corrupting each other, including while the subscriber is completely idle.
async fn subscribe_delivers_runtime_events(endpoint: LocalEndpoint) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let fixture = compose_workspace(dir.path()).await?;
    fixture.composed.instance.start().await?;
    let run_id = fixture.composed.handle().run_id();
    let server = start_server(&fixture, endpoint, true).await?;

    let mut stream = connect(&server.endpoint).await;
    let mut notifications: Vec<PlatformEnvelope<WorkEventNotification>> = Vec::new();

    // Subscribe: the receipt carries the stream's starting watermark.
    let subscribe = request(
        "work",
        "subscribe",
        WorkSubscribeRequest {
            replay_after_seq: None,
        },
    );
    agent_host::write_frame(&mut stream, &serde_json::to_vec(&subscribe)?)?;
    let subscribed = expect_value(read_response_collecting::<WorkSubscribeResponse>(
        &mut stream,
        &subscribe.request_id,
        &mut notifications,
    )?);
    assert!(
        !subscribed.resync_required,
        "a fresh subscribe never needs resync"
    );
    let watermark = subscribed.watermark;

    // Drive real work: the submit journals runtime events, which must reach
    // this connection as typed notifications (possibly interleaved with the
    // submit receipt itself).
    let submit = request(
        "work",
        "submit",
        WorkSubmitRequest {
            goal: "host e2e: subscribe then submit".into(),
            client_request_id: "n3-events-1".into(),
        },
    );
    agent_host::write_frame(&mut stream, &serde_json::to_vec(&submit)?)?;
    let submitted = expect_value(read_response_collecting::<WorkSubmitResponse>(
        &mut stream,
        &submit.request_id,
        &mut notifications,
    )?);
    assert_eq!(submitted.disposition, WorkSubmitDisposition::Accepted);
    let _ = submitted.task_id;

    // Collect the first events with a bounded wait per frame, so a
    // regression that stops event delivery fails instead of hanging. The
    // probe below continues the task, which requires the submitted turn to
    // have actually ended — wait for its TurnCompleted instead of racing
    // the turn tail on wall-clock luck (W04 made the in-turn window wider
    // by moving before-model maintenance onto a spawned operation).
    let mut saw_turn_completed = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while notifications.len() < 3 || !saw_turn_completed {
        assert!(
            std::time::Instant::now() < deadline,
            "expected runtime event notifications after submit"
        );
        match read_incoming_bounded(&mut stream, NOTIFICATION_BOUND)? {
            Some(Incoming::Notification(notification)) => {
                if matches!(
                    notification.payload.envelope.event,
                    agent_contracts::RuntimeEvent::TurnCompleted
                ) {
                    saw_turn_completed = true;
                }
                notifications.push(*notification);
            }
            Some(Incoming::Response { .. }) => {}
            None => continue,
        }
    }
    for (index, notification) in notifications.iter().enumerate() {
        assert_notification(
            notification,
            run_id,
            watermark,
            if index == 0 {
                None
            } else {
                Some(notifications[index - 1].payload.envelope.seq)
            },
        );
    }

    // Idle delivery: with this connection parked and sending nothing, a
    // second client drives fresh work (continue starts a new turn); the
    // subscriber must still receive the resulting events. This is the
    // regression guard for the named-pipe file-object rule: non-overlapped
    // I/O on one pipe instance serializes across handle duplicates, so a
    // request loop parked in a plain read would starve the forwarder.
    let before_idle = notifications.len();
    let probe_endpoint = server.endpoint.clone();
    let probe = std::thread::spawn(move || -> anyhow::Result<()> {
        let mut probe_client = connect_blocking(&probe_endpoint)?;
        let cont = request("work", "continue", WorkContinueRequest::default());
        agent_host::write_frame(&mut probe_client, &serde_json::to_vec(&cont)?)?;
        let mut ignored = Vec::new();
        let response = read_response_collecting::<WorkContinueResponse>(
            &mut probe_client,
            &cont.request_id,
            &mut ignored,
        )?;
        expect_value(response);
        Ok(())
    });
    let idle_deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while notifications.len() == before_idle {
        assert!(
            std::time::Instant::now() < idle_deadline,
            "an idle subscriber received no event within the deadline; \
             the forwarder is starved by the parked request loop"
        );
        match read_incoming_bounded(&mut stream, NOTIFICATION_BOUND)? {
            Some(Incoming::Notification(notification)) => notifications.push(*notification),
            Some(Incoming::Response { .. }) => {}
            None => continue,
        }
    }
    assert_notification(
        notifications.last().expect("idle notification collected"),
        run_id,
        watermark,
        None,
    );
    probe
        .join()
        .map_err(|_| anyhow::anyhow!("probe thread panicked"))??;

    // And the wire is still a working response plane after the event burst.
    let snapshot = request("work", "snapshot", WorkSnapshotRequest {});
    agent_host::write_frame(&mut stream, &serde_json::to_vec(&snapshot)?)?;
    let snapshot = expect_value(read_response_collecting::<WorkSnapshotResponse>(
        &mut stream,
        &snapshot.request_id,
        &mut notifications,
    )?);
    assert!(snapshot.run_started);
    assert!(
        snapshot.watermark > watermark,
        "the runtime's cursor must have advanced past the handshake watermark"
    );

    drop(stream);
    assert_registry_drained(&server.registry).await;
    fixture.composed.shutdown().await?;
    stop_and_join_bounded(server, BOUNDED_STOP).await?;
    Ok(())
}

/// N3 criterion 2: a subscriber that stops reading its socket must not
/// block other clients or the bounded stop. The host's queue for it is the
/// runtime's own bounded broadcast channel plus the kernel buffer — never
/// unbounded host memory — and the wind-down cancels its forwarder through
/// the same interrupt path as every other parked connection.
struct CancelledByOperatorModel(Arc<tokio::sync::Notify>);

#[async_trait::async_trait]
impl agent_contracts::ModelTransport for CancelledByOperatorModel {
    fn capabilities(&self) -> agent_contracts::ModelCapabilities {
        agent_contracts::ModelCapabilities::default()
    }

    async fn complete(
        &self,
        request: agent_contracts::ModelRequest,
    ) -> agent_contracts::AgentResult<agent_contracts::ModelOutput> {
        self.0.notify_one();
        request.cancel.cancelled().await;
        Err(agent_contracts::AgentError::Cancelled)
    }
}

async fn slow_subscriber_never_blocks_service_or_stop(
    endpoint: LocalEndpoint,
) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    // Hold an actual model operation so cancellation cannot race a mandatory
    // turn-commit transaction, whose honest outcome is RecoveryRequired.
    let started = Arc::new(tokio::sync::Notify::new());
    let fixture = compose_workspace_with_model(
        dir.path(),
        Arc::new(CancelledByOperatorModel(started.clone())),
    )
    .await?;
    fixture.composed.instance.start().await?;
    let server = start_server(&fixture, endpoint, true).await?;

    // The slow subscriber: completes the subscribe handshake, then never
    // reads another byte and never goes away.
    let mut slow = connect(&server.endpoint).await;
    let subscribe = request(
        "work",
        "subscribe",
        WorkSubscribeRequest {
            replay_after_seq: None,
        },
    );
    agent_host::write_frame(&mut slow, &serde_json::to_vec(&subscribe)?)?;
    let mut ignored = Vec::new();
    let subscribed: PlatformResponse<WorkSubscribeResponse> =
        read_response_collecting(&mut slow, &subscribe.request_id, &mut ignored)?;
    assert!(expect_value(subscribed).watermark > 0, "the run is live");
    assert!(ignored.is_empty(), "nothing else flows on a quiet run");

    // A healthy client is served while the silent subscriber exists.
    let mut healthy = connect(&server.endpoint).await;
    let before = expect_value(exchange::<_, _, WorkSnapshotResponse>(
        &mut healthy,
        &request("work", "snapshot", WorkSnapshotRequest {}),
    )?);
    let submitted = expect_value(exchange::<_, _, WorkSubmitResponse>(
        &mut healthy,
        &request(
            "work",
            "submit",
            WorkSubmitRequest {
                goal: "host e2e: events nobody reads".into(),
                client_request_id: "n3-slow-1".into(),
            },
        ),
    )?);
    assert_eq!(submitted.disposition, WorkSubmitDisposition::Accepted);
    tokio::time::timeout(std::time::Duration::from_secs(10), started.notified()).await?;
    // Real runtime events now flow into the slow subscriber's forwarder.
    // The healthy client keeps getting prompt, correlated answers.
    for _ in 0..3 {
        let snapshot = expect_value(exchange::<_, _, WorkSnapshotResponse>(
            &mut healthy,
            &request("work", "snapshot", WorkSnapshotRequest {}),
        )?);
        assert!(snapshot.run_started);
    }
    let cancelled = expect_value(exchange::<_, _, WorkCancelResponse>(
        &mut healthy,
        &request("work", "cancel", WorkCancelRequest::default()),
    )?);
    assert!(matches!(
        cancelled.ack,
        agent_contracts::TurnCancelAck::Cancelled { .. }
            | agent_contracts::TurnCancelAck::NoActiveTurn
    ));
    let after = expect_value(exchange::<_, _, WorkSnapshotResponse>(
        &mut healthy,
        &request("work", "snapshot", WorkSnapshotRequest {}),
    )?);
    assert!(
        after.watermark > before.watermark,
        "real runtime events must have been emitted for the forwarder to consume"
    );

    // The healthy client leaves; the silent subscriber stays parked across
    // the stop. Shutdown must remain bounded and every grant must revoke.
    drop(healthy);
    fixture.composed.shutdown().await?;
    let (elapsed, registry) = stop_and_join_bounded(server, BOUNDED_STOP).await?;
    eprintln!("stop with a silent subscriber took {elapsed:?}");
    assert_registry_drained(&registry).await;
    Ok(())
}

/// B2 RETYPED: a run-scoped request that arrives carrying a tool-operation
/// work identity gets the structured protocol rejection — the retype step
/// must hand the validator the envelope the client actually sent, not a
/// cleaned copy. The rejection is a paired response on the same connection,
/// which stays usable afterwards.
async fn run_scoped_request_with_work_identity_is_rejected(
    endpoint: LocalEndpoint,
) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let fixture = compose_workspace(dir.path()).await?;
    fixture.composed.instance.start().await?;
    let server = start_server(&fixture, endpoint, true).await?;

    let mut stream = connect(&server.endpoint).await;
    let mut carrying_work = request(
        "work",
        "submit",
        WorkSubmitRequest {
            goal: "host e2e: retyped envelope drill".into(),
            client_request_id: "e2e-retyped-1".into(),
        },
    );
    carrying_work.work = Some(agent_platform_protocol::WorkIdentity {
        run_id: agent_contracts::RunId::new(),
        task_id: None,
        turn_id: None,
        scope_id: None,
        operation_id: agent_contracts::OperationId::new(),
        generation: 0,
        attempt: agent_platform_protocol::Attempt::new(1).unwrap(),
        call_id: None,
        effect_id: None,
        argument_digest: agent_platform_protocol::ArgumentDigest::from_bytes([0x22; 32]),
        deadline_remaining_ms: agent_platform_protocol::DeadlineRemainingMs::new(30_000).unwrap(),
        authority_ref: None,
    });

    let rejected = exchange::<_, _, serde_json::Value>(&mut stream, &carrying_work)?;
    match rejected {
        PlatformResponse::Error { error } => {
            assert_eq!(
                error.class,
                agent_platform_protocol::PlatformErrorClass::Protocol
            );
            assert_eq!(error.code, "protocol.request_invalid");
            assert!(
                error.message.contains("run-scoped"),
                "the rejection must name the run-scoped work violation: {}",
                error.message
            );
        }
        PlatformResponse::Success { .. } => {
            panic!("a run-scoped request carrying a work identity must be rejected")
        }
    }

    // The structured rejection is not a teardown: the same connection keeps
    // serving legal requests (and the rejected goal was never admitted).
    let snapshot = expect_value(exchange::<_, _, WorkSnapshotResponse>(
        &mut stream,
        &request("work", "snapshot", WorkSnapshotRequest {}),
    )?);
    assert!(
        snapshot.focus.is_none(),
        "the rejected submission must not have created a focus"
    );

    drop(stream);
    fixture.composed.shutdown().await?;
    let (elapsed, registry) = stop_and_join_bounded(server, BOUNDED_STOP).await?;
    eprintln!("stop after the retyped drill took {elapsed:?}");
    assert_registry_drained(&registry).await;
    Ok(())
}

/// Public work text must reach typed validation without inheriting the
/// decoder's much smaller metadata-string budget. Both transports exercise
/// identical long-text handling, exact retained bodies, and recoverable
/// rejections on the same connection. New task goals still obey the
/// runtime's separate 2,000-character anchor bound; steering uses the full
/// directive budget without changing that business rule.
async fn work_text_limits_preserve_connection(endpoint: LocalEndpoint) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let fixture = compose_workspace(dir.path()).await?;
    fixture.composed.instance.start().await?;
    let server = start_server(&fixture, endpoint, true).await?;
    let mut stream = connect(&server.endpoint).await;

    // Keep all fallible exchanges inside this result so the known RED
    // disconnect still shuts down the runtime and joins the host thread.
    let result = async {
        for (label, text) in [("ascii", "a".repeat(20_000)), ("utf8", "汉".repeat(8_000))] {
            let before_long_goal = expect_value(exchange::<_, _, WorkSnapshotResponse>(
                &mut stream,
                &request("work", "snapshot", WorkSnapshotRequest {}),
            )?);
            // This text is legal at the protocol boundary but exceeds the
            // existing task-anchor limit. The typed domain refusal must
            // survive transport and must leave the task catalog untouched.
            let long_goal = exchange::<_, _, WorkSubmitResponse>(
                &mut stream,
                &request(
                    "work",
                    "submit",
                    WorkSubmitRequest {
                        goal: format!("submit-{label}:{text}:complete"),
                        client_request_id: format!("e2e-anchor-limit-{label}"),
                    },
                ),
            )?;
            match long_goal {
                PlatformResponse::Error { error } => {
                    anyhow::ensure!(error.class == agent_platform_protocol::PlatformErrorClass::Domain);
                    anyhow::ensure!(error.code == "work.rejected");
                    anyhow::ensure!(error.message.contains("task goal"));
                }
                PlatformResponse::Success { .. } => anyhow::bail!("oversized task anchor accepted"),
            }
            let after_long_goal = expect_value(exchange::<_, _, WorkSnapshotResponse>(
                &mut stream,
                &request("work", "snapshot", WorkSnapshotRequest {}),
            )?);
            anyhow::ensure!(after_long_goal == before_long_goal,
                "domain refusal must not admit the long {label} task goal");

            // The UTF-8 goal is below 2,000 characters but above 4,096
            // bytes, so it exercises accepted submission past the old
            // decoder cap without weakening the task-anchor invariant.
            let goal_body = if label == "ascii" { "a".repeat(1_900) } else { "汉".repeat(1_900) };
            let goal = format!("submit-{label}:{goal_body}:complete");
            let submitted = match exchange::<_, _, WorkSubmitResponse>(
                &mut stream,
                &request(
                    "work",
                    "submit",
                    WorkSubmitRequest {
                        goal: goal.clone(),
                        client_request_id: format!("e2e-long-text-{label}"),
                    },
                ),
            )? {
                PlatformResponse::Success { value } => value,
                PlatformResponse::Error { error } => anyhow::bail!("legal {label} submit: {error:?}"),
            };
            anyhow::ensure!(submitted.disposition == WorkSubmitDisposition::Accepted);
            let task_id = submitted.task_id;
            wait_until_not_running(&mut stream, "long submitted text").await?;
            let detail = expect_value(exchange::<_, _, WorkTaskDetailResponse>(
                &mut stream,
                &request("work", "task_detail", WorkTaskDetailRequest { task_id }),
            )?);
            anyhow::ensure!(
                detail.task_id == task_id && detail.goal == goal,
                "public task detail must retain the complete {label} goal"
            );
            assert_retained_work_text(&fixture, task_id, &goal).await?;

            let instruction = format!("steer-{label}:{text}:complete");
            let steered = match exchange::<_, _, WorkSteerResponse>(
                &mut stream,
                &request(
                    "work",
                    "steer",
                    WorkSteerRequest {
                        instruction: instruction.clone(),
                        expected_task_id: Some(task_id),
                    },
                ),
            )? {
                PlatformResponse::Success { value } => value,
                PlatformResponse::Error { error } => anyhow::bail!("legal {label} steer: {error:?}"),
            };
            anyhow::ensure!(matches!(
                steered.disposition,
                WorkSteerDisposition::Applied | WorkSteerDisposition::Queued
            ));
            anyhow::ensure!(
                steered.task_id == Some(task_id),
                "long steering text must reach its expected task"
            );
            wait_until_not_running(&mut stream, "long steering text").await?;
            assert_retained_work_text(&fixture, task_id, &instruction).await?;

            // The ASCII case exceeds only the character cap; the UTF-8
            // case exceeds only the byte cap. Test both mutation routes.
            let oversized = if label == "ascii" {
                "x".repeat(agent_platform_protocol::MAX_WORK_GOAL_CHARS + 1)
            } else {
                "汉".repeat(agent_platform_protocol::MAX_WORK_GOAL_BYTES / 3 + 1)
            };
            let before = expect_value(exchange::<_, _, WorkSnapshotResponse>(
                &mut stream,
                &request("work", "snapshot", WorkSnapshotRequest {}),
            )?);
            for (operation, payload, field) in [
                (
                    "submit",
                    json!({
                        "goal": oversized,
                        "client_request_id": format!("e2e-rejected-text-{label}"),
                    }),
                    "work.submit.goal",
                ),
                (
                    "steer",
                    json!({
                        "instruction": oversized,
                        "expected_task_id": task_id,
                    }),
                    "work.steer.instruction",
                ),
            ] {
                let rejected = exchange::<_, _, serde_json::Value>(
                    &mut stream,
                    &request("work", operation, payload),
                )?;
                match rejected {
                    PlatformResponse::Error { error } => {
                        anyhow::ensure!(
                            error.class == agent_platform_protocol::PlatformErrorClass::Protocol
                        );
                        anyhow::ensure!(error.code == "protocol.request_invalid");
                        anyhow::ensure!(
                            error.message.contains(field),
                            "typed rejection must identify {field}: {}",
                            error.message
                        );
                    }
                    PlatformResponse::Success { .. } => {
                        anyhow::bail!("oversized {label} {operation} unexpectedly succeeded")
                    }
                }
                // exchange checks response correlation. This next public
                // read proves the same stream survived, and an unchanged
                // event watermark proves no rejected input was applied.
                let after = expect_value(exchange::<_, _, WorkSnapshotResponse>(
                    &mut stream,
                    &request("work", "snapshot", WorkSnapshotRequest {}),
                )?);
                anyhow::ensure!(
                    after == before,
                    "rejected {label} {operation} must not alter runtime state or admit a task/input"
                );
            }
            assert_retained_work_text(&fixture, task_id, &instruction).await?;
        }
        Ok::<(), anyhow::Error>(())
    }
    .await;

    drop(stream);
    let shutdown = fixture.composed.shutdown().await;
    let stopped = stop_and_join_bounded(server, BOUNDED_STOP).await;
    result?;
    shutdown?;
    let (_, registry) = stopped?;
    assert_registry_drained(&registry).await;
    Ok(())
}

/// Read the runtime's retained instruction identity after the public
/// exchange; a bounded anchor preview cannot prove that text was uncut.
async fn assert_retained_work_text(
    fixture: &Composed,
    task_id: agent_contracts::TaskId,
    expected: &str,
) -> anyhow::Result<()> {
    let checkpoint = fixture.composed.instance.checkpoint().await?;
    let task = checkpoint
        .tasks
        .tasks
        .iter()
        .find(|task| task.id == task_id)
        .ok_or_else(|| anyhow::anyhow!("accepted task absent from checkpoint"))?;
    let directive = task
        .current_directive
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("accepted instruction was not retained"))?;
    anyhow::ensure!(directive.input.task_id == Some(task_id));
    anyhow::ensure!(
        directive.input.bytes == expected.len() as u64,
        "retained instruction byte count must cover the complete body"
    );
    let expected_digest =
        agent_contracts::ContentDigest::sha256_bytes(expected.as_bytes()).to_string();
    anyhow::ensure!(
        directive.input.digest.as_deref() == Some(expected_digest.as_str()),
        "retained instruction digest must cover the complete body"
    );
    Ok(())
}

// multi_thread on purpose: the client side of this drill uses blocking
// std IO; on the default current_thread test runtime that would freeze the
// whole runtime and deadlock the server-side block_on calls.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn named_pipe_end_to_end_work_plane() {
    let name = format!("focus-agent-e2e-{}", uuid_like());
    run_e2e(LocalEndpoint::NamedPipe(name), "named-pipe")
        .await
        .unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn unix_socket_end_to_end_work_plane() {
    let path = std::env::temp_dir().join(format!("focus-agent-e2e-{}.sock", uuid_like()));
    run_e2e(LocalEndpoint::UnixSocket(path), "uds")
        .await
        .unwrap();
}

/// F5: the whole long-flow control loop on the desktop client's transport.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn named_pipe_long_flow_controls_close_the_loop() {
    long_flow_controls_close_the_loop(
        LocalEndpoint::NamedPipe(format!("focus-agent-e2e-f5-{}", uuid_like())),
        "named-pipe",
    )
    .await
    .unwrap();
}

/// F5: the same loop on the Linux transport CI serves.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn unix_socket_long_flow_controls_close_the_loop() {
    long_flow_controls_close_the_loop(
        LocalEndpoint::UnixSocket(
            std::env::temp_dir().join(format!("focus-agent-e2e-f5-{}.sock", uuid_like())),
        ),
        "uds",
    )
    .await
    .unwrap();
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn named_pipe_serves_two_clients_concurrently() {
    two_clients_serve_independently(LocalEndpoint::NamedPipe(format!(
        "focus-agent-e2e-two-{}",
        uuid_like()
    )))
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn unix_socket_serves_two_clients_concurrently() {
    two_clients_serve_independently(LocalEndpoint::UnixSocket(
        std::env::temp_dir().join(format!("focus-agent-e2e-two-{}.sock", uuid_like())),
    ))
    .await
    .unwrap();
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn named_pipe_grants_revoke_on_disconnect() {
    grants_revoke_on_disconnect(LocalEndpoint::NamedPipe(format!(
        "focus-agent-e2e-revoke-{}",
        uuid_like()
    )))
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn unix_socket_grants_revoke_on_disconnect() {
    grants_revoke_on_disconnect(LocalEndpoint::UnixSocket(
        std::env::temp_dir().join(format!("focus-agent-e2e-revoke-{}.sock", uuid_like())),
    ))
    .await
    .unwrap();
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn named_pipe_stop_is_bounded_with_no_client() {
    stop_is_bounded_with_no_client(LocalEndpoint::NamedPipe(format!(
        "focus-agent-e2e-stop-idle-{}",
        uuid_like()
    )))
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn unix_socket_stop_is_bounded_with_no_client() {
    stop_is_bounded_with_no_client(LocalEndpoint::UnixSocket(
        std::env::temp_dir().join(format!("focus-agent-e2e-stop-idle-{}.sock", uuid_like())),
    ))
    .await
    .unwrap();
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn named_pipe_stop_is_bounded_with_hostile_clients() {
    stop_is_bounded_with_hostile_clients(LocalEndpoint::NamedPipe(format!(
        "focus-agent-e2e-stop-hostile-{}",
        uuid_like()
    )))
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn unix_socket_stop_is_bounded_with_hostile_clients() {
    stop_is_bounded_with_hostile_clients(LocalEndpoint::UnixSocket(
        std::env::temp_dir().join(format!("focus-agent-e2e-stop-hostile-{}.sock", uuid_like())),
    ))
    .await
    .unwrap();
}

/// A regular file squatting the endpoint path must refuse startup and stay
/// untouched — the host never deletes something it cannot prove it owns.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn unix_socket_refuses_a_regular_file_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("occupied.sock");
    std::fs::write(&path, b"precious user data").unwrap();
    let fixture = compose_workspace(dir.path()).await.unwrap();
    fixture.composed.instance.start().await.unwrap();
    let server = start_server(&fixture, LocalEndpoint::UnixSocket(path.clone()), false)
        .await
        .unwrap();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done_tx.send(server.serve.join());
    });
    let joined = done_rx
        .recv_timeout(BOUNDED_STOP)
        .expect("endpoint refusal must be immediate")
        .map_err(|_| anyhow::anyhow!("serve thread panicked"))
        .unwrap();
    let error = joined.expect_err("a regular file at the endpoint must refuse startup");
    assert!(
        error.to_string().contains("not a socket"),
        "unexpected refusal: {error}"
    );
    assert_eq!(
        std::fs::read(&path).unwrap(),
        b"precious user data",
        "the occupying file must be left untouched"
    );
    fixture.composed.shutdown().await.unwrap();
}

/// A live listener on the endpoint must refuse takeover, keep serving, and
/// remove its own endpoint file on exit — never one it did not bind.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn unix_socket_refuses_a_live_listener_and_cleans_up_on_exit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live.sock");
    let fixture = compose_workspace(dir.path()).await.unwrap();
    fixture.composed.instance.start().await.unwrap();
    let server = start_server(&fixture, LocalEndpoint::UnixSocket(path.clone()), true)
        .await
        .unwrap();

    let second = start_server(&fixture, LocalEndpoint::UnixSocket(path.clone()), false)
        .await
        .unwrap();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done_tx.send(second.serve.join());
    });
    let joined = done_rx
        .recv_timeout(BOUNDED_STOP)
        .expect("takeover refusal must be immediate")
        .map_err(|_| anyhow::anyhow!("serve thread panicked"))
        .unwrap();
    let error = joined.expect_err("a live listener must refuse takeover");
    let message = error.to_string();
    assert!(
        message.contains("already served")
            || message.contains("already owned by another host generation"),
        "unexpected refusal: {error}"
    );

    // The first host is unharmed and still serves a full exchange.
    let mut stream = connect(&server.endpoint).await;
    let snapshot = expect_value(
        exchange::<_, _, WorkSnapshotResponse>(
            &mut stream,
            &request("work", "snapshot", WorkSnapshotRequest {}),
        )
        .unwrap(),
    );
    assert!(snapshot.run_started);
    drop(stream);

    let (elapsed, _) = stop_and_join_bounded(server, BOUNDED_STOP).await.unwrap();
    eprintln!("uds bounded stop took {elapsed:?}");
    assert!(
        !path.exists(),
        "the host must remove its own endpoint file on exit"
    );
    fixture.composed.shutdown().await.unwrap();
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn named_pipe_subscribe_delivers_runtime_events() {
    subscribe_delivers_runtime_events(LocalEndpoint::NamedPipe(format!(
        "focus-agent-e2e-events-{}",
        uuid_like()
    )))
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn unix_socket_subscribe_delivers_runtime_events() {
    subscribe_delivers_runtime_events(LocalEndpoint::UnixSocket(
        std::env::temp_dir().join(format!("focus-agent-e2e-events-{}.sock", uuid_like())),
    ))
    .await
    .unwrap();
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn named_pipe_slow_subscriber_never_blocks_service_or_stop() {
    slow_subscriber_never_blocks_service_or_stop(LocalEndpoint::NamedPipe(format!(
        "focus-agent-e2e-slow-{}",
        uuid_like()
    )))
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn unix_socket_slow_subscriber_never_blocks_service_or_stop() {
    slow_subscriber_never_blocks_service_or_stop(LocalEndpoint::UnixSocket(
        std::env::temp_dir().join(format!("focus-agent-e2e-slow-{}.sock", uuid_like())),
    ))
    .await
    .unwrap();
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn named_pipe_run_scoped_request_with_work_identity_is_rejected() {
    run_scoped_request_with_work_identity_is_rejected(LocalEndpoint::NamedPipe(format!(
        "focus-agent-e2e-retyped-{}",
        uuid_like()
    )))
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn unix_socket_run_scoped_request_with_work_identity_is_rejected() {
    run_scoped_request_with_work_identity_is_rejected(LocalEndpoint::UnixSocket(
        std::env::temp_dir().join(format!("focus-agent-e2e-retyped-{}.sock", uuid_like())),
    ))
    .await
    .unwrap();
}

#[cfg(not(any(windows, unix)))]
compile_error!("the host e2e requires a local transport");

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn named_pipe_work_text_limits_preserve_connection() {
    work_text_limits_preserve_connection(LocalEndpoint::NamedPipe(format!(
        "focus-agent-e2e-text-{}",
        uuid_like()
    )))
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn unix_socket_work_text_limits_preserve_connection() {
    work_text_limits_preserve_connection(LocalEndpoint::UnixSocket(
        std::env::temp_dir().join(format!("focus-agent-e2e-text-{}.sock", uuid_like())),
    ))
    .await
    .unwrap();
}

fn uuid_like() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    // A per-process serial guards against endpoint-name collisions: CI
    // runners have shown coarse clock granularity, and this test binary
    // starts several hosts in parallel within one process — two tests
    // sampling the same clock tick would derive the SAME pipe/socket name,
    // and the second host's `FILE_FLAG_FIRST_PIPE_INSTANCE` (or `bind`)
    // then fails instantly while its probe waits out the whole connect
    // budget. The serial makes every call unique regardless of clock
    // resolution.
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:x}-{serial}-{}", std::process::id())
}

#[path = "host_e2e/duplex.rs"]
mod duplex;
