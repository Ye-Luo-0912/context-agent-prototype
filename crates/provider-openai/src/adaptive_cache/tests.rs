use super::*;
use crate::{OpenAiConfig, ResponsesReasoningEffort, RetryingTransport, SamplingPolicy};
use agent_contracts::{
    ModelInput, ModelMessage, ModelResponseState, ModelTransport, ModelUsage, PromptLayout,
    ToolCall, ToolExecutionFacts, ToolOutput, ToolSpec, TurnFrame,
};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn config() -> OpenAiAdaptiveCacheConfig {
    OpenAiAdaptiveCacheConfig {
        routing_key_confirmed: false,
        policy: PromptCachePolicy {
            read_rate_ppm: 50_000,
            write_rate_ppm: 1_250_000,
            hit_probability_lower_ppm: 1_000_000,
            input_ceiling_tokens: 20_000,
            task_premium_budget_microunits: 1_000_000_000_000,
            min_prefix_bytes: 0,
            max_prefix_bytes: 1_000_000,
        },
    }
}
fn provider(url: &str) -> OpenAiProvider {
    OpenAiProvider::with_client(
        OpenAiConfig {
            api_key: "fixture-key".into(),
            base_url: url.into(),
            model: "fixture".into(),
            protocol: OpenAiProtocol::Responses,
            max_output_tokens: 1000,
            timeout: Duration::from_secs(5),
            send_stream_options: false,
            send_max_tokens: true,
            max_stream_bytes: 1_000_000,
            context_window: Some(20_000),
            sampling: SamplingPolicy::ProviderDefault,
        },
        reqwest::Client::builder().no_proxy().build().unwrap(),
    )
    .with_prompt_cache_mode(OpenAiPromptCacheMode::ResponsesExplicit)
    .unwrap()
    .with_adaptive_prompt_cache(config())
    .unwrap()
}
fn input(round: usize) -> ModelInput {
    let mut turn = TurnFrame::new("same complete task instruction");
    for index in 0..round {
        let id = format!("call-{index}");
        turn.push_tool_calls(vec![ToolCall {
            id: id.clone(),
            name: "fs.read".into(),
            arguments: json!({"path":format!("file-{index}")}),
        }]);
        turn.push_tool_result(
            ToolOutput {
                call_id: id,
                tool_name: "fs.read".into(),
                ok: true,
                summary: "read".into(),
                model_content: format!("exact file content {index}"),
                artifact_ref: None,
                metadata: json!({}),
            },
            None,
            ToolExecutionFacts::empty(),
        );
    }
    ModelInput {
        layout: PromptLayout::ProtocolBeforeContext,
        system_policy: vec![ModelMessage::system("fixed standing rules")],
        turn_frame: turn,
        context_frame: vec![ModelMessage::user(format!("current evidence {round}"))],
        focus_frame: Some(format!("progress {round}")),
        tool_schemas: vec![ToolSpec {
            name: "fs.read".into(),
            ..Default::default()
        }],
        ..Default::default()
    }
}
fn request(round: usize, session: &PromptCacheSession) -> ModelRequest {
    let mut r = input(round).into_request(
        json!({"task_id":"fixture-task","cache_lane":"main"}),
        Default::default(),
    );
    r.cache_session = Some(session.clone());
    r.prompt_cache_key = Some("task-routing".into());
    r
}
fn points(payload: &Value) -> Vec<usize> {
    payload["input"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            ["content", "output"].iter().any(|field| {
                item[*field].as_array().is_some_and(|blocks| {
                    blocks
                        .iter()
                        .any(|b| b.get("prompt_cache_breakpoint").is_some())
                })
            })
        })
        .map(|(i, _)| i + 1)
        .collect()
}
fn complete(r: &ModelRequest, read: u64, write: u64) {
    let p = r.prepared_cache.as_ref().unwrap();
    assert!(p.begin_attempt());
    p.observe_attempt(Some(&ModelUsage {
        input_tokens: Some(4000),
        output_tokens: Some(10),
        cached_input_tokens: Some(read),
        cache_write_input_tokens: Some(write),
        cache_write_tokens_by_ttl: Some(Box::new(agent_contracts::CacheWriteTokensByTtl {
            ttl_30m_tokens: Some(write),
            ttl_12h_tokens: Some(0),
        })),
        ..Default::default()
    }));
    r.finish_cache_request(true);
}

