//! Explicit, bounded transport calibration. No Task, tools, replay authority
//! or persistent-agent completion is created by this diagnostic.
use crate::sse::{SseEventFramer, StreamAccumulator, parse_wire_chunk};
use agent_contracts::{ContentDigest, RunId};
use futures_util::StreamExt;
use serde_json::json;
use std::{
    io::Write,
    path::PathBuf,
    time::{Duration, Instant},
};

#[tokio::test]
#[ignore = "explicit live diagnostic: 16 local-Magpie inference requests, no automatic retries"]
async fn live_cache_isolation() {
    assert_eq!(
        std::env::var("AGENT_CACHE_PROBE_ALLOW").as_deref(),
        Ok("magpie-16")
    );
    let directory = PathBuf::from(
        std::env::var_os("AGENT_CACHE_PROBE_DIR").expect("explicit evidence directory"),
    );
    assert!(directory.is_absolute() && !directory.exists());
    std::fs::create_dir_all(&directory).unwrap();
    let native_endpoints = match std::env::var("AGENT_CACHE_PROBE_ROUTE").as_deref() {
        Err(std::env::VarError::NotPresent) => false,
        Ok("native-go-endpoints") => true,
        _ => panic!("unsupported diagnostic route"),
    };
    let url = "http://127.0.0.1:3425/v1/chat/completions";
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(120))
        .build()
        .unwrap();
    let nonce = RunId::new().to_string();
    let mut ledger = std::fs::OpenOptions::new()
        .create_new(true)
        .append(true)
        .open(directory.join("attempts.jsonl"))
        .unwrap();
    std::fs::write(directory.join("plan.json"),serde_json::to_vec_pretty(&json!({
        "schema":"cache-transport-calibration.v1","url":url,"model":"opencode-go/deepseek-v4.1-flash",
        "max_requests":16,"max_input_bytes_per_request":24576,"max_output_tokens":64,
        "task_or_tool_effects":false,"automatic_retries":false,"body_key_is_experimental":true,
        "cohorts":2,"arms":["session_header_only","session_and_body_key"],
        "per_arm_sequence":["cold","exact_repeat","new_tail","exact_new_tail_repeat"],
        "gap_seconds":3,"probe_id":nonce,"ordinary_agent_lifecycle":false
        ,"native_endpoint_comparison":native_endpoints,
        "endpoint_arms":if native_endpoints {json!(["zen/go/v1","inference/go/openai/v1"])} else {json!(null)}
    })).unwrap()).unwrap();
    let mut seq = 0;
    let mut all = Vec::new();
    for cohort in 0..2 {
        // Reverse arm order for the second isolated cohort.
        for body_key in if cohort == 0 {
            [false, true]
        } else {
            [true, false]
        } {
            let endpoint = if native_endpoints {
                if body_key {
                    "http://127.0.0.1:3425/v1/magpie/native/opencode-go/inference/go/openai/v1/chat/completions"
                } else {
                    "http://127.0.0.1:3425/v1/magpie/native/opencode-go/zen/go/v1/chat/completions"
                }
            } else {
                url
            };
            let send_body_key = body_key && !native_endpoints;
            let identity =
                ContentDigest::sha256_bytes(format!("{nonce}/{cohort}/{body_key}").as_bytes())
                    .to_string();
            let session = format!("probe-{}", &identity[..32]);
            let marker = format!("K{}", &identity[..10]);
            let mut prefix = format!(
                "CACHE CALIBRATION ISOLATION {identity}\nKeep the following fixture immutable; do not use tools.\nMARKER={marker}\n"
            );
            for line in 0..160 {
                prefix.push_str(&format!(
                    "fixture-row-{line:03} {}\n",
                    ContentDigest::sha256_bytes(format!("{identity}/{line}").as_bytes())
                ));
            }
            for state in [0, 0, 1, 1] {
                seq += 1;
                assert!(seq <= 16);
                let expected = format!("{marker}|{state}");
                let mut payload = json!({"model":if native_endpoints {"deepseek-v4.1-flash"} else {"opencode-go/deepseek-v4.1-flash"},"stream":true,
                    "stream_options":{"include_usage":true},"max_tokens":64,"thinking":{"type":"disabled"},
                    "messages":[{"role":"system","content":prefix},{"role":"user","content":format!("Current state={state}. Return only MARKER|state, exactly {expected}. No explanation.")}]});
                if send_body_key {
                    payload["prompt_cache_key"] = json!(session);
                }
                let bytes = serde_json::to_vec(&payload).unwrap();
                assert!(bytes.len() <= 24576);
                std::fs::write(directory.join(format!("request-{seq:02}.json")), &bytes).unwrap();
                writeln!(
                    ledger,
                    "{}",
                    json!({"stage":"started","sequence":seq,"cohort":cohort,
                    "body_cache_key":send_body_key,"endpoint":endpoint,"state":state,"input_bytes_reserved":bytes.len(),
                    "output_tokens_reserved":64,"usage_identity":"unknown_until_finished"})
                )
                .unwrap();
                ledger.flush().unwrap();
                ledger.sync_data().unwrap();
                let started = Instant::now();
                let mut builder = client
                    .post(endpoint)
                    .bearer_auth("magpie-context-agent-cache-probe")
                    .header("x-magpie-session", &session)
                    .header("content-type", "application/json")
                    .body(bytes.clone());
                if native_endpoints {
                    builder = builder.header("x-opencode-session", &session);
                }
                let response = builder.send().await;
                let mut data = Vec::new();
                let mut status = None;
                let mut failure: Option<String> = None;
                match response {
                    Ok(response) => {
                        status = Some(response.status().as_u16());
                        let mut stream = response.bytes_stream();
                        while let Some(chunk) = stream.next().await {
                            match chunk {
                                Ok(chunk) => {
                                    if data.len() + chunk.len() > 1024 * 1024 {
                                        failure = Some("response byte cap".into());
                                        break;
                                    }
                                    data.extend_from_slice(&chunk);
                                }
                                Err(_) => {
                                    failure = Some("response stream failure".into());
                                    break;
                                }
                            }
                        }
                    }
                    Err(_) => {
                        failure =
                            Some("request transport failure; usage unknown; not replayed".into())
                    }
                }
                std::fs::write(directory.join(format!("response-{seq:02}.sse")), &data).unwrap();
                let mut accumulator = StreamAccumulator::default();
                let mut done = false;
                if status == Some(200) && failure.is_none() {
                    let text = String::from_utf8(data.clone()).unwrap();
                    let mut framer = SseEventFramer::new(1024 * 1024);
                    for line in text.split('\n') {
                        if let Some(event) = framer.push_line(line).unwrap() {
                            if event.data == "[DONE]" {
                                done = true;
                                continue;
                            }
                            if let Some(chunk) = parse_wire_chunk(&event.data).unwrap() {
                                accumulator.apply(&chunk).unwrap();
                            }
                        }
                    }
                }
                let usage = accumulator.usage.clone();
                let (content, tools) = accumulator.finalize().unwrap_or_default();
                let row = json!({"sequence":seq,"cohort":cohort,"body_cache_key":send_body_key,"endpoint":endpoint,"state":state,
                    "stage":"finished",
                    "session":session,"payload_sha256":ContentDigest::sha256_bytes(&bytes).to_string(),
                    "prefix_sha256":ContentDigest::sha256_bytes(prefix.as_bytes()).to_string(),
                    "status":status,"failure":failure,"done":done,"usage":usage,"elapsed_ms":started.elapsed().as_millis(),
                    "expected":expected,"content":content,"answer_exact":content.trim()==expected,"tool_calls":tools.len()});
                writeln!(ledger, "{row}").unwrap();
                ledger.flush().unwrap();
                ledger.sync_data().unwrap();
                eprintln!("cache_probe {row}");
                all.push(row);
                std::fs::write(
                    directory.join("summary.json"),
                    serde_json::to_vec_pretty(&json!({"attempts":all,"max_requests":16})).unwrap(),
                )
                .unwrap();
                assert!(
                    status == Some(200) && failure.is_none() && done,
                    "stop after first failed request; preserve ledger"
                );
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        }
    }
    assert_eq!(seq, 16);
    assert!(
        all.iter()
            .all(|row| row["answer_exact"] == true && row["tool_calls"] == 0)
    );
}

