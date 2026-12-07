use super::*;
use crate::{OpenAiConfig, OpenAiProtocol, OpenAiProvider, RetryingTransport, SamplingPolicy};
use agent_contracts::{
    CacheRequestChange, ModelCacheDiagnostics, ModelMessage, ModelRequest, ModelTransport,
    OperationId, ZeroCacheReadContext,
};
use serde_json::json;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[test]
fn single_input_walk_matches_the_existing_whole_and_item_digests() {
    let inputs = vec![
        Value::Null,
        json!([]),
        json!([{"type":"message","content":"Unicode 标签 \n \"quoted\""}, null, ["x", 5]]),
        Value::Array(
            (0..CACHE_DIAGNOSTIC_MAX_ITEMS + 3)
                .map(|index| json!({"index":index}))
                .collect(),
        ),
    ];
    for input in inputs {
        let (whole, count, items) = fingerprint_input(&input);
        let original_items = input.as_array().map(Vec::as_slice).unwrap_or_default();
        assert_eq!(whole, digest(&input));
        assert_eq!(count, original_items.len());
        assert_eq!(
            items,
            original_items
                .iter()
                .take(CACHE_DIAGNOSTIC_MAX_ITEMS)
                .map(digest)
                .collect::<Vec<_>>()
        );
    }
}

fn provider(url: String, protocol: OpenAiProtocol) -> OpenAiProvider {
    OpenAiProvider::with_client(
        OpenAiConfig {
            api_key: "local-fixture-only".into(),
            base_url: url,
            model: "generic-alias".into(),
            protocol,
            max_output_tokens: 64,
            context_window: None,
            timeout: Duration::from_secs(5),
            send_stream_options: true,
            send_max_tokens: true,
            max_stream_bytes: 65536,
            sampling: SamplingPolicy::ProviderDefault,
        },
        reqwest::Client::builder().no_proxy().build().unwrap(),
    )
}
fn success(protocol: OpenAiProtocol) -> String {
    if protocol == OpenAiProtocol::Responses {
        "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"ok\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":20,\"output_tokens\":2,\"input_tokens_details\":{\"cached_tokens\":0}}}}\n\n".into()
    } else {
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":20,\"completion_tokens\":2,\"prompt_tokens_details\":{\"cached_tokens\":0}}}\n\ndata: [DONE]\n\n".into()
    }
}
async fn serve(responses: Vec<(u16, String)>) -> (String, tokio::task::JoinHandle<Vec<Vec<u8>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let mut bodies = Vec::new();
        for (status, response) in responses {
            let (mut socket, _) = tokio::time::timeout(Duration::from_secs(10), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                header.push(socket.read_u8().await.unwrap());
                assert!(header.len() < 16384);
            }
            let header = String::from_utf8(header).unwrap();
            let length = header
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            assert!(length < 2 * 1024 * 1024);
            let mut body = vec![0; length];
            socket.read_exact(&mut body).await.unwrap();
            bodies.push(body);
            socket.write_all(format!("HTTP/1.1 {status} Fixture\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",response.len()).as_bytes()).await.unwrap();
        }
        bodies
    });
    (url, task)
}
fn request() -> ModelRequest {
    ModelRequest {
        messages: vec![
            ModelMessage::system("private-policy"),
            ModelMessage::user("Unicode 数据 and changing state"),
        ],
        ..Default::default()
    }
}