#[test]
fn final_wire_attributes_new_endpoint_and_stabilizes_text_blocks() {
    let provider = provider("http://127.0.0.1:1/v1");
    let session = PromptCacheSession::default();
    let mut first = request(1, &session);
    provider.prepare_request(&mut first).unwrap();
    let a = first.prepared_cache.as_ref().unwrap().payload().clone();
    assert_eq!(points(&a), [4]);
    complete(&first, 0, 2000);
    let mut second = request(2, &session);
    provider.prepare_request(&mut second).unwrap();
    let b = second.prepared_cache.as_ref().unwrap().payload();
    assert_eq!(points(b), [4]);
    let mut earlier = a;
    let mut later = b.clone();
    normalize_text_blocks(&mut earlier);
    normalize_text_blocks(&mut later);
    assert_eq!(
        &earlier["input"].as_array().unwrap()[..4],
        &later["input"].as_array().unwrap()[..4]
    );
    assert_eq!(b["input"][3]["output"][0]["text"], "exact file content 0");
    assert!(b.get("prompt_cache_key").is_none());
    assert_eq!(
        b["prompt_cache_options"],
        json!({"mode":"explicit","ttl":"30m"})
    );
}

#[test]
fn continuously_growing_wire_reuses_a_deeper_exact_marker() {
    let provider = provider("http://127.0.0.1:1/v1");
    let session = PromptCacheSession::default();
    let mut confirmed = 0;
    let mut hits = Vec::new();
    for round in 1..=16 {
        let mut r = request(round, &session);
        provider.prepare_request(&mut r).unwrap();
        let offered = points(r.prepared_cache.as_ref().unwrap().payload());
        let [end] = offered.as_slice() else {
            panic!("an exact warm point or one isolated probe, got {offered:?}");
        };
        if *end == confirmed {
            hits.push(*end);
            complete(&r, 1000, 0);
        } else {
            assert!(*end > confirmed);
            confirmed = *end;
            // Model a gateway that can read only repeated marker positions.
            complete(&r, 0, 250);
        }
    }
    assert_eq!(hits.first(), Some(&4));
    assert!(hits.last().is_some_and(|&end| end > 4), "{hits:?}");
}

#[test]
fn adaptive_prefix_scope_tracks_emitted_routes() {
    for (mode, wire_key, keeps_anchor) in [
        (crate::GatewaySession::Disabled, false, true),
        (crate::GatewaySession::MagpieOpenCode, false, false),
        (crate::GatewaySession::Disabled, true, false),
    ] {
        let mut provider = provider("http://127.0.0.1:1/v1").with_gateway_session(mode);
        provider
            .adaptive_cache
            .as_mut()
            .unwrap()
            .routing_key_confirmed = wire_key;
        let session = PromptCacheSession::default();
        let mut first = request(1, &session);
        provider.prepare_request(&mut first).unwrap();
        assert_eq!(
            points(first.prepared_cache.as_ref().unwrap().payload()),
            [4]
        );
        complete(&first, 0, 2000);

        // Use the remaining bootstrap opportunity on a shorter request.
        // The next call measures route-bound reuse without proposing growth.
        let mut shorter = request(0, &session);
        provider.prepare_request(&mut shorter).unwrap();
        complete(&shorter, 0, 0);

        let mut second = request(1, &session);
        second.prompt_cache_key = Some("another-route".into());
        provider.prepare_request(&mut second).unwrap();
        let payload = second.prepared_cache.as_ref().unwrap().payload();
        assert_eq!(
            payload.get("prompt_cache_key").and_then(Value::as_str),
            wire_key.then_some("another-route")
        );
        assert_eq!(
            points(payload).contains(&4),
            keeps_anchor,
            "{mode:?} {wire_key}"
        );
    }
}

#[test]
fn final_wire_uses_the_longest_complete_prefix_within_the_byte_limit() {
    let mut provider = provider("http://127.0.0.1:1/v1");
    let mut small = request(1, &PromptCacheSession::default());
    provider.prepare_request(&mut small).unwrap();
    let mut wire = small.prepared_cache.as_ref().unwrap().payload().clone();
    normalize_text_blocks(&mut wire);
    let tools_bytes = serde_json::to_vec(&wire["tools"]).unwrap().len();
    let first_exchange_bytes: usize = wire["input"].as_array().unwrap()[..4]
        .iter()
        .map(|item| serde_json::to_vec(item).unwrap().len())
        .sum();
    drop(small);
    provider
        .adaptive_cache
        .as_mut()
        .unwrap()
        .policy
        .max_prefix_bytes = tools_bytes + first_exchange_bytes;

    let session = PromptCacheSession::default();
    let mut larger = request(2, &session);
    provider.prepare_request(&mut larger).unwrap();
    let wire = larger.prepared_cache.as_ref().unwrap().payload();
    assert_eq!(points(wire), [4]);
    assert_eq!(
        wire["input"][5]["output"][0]["text"],
        "exact file content 1"
    );
    assert_eq!(wire["input"][6]["content"][0]["text"], "current evidence 2");
}

