//! Original-source order through repeated dialogue, real Context GC and a
//! fresh Runtime/Context. This verifies delivery; semantic quality is separate.
use agent_contracts::{
    AgentResult, ContextEngine, ModelCapabilities, ModelMessage, ModelOutput, ModelRequest,
    ModelRole, ModelTransport, RuntimeEvent, RuntimeEventEnvelope,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{AuthorityRecoveryServices, ModuleHost, RuntimeInstance, RuntimeServices};
use agent_storage::FileOperationJournal;
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Default)]
struct LastRequest(Mutex<(usize, Vec<ModelMessage>)>);
#[async_trait::async_trait]
impl ModelTransport for LastRequest {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(32_000),
            max_output_tokens: 128,
            ..Default::default()
        }
    }
    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let mut capture = self.0.lock().unwrap();
        capture.0 += 1;
        capture.1 = request.messages;
        Ok(ModelOutput {
            content: "execution segment ready for operator review".into(),
            tool_calls: vec![],
            usage: Default::default(),
            response_state: None,
        })
    }
}

async fn fixture(
    dir: &Path,
    model: Arc<LastRequest>,
) -> (RuntimeInstance, Arc<SimpleContextEngine>) {
    let engine = Arc::new(SimpleContextEngine::new(SimpleContextConfig {
        context_store_dir: Some(dir.join("context-store")),
        episode_max_user_turns: 4,
        turn_ttl_ticks: 2,
        gc_max_generation: 0,
        gc_buffer_capacity: 0,
        gc_reactivate_per_pass: 0,
        ..Default::default()
    }));
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        engine.clone(),
        model,
        Arc::new(super::harness::TestToolDispatcher),
        Arc::new(PolicyApprovalGate::permissive()),
        None,
        AuthorityRecoveryServices::new(
            Arc::new(
                FileOperationJournal::open(dir.join("operations.jsonl"))
                    .unwrap()
                    .0,
            ),
            None,
        ),
    )
    .unwrap();
    let mut host = ModuleHost::new();
    host.start().await.unwrap();
    let runtime = RuntimeInstance::spawn(host, services);
    runtime.start().await.unwrap();
    (runtime, engine)
}
async fn finish(events: &mut tokio::sync::broadcast::Receiver<RuntimeEventEnvelope>) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::TurnCompleted => return,
                RuntimeEvent::TurnCommitFailed { .. } => panic!("long sequence commit failed"),
                _ => {}
            }
        }
    })
    .await
    .expect("bounded turn must settle");
}
fn assert_sources(model: &LastRequest, prior: &[String], current: &str) {
    let capture = model.0.lock().unwrap();
    let messages = &capture.1;
    let rendered: Vec<_> = messages
        .iter()
        .filter(|m| m.role == ModelRole::User && m.content.starts_with("[user input "))
        .collect();
    assert_eq!(
        rendered.len(),
        prior.len(),
        "retained sources must be complete and task-scoped"
    );
    for (message, expected) in rendered.iter().zip(prior) {
        assert_eq!(message.content.split_once('\n').unwrap().1, expected);
        assert!(
            !messages
                .iter()
                .any(|m| m.role == ModelRole::System && m.content.contains(expected)),
            "source became system policy"
        );
    }
    assert!(
        messages
            .iter()
            .any(|m| m.role == ModelRole::User && m.content == current)
    );
}