#[tokio::test]
async fn production_diagnostics_match_final_wire_without_changing_payload_or_result() {
    for protocol in [OpenAiProtocol::Responses, OpenAiProtocol::ChatCompletions] {
        let (url, server) = serve(vec![(200, success(protocol)); 3]).await;
        let provider = provider(url, protocol);
        let plain = provider.complete(request()).await.unwrap();
        let session = ModelCacheDiagnostics::default();
        for _ in 0..2 {
            let mut request = request();
            request.cache_diagnostics = Some(session.begin_operation(OperationId::new(), None, 0));
            let observed = provider.complete(request).await.unwrap();
            assert_eq!(plain.usage, observed.usage);
            assert_eq!(plain.content, observed.content);
        }
        let bodies = server.await.unwrap();
        assert!(bodies.windows(2).all(|pair| pair[0] == pair[1]));
        let snapshot = session.snapshot();
        assert_eq!(snapshot.wire_attempts, 2);
        assert_eq!(snapshot.completed_attempts, 2);
        assert_eq!(snapshot.operations_observed, 2);
        assert_eq!(
            snapshot.zero_read_contexts[&ZeroCacheReadContext::IdenticalRequest],
            1
        );
        let last = snapshot.last_attempt.as_ref().unwrap();
        assert_eq!(last.body_sha256, ContentDigest::sha256_bytes(&bodies[2]));
        assert_eq!(last.common_prefix_bytes_lower_bound, Some(bodies[2].len()));
        let serialized = serde_json::to_string(&snapshot).unwrap();
        assert!(!serialized.contains("private-policy"));
        assert!(!serialized.contains("local-fixture-only"));
    }
}

#[tokio::test]
async fn identical_bodies_on_distinct_gateway_routes_are_distinct_observations() {
    let protocol = OpenAiProtocol::ChatCompletions;
    let (url, server) = serve(vec![(200, success(protocol)); 3]).await;
    let provider =
        provider(url, protocol).with_gateway_session(crate::GatewaySession::MagpieOpenCode);
    let session = ModelCacheDiagnostics::default();
    for key in ["fixture-route-a", "fixture-route-b", "fixture-route-b"] {
        let mut request = request();
        request.prompt_cache_key = Some(key.into());
        request.cache_diagnostics = Some(session.begin_operation(OperationId::new(), None, 0));
        provider.complete(request).await.unwrap();
    }
    let bodies = server.await.unwrap();
    assert!(bodies.windows(2).all(|pair| pair[0] == pair[1]));
    let snapshot = session.snapshot();
    assert_eq!(snapshot.changes[&CacheRequestChange::RoutingChanged], 1);
    assert_eq!(
        snapshot.zero_read_contexts[&ZeroCacheReadContext::ChangedRequest],
        1
    );
    assert_eq!(
        snapshot.zero_read_contexts[&ZeroCacheReadContext::IdenticalRequest],
        1
    );
    assert!(
        !serde_json::to_string(&snapshot)
            .unwrap()
            .contains("fixture-route-")
    );
}

#[tokio::test]
async fn retries_are_observed_in_live_and_buffered_modes_without_replay_barriers() {
    for buffering in [false, true] {
        let (url, server) = serve(vec![
            (500, "{}".into()),
            (200, success(OpenAiProtocol::Responses)),
        ])
        .await;
        let inner = provider(url, OpenAiProtocol::Responses);
        let transport = if buffering {
            RetryingTransport::new_buffering(inner, 2, Duration::ZERO)
        } else {
            RetryingTransport::new(inner, 2, Duration::ZERO)
        };
        let session = ModelCacheDiagnostics::default();
        let mut request = request();
        request.cache_diagnostics = Some(session.begin_operation(OperationId::new(), None, 0));
        let output = transport
            .complete_stream(request, &crate::NoopSink)
            .await
            .unwrap();
        assert_eq!(output.usage.retries, 1);
        let bodies = server.await.unwrap();
        assert_eq!(bodies[0], bodies[1]);
        let snapshot = session.snapshot();
        assert_eq!(snapshot.operations_observed, 1);
        assert_eq!(snapshot.wire_attempts, 2);
        assert_eq!(snapshot.completed_attempts, 2);
        assert_eq!(snapshot.failed_attempts, 1);
        assert_eq!(snapshot.cache_read_missing, 1);
        assert_eq!(
            snapshot.zero_read_contexts[&ZeroCacheReadContext::IdenticalRequest],
            1
        );
    }
}

