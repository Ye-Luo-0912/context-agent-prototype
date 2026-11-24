use std::{collections::BTreeMap, sync::Arc};

use agent_contracts::{
    ApprovalDecision, ArgumentDigest, CancellationToken, EffectReconciler, OperationId, ToolCall,
    ToolDispatcher, ToolOperationIdentity, ToolOutcome, ToolSurfaceSnapshot, TurnId,
};
use agent_core::{
    ApprovalBroker, CoreAuthorityConfig, CorePort, InteractiveApprovalGate, PolicyApprovalGate,
    ToolOperationAdmission, build_core_port,
};
use agent_workspace::Workspace;
use base64::{Engine, engine::general_purpose::STANDARD};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};
use tool_runtime::native_tools::{NativeFailure, SearchRequest};

use super::*;

const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jf8sAAAAASUVORK5CYII=";

struct Captured {
    line: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
    socket: TcpStream,
}

impl Captured {
    async fn read(listener: &TcpListener) -> Self {
        let (socket, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut reader = BufReader::new(socket);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let mut headers = BTreeMap::new();
        loop {
            let mut header = String::new();
            assert_ne!(reader.read_line(&mut header).await.unwrap(), 0);
            if header == "\r\n" {
                break;
            }
            let (key, value) = header.split_once(':').unwrap();
            headers.insert(key.to_ascii_lowercase(), value.trim().to_owned());
        }
        let mut body = vec![
            0;
            headers
                .get("content-length")
                .map_or(0, |value| value.parse().unwrap())
        ];
        reader.read_exact(&mut body).await.unwrap();
        Self {
            line,
            headers,
            body,
            socket: reader.into_inner(),
        }
    }

    async fn reply(mut self, value: Value) {
        let body = value.to_string();
        let wire = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        self.socket.write_all(wire.as_bytes()).await.unwrap();
    }
}

fn services(listener: &TcpListener, settings: &[(&str, &str)]) -> Services {
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}/v1");
    let lookup: BTreeMap<_, _> = settings.iter().copied().collect();
    Services::from_lookup(
        |name| match name {
            "AGENT_SEARCH_BASE_URL" | "OPENAI_BASE_URL" => Some(base.clone()),
            "OPENAI_API_KEY" => Some("fixture-only".into()),
            _ => lookup.get(name).map(|value| (*value).to_owned()),
        },
        Duration::from_secs(10),
    )
    .unwrap()
    .unwrap()
}

fn reply_or_panic(
    result: Result<tool_runtime::native_tools::NativeReply, NativeFailure>,
) -> tool_runtime::native_tools::NativeReply {
    match result {
        Ok(reply) => reply,
        Err(NativeFailure::Rejected(reason)) => panic!("rejected: {reason}"),
        Err(NativeFailure::Unconfirmed(reason)) => panic!("unconfirmed: {reason}"),
    }
}

#[tokio::test]
async fn responses_images_send_source_and_poll_only_the_returned_job() {
    use tool_runtime::native_tools::{ImageJobReceipt, InputImage};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = services(
        &listener,
        &[("AGENT_IMAGE_RESPONSES_MODEL", "fixture-responses")],
    );
    let fixture = tokio::spawn(async move {
        let captured = Captured::read(&listener).await;
        assert!(captured.line.starts_with("POST /v1/responses "));
        let call: Value = serde_json::from_slice(&captured.body).unwrap();
        assert_eq!(call["tools"][0]["action"], "edit");
        assert_eq!(
            call["input"][0]["content"][1]["image_url"],
            format!("data:image/png;base64,{PNG}")
        );
        captured.reply(json!({"status":"completed","output":[{"type":"image_generation_call","result":PNG}]})).await;

        let captured = Captured::read(&listener).await;
        assert!(captured.line.starts_with("POST /v1/responses "));
        let call: Value = serde_json::from_slice(&captured.body).unwrap();
        assert_eq!(call["background"], true);
        assert_eq!(call["store"], true);
        captured
            .reply(json!({"id":"resp_test_job","status":"queued"}))
            .await;

        let captured = Captured::read(&listener).await;
        assert!(
            captured
                .line
                .starts_with("GET /v1/responses/resp_test_job ")
        );
        assert!(captured.body.is_empty());
        captured.reply(json!({"id":"resp_test_job","status":"completed","output":[{"type":"image_generation_call","result":PNG}]})).await;
    });

    let edited = provider
        .prepare(NativeRequest::ImageEdit {
            image: InputImage {
                mime: "image/png",
                bytes: STANDARD.decode(PNG).unwrap(),
            },
            prompt: "Edit the example".into(),
            size: "1024x1024".into(),
        })
        .unwrap();
    assert_eq!(
        reply_or_panic(edited.dispatch().await)
            .artifact
            .unwrap()
            .bytes,
        STANDARD.decode(PNG).unwrap()
    );
    let submit = provider
        .prepare(NativeRequest::ImageStart {
            prompt: "Draw a square".into(),
            size: "1024x1024".into(),
        })
        .unwrap();
    let started = reply_or_panic(submit.dispatch().await);
    assert_eq!(started.evidence["status"], "queued");
    let receipt: ImageJobReceipt =
        serde_json::from_slice(&started.artifact.unwrap().bytes).unwrap();
    assert!(
        provider
            .prepare(NativeRequest::ImageStatus(ImageJobReceipt {
                id: "resp_/wrong?job".into(),
                route: receipt.route,
            }))
            .is_err()
    );
    let query = provider
        .prepare(NativeRequest::ImageStatus(receipt))
        .unwrap();
    let result = reply_or_panic(query.dispatch().await);
    assert_eq!(result.evidence["status"], "completed");
    assert_eq!(
        result.artifact.unwrap().bytes,
        STANDARD.decode(PNG).unwrap()
    );
    fixture.await.unwrap();
}