#[test]
fn cache_prefix_budget_keeps_earlier_seals_and_validates_the_unsampled_tail() {
    let provider = provider("http://127.0.0.1:1/v1");
    let request = request(2, &PromptCacheSession::default());
    let codec = ToolNameCodec::from_request(&request).unwrap();
    let mut payload = build_responses_wire_mapped(
        &request,
        &provider.config,
        &codec,
        OpenAiPromptCacheMode::ProviderDefault,
        None,
    );
    normalize_text_blocks(&mut payload);
    let profile = ContentDigest::sha256_bytes(b"fixture wire profile");
    let full = prepared_view(&payload, profile, 1, 6, 6, usize::MAX).unwrap();
    let first_exchange = full.eligible.iter().find(|point| point.end == 4).unwrap();
    let limit = first_exchange.bytes;
    payload["input"][5]["output"][0]["text"] = json!("large tail".repeat(16_384));

    let bounded = prepared_view(&payload, profile, 1, 6, 6, limit).unwrap();
    let stable = prepared_view(&payload, profile, 1, 6, 4, usize::MAX).unwrap();
    assert_eq!(bounded.eligible, full.eligible[..3]);
    assert_eq!(bounded.eligible, stable.eligible);

    payload["input"][5]["call_id"] = json!("unpaired");
    assert!(prepared_view(&payload, profile, 1, 6, 6, limit).is_none());
    assert!(prepared_view(&payload, profile, 1, 6, 4, usize::MAX).is_none());
}

#[test]
fn schema_and_reasoning_changes_do_not_reuse_old_seals() {
    let mut p = provider("http://127.0.0.1:1/v1");
    let session = PromptCacheSession::default();
    let mut a = request(1, &session);
    p.prepare_request(&mut a).unwrap();
    complete(&a, 0, 2000);
    p = p
        .with_responses_reasoning_effort(ResponsesReasoningEffort::High)
        .unwrap();
    let mut b = request(2, &session);
    p.prepare_request(&mut b).unwrap();
    assert!(!points(b.prepared_cache.as_ref().unwrap().payload()).contains(&4));
    complete(&b, 0, 2000);
    let mut c = input(3);
    c.tool_schemas[0].description = "new schema text".into();
    let mut c = c.into_request(
        json!({"task_id":"fixture-task","cache_lane":"main"}),
        Default::default(),
    );
    c.cache_session = Some(session);
    p.prepare_request(&mut c).unwrap();
    assert!(points(c.prepared_cache.as_ref().unwrap().payload()).is_empty());
}

#[test]
fn malformed_proof_and_naked_breakpoints_cannot_mark_dynamic_context() {
    let p = provider("http://127.0.0.1:1/v1");
    let s = PromptCacheSession::default();
    let mut r = request(2, &s);
    r.metadata["protocol_reuse_boundary"]["protocol_end"] = json!(10000);
    r.cache_breakpoints = vec![r.messages.len() - 1];
    let original = r.messages.clone();
    p.prepare_request(&mut r).unwrap();
    assert_eq!(r.messages, original);
    assert!(points(r.prepared_cache.as_ref().unwrap().payload()).is_empty());
}