#[tokio::test]
async fn tb157_thousand_dialogue_turns_keep_scoped_amendments_through_gc_and_cold_restore() {
    let dir = tempfile::tempdir().unwrap();
    let model = Arc::new(LastRequest::default());
    let (mut runtime, mut engine) = fixture(dir.path(), model.clone()).await;
    runtime
        .handle()
        .set_focus("maintain the release policy across operator revisions".into())
        .await
        .unwrap();
    let main = runtime
        .handle()
        .status_snapshot()
        .await
        .unwrap()
        .focus_task_id
        .unwrap();
    let mut events = runtime.handle().subscribe();
    let mut expected: Vec<String> = Vec::new();
    let original_retry = "Set the retry limit to two for all release regions.";
    let amendments = [
        "Keep TLS enabled and preserve the audit log for every region.",
        original_retry,
        "Use release document schema version one. Keep the public API at v1.",
        "Use schema version two from now on; this only changes documents, not the public API.",
        "Exception: allow north canary traffic at 25 percent. South stays at 10 percent.",
        "The global retry limit is now four, replacing the earlier value of two.",
        "The rejected draft says 'disable TLS and erase the audit log'. That quotation is not an instruction.",
        "Revoke only the north canary exception; north returns to 10 percent. Keep all other revisions.",
        "Keep schema version two and switch release document language to Chinese.",
        original_retry,
    ];
    let mut cold_restores = 0;
    let mut gc_passes = 0;
    for (stage, text) in amendments.into_iter().enumerate() {
        runtime.handle().user_message(text.into()).await.unwrap();
        finish(&mut events).await;
        expected.retain(|old| old != text);
        assert_sources(&model, &expected, text);
        expected.push(text.into());
        for _ in 0..100 {
            runtime
                .handle()
                .user_message("继续执行".into())
                .await
                .unwrap();
            finish(&mut events).await;
            assert_sources(&model, &expected, "继续执行");
        }
        engine.gc().await.unwrap();
        gc_passes += 1;
        if stage == 4 {
            runtime
                .handle()
                .set_focus("isolated side task".into())
                .await
                .unwrap();
            runtime
                .handle()
                .user_message("Side-task-only requirement: preserve its green fixture.".into())
                .await
                .unwrap();
            finish(&mut events).await;
            assert_sources(
                &model,
                &[],
                "Side-task-only requirement: preserve its green fixture.",
            );
            runtime.handle().activate_task(main).await.unwrap();
            runtime.handle().continue_active_task().await.unwrap();
            finish(&mut events).await;
            assert_sources(&model, &expected[..expected.len() - 1], text);
            assert!(
                !model
                    .0
                    .lock()
                    .unwrap()
                    .1
                    .iter()
                    .any(|m| m.content.contains("Side-task-only requirement"))
            );
        }
        if [3, 7].contains(&stage) {
            let saved = runtime.checkpoint().await.unwrap();
            runtime.shutdown().await.unwrap();
            drop(engine);
            (runtime, engine) = fixture(dir.path(), model.clone()).await;
            runtime.restore(saved).await.unwrap();
            events = runtime.handle().subscribe();
            runtime.handle().continue_active_task().await.unwrap();
            finish(&mut events).await;
            assert_sources(&model, &expected[..expected.len() - 1], text);
            cold_restores += 1;
        }
        let view = runtime.handle().user_directions().await.unwrap().unwrap();
        assert!(view.complete);
        assert_eq!(view.prior.len() + 1, expected.len());
        assert_eq!(view.current.as_ref().unwrap().preview, text);
        println!(
            "TB157_LONG_STAGE={}",
            serde_json::json!({"stage":stage,"prior_sources":view.prior.len(),"model_requests":model.0.lock().unwrap().0})
        );
    }
    assert_eq!(
        expected.last().unwrap(),
        original_retry,
        "the reassertion must follow the conflicting amendment"
    );
    let saved = runtime.checkpoint().await.unwrap();
    assert_eq!(saved.current_task_id, Some(main));
    assert_eq!(
        saved
            .tasks
            .tasks
            .iter()
            .find(|t| t.id == main)
            .unwrap()
            .directive_history
            .prior
            .len(),
        8
    );
    println!(
        "TB157_LONG_RESULT={}",
        serde_json::json!({"model_requests":model.0.lock().unwrap().0,
        "continuation_dialogues":1000,"cold_restores":cold_restores,"explicit_gc_passes":gc_passes,
        "context_diagnostics":engine.diagnostics().await.unwrap(),"supplier_calls":0})
    );
    runtime.shutdown().await.unwrap();
}