#[tokio::test]
async fn native_brave_and_vision_requests_use_real_http_and_project_safe_evidence() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = services(
        &listener,
        &[
            ("BRAVE_SEARCH_API_KEY", "fixture-brave"),
            ("AGENT_VISION_MODEL", "fixture-vision"),
            ("AGENT_VISION_PROTOCOL", "responses"),
        ],
    );
    let search = provider
        .prepare(NativeRequest::WebSearch(SearchRequest {
            query: "运行时 搜索".into(),
            count: 2,
            page: 3,
            freshness: Some("week".into()),
            site: Some("example.org".into()),
        }))
        .unwrap();
    let (result, ()) = tokio::join!(search.dispatch(), async {
        let request = Captured::read(&listener).await;
        let route = request.line.split_whitespace().nth(1).unwrap();
        let url = Url::parse(&format!("https://search.example.org{route}")).unwrap();
        let query: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(url.path(), "/v1/web/search");
        assert_eq!(query["q"], "运行时 搜索 site:example.org");
        assert_eq!(query["offset"], "3");
        assert_eq!(query["freshness"], "pw");
        assert_eq!(request.headers["x-subscription-token"], "fixture-brave");
        request.reply(json!({"query":{"more_results_available":true},"web":{"results":[
            {"url":"https://docs.example.org/primary","title":"Primary","description":"Quoted evidence"},
            {"url":"https://unrelated.example.com/","title":"Scope mismatch"},
            {"url":"http://127.0.0.1/","title":"Unsafe destination"}
        ]}})).await;
    });
    let result = reply_or_panic(result);
    assert_eq!(result.evidence["next_page"], 4);
    assert_eq!(result.evidence["results"].as_array().unwrap().len(), 1);
    assert_eq!(
        result.evidence["results"][0]["url"],
        "https://docs.example.org/primary"
    );

    let search = provider
        .prepare(NativeRequest::ImageSearch(SearchRequest {
            query: "mountain".into(),
            count: 2,
            page: 0,
            freshness: None,
            site: None,
        }))
        .unwrap();
    let (result, ()) = tokio::join!(search.dispatch(), async {
        let request = Captured::read(&listener).await;
        assert!(request.line.starts_with("GET /v1/images/search?"));
        assert!(!request.line.contains("offset="));
        request
            .reply(
                json!({"results":[{"title":"A mountain","url":"https://example.org/photo",
            "thumbnail":{"src":"https://cdn.example.org/preview.png"},
            "properties":{"url":"https://cdn.example.org/original.png"}}]}),
            )
            .await;
    });
    let result = reply_or_panic(result);
    assert_eq!(
        result.evidence["results"][0]["source_url"],
        "https://example.org/photo"
    );
    assert_eq!(
        result.evidence["results"][0]["image_url"],
        "https://cdn.example.org/original.png"
    );
    assert!(result.artifact.is_none());

    let description = provider
        .prepare(NativeRequest::ImageDescribe {
            image: tool_runtime::native_tools::InputImage {
                mime: "image/png",
                bytes: STANDARD.decode(PNG).unwrap(),
            },
            prompt: "What is shown?".into(),
        })
        .unwrap();
    let (result, ()) = tokio::join!(description.dispatch(), async {
        let request = Captured::read(&listener).await;
        assert!(request.line.starts_with("POST /v1/responses "));
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        assert_eq!(body["store"], false);
        assert_eq!(
            body["input"][0]["content"][1]["image_url"],
            format!("data:image/png;base64,{PNG}")
        );
        request
            .reply(
                json!({"status":"completed","output":[{"type":"message","content":[
                    {"type":"output_text","text":"A test pixel."}
                ]}]}),
            )
            .await;
    });
    assert_eq!(
        reply_or_panic(result).evidence["description"],
        "A test pixel."
    );
}