/// Exercises the actual provider send path, including a fresh provider object
/// each decision. Diagnostic only: no Runtime task or tool is dispatched.
#[tokio::test]
#[ignore = "explicit live diagnostic: 16 production-provider requests, no automatic retries"]
async fn live_native_chat_cache() {
    use crate::{
        ChatThinkingMode, GatewaySession, NoopSink, OpenAiCallObserver, OpenAiConfig,
        OpenAiPromptCacheMode, OpenAiProtocol, OpenAiProvider, SamplingPolicy,
        WireRequestObservation, WireResponseObservation, build_chat_wire_request,
        wire_names::ToolNameCodec,
    };
    use agent_contracts::{ModelMessage, ModelRequest};
    use std::sync::Mutex;

    #[derive(Default)]
    struct Capture(Mutex<Vec<serde_json::Value>>);
    impl OpenAiCallObserver for Capture {
        fn on_request(&self, request: WireRequestObservation) {
            self.0.lock().unwrap().push(json!(request));
        }
        fn on_response(&self, _: WireResponseObservation) {}
    }
    let native_endpoint = match std::env::var("AGENT_CACHE_PROBE_ROUTE").as_deref() {
        Err(std::env::VarError::NotPresent) => false,
        Ok("native-go") => true,
        _ => panic!("unsupported production diagnostic route"),
    };
    let limit = if native_endpoint { 4 } else { 16 };
    assert_eq!(
        std::env::var("AGENT_CACHE_PROBE_ALLOW").as_deref(),
        Ok(if native_endpoint {
            "magpie-4"
        } else {
            "magpie-16"
        })
    );
    let directory = PathBuf::from(std::env::var_os("AGENT_CACHE_PROBE_DIR").unwrap());
    assert!(directory.is_absolute() && !directory.exists());
    std::fs::create_dir_all(&directory).unwrap();
    let nonce = RunId::new().to_string();
    let mut ledger = std::fs::OpenOptions::new()
        .create_new(true)
        .append(true)
        .open(directory.join("attempts.jsonl"))
        .unwrap();
    std::fs::write(
        directory.join("plan.json"),
        serde_json::to_vec_pretty(&json!({
            "schema":"native-chat-cache-calibration.v1", "max_requests":limit,
            "max_input_bytes_per_request":24576,"max_output_tokens":64,
            "automatic_retries":false,"task_or_tool_effects":false,
            "cohorts":if native_endpoint {1}else{2},"reverse_arm_order":!native_endpoint,"gap_seconds":3,
            "states":[0,0,1,2],"new_provider_per_decision":true,"probe_id":nonce,
            "native_endpoint":native_endpoint
        }))
        .unwrap(),
    )
    .unwrap();
    let config = OpenAiConfig {
        api_key: "magpie-context-agent-cache-probe".into(),
        base_url: if native_endpoint {
            "http://127.0.0.1:3425/v1/magpie/native/opencode-go/inference/go/openai/v1"
        } else {
            "http://127.0.0.1:3425/v1"
        }
        .into(),
        model: if native_endpoint {
            "deepseek-v4.1-flash"
        } else {
            "opencode-go/deepseek-v4.1-flash"
        }
        .into(),
        protocol: OpenAiProtocol::ChatCompletions,
        max_output_tokens: 64,
        timeout: Duration::from_secs(120),
        send_stream_options: true,
        send_max_tokens: true,
        max_stream_bytes: 1024 * 1024,
        context_window: Some(65536),
        sampling: SamplingPolicy::ProviderDefault,
    };
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(config.timeout)
        .build()
        .unwrap();
    let mut all = Vec::new();
    for cohort in 0..if native_endpoint { 1 } else { 2 } {
        let arms: &[bool] = if native_endpoint {
            &[false]
        } else if cohort == 0 {
            &[false, true]
        } else {
            &[true, false]
        };
        for &keyed in arms {
            let identity =
                ContentDigest::sha256_bytes(format!("{nonce}/{cohort}/{keyed}").as_bytes())
                    .to_string();
            let session = format!("native-{}", &identity[..32]);
            let marker = format!("K{}", &identity[..10]);
            let mut prefix = format!(
                "NATIVE CACHE CALIBRATION {identity}\nMARKER={marker}\nDo not use tools.\n"
            );
            for row in 0..160 {
                prefix.push_str(&format!(
                    "fixture-row-{row:03} {}\n",
                    ContentDigest::sha256_bytes(format!("{identity}/{row}").as_bytes())
                ));
            }
            for state in [0, 0, 1, 2] {
                let sequence = all.len() + 1;
                assert!(sequence <= limit);
                let expected = format!("{marker}|{state}");
                let request = ModelRequest {
                    messages: vec![
                        ModelMessage::system(&prefix),
                        ModelMessage::user(format!(
                            "Current state={state}. Return only {expected}. No explanation."
                        )),
                    ],
                    prompt_cache_key: Some(session.clone()),
                    ..Default::default()
                };
                let mode = if keyed {
                    OpenAiPromptCacheMode::ChatKeyed
                } else {
                    OpenAiPromptCacheMode::ProviderDefault
                };
                let mut wire = build_chat_wire_request(
                    &request,
                    &config,
                    &ToolNameCodec::from_request(&request).unwrap(),
                );
                mode.apply_chat_key(&mut wire, request.prompt_cache_key.as_deref());
                ChatThinkingMode::Disabled.apply(&mut wire);
                let bytes = serde_json::to_vec(&wire).unwrap();
                assert!(bytes.len() <= 24576);
                let hash = ContentDigest::sha256_bytes(&bytes).to_string();
                std::fs::write(
                    directory.join(format!("request-{sequence:02}.json")),
                    &bytes,
                )
                .unwrap();
                writeln!(
                    ledger,
                    "{}",
                    json!({"stage":"started","sequence":sequence,
                    "input_bytes_reserved":bytes.len(),"output_tokens_reserved":64,
                    "usage_identity":"unknown_until_finished"})
                )
                .unwrap();
                ledger.flush().unwrap();
                ledger.sync_data().unwrap();
                let provider = OpenAiProvider::with_client(config.clone(), client.clone())
                    .with_prompt_cache_mode(mode)
                    .unwrap()
                    .with_chat_thinking(ChatThinkingMode::Disabled)
                    .unwrap()
                    .with_gateway_session(if native_endpoint {
                        GatewaySession::MagpieOpenCode
                    } else {
                        GatewaySession::Magpie
                    });
                let capture = Capture::default();
                let start = Instant::now();
                let result = provider
                    .complete_stream_observed(request, &NoopSink, &capture)
                    .await;
                let (content, tools, usage) = match &result {
                    Ok(output) => (
                        output.content.clone(),
                        output.tool_calls.len(),
                        Some(output.usage.clone()),
                    ),
                    Err(error) => (String::new(), 0, error.reported_usage().cloned()),
                };
                let observations = capture.0.into_inner().unwrap();
                let exact_wire = observations.len() == 1 && observations[0]["body_sha256"] == hash;
                let row = json!({"stage":"finished","sequence":sequence,"cohort":cohort,
                    "body_cache_key":keyed,"native_endpoint":native_endpoint,"state":state,"session":session,"payload_sha256":hash,
                    "ok":result.is_ok(),"answer_exact":content.trim()==expected,"content":content,
                    "tool_calls":tools,"usage":usage,"usage_unknown":usage.as_ref().is_none_or(|u|u.input_tokens.is_none()||u.output_tokens.is_none()),
                    "elapsed_ms":start.elapsed().as_millis(),"production_wire_matches":exact_wire,
                    "wire_observations":observations});
                writeln!(ledger, "{row}").unwrap();
                ledger.flush().unwrap();
                ledger.sync_data().unwrap();
                std::fs::write(
                    directory.join(format!("result-{sequence:02}.json")),
                    serde_json::to_vec_pretty(&row).unwrap(),
                )
                .unwrap();
                eprintln!("native_cache {row}");
                all.push(row);
                std::fs::write(
                    directory.join("summary.json"),
                    serde_json::to_vec_pretty(&json!({"attempts":all,"max_requests":limit}))
                        .unwrap(),
                )
                .unwrap();
                assert!(
                    result.is_ok() && exact_wire,
                    "stop after first failure; preserve usage ledger"
                );
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        }
    }
    assert_eq!(all.len(), limit);
    assert!(
        all.iter()
            .all(|row| row["answer_exact"] == true && row["tool_calls"] == 0)
    );
}