#[tokio::test]
async fn negotiation_and_explicit_rejection_keep_separate_attempts_and_unknown_causes() {
    let (url, server) = serve(vec![
        (404, "{}".into()),
        (200, success(OpenAiProtocol::ChatCompletions)),
    ])
    .await;
    let session = ModelCacheDiagnostics::default();
    let mut call = request();
    call.cache_diagnostics = Some(session.begin_operation(OperationId::new(), None, 0));
    provider(url, OpenAiProtocol::Auto)
        .complete(call)
        .await
        .unwrap();
    let bodies = server.await.unwrap();
    assert_ne!(bodies[0], bodies[1]);
    let snapshot = session.snapshot();
    assert_eq!(snapshot.wire_attempts, 2);
    assert_eq!(snapshot.changes[&CacheRequestChange::WireFormatChanged], 1);
    assert_eq!(
        snapshot.zero_read_contexts[&ZeroCacheReadContext::UnavailableComparison],
        1
    );
    assert_eq!(snapshot.reported_rejections, 0);

    let (url, server) = serve(vec![(
        400,
        json!({"error":{"message":"prompt_cache_options is not supported on this model"}})
            .to_string(),
    )])
    .await;
    let mut call = request();
    call.cache_diagnostics = Some(session.begin_operation(OperationId::new(), None, 0));
    assert!(
        provider(url, OpenAiProtocol::Responses)
            .complete(call)
            .await
            .is_err()
    );
    server.await.unwrap();
    let snapshot = session.snapshot();
    assert_eq!(snapshot.reported_rejections, 1);
    assert_eq!(
        snapshot.last_attempt.unwrap().reported_rejection,
        Some(CacheReportedRejection::OptionsUnsupported)
    );
}

#[tokio::test]
async fn cancelled_before_dispatch_has_no_wire_observation() {
    let session = ModelCacheDiagnostics::default();
    let mut request = request();
    request.cancel.cancel();
    request.cache_diagnostics = Some(session.begin_operation(OperationId::new(), None, 0));
    assert!(
        provider("http://127.0.0.1:1/v1".into(), OpenAiProtocol::Responses)
            .complete(request)
            .await
            .is_err()
    );
    assert_eq!(session.snapshot().wire_attempts, 0);
    assert_eq!(session.snapshot().abandoned_attempts, 0);
}

#[test]
fn adapter_projects_final_settings_schema_and_input_without_exporting_values() {
    let session = ModelCacheDiagnostics::default();
    let mut payload = json!({"model":"private-model","input":[{"role":"user","content":"private-body"}],"tools":[{"name":"private-tool"}],"temperature":0});
    for round in 0..4 {
        match round {
            1 => payload["input"][0]["content"] = json!("new private body"),
            2 => payload["tools"][0]["description"] = json!("new schema"),
            3 => payload["temperature"] = json!(1),
            _ => {}
        }
        let mut attempt = session
            .begin_operation(OperationId::new(), None, 0)
            .attempt();
        attempt.observe_wire(capture(
            "responses",
            &serde_json::to_vec(&payload).unwrap(),
            &payload,
        ));
        attempt.finish(None, true);
    }
    let snapshot = session.snapshot();
    assert_eq!(snapshot.changes[&CacheRequestChange::InputModified], 1);
    assert_eq!(snapshot.changes[&CacheRequestChange::ToolsChanged], 1);
    assert_eq!(snapshot.changes[&CacheRequestChange::SettingsChanged], 1);
    assert_eq!(snapshot.zero_cache_reads, 0);
    assert!(
        !serde_json::to_string(&snapshot)
            .unwrap()
            .contains("private")
    );
}