#[tokio::test]
async fn native_hosted_search_requires_a_completed_search_with_citations() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = services(&listener, &[("AGENT_WEB_SEARCH_MODEL", "fixture-search")]);
    let search = provider
        .prepare(NativeRequest::WebSearch(SearchRequest {
            query: "public reference".into(),
            count: 1,
            page: 0,
            freshness: None,
            site: Some("example.org".into()),
        }))
        .unwrap();
    let (result, ()) = tokio::join!(search.dispatch(), async {
        let request = Captured::read(&listener).await;
        assert!(request.line.starts_with("POST /v1/responses "));
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        assert_eq!(body["tools"][0]["type"], "web_search");
        assert_eq!(
            body["tools"][0]["filters"]["allowed_domains"],
            json!(["example.org"])
        );
        request.reply(json!({"status":"completed","output":[
            {"type":"web_search_call","status":"completed"},
            {"type":"message","content":[{"type":"output_text","text":"Fixture evidence.",
                "annotations":[{"type":"url_citation","url":"https://example.org/reference","title":"Reference"}]
            }]}
        ]})).await;
    });
    assert_eq!(
        reply_or_panic(result).evidence["results"][0]["url"],
        "https://example.org/reference"
    );
}

async fn generation(
    port: &dyn CorePort,
    surface: &ToolSurfaceSnapshot,
    cancel: CancellationToken,
) -> ToolOutcome {
    let call = ToolCall {
        id: "generate".into(),
        name: "image.generate".into(),
        arguments: json!({"prompt":"A test pixel"}),
    };
    let generation = port.current_authority_epoch();
    let argument_digest = ArgumentDigest::from_json(&call.arguments);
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
        panic!("fresh image operation was not admitted");
    };
    let permit = port.publish_tool_operation(permit, &call).await.unwrap();
    let result = port
        .execute_published_tool(permit, call, cancel, surface)
        .await;
    if result.value_completion_pending && result.recovery_required.is_none() {
        port.finish_value_operation(operation_id, argument_digest, generation)
            .unwrap();
    }
    result.outcome
}