#[test]
fn live_opaque_items_stay_sent_but_stop_new_writes_before_the_carrier() {
    let p = provider("http://127.0.0.1:1/v1");
    let s = PromptCacheSession::default();
    let mut i = input(1);
    if let agent_contracts::TurnFrameStep::AssistantToolCalls {
        response_state,
        calls,
        ..
    } = &mut i.turn_frame.steps[0]
    {
        *response_state = Some(ModelResponseState {
            protocol: "openai.responses.v1".into(),
            provider_key: responses_provider_key(&p.config),
            items: vec![
                json!({"type":"reasoning","encrypted_content":"opaque-body"}),
                json!({"type":"function_call","call_id":calls[0].id,
                "name":"fs_read","arguments":calls[0].arguments.to_string()}),
            ],
            estimated_input_tokens: None,
            phase: None,
            omitted_reason: None,
        });
    }
    let mut r = i.into_request(json!({}), Default::default());
    r.cache_session = Some(s);
    p.prepare_request(&mut r).unwrap();
    let wire = r.prepared_cache.as_ref().unwrap().payload();
    assert_eq!(points(wire), [2]);
    assert!(
        wire["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["encrypted_content"] == "opaque-body")
    );
}

#[test]
fn unconfirmed_endpoint_rejects_opt_in_and_ordinary_requests_keep_old_shape() {
    let mut p = provider("http://127.0.0.1:1/v1");
    p.adaptive_cache = None;
    p.prompt_cache_mode = OpenAiPromptCacheMode::ProviderDefault;
    let mut r = request(1, &PromptCacheSession::default());
    p.prepare_request(&mut r).unwrap();
    assert!(r.prepared_cache.is_none());
    let codec = ToolNameCodec::from_request(&r).unwrap();
    let wire = crate::build_responses_wire_request(&r, &p.config, &codec, p.prompt_cache_mode);
    assert!(wire.get("prompt_cache_options").is_none());
    assert!(wire["input"][0]["content"].is_string());
    assert!(p.with_adaptive_prompt_cache(config()).is_err());
}

#[test]
fn unconfigured_provider_drops_foreign_preparation_and_uses_current_messages() {
    let first = provider("http://127.0.0.1:1/v1");
    let session = PromptCacheSession::default();
    let mut request = request(1, &session);
    first.prepare_request(&mut request).unwrap();
    assert!(request.prepared_cache.is_some());
    let reservation = session.ledger().premium_committed_or_reserved;

    let mut second = provider("http://127.0.0.1:2/v1");
    second.adaptive_cache = None;
    second.prompt_cache_mode = OpenAiPromptCacheMode::ProviderDefault;
    second.config.model = "current-model".into();
    request.messages[0].content = "current policy".into();
    second.prepare_request(&mut request).unwrap();
    assert!(request.prepared_cache.is_none());
    let codec = ToolNameCodec::from_request(&request).unwrap();
    let wire = crate::build_responses_wire_request(
        &request,
        &second.config,
        &codec,
        second.prompt_cache_mode,
    );
    assert_eq!(wire["model"], "current-model");
    assert_eq!(wire["input"][0]["content"], "current policy");
    assert!(wire.get("prompt_cache_options").is_none());
    assert!(wire.get("prompt_cache_key").is_none());
    assert!(points(&wire).is_empty());
    assert!(!session.ledger().suspended);
    assert!(reservation > 0);
    assert_eq!(session.ledger().premium_committed_or_reserved, 0);
}

#[test]
fn replacing_the_cache_session_cannot_spend_or_finalize_another_tasks_reservation() {
    let provider = provider("http://127.0.0.1:1/v1");
    let original = PromptCacheSession::default();
    let replacement = PromptCacheSession::default();
    let mut active = request(1, &original);
    provider.prepare_request(&mut active).unwrap();
    let reserved = original.ledger().premium_committed_or_reserved;
    assert!(reserved > 0);
    let mut changed = active.clone();
    changed.cache_session = Some(replacement.clone());
    assert_eq!(
        active.cache_binding_digest(),
        changed.cache_binding_digest()
    );
    assert!(matches!(
        provider.prepare_request(&mut changed),
        Err(AgentError::InvalidRequest(_))
    ));
    drop(changed);
    assert_eq!(original.ledger().premium_committed_or_reserved, reserved);
    assert_eq!(replacement.ledger().premium_committed_or_reserved, 0);
    complete(&active, 0, 2000);
    assert_eq!(
        original.ledger().premium_committed_or_reserved,
        2000 * 250_000
    );
}

#[test]
fn one_shot_and_cold_restore_use_zero_breakpoints() {
    let p = provider("http://127.0.0.1:1/v1");
    let mut one = ModelRequest {
        messages: vec![ModelMessage::user("one shot")],
        ..Default::default()
    };
    p.prepare_request(&mut one).unwrap();
    assert!(points(one.prepared_cache.as_ref().unwrap().payload()).is_empty());
    let mut restored = request(1, &PromptCacheSession::restored(Default::default()));
    p.prepare_request(&mut restored).unwrap();
    assert!(points(restored.prepared_cache.as_ref().unwrap().payload()).is_empty());
}

#[test]
fn eighty_rounds_keep_dynamic_content_and_respect_window_profile_and_restore_changes() {
    let mut p = provider("http://127.0.0.1:1/v1");
    let mut session = PromptCacheSession::default();
    for round in 0..80 {
        if round == 30 {
            p = p
                .with_responses_reasoning_effort(ResponsesReasoningEffort::High)
                .unwrap();
        }
        if round == 60 {
            session = PromptCacheSession::restored(session.ledger());
        }
        let mut i = input(round);
        if round >= 20 {
            i.tool_schemas[0].description = "current schema".into();
        }
        if round >= 40 {
            let (tail, count) = i.turn_frame.checkpoint_tail(6);
            i.turn_frame = tail;
            i.turn_checkpoint = Some(agent_contracts::TurnCheckpoint {
                compacted_exchanges: count,
                receipts: vec![format!("current checkpoint {round}")],
            });
        }
        let mut r = i.into_request(
            json!({"task_id":"long-fixture","cache_lane":"main"}),
            Default::default(),
        );
        r.cache_session = Some(session.clone());
        let original = r.messages.clone();
        p.prepare_request(&mut r).unwrap();
        assert_eq!(r.messages, original);
        let wire = r.prepared_cache.as_ref().unwrap().payload();
        let ends = points(wire);
        assert!(ends.len() <= 3);
        assert!(
            wire.to_string()
                .contains(&format!("current evidence {round}"))
        );
        let dynamic = wire["input"]
            .as_array()
            .unwrap()
            .iter()
            .position(|item| item["content"][0]["text"] == format!("current evidence {round}"))
            .unwrap();
        assert!(ends.iter().all(|end| *end <= dynamic));
        if round >= 60 {
            assert!(ends.is_empty());
        }
        let (read, write) = if ends.is_empty() { (0, 0) } else { (1600, 100) };
        complete(&r, read, write);
    }
    assert!(session.ledger().suspended);
}

#[test]
fn typed_cache_controls_are_removed_from_replay_without_editing_text_or_schema_data() {
    let text = r#"literal {\"prompt_cache_breakpoint\":{\"ttl\":\"12h\"}}"#;
    let mut wire = json!({"input":[{"role":"assistant","prompt_cache_breakpoint":{"mode":"explicit"},
        "content":[{"type":"output_text","text":text,"prompt_cache_breakpoint":{"mode":"explicit","ttl":"12h"}}]},
        {"role":"user","content":text}],"tools":[{"parameters":{"properties":{"prompt_cache_breakpoint":{"type":"string"}}}}]});
    let tools = wire["tools"].clone();
    normalize_text_blocks(&mut wire);
    assert!(wire["input"][0].get("prompt_cache_breakpoint").is_none());
    assert!(
        wire["input"][0]["content"][0]
            .get("prompt_cache_breakpoint")
            .is_none()
    );
    assert_eq!(wire["input"][0]["content"][0]["text"], text);
    assert_eq!(wire["input"][1]["content"][0]["text"], text);
    assert_eq!(wire["tools"], tools);
}

#[tokio::test]
async fn zero_write_response_without_ttl_buckets_keeps_the_next_wire_prefix_eligible() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut bodies = Vec::new();
        for round in 0..3 {
            let (mut socket, _) = listener.accept().await.unwrap();
            bodies.push(read_wire_body(&mut socket).await);
            let details = if round == 0 {
                json!({"cached_tokens":0,"cache_write_tokens":2000,
                    "cache_write_tokens_details":{"ttl_30m_tokens":2000,"ttl_12h_tokens":0}})
            } else {
                json!({"cached_tokens":2000,"cache_write_tokens":0})
            };
            let event = json!({"type":"response.completed","response":{
                "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}],
                "usage":{"input_tokens":4000,"output_tokens":10,"input_tokens_details":details}}});
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {event}\n\n").as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        }
        bodies
    });
    let transport = provider(&format!("http://{address}/v1"));
    let session = PromptCacheSession::default();
    for round in 0..3 {
        let output = transport.complete(request(round, &session)).await.unwrap();
        assert_eq!(output.content, "ok");
        assert!(!session.ledger().suspended);
        assert_eq!(
            session.ledger().premium_committed_or_reserved,
            2000 * 250_000
        );
    }
    let bodies = server.await.unwrap();
    for (round, body) in bodies.iter().enumerate() {
        let wire: Value = serde_json::from_slice(body).unwrap();
        assert!(
            !points(&wire).is_empty(),
            "round {round} lost its reusable prefix"
        );
        assert!(
            wire.to_string()
                .contains(&format!("current evidence {round}"))
        );
    }
}