#[test]
fn responses_input_kinds_classify_trailing_context_and_state_after_tool_expansion() {
    let mut request = ModelRequest {
        messages: vec![
            ModelMessage::system("policy"),
            ModelMessage::user("directive"),
            ModelMessage::assistant_tool_calls(vec![agent_contracts::ToolCall {
                id: "c1".into(),
                name: "fs.read".into(),
                arguments: json!({"path":"a.rs"}),
            }]),
            ModelMessage::tool_result("c1", "fs.read", "body"),
            ModelMessage::user("retrieved context"),
            ModelMessage::user("current state"),
        ],
        turn_message_range: Some(0..4),
        ..Default::default()
    };
    request.messages[2].content = "checking".into();
    let payload = json!({
        "model": "fixture",
        "input": [
            {"role": "system", "content": "policy"},
            {"role": "user", "content": "directive"},
            {"role": "assistant", "content": "checking"},
            {"type": "function_call", "call_id": "c1", "name": "fs_read", "arguments": "{}"},
            {"type": "function_call_output", "call_id": "c1", "output": "body"},
            {"role": "user", "content": "retrieved context"},
            {"role": "user", "content": "current state"},
        ]
    });
    assert_eq!(
        input_kinds(&payload, &request),
        vec![
            CacheInputItemKind::Instruction,
            CacheInputItemKind::User,
            CacheInputItemKind::Assistant,
            CacheInputItemKind::ToolCall,
            CacheInputItemKind::ToolResult,
            CacheInputItemKind::ContextOrCurrentState,
            CacheInputItemKind::ContextOrCurrentState,
        ]
    );
}

#[tokio::test]
async fn cancelled_and_aborted_streams_keep_distinct_unfinished_observations() {
    for abort in [false, true] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let accepted = std::sync::Arc::new(tokio::sync::Notify::new());
        let release = std::sync::Arc::new(tokio::sync::Notify::new());
        let server_accepted = accepted.clone();
        let server_release = release.clone();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = [0; 4096];
            assert!(socket.read(&mut bytes).await.unwrap() > 0);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n")
                .await
                .unwrap();
            server_accepted.notify_one();
            server_release.notified().await;
        });
        let session = ModelCacheDiagnostics::default();
        let mut call = request();
        let cancel = call.cancel.clone();
        call.cache_diagnostics = Some(session.begin_operation(OperationId::new(), None, 0));
        let task = tokio::spawn(async move {
            provider(url, OpenAiProtocol::Responses)
                .complete(call)
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), accepted.notified())
            .await
            .unwrap();
        assert_eq!(session.snapshot().wire_attempts, 1);
        if abort {
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
        } else {
            cancel.cancel();
            assert!(
                tokio::time::timeout(Duration::from_secs(5), task)
                    .await
                    .unwrap()
                    .unwrap()
                    .is_err()
            );
        }
        release.notify_one();
        server.await.unwrap();
        let snapshot = session.snapshot();
        assert_eq!(snapshot.completed_attempts, u64::from(!abort));
        assert_eq!(snapshot.failed_attempts, u64::from(!abort));
        assert_eq!(snapshot.abandoned_attempts, u64::from(abort));
        assert_eq!(snapshot.cache_read_missing, 1);
    }
}

#[test]
#[ignore = "local release-mode overhead measurement, no provider calls"]
fn production_diagnostic_overhead_probe() {
    for escaped in [false, true] {
        for size in [4096, 131072, 1048576] {
            let content = if escaped {
                "\"\\\n".repeat(size / 3)
            } else {
                "x".repeat(size)
            };
            let payload = json!({"model":"probe","input":[{"role":"user","content":content}],"tools":[],"stream":true});
            let body = serde_json::to_vec(&payload).unwrap();
            let start = Instant::now();
            for _ in 0..100 {
                std::hint::black_box(capture("responses", &body, &payload));
            }
            println!(
                "TB207_DIAGNOSTIC escaped={} body_bytes={} mean_us={:.3}",
                escaped,
                body.len(),
                start.elapsed().as_secs_f64() * 1e6 / 100.0
            );
        }
    }
}