#[tokio::test]
async fn native_generation_is_denied_before_send_and_sealed_after_explicit_approval() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let workspace = Workspace::open(root.path()).await.unwrap();
    let tools = Arc::new(
        BuiltinToolDispatcher::new(workspace.clone())
            .unwrap()
            .with_native_provider(Arc::new(services(
                &listener,
                &[("AGENT_IMAGE_MODEL", "fixture-image")],
            ))),
    );
    tools.load("image.generate").unwrap();
    let surface = ToolSurfaceSnapshot {
        specs: tools.specs(),
        ..Default::default()
    };
    let config = CoreAuthorityConfig {
        host_policies: Some(Arc::new(crate::HostToolPolicyRegistry::with_builtins())),
        ..Default::default()
    };
    let context = || Arc::new(SimpleContextEngine::new(SimpleContextConfig::default()));
    let read_only = build_core_port(
        config.clone(),
        context(),
        tools.clone(),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
    );
    let ToolOutcome::Value(denied) =
        generation(read_only.as_ref(), &surface, CancellationToken::new()).await
    else {
        panic!("expected no-dispatch refusal");
    };
    assert!(!denied.ok);
    drop(read_only);
    assert!(
        tokio::time::timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );

    let broker = ApprovalBroker::new();
    let mut approvals = broker.subscribe();
    let gate = Arc::new(
        InteractiveApprovalGate::new(broker.clone()).with_answer_timeout(Duration::from_secs(5)),
    );
    let port = build_core_port(config, context(), tools, gate.clone(), None);
    let (outcome, ()) = tokio::join!(
        generation(port.as_ref(), &surface, CancellationToken::new()),
        async {
            let request = tokio::time::timeout(Duration::from_secs(5), approvals.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                request.spec.risk,
                agent_contracts::ToolRisk::ExternalRequest
            );
            assert_eq!(request.call.arguments["prompt"], "A test pixel");
            assert_eq!(broker.pending().await.len(), 1);
            assert!(
                tokio::time::timeout(Duration::from_millis(100), listener.accept())
                    .await
                    .is_err()
            );
            assert!(
                gate.respond(&request.request_id, ApprovalDecision::Allow)
                    .await
            );
            assert!(
                !gate
                    .respond(&request.request_id, ApprovalDecision::Allow)
                    .await
            );
            let request = tokio::time::timeout(Duration::from_secs(5), Captured::read(&listener))
                .await
                .unwrap();
            assert!(request.line.starts_with("POST /v1/images/generations "));
            assert_eq!(request.headers["authorization"], "Bearer fixture-only");
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            assert_eq!(body["n"], 1);
            request.reply(json!({"data":[{"b64_json":PNG}]})).await;
        }
    );
    let ToolOutcome::Value(output) = outcome else {
        panic!("expected generation output");
    };
    assert!(output.ok, "{output:?}");
    assert_eq!(output.metadata["media_type"], "image/png");
    let locator = output.artifact_ref.unwrap();
    let (_, file) = workspace
        .open_artifact_for_run(&locator, port.run_id())
        .await
        .unwrap();
    let mut bytes = Vec::new();
    file.into_tokio().read_to_end(&mut bytes).await.unwrap();
    assert_eq!(bytes, STANDARD.decode(PNG).unwrap());
    workspace.recover_orphans().unwrap();

    // A peer can still finish a cancelled generation. No ack, no automatic
    // replay, even if Core records cancellation before restart.
    let cancel = CancellationToken::new();
    let (outcome, ()) = tokio::join!(generation(port.as_ref(), &surface, cancel.clone()), async {
        let request = tokio::time::timeout(Duration::from_secs(5), approvals.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(
            gate.respond(&request.request_id, ApprovalDecision::Allow)
                .await
        );
        let captured = tokio::time::timeout(Duration::from_secs(5), Captured::read(&listener))
            .await
            .unwrap();
        cancel.cancel();
        drop(captured);
    });
    let ToolOutcome::Value(output) = outcome else {
        panic!("expected recovery result");
    };
    assert!(!output.ok);
    assert!(matches!(
        port.recovery_status(),
        agent_contracts::AuthorityRecoveryStatus::RecoveryRequired { .. }
    ));
    drop(port);
    drop(workspace);
    let reopened = Workspace::open(root.path()).await.unwrap();
    assert!(matches!(
        reopened.recover_orphans(),
        Err(agent_contracts::AgentError::RecoveryRequired(_))
    ));
    let restarted = agent_core::try_build_core_port(
        CoreAuthorityConfig::default(),
        context(),
        Arc::new(BuiltinToolDispatcher::new(reopened.clone()).unwrap()),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
        None,
        Some(Arc::new(reopened)),
    )
    .unwrap();
    assert!(matches!(
        restarted.recovery_status(),
        agent_contracts::AuthorityRecoveryStatus::RecoveryRequired { .. }
    ));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn native_search_grant_is_bounded_and_cannot_grant_vision_egress() {
    use agent_contracts::{ApprovalGate, GrantConstraint, GrantTarget, StandingGrant, ToolRisk};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let workspace = Workspace::open(root.path()).await.unwrap();
    let tools = BuiltinToolDispatcher::new(workspace)
        .unwrap()
        .with_native_provider(Arc::new(services(
            &listener,
            &[
                ("BRAVE_SEARCH_API_KEY", "fixture"),
                ("AGENT_VISION_MODEL", "fixture"),
            ],
        )));
    tools.load("web.search").unwrap();
    tools.load("image.describe").unwrap();
    let gate = agent_core::TaskApprovalGate::new(Arc::new(PolicyApprovalGate::read_only()))
        .with_host_policies(Arc::new(crate::HostToolPolicyRegistry::with_builtins()));
    let grant = |tool: &str, max_runs| StandingGrant {
        id: tool.into(),
        risk: ToolRisk::ExternalRequest,
        target: GrantTarget {
            external_tool: Some(tool.into()),
            ..Default::default()
        },
        constraint: GrantConstraint {
            max_runs,
            ..Default::default()
        },
        expires_at_ms: u64::MAX,
    };
    assert!(gate.grant(grant("image.describe", Some(1))).await.is_err());
    assert!(gate.grant(grant("web.search", None)).await.is_err());
    gate.grant(grant("web.search", Some(1))).await.unwrap();
    let call = ToolCall {
        id: "search".into(),
        name: "web.search".into(),
        arguments: json!({"query":"public fixture"}),
    };
    let spec = tools
        .specs()
        .into_iter()
        .find(|spec| spec.name == call.name)
        .unwrap();
    let cancel = CancellationToken::new();
    assert_eq!(
        gate.authorize(&call, &spec, &cancel).await.unwrap(),
        ApprovalDecision::Allow
    );
    let exhausted = gate
        .authorize_detailed(&call, &spec, &cancel)
        .await
        .unwrap();
    assert_eq!(exhausted.decision, ApprovalDecision::Deny);
    assert!(matches!(
        exhausted.denial,
        Some(agent_contracts::ApprovalDenialReason::GrantExhausted {
            used: 1,
            max_runs: 1,
            ..
        })
    ));
}