#[tokio::test]
async fn public_commentary_and_paired_call_can_reuse_the_observed_wire_prefix() {
    verify_public_wire_prefix_after_growth(false).await;
}

#[tokio::test]
async fn public_wire_prefix_growth_stays_unconfirmed_after_mixed_cache_feedback() {
    verify_public_wire_prefix_after_growth(true).await;
}

async fn verify_public_wire_prefix_after_growth(mixed_growth: bool) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut bodies = Vec::new();
        for round in 0..4 {
            let (mut socket, _) = listener.accept().await.unwrap();
            bodies.push(read_wire_body(&mut socket).await);
            let output = if round == 0 {
                json!([
                    {"id":"msg-0","type":"message","role":"assistant","phase":"commentary",
                     "content":[{"type":"output_text","text":"Reading this file.","annotations":[]}]},
                    {"id":"fc-0","type":"function_call","name":"fs_read","call_id":"call-0",
                     "arguments":"{\"path\":\"file-0\"}"}
                ])
            } else {
                json!([{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}])
            };
            let event = json!({"type":"response.completed","response":{"output":output,
                "usage":{"input_tokens":4000,"output_tokens":15,"input_tokens_details":{
                    "cached_tokens":if round == 0 || round == 2 && !mixed_growth {0} else {1000},
                    "cache_write_tokens":if round == 0 || round == 2 {500} else {0},
                    "cache_write_tokens_details":{"ttl_30m_tokens":if round == 0 || round == 2 {500} else {0},"ttl_12h_tokens":0}}}}});
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {event}\n\n").as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        }
        bodies
    });

    let mut transport = provider(&format!("http://{address}/v1"));
    // Allow the two bootstrap requests. With two settled samples the
    // lower bound is still below the growth threshold, so the last wire
    // distinguishes a confirmed point from a new speculative write.
    transport
        .adaptive_cache
        .as_mut()
        .unwrap()
        .policy
        .hit_probability_lower_ppm = 500_000;
    let session = PromptCacheSession::default();
    let first = transport.complete(request(0, &session)).await.unwrap();
    let state = first.response_state.as_ref().unwrap();
    assert_eq!(state.phase.as_deref(), Some("commentary"));
    let next = |round, session: &PromptCacheSession, text: String, state: ModelResponseState| {
        let mut input = input(round);
        let agent_contracts::TurnFrameStep::AssistantToolCalls {
            content,
            calls,
            response_state,
        } = &mut input.turn_frame.steps[0]
        else {
            unreachable!()
        };
        assert_eq!(calls[0].id, first.tool_calls[0].id);
        *content = text;
        *calls = first.tool_calls.clone();
        *response_state = Some(state);
        let mut req = input.into_request(
            json!({"task_id":"fixture-task","cache_lane":"main"}),
            Default::default(),
        );
        req.cache_session = Some(session.clone());
        req
    };
    for _ in 0..3 {
        let req = next(1, &session, first.content.clone(), state.clone());
        assert_eq!(req.protocol_reuse_boundary().unwrap().stable_end(), 2);
        transport.complete(req).await.unwrap();
    }
    let bodies = server.await.unwrap();
    let wire: Vec<Value> = bodies
        .iter()
        .map(|body| serde_json::from_slice(body).unwrap())
        .collect();
    assert_eq!(wire[1]["input"][2], state.items[0]);
    assert_eq!(wire[1]["input"][3], state.items[1]);
    assert_eq!(
        wire[1]["input"][4]["output"][0]["text"],
        "exact file content 0"
    );
    assert_eq!(points(&wire[1]), [2]);
    assert_eq!(points(&wire[2]), [5]);
    assert_eq!(
        points(&wire[3]).contains(&5),
        !mixed_growth,
        "wire markers: {:?}",
        wire.iter().map(points).collect::<Vec<_>>()
    );
    let items = wire[1]["input"].as_array().unwrap();
    let mut previous = wire[2].clone();
    let mut current = wire[3].clone();
    normalize_text_blocks(&mut previous);
    normalize_text_blocks(&mut current);
    assert_eq!(
        &previous["input"].as_array().unwrap()[..5],
        &current["input"].as_array().unwrap()[..5]
    );
    eprintln!(
        "public replay cache marker end 2 -> 5; observed prefix spans {} -> {} serialized input bytes",
        serde_json::to_vec(&items[..2]).unwrap().len(),
        serde_json::to_vec(&items[..5]).unwrap().len()
    );

    // A semantically equivalent replay can be eligible for a new write.
    // It may only offer the intermediate old anchor on a byte-exact match.
    for (field, value) in [
        ("id", "new-call-item"),
        ("arguments", "{ \"path\": \"file-0\" }"),
    ] {
        let mut altered = state.clone();
        altered.items[1][field] = json!(value);
        let mut req = next(2, &session, first.content.clone(), altered);
        transport.prepare_request(&mut req).unwrap();
        let body = req.prepared_cache.as_ref().unwrap().payload();
        assert_eq!(body["input"][3][field], value);
        assert!(!points(body).contains(&5), "{field}");
    }

    for variant in [
        "foreign",
        "extension",
        "changed_text",
        "wrong_args",
        "duplicate_key",
        "partial",
        "unknown_phase",
        "unfinished_call",
    ] {
        let mut altered = state.clone();
        let mut public_text = first.content.clone();
        match variant {
            "foreign" => altered.provider_key = "another-account".into(),
            "extension" => altered.items[0]["content"][0]["provider_extension"] = json!("unknown"),
            "changed_text" => public_text.push('!'),
            "wrong_args" => altered.items[1]["arguments"] = json!("{\"path\":\"different\"}"),
            "duplicate_key" => {
                altered.items[1]["arguments"] = json!(r#"{"path":"shadow","path":"file-0"}"#)
            }
            "partial" => altered.omitted_reason = Some("input_budget_partial_reasoning".into()),
            "unknown_phase" => altered.items[0]["phase"] = json!("new_phase"),
            "unfinished_call" => altered.items[1]["status"] = json!("in_progress"),
            _ => unreachable!(),
        }
        let mut req = next(1, &PromptCacheSession::default(), public_text, altered);
        transport.prepare_request(&mut req).unwrap();
        let body = req.prepared_cache.as_ref().unwrap().payload();
        assert_eq!(points(body), [2], "{variant}");
        if variant == "changed_text" {
            assert!(body["input"].as_array().unwrap().iter().any(|item| {
                item["role"] == "assistant" && item["content"] == "Reading this file.!"
            }));
            assert_ne!(body["input"][2], state.items[0]);
        }
        if variant == "duplicate_key" {
            let calls: Vec<_> = body["input"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|item| item["type"] == "function_call")
                .collect();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0]["arguments"], r#"{"path":"file-0"}"#);
            assert!(!body.to_string().contains("shadow"));
        }
    }
}

