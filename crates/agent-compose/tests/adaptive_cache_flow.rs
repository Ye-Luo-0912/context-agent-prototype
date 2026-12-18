//! Real Compose -> Runtime -> retry wrapper -> Responses HTTP wiring. The
//! endpoint is a local deterministic fixture; usage is synthetic, never billing.
use std::sync::Arc;
use std::time::Duration;

use agent_compose::{
    ComposeConfig, ContextPolicy, MaintenanceBudget, build_context_engine,
    compose_with_prompt_layout,
};
use agent_contracts::{ModelTransport, PromptCachePolicy, PromptLayout, RuntimeEvent};
use agent_core::PolicyApprovalGate;
use agent_workspace::Workspace;
use provider_openai::{
    OpenAiAdaptiveCacheConfig, OpenAiConfig, OpenAiPromptCacheMode, OpenAiProtocol, OpenAiProvider,
    RetryingTransport, SamplingPolicy,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn marker_ends(value: &Value) -> Vec<usize> {
    value["input"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            ["content", "output"]
                .iter()
                .any(|key| {
                    item[*key].as_array().is_some_and(|blocks| {
                        blocks
                            .iter()
                            .any(|b| b.get("prompt_cache_breakpoint").is_some())
                    })
                })
                .then_some(i + 1)
        })
        .collect()
}

#[tokio::test]
async fn runtime_task_owns_cache_ledger_and_preserves_tool_results_through_opaque_retirement() {
    tokio::time::timeout(Duration::from_secs(45), async {
        let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();let addr=listener.local_addr().unwrap();
        let server=tokio::spawn(async move {
            let mut captured=Vec::new();
            for round in 0..9 {
                let (mut stream,_)=listener.accept().await.unwrap();let mut raw=Vec::new();
                loop {
                    let mut chunk=[0;16384];let n=stream.read(&mut chunk).await.unwrap();assert!(n>0);raw.extend_from_slice(&chunk[..n]);
                    if let Some(start)=raw.windows(4).position(|w|w==b"\r\n\r\n") {
                        let headers=String::from_utf8_lossy(&raw[..start]);
                        let size:usize=headers.lines().find_map(|line|line.to_lowercase().strip_prefix("content-length:").map(str::trim).map(str::to_owned)).unwrap().parse().unwrap();
                        if raw.len()>=start+4+size {captured.push(serde_json::from_slice::<Value>(&raw[start+4..start+4+size]).unwrap());break;}
                    }
                    assert!(raw.len()<4*1024*1024);
                }
                let output=if round<8 {json!([{"type":"reasoning","summary":[],"encrypted_content":format!("opaque-fixture-{round}")},
                    {"type":"function_call","call_id":format!("read-{round}"),"name":"fs_read",
                    "arguments":json!({"path":format!("file-{round}.txt")}).to_string()}])}
                    else {json!([{"type":"message","role":"assistant","content":[{"type":"output_text","text":"all eight files inspected"}]}])};
                let writes=if round==0 {2000}else{0};let reads=if round==0 {0}else{1600};
                let event=json!({"type":"response.completed","response":{"output":output,"usage":{"input_tokens":4000,"output_tokens":30,
                    "input_tokens_details":{"cached_tokens":reads,"cache_write_tokens":writes,"cache_write_tokens_details":{"ttl_30m_tokens":writes,"ttl_12h_tokens":0}}}}});
                stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {event}\n\n").as_bytes()).await.unwrap();
                stream.shutdown().await.unwrap();
            }
            captured
        });
        let directory=tempfile::tempdir().unwrap();
        for index in 0..8 {tokio::fs::write(directory.path().join(format!("file-{index}.txt")),format!("EXACT-FILE-{index}\n")).await.unwrap();}
        let workspace=Workspace::open(directory.path()).await.unwrap();
        let provider=OpenAiProvider::with_client(OpenAiConfig {api_key:"local-fixture".into(),base_url:format!("http://{addr}/v1"),
            model:"fixture".into(),protocol:OpenAiProtocol::Responses,max_output_tokens:512,timeout:Duration::from_secs(5),
            send_stream_options:false,send_max_tokens:true,max_stream_bytes:1_000_000,context_window:Some(64_000),sampling:SamplingPolicy::ProviderDefault},
            reqwest::Client::builder().no_proxy().build().unwrap())
            .with_prompt_cache_mode(OpenAiPromptCacheMode::ResponsesExplicit).unwrap()
            .with_adaptive_prompt_cache(OpenAiAdaptiveCacheConfig {routing_key_confirmed:false,policy:PromptCachePolicy {
                read_rate_ppm:50_000,write_rate_ppm:1_250_000,hit_probability_lower_ppm:1_000_000,input_ceiling_tokens:64_000,
                task_premium_budget_microunits:1_000_000_000_000,min_prefix_bytes:0,max_prefix_bytes:4*1024*1024}}).unwrap();
        let model:Arc<dyn ModelTransport>=Arc::new(RetryingTransport::new(provider,2,Duration::ZERO));
        let engine=build_context_engine(ContextPolicy::Rolling,workspace.state_dir(),None,None,&MaintenanceBudget::default(),None).await.unwrap();
        let mut config=ComposeConfig::product_baseline(workspace.clone(),engine,model,Arc::new(PolicyApprovalGate::read_only()),
            Arc::new(tool_runtime::BuiltinToolDispatcher::new(workspace).unwrap()));
        config.host_death_watchdog=false;config.capability_aware=false;config.max_tool_rounds=Some(12);
        let composed=compose_with_prompt_layout(config,PromptLayout::ProtocolBeforeContext).await.unwrap();
        let mut events=composed.subscribe();composed.instance.start().await.unwrap();
        composed.handle().user_message("Read file-0.txt through file-7.txt and keep exact evidence.".into()).await.unwrap();
        loop {
            let event=events.recv().await.unwrap();
            match event.event {
                RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed {..} => panic!("fixture turn failed: {:?}",event.event),
                _=>{}
            }
        }
        let checkpoint=composed.checkpoint().await.unwrap();
        let task=checkpoint.tasks.tasks.iter().find(|t|Some(t.id)==checkpoint.current_task_id).unwrap();
        assert!(task.cache_ledger.premium_committed_or_reserved>0);
        assert!(!task.cache_ledger.suspended);
        assert!(task.cache_ledger.bootstrap_requests<=2);
        let serialized=serde_json::to_value(&task.cache_ledger).unwrap();
        assert!(serialized.get("anchors").is_none());assert!(serialized.get("payload").is_none());
        let bodies=server.await.unwrap();assert_eq!(bodies.len(),9);
        assert!(bodies.iter().all(|b|b["prompt_cache_options"]["mode"]=="explicit"));
        assert!(bodies.iter().all(|b|marker_ends(b).len()<=3));
        let endpoints: Vec<_> = bodies.iter().map(marker_ends).collect();
        assert!(!endpoints[0].is_empty());
        assert_eq!(endpoints[1], endpoints[0], "the growing frontier should reuse the confirmed prefix: {endpoints:?}");
        assert_eq!(endpoints[8], endpoints[0], "opaque retirement must keep the matching confirmed prefix: {endpoints:?}");
        assert_eq!(task.cache_ledger.premium_committed_or_reserved, 2000 * 250_000);
        for index in 0..8 {assert!(bodies[index+1].to_string().contains(&format!("EXACT-FILE-{index}")));}
        assert!(bodies.last().unwrap().to_string().contains("PROVIDER CONTINUATION"));
        composed.shutdown().await.unwrap();
    }).await.expect("bounded local Runtime cache fixture");
}
