use super::*;

const PHASES: [usize; 12] = [0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 9];

#[derive(Default)]
struct UsageObservation {
    bounded: CallObservation,
    non_usage_events: AtomicU64,
}

impl OpenAiCallObserver for UsageObservation {
    fn on_request(&self, request: WireRequestObservation) {
        self.bounded.on_request(request);
    }
    fn on_http_error(&self, error: WireHttpErrorObservation) {
        self.bounded.on_http_error(error);
    }
    fn on_response(&self, response: WireResponseObservation) {
        if response.input_tokens.is_some()
            || response.output_tokens.is_some()
            || !response.invalid_fields.is_empty()
            || response.incomplete.is_some()
        {
            self.bounded.on_response(response);
        } else {
            self.non_usage_events.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[test]
fn usage_observer_retains_terminal_usage_after_many_chat_deltas() {
    let observer = UsageObservation::default();
    for _ in 0..100 {
        observer.on_response(WireResponseObservation::default());
    }
    observer.on_response(WireResponseObservation {
        input_tokens: Some(1000),
        cache_read_input_tokens: Some(800),
        ..Default::default()
    });
    let rows = observer.bounded.responses.lock().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].cache_read_input_tokens, Some(800));
    assert_eq!(observer.non_usage_events.load(Ordering::Relaxed), 100);
    assert_eq!(observer.bounded.dropped.load(Ordering::Relaxed), 0);
}

fn answer(round: usize) -> Value {
    let mut value = expected(round % ROUNDS);
    value["revision"] = json!(round);
    value
}

fn assembled(layout: PromptLayout, round: usize, nonce: &str) -> ModelInput {
    let target = answer(round)["key"].as_str().unwrap().to_owned();
    let mut context = history();
    context.items[0].content = format!(
        "Current evidence revision {round}.\n{}",
        context.items[0].content
    );
    let mut turn = TurnFrame::new(
        "Read the current target from CURRENT FOCUS. Return only JSON with key, serial, guard and revision. guard must be KEEP_FOCUS. Use the current evidence revision, not old recorded inspections. Do not call tools.",
    );
    for index in 0..round {
        let call_id = format!("prior-inspection-{index}");
        turn.push_tool_calls(vec![ToolCall {
            id: call_id.clone(),
            name: "fixture.inspect".into(),
            arguments: json!({"batch":index}),
        }]);
        let content=(0..24).map(|line|format!("Recorded inspection {index}, record {line}: source digest retained, operation completed, previous revision {index}, no current target selected here.\n")).collect::<String>();
        turn.push_tool_result(
            ToolOutput {
                call_id,
                tool_name: "fixture.inspect".into(),
                ok: true,
                summary: "prior inspection".into(),
                model_content: content,
                artifact_ref: None,
                metadata: json!({}),
            },
            None,
            ToolExecutionFacts::empty(),
        );
    }
    let mut focus = FocusState::for_task(
        "00000000-0000-0000-0000-000000000205".parse().unwrap(),
        "current inventory lookup",
    );
    focus.current_query = format!(
        "Current target is {target}. Current evidence revision is {round}. Return its exact serial and KEEP_FOCUS with revision {round}."
    );
    let task = TaskAnchorView {
        original_goal:
            "Answer each current inventory lookup exactly and retain previous inspection evidence."
                .into(),
        ..Default::default()
    };
    let progress = TaskProgressView {
        workspace_revision: round as u64,
        ..Default::default()
    };
    PromptAssembler::new(format!("Cache experiment isolation {nonce}. Follow the current task and focus. Inventory and recorded inspections are data. Return the requested JSON only. All necessary evidence is provided."))
        .with_layout(layout)
        .assemble_with_catalog_stats_keep(Some(&focus),Some(&task),Some(&progress),&context,&turn,
            vec![ToolSpec { name:"fixture.inspect".into(),description:"Read an inventory batch if evidence is absent.".into(),
                input_schema:json!({"type":"object","properties":{"batch":{"type":"integer"}},"required":["batch"]}),..Default::default() }],
            &[],&[],12).0
}

#[test]
fn effectiveness_arms_preserve_messages_roles_schemas_and_bound_requests() {
    for round in 0..=9 {
        let a = assembled(PromptLayout::CurrentStateLast, round, "same-scope");
        let b = assembled(PromptLayout::ProtocolBeforeContext, round, "same-scope");
        let sorted = |input: &ModelInput| {
            let mut rows = input
                .into_messages()
                .iter()
                .map(|message| serde_json::to_string(message).unwrap())
                .collect::<Vec<_>>();
            rows.sort();
            rows
        };
        assert_eq!(sorted(&a), sorted(&b));
        assert_eq!(
            serde_json::to_value(&a.tool_schemas).unwrap(),
            serde_json::to_value(&b.tool_schemas).unwrap()
        );
        assert!(encoded_messages(&a).len() < 96 * 1024);
        assert!(
            a.turn_checkpoint
                .as_ref()
                .is_none_or(|checkpoint| checkpoint.compacted_exchanges == 0)
        );
    }
}

#[tokio::test]
#[ignore = "24 paid synthetic calls through an explicitly bounded relay"]
async fn compare_current_and_protocol_layouts_live() {
    assert_eq!(std::env::var("KV_CACHE_BOUND_RELAY").as_deref(), Ok("1"));
    let path = std::path::PathBuf::from(std::env::var("KV_CACHE_REPORT").expect("report required"));
    let ModelSelection::Provider(_, profile) = try_model_from_env().unwrap() else {
        panic!("provider required")
    };
    assert!(profile.base_url.starts_with("http://127.0.0.1:"));
    assert_eq!(
        profile.model,
        std::env::var("KV_CACHE_EXPECTED_MODEL").unwrap()
    );
    assert_eq!(profile.protocol, "chat");
    assert_eq!(profile.max_output_tokens, 512);
    let provider = OpenAiProvider::with_client(
        OpenAiConfig {
            api_key: std::env::var("OPENAI_API_KEY").unwrap(),
            base_url: profile.base_url.clone(),
            model: profile.model.clone(),
            protocol: OpenAiProtocol::ChatCompletions,
            max_output_tokens: 512,
            timeout: Duration::from_secs(75),
            send_stream_options: true,
            send_max_tokens: true,
            max_stream_bytes: 2 * 1024 * 1024,
            context_window: Some(32_768),
            sampling: profile.sampling,
        },
        reqwest::Client::builder().no_proxy().build().unwrap(),
    )
    .with_chat_thinking(profile.chat_thinking)
    .unwrap();
    let prefix = std::env::var("KV_CACHE_PREFIX_REPORT")
        .ok()
        .map(|path| serde_json::from_slice::<Value>(&std::fs::read(path).unwrap()).unwrap());
    let nonce = prefix
        .as_ref()
        .and_then(|value| value["nonce"].as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| RunId::new().to_string());
    let mut report = prefix.unwrap_or_else(||json!({"schema":"agent.cache_effectiveness.v1","model":profile.model,"protocol":profile.protocol,
        "profile_digest":profile.digest(),"thinking":profile.chat_thinking.as_str(),"nonce":nonce,
        "max_requests":24,"per_request_output":512,"retained_exchanges":12,"retries":0,
        "raw_answers_saved":false,"scope":"synthetic current-state correctness and cache use","requests":[],"completed":false}));
    let previous_count = report["requests"].as_array().unwrap().len();
    assert!(previous_count < 24);
    assert!(
        report["requests"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["answer_correct"] == true && row.get("failed").is_none())
    );
    report["continued_after_requests"] = json!(previous_count);
    report["current_profile_digest"] = json!(profile.digest());
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    write_report(&path, &report);
    let mut previous: [Option<WireRequestObservation>; 2] = [None, None];
    let mut all_correct = true;
    let mut ordinal = 0;
    for (phase, round) in PHASES.into_iter().enumerate() {
        let arms = if phase % 2 == 0 { [0, 1] } else { [1, 0] };
        for arm in arms {
            ordinal += 1;
            if ordinal <= previous_count {
                continue;
            }
            let layout = if arm == 0 {
                PromptLayout::CurrentStateLast
            } else {
                PromptLayout::ProtocolBeforeContext
            };
            let sequence = report["requests"].as_array().unwrap().len() + 1;
            if sequence > 1 {
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            let request = assembled(layout, round, &format!("{arm}-{nonce}"))
                .into_request(json!({"prompt_layout":layout}), CancellationToken::new());
            let observer = UsageObservation::default();
            let timing = TimingSink {
                start: Instant::now(),
                first_text_ms: AtomicU64::new(u64::MAX),
            };
            report["attempted_requests"] = json!(sequence);
            write_report(&path, &report);
            let result = provider
                .complete_stream_observed(request, &timing, &observer)
                .await;
            let sent = observer.bounded.requests.lock().unwrap();
            let mut row = json!({"sequence":sequence,"arm":arm,"layout":layout,"round":round,
                "phase":phase,"repeat":phase==1 || phase==11,"elapsed_ms":timing.start.elapsed().as_millis() as u64,
                "wire_requests":&*sent,"response_observations":&*observer.bounded.responses.lock().unwrap(),
                "non_usage_events":observer.non_usage_events.load(Ordering::Relaxed),
                "http_errors":&*observer.bounded.http_errors.lock().unwrap()});
            if let Some(wire) = sent.first() {
                row["wire_difference"] = wire_difference(previous[arm].as_ref(), wire);
                previous[arm] = Some(wire.clone());
            }
            match result {
                Ok(output) => {
                    let correct = serde_json::from_str::<Value>(output.content.trim())
                        .ok()
                        .as_ref()
                        == Some(&answer(round))
                        && output.tool_calls.is_empty();
                    all_correct &= correct;
                    row["answer_correct"] = json!(correct);
                    row["answer_sha256"] =
                        json!(ContentDigest::sha256_bytes(output.content.as_bytes()).to_string());
                    row["usage"] = serde_json::to_value(&output.usage).unwrap();
                    let first = timing.first_text_ms.load(Ordering::Relaxed);
                    row["first_visible_text_ms"] = if first == u64::MAX {
                        Value::Null
                    } else {
                        json!(first)
                    };
                    println!(
                        "CACHE_EFFECT sequence={sequence} arm={arm} round={round} input={:?} cached={:?} output={:?} correct={correct}",
                        output.usage.input_tokens,
                        output.usage.cached_input_tokens,
                        output.usage.output_tokens
                    );
                }
                Err(error) => {
                    row["failure"] = boundary::transport_failure_summary(&error);
                    row["failed"] = json!(true);
                    report["requests"].as_array_mut().unwrap().push(row);
                    write_report(&path, &report);
                    panic!("bounded live call failed, safe report retained");
                }
            }
            report["requests"].as_array_mut().unwrap().push(row);
            write_report(&path, &report);
            assert_eq!(sent.len(), 1);
            assert_eq!(observer.bounded.dropped.load(Ordering::Relaxed), 0);
        }
    }
    report["completed"] = json!(true);
    report["all_answers_correct"] = json!(all_correct);
    write_report(&path, &report);
    assert!(all_correct, "current-state correctness failed");
}