async fn read_wire_body(socket: &mut tokio::net::TcpStream) -> Vec<u8> {
    let mut buffer = Vec::new();
    loop {
        let mut chunk = [0; 8192];
        let n = socket.read(&mut chunk).await.unwrap();
        assert!(n > 0);
        buffer.extend_from_slice(&chunk[..n]);
        if let Some(end) = buffer.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&buffer[..end]);
            let len: usize = headers
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse().unwrap())
                })
                .unwrap();
            if buffer.len() >= end + 4 + len {
                return buffer[end + 4..end + 4 + len].to_vec();
            }
        }
        assert!(buffer.len() < 1_000_000);
    }
}

#[tokio::test]
async fn retry_sends_identical_wire_and_unknown_attempt_stops_future_writes() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut bodies = Vec::new();
        for number in 0..3 {
            let (mut socket, _) = listener.accept().await.unwrap();
            bodies.push(read_wire_body(&mut socket).await);
            let reply = if number == 0 {
                "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_string()
            } else {
                let event = json!({"type":"response.completed","response":{"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}],
                    "usage":{"input_tokens":4000,"output_tokens":10,"input_tokens_details":{"cached_tokens":0,"cache_write_tokens":0,"cache_write_tokens_details":{"ttl_30m_tokens":0,"ttl_12h_tokens":0}}}}});
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {event}\n\n"
                )
            };
            socket.write_all(reply.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        }
        bodies
    });
    let p = provider(&format!("http://{address}/v1"));
    let transport = RetryingTransport::new_buffering(p, 2, Duration::ZERO);
    let session = PromptCacheSession::default();
    let r = request(1, &session);
    let out = transport
        .complete_stream(r, &crate::NoopSink)
        .await
        .unwrap();
    assert_eq!(out.usage.attempts, 2);
    assert!(session.ledger().suspended);
    assert_eq!(
        session.ledger().premium_committed_or_reserved,
        20_000 * 250_000 * 2
    );
    transport.complete(request(2, &session)).await.unwrap();
    let bodies = server.await.unwrap();
    assert_eq!(bodies[0], bodies[1]);
    assert!(!points(&serde_json::from_slice(&bodies[0]).unwrap()).is_empty());
    assert!(points(&serde_json::from_slice(&bodies[2]).unwrap()).is_empty());
}

