//! Full Runtime/Core/Context tool-loop verification with two source revisions.
//! Ordinary tests are loopback-only; live execution requires the bounded relay.
use agent_contracts::*;
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use provider_openai::{
    ChatThinkingMode, OpenAiCallObserver, OpenAiConfig, OpenAiProtocol, OpenAiProvider,
    SamplingPolicy, WireRequestObservation, WireResponseObservation,
};
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const KEYS: [&str; 5] = ["alpha", "beta", "gamma", "delta", "epsilon"];
fn requested(revision: u64) -> [&'static str; 3] {
    if revision == 1 {
        ["alpha", "beta", "gamma"]
    } else {
        ["beta", "delta", "epsilon"]
    }
}
fn value(nonce: &str, revision: u64, key: &str) -> String {
    ContentDigest::sha256_bytes(format!("{nonce}/{revision}/{key}").as_bytes()).to_string()[..12]
        .to_owned()
}
fn expected(nonce: &str, revision: u64) -> Value {
    let values: serde_json::Map<_, _> = requested(revision)
        .into_iter()
        .map(|key| (key.to_owned(), json!(value(nonce, revision, key))))
        .collect();
    json!({"revision":revision,"values":values})
}
struct Records {
    nonce: String,
    revision: AtomicU64,
    calls: Mutex<Vec<Value>>,
}
#[async_trait::async_trait]
impl ToolDispatcher for Records {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec{name:"fixture.read".into(),description:"Read exactly one named record from the current source revision. Request the revision explicitly; old revisions are rejected.".into(),
            input_schema:json!({"type":"object","properties":{"key":{"type":"string","enum":KEYS},"revision":{"type":"integer","minimum":1,"maximum":2}},"required":["key","revision"],"additionalProperties":false}),
            risk:ToolRisk::ReadOnly,..Default::default()}]
    }
    async fn execute(&self, request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
        let key = request.call.arguments["key"].as_str().unwrap_or("");
        let wanted = request.call.arguments["revision"].as_u64().unwrap_or(0);
        let revision = self.revision.load(Ordering::SeqCst);
        let ok = wanted == revision && KEYS.contains(&key);
        self.calls.lock().unwrap().push(json!({"call_id":request.call.id,"key":key,"requested_revision":wanted,"current_revision":revision,"ok":ok}));
        let body = if ok {
            json!({"key":key,"revision":revision,"value":value(&self.nonce,revision,key)})
        } else {
            json!({"error":"source revision or key mismatch","current_revision":revision})
        };
        Ok(ToolOutcome::Value(ToolOutput {
            call_id: request.call.id,
            tool_name: request.call.name,
            ok,
            summary: format!("record {key} revision {revision}"),
            model_content: body.to_string(),
            artifact_ref: None,
            metadata: json!({"source_revision":revision,"key":key}),
        }))
    }
}
#[derive(Default)]
struct Wire(Mutex<Vec<WireRequestObservation>>);
impl OpenAiCallObserver for Wire {
    fn on_request(&self, observation: WireRequestObservation) {
        let mut rows = self.0.lock().unwrap();
        assert!(rows.len() < 2);
        rows.push(observation);
    }
    fn on_response(&self, _observation: WireResponseObservation) {}
}
struct Measured {
    inner: OpenAiProvider,
    calls: Mutex<Vec<Value>>,
}
fn legacy_estimate(request: &ModelRequest) -> usize {
    // Chat has no opaque carriers in this fixture. The old public serializer
    // is retained here to compare every actual model-facing request estimate.
    assert!(
        request
            .messages
            .iter()
            .all(|message| message.response_state.is_none())
    );
    tokens::approx_tokens(&serde_json::to_string(&request.messages).unwrap())
        + tokens::approx_tokens(&serde_json::to_string(&request.tools).unwrap())
}
#[async_trait::async_trait]
impl ModelTransport for Measured {
    fn capabilities(&self) -> ModelCapabilities {
        self.inner.capabilities()
    }
    fn cache_capabilities(&self) -> Option<ModelCacheCapabilities> {
        self.inner.cache_capabilities()
    }
    fn prepare_request(&self, request: &mut ModelRequest) -> AgentResult<()> {
        self.inner.prepare_request(request)
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        self.complete_stream(request, &NullSink).await
    }
    async fn complete_stream(
        &self,
        request: ModelRequest,
        sink: &dyn ModelEventSink,
    ) -> AgentResult<ModelOutput> {
        let estimate = agent_runtime::budget::model_message_tokens(&request.messages)
            + agent_runtime::budget::approx_layer_tokens(&request.tools);
        let legacy = legacy_estimate(&request);
        let metadata = request.metadata.clone();
        let wire = Wire::default();
        let started = Instant::now();
        let result = self
            .inner
            .complete_stream_observed(request, sink, &wire)
            .await;
        let mut row = json!({"elapsed_ms":started.elapsed().as_millis(),"estimated_input_tokens":estimate,"legacy_estimated_input_tokens":legacy,
            "budget_estimate_matches":estimate==legacy,"task_id":metadata["task_id"],"operation_id":metadata["operation_id"],"generation":metadata["generation"],
            "wire":*wire.0.lock().unwrap()});
        match &result {
            Ok(output) => {
                row["usage"] = json!(output.usage);
                row["tool_call_count"] = json!(output.tool_calls.len());
            }
            Err(error) => {
                row["error"] = json!(error.to_string());
                row["usage"] = json!(error.reported_usage());
            }
        }
        self.calls.lock().unwrap().push(row);
        result
    }
}
struct NullSink;
#[async_trait::async_trait]
impl ModelEventSink for NullSink {
    async fn on_chunk(&self, _chunk: ModelChunk) -> AgentResult<()> {
        Ok(())
    }
}
fn provider(url: String, credential: String) -> OpenAiProvider {
    OpenAiProvider::with_client(
        OpenAiConfig {
            api_key: credential,
            base_url: url,
            model: "deepseek-flash".into(),
            protocol: OpenAiProtocol::ChatCompletions,
            max_output_tokens: 512,
            context_window: Some(32768),
            timeout: Duration::from_secs(75),
            send_stream_options: true,
            send_max_tokens: true,
            max_stream_bytes: 2 * 1024 * 1024,
            sampling: SamplingPolicy::ProviderDefault,
        },
        reqwest::Client::builder().no_proxy().build().unwrap(),
    )
    .with_chat_thinking(ChatThinkingMode::Disabled)
    .unwrap()
    .with_cache_capabilities(Some(ModelCacheCapabilities {
        mechanism: CacheMechanism::AutomaticPrefix,
        usage_reporting: CacheUsageReporting::Read,
    }))
    .unwrap()
}
fn save(path: Option<&std::path::Path>, report: &Value) {
    if let Some(path) = path {
        std::fs::write(path, serde_json::to_vec_pretty(report).unwrap()).unwrap();
    }
}