#[tokio::test]
async fn high_retry_attempt_limit_preserves_explicit_cache_and_falls_back_after_cap() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut bodies = Vec::new();
        for number in 0..5 {
            let (mut socket, _) = listener.accept().await.unwrap();
            bodies.push(read_wire_body(&mut socket).await);
            let reply = if number < 4 {
                "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_string()
            } else {
                let event = json!({"type":"response.completed","response":{"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"recovered-on-5"}]}],
                    "usage":{"input_tokens":4000,"output_tokens":10,"input_tokens_details":{"cached_tokens":0,"cache_write_tokens":0,"cache_write_tokens_details":{"ttl_30m_tokens":0,"ttl_12h_tokens":0}}}}});
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {event}\n\n"
                )
            };
            socket.write_all(reply.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        }
        bodies
    });
    let mut p = provider(&format!("http://{address}/v1"));
    // Budget fits 4 cached retry attempts (4 * 20_000 * 250_000 = 20B) but
    // would be immediately excluded if multiplied by max_attempts = 460.
    p.adaptive_cache
        .as_mut()
        .unwrap()
        .policy
        .task_premium_budget_microunits = 20_000_000_000;
    let transport = RetryingTransport::new(p, 460, Duration::ZERO);
    let session = PromptCacheSession::default();
    let output = transport
        .complete_stream(request(1, &session), &crate::NoopSink)
        .await
        .unwrap();
    assert_eq!(output.content, "recovered-on-5");
    assert_eq!(output.usage.attempts, 5);
    assert!(session.ledger().suspended);
    assert_eq!(
        session.ledger().premium_committed_or_reserved,
        20_000 * 250_000 * 4
    );
    let bodies = server.await.unwrap();
    assert_eq!(bodies.len(), 5);
    for attempt in 0..4 {
        assert_eq!(bodies[attempt], bodies[0]);
        assert!(!points(&serde_json::from_slice(&bodies[attempt]).unwrap()).is_empty());
    }
    let fifth: Value = serde_json::from_slice(&bodies[4]).unwrap();
    assert!(
        points(&fifth).is_empty(),
        "attempt 5+ past bounded cache retry cap must fall back to zero-breakpoint explicit payload"
    );
    assert_eq!(fifth["prompt_cache_options"]["mode"], "explicit");
}