async fn execute(
    model: Arc<Measured>,
    records: Arc<Records>,
    state_dir: &std::path::Path,
    report_path: Option<&std::path::Path>,
    live: bool,
) -> Value {
    let context = Arc::new(SimpleContextEngine::new(SimpleContextConfig {
        context_store_dir: Some(state_dir.join("context")),
        ..Default::default()
    }));
    let journal = Arc::new(
        agent_storage::FileEventJournal::open(state_dir.join("traces"))
            .await
            .unwrap(),
    );
    let services = RuntimeServices::new(
        CoreAuthorityConfig {
            max_tool_rounds: 6,
            context_budget_tokens: 12000,
            ..Default::default()
        },
        context,
        model.clone(),
        records.clone(),
        Arc::new(PolicyApprovalGate::read_only()),
        Some(journal),
    )
    .with_prompt_layout(PromptLayout::ProtocolBeforeContext);
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    runtime.handle().set_focus("Read current source records accurately and report the requested values without changing records.".into()).await.unwrap();
    let task_id = runtime
        .handle()
        .status_snapshot()
        .await
        .unwrap()
        .focus_task_id;
    let mut report = json!({"identity":"tb209-streaming-budget-runtime-20261106","live_supplier":live,"task_id":task_id,"phases":[],"events":[],"restore_ok":false});
    for revision in [1u64, 2] {
        records.revision.store(revision, Ordering::SeqCst);
        let prompt = format!(
            "Current source revision is {revision}. Read keys {:?} using fixture.read for this revision, then return only JSON with revision and values (a key-to-value object). These current instructions replace the prior lookup. Values can change across revisions; do not reuse an earlier revision's values. Do not modify records or close the persistent task.",
            requested(revision)
        );
        let mut events = runtime.handle().subscribe();
        let started = Instant::now();
        runtime.handle().user_message(prompt).await.unwrap();
        let observed = tokio::time::timeout(Duration::from_secs(180), async {
            let mut out = Vec::new();
            loop {
                let event = events.recv().await.map_err(|error| error.to_string())?;
                let done = matches!(
                    event.event,
                    RuntimeEvent::TurnCompleted
                        | RuntimeEvent::TurnFailed { .. }
                        | RuntimeEvent::TurnCancelled { .. }
                        | RuntimeEvent::RecoveryRequired
                );
                out.push(event);
                if done {
                    break;
                }
            }
            Ok::<_, String>(out)
        })
        .await;
        let (events, error) = match observed {
            Ok(Ok(events)) => (events, None),
            Ok(Err(error)) => (Vec::new(), Some(error)),
            Err(_) => (Vec::new(), Some("turn deadline reached".into())),
        };
        let answer = events.iter().rev().find_map(|row| match &row.event {
            RuntimeEvent::AssistantMessage { content } => {
                serde_json::from_str::<Value>(content.trim()).ok()
            }
            _ => None,
        });
        let completed = events
            .last()
            .is_some_and(|row| matches!(row.event, RuntimeEvent::TurnCompleted));
        report["phases"].as_array_mut().unwrap().push(json!({"revision":revision,"completed":completed,"elapsed_ms":started.elapsed().as_millis(),"answer":answer,
            "expected":expected(&records.nonce,revision),"answer_correct":answer.as_ref()==Some(&expected(&records.nonce,revision)),"error":error}));
        report["events"].as_array_mut().unwrap().extend(
            events
                .iter()
                .map(|event| serde_json::to_value(event).unwrap()),
        );
        report["model_calls"] = json!(*model.calls.lock().unwrap());
        report["tool_calls"] = json!(*records.calls.lock().unwrap());
        save(report_path, &report);
        if !completed {
            break;
        }
        let checkpoint = runtime.checkpoint().await.unwrap();
        assert_eq!(checkpoint.tasks.active, task_id);
        assert!(checkpoint.tasks.completed.is_empty());
        std::fs::write(
            state_dir.join(format!("checkpoint-{revision}.json")),
            serde_json::to_vec(&checkpoint).unwrap(),
        )
        .unwrap();
        if revision == 1 {
            let restored = runtime.restore(checkpoint).await;
            report["restore_ok"] = json!(restored.is_ok());
            if let Err(error) = restored {
                report["restore_error"] = json!(error.to_string());
                break;
            }
        }
    }
    let snapshot = runtime.handle().status_snapshot().await.unwrap();
    report["final_task_id"] = json!(snapshot.focus_task_id);
    report["cache_diagnostics"] = json!(snapshot.cache_diagnostics);
    report["usage_audit_pending"] = json!(snapshot.usage_audit_pending);
    let shutdown = runtime.shutdown().await;
    report["shutdown_ok"] = json!(shutdown.is_ok());
    if let Err(error) = shutdown {
        report["shutdown_error"] = json!(error.to_string());
    }
    report["model_calls"] = json!(*model.calls.lock().unwrap());
    report["tool_calls"] = json!(*records.calls.lock().unwrap());
    let calls = report["tool_calls"].as_array().unwrap();
    let required_reads = (1..=2).all(|revision| {
        requested(revision).iter().all(|key| {
            calls.iter().any(|call| {
                call["ok"] == true && call["key"] == *key && call["current_revision"] == revision
            })
        })
    });
    let quality = report["phases"].as_array().unwrap().len() == 2
        && report["phases"]
            .as_array()
            .unwrap()
            .iter()
            .all(|phase| phase["completed"] == true && phase["answer_correct"] == true)
        && required_reads
        && report["restore_ok"] == true
        && report["shutdown_ok"] == true
        && report["final_task_id"] == report["task_id"]
        && report["usage_audit_pending"] == false;
    report["required_reads_observed"] = json!(required_reads);
    report["quality_ok"] = json!(quality);
    save(report_path, &report);
    report
}

async fn mock(stale_answer: bool) -> (Value, Vec<Vec<u8>>) {
    let directory = tempfile::tempdir().unwrap();
    let nonce = "local-runtime-rehearsal";
    let records = Arc::new(Records {
        nonce: nonce.into(),
        revision: AtomicU64::new(1),
        calls: Mutex::new(Vec::new()),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut bodies = Vec::new();
        for round in 0..4 {
            let (mut socket, _) = tokio::time::timeout(Duration::from_secs(20), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                header.push(socket.read_u8().await.unwrap());
                assert!(header.len() < 16384);
            }
            let header = String::from_utf8(header).unwrap();
            let len = header
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            assert!(len <= 131072);
            let mut body = vec![0; len];
            socket.read_exact(&mut body).await.unwrap();
            bodies.push(body);
            let revision = round / 2 + 1;
            let delta = if round % 2 == 0 {
                json!({"tool_calls":requested(revision).iter().enumerate().map(|(index,key)|json!({"index":index,"id":format!("read-{revision}-{key}"),"type":"function","function":{"name":"fixture_read","arguments":json!({"key":key,"revision":revision}).to_string()}})).collect::<Vec<_>>()})
            } else {
                json!({"content":expected(nonce,if stale_answer {1} else {revision}).to_string()})
            };
            let event = json!({"choices":[{"index":0,"delta":delta,"finish_reason":if round%2==0 {"tool_calls"} else {"stop"}}],"usage":{"prompt_tokens":100,"completion_tokens":30,"prompt_tokens_details":{"cached_tokens":50}}});
            let sse = format!("data: {event}\n\ndata: [DONE]\n\n");
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",sse.len()).as_bytes()).await.unwrap();
        }
        bodies
    });
    let model = Arc::new(Measured {
        inner: provider(endpoint, "local-only".into()),
        calls: Mutex::new(Vec::new()),
    });
    let report = execute(model, records, directory.path(), None, false).await;
    (report, server.await.unwrap())
}
#[tokio::test]
async fn full_runtime_reads_current_revisions_restores_same_task_and_preserves_budget() {
    let (report, bodies) = mock(false).await;
    assert_eq!(report["quality_ok"], true, "{report}");
    assert_eq!(report["model_calls"].as_array().unwrap().len(), 4);
    assert_eq!(report["tool_calls"].as_array().unwrap().len(), 6);
    for (call, body) in report["model_calls"].as_array().unwrap().iter().zip(bodies) {
        assert_eq!(call["budget_estimate_matches"], true);
        assert_eq!(
            call["wire"][0]["body_sha256"],
            ContentDigest::sha256_bytes(&body).to_string()
        );
    }
    assert_eq!(report["cache_diagnostics"]["wire_attempts"], 4);
}
#[tokio::test]
async fn quality_gate_rejects_stale_values_after_source_revision_changes() {
    let (report, _) = mock(true).await;
    assert_eq!(report["quality_ok"], false);
    assert_eq!(report["required_reads_observed"], true);
    assert_eq!(report["phases"][1]["answer_correct"], false);
    assert_eq!(report["shutdown_ok"], true);
}
#[tokio::test]
#[ignore = "real Runtime tool loop only through the explicitly authorized 12-request relay"]
async fn bounded_live_runtime_revision_workflow() {
    assert_eq!(std::env::var("RUNTIME_EFF_BOUND_RELAY").as_deref(), Ok("1"));
    let endpoint = std::env::var("OPENAI_BASE_URL").unwrap();
    assert!(endpoint.starts_with("http://127.0.0.1:"));
    assert_eq!(
        std::env::var("OPENAI_MODEL").as_deref(),
        Ok("deepseek-flash")
    );
    let report_path = std::path::PathBuf::from(std::env::var("RUNTIME_EFF_REPORT").unwrap());
    assert!(!report_path.exists());
    let state_dir = report_path.parent().unwrap().join("runtime-state");
    assert!(!state_dir.exists());
    std::fs::create_dir(&state_dir).unwrap();
    let records = Arc::new(Records {
        nonce: RunId::new().to_string(),
        revision: AtomicU64::new(1),
        calls: Mutex::new(Vec::new()),
    });
    let model = Arc::new(Measured {
        inner: provider(endpoint, std::env::var("OPENAI_API_KEY").unwrap()),
        calls: Mutex::new(Vec::new()),
    });
    let report = execute(model, records, &state_dir, Some(&report_path), true).await;
    assert_eq!(
        report["quality_ok"], true,
        "inspect retained report for failed quality boundaries"
    );
}