#[tokio::test]
async fn trusted_relay_quota_wait_does_not_suspend_explicit_cache_session() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let token = "a".repeat(64);
    let deadline_ms = now_ms() + 30_000;
    let server = tokio::spawn(async move {
        let mut wire_posts = Vec::new();
        for step in 0..4 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            let headers_end = loop {
                let mut chunk = [0; 8192];
                let n = socket.read(&mut chunk).await.unwrap();
                assert!(n > 0);
                raw.extend_from_slice(&chunk[..n]);
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos;
                }
            };
            let head = String::from_utf8_lossy(&raw[..headers_end]).to_string();
            let content_len: usize = head
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse().unwrap())
                })
                .unwrap_or(0);
            while raw.len() < headers_end + 4 + content_len {
                let mut chunk = [0; 8192];
                let n = socket.read(&mut chunk).await.unwrap();
                assert!(n > 0);
                raw.extend_from_slice(&chunk[..n]);
            }
            if step == 1 {
                assert!(head.starts_with("GET /v1/quota-status?token="));
                let body = json!({
                    "schema": "buffered_function_quota_v1",
                    "token": token,
                    "deadline_ms": deadline_ms,
                    "phase": "ready",
                    "retry_authorized": true,
                    "retry_after_seconds": 0
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(resp.as_bytes()).await.unwrap();
            } else {
                wire_posts.push(
                    serde_json::from_slice::<Value>(
                        &raw[headers_end + 4..headers_end + 4 + content_len],
                    )
                    .unwrap(),
                );
                let reply = if step == 0 {
                    format!(
                        "HTTP/1.1 423 Locked\r\nx-relay-quota-wait: buffered_function_quota_v1\r\nx-relay-quota-token: {token}\r\nx-relay-quota-deadline-ms: {deadline_ms}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                } else {
                    let (read, write) = if step == 2 { (0, 2000) } else { (2000, 300) };
                    let event = json!({"type":"response.completed","response":{
                        "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}],
                        "usage":{"input_tokens":4000,"output_tokens":10,"input_tokens_details":{
                            "cached_tokens":read,"cache_write_tokens":write,
                            "cache_write_tokens_details":{"ttl_30m_tokens":write,"ttl_12h_tokens":0}}}}});
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {event}\n\n"
                    )
                };
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
            socket.shutdown().await.unwrap();
        }
        wire_posts
    });
    let p = provider(&format!("http://{address}/v1")).with_relay_retry_authorization(true);
    let transport = RetryingTransport::new(p, 3, Duration::ZERO);
    let session = PromptCacheSession::default();
    let out1 = transport
        .complete_stream(request(1, &session), &crate::NoopSink)
        .await
        .unwrap();
    assert_eq!(out1.content, "ok");
    assert!(
        !session.ledger().suspended,
        "unforwarded trusted relay 423 quota wait must not suspend explicit cache session"
    );
    assert_eq!(
        session.ledger().premium_committed_or_reserved,
        2000 * 250_000
    );
    let out2 = transport
        .complete_stream(request(2, &session), &crate::NoopSink)
        .await
        .unwrap();
    assert_eq!(out2.content, "ok");
    assert!(!session.ledger().suspended);
    assert_eq!(
        session.ledger().premium_committed_or_reserved,
        2300 * 250_000
    );
    let posts = server.await.unwrap();
    assert_eq!(posts.len(), 3);
    assert_eq!(points(&posts[0]), [4]);
    assert_eq!(points(&posts[1]), [4]);
    assert_eq!(points(&posts[2]), [4]);
}
