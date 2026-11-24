//! Task-owned cache costs across the public Runtime checkpoint boundary.
//! The transport simulates settled/unknown charges without a vendor request.
use agent_contracts::{
    AgentResult, CachePrefix, CachePreparedView, CacheWriteTokensByTtl, ContentDigest,
    ModelCapabilities, ModelOutput, ModelRequest, ModelTransport, ModelUsage, PreparedPromptCache,
    PromptCachePolicy, PromptLayout, RuntimeEvent,
};
use agent_core::{CoreAuthorityConfig, PolicyApprovalGate};
use agent_runtime::{ModuleHost, RuntimeInstance, RuntimeServices};
use context_simple::{SimpleContextConfig, SimpleContextEngine};
use std::sync::Arc;
use std::time::Duration;

struct ChargedModel {
    unknown: bool,
}

#[async_trait::async_trait]
impl ModelTransport for ChargedModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities {
            context_window: Some(32_000),
            max_output_tokens: 128,
            ..Default::default()
        }
    }

    async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
        let session = request
            .cache_session
            .as_ref()
            .expect("production task session");
        let policy = PromptCachePolicy {
            read_rate_ppm: 100_000,
            write_rate_ppm: 1_250_000,
            hit_probability_lower_ppm: 1_000_000,
            input_ceiling_tokens: 32_000,
            task_premium_budget_microunits: 100_000_000_000,
            max_prefix_bytes: 64_000,
            min_prefix_bytes: 0,
        };
        let seal = ContentDigest::sha256_bytes(b"local-cache-fixture");
        let view = CachePreparedView {
            profile: seal,
            eligible: vec![CachePrefix {
                end: 1,
                bytes: 2048,
                seal,
            }],
            static_end: 1,
            stable_end: 1,
            growth_allowed: true,
        };
        let decision = session.plan(&view, &policy, 1, 0);
        assert!(!decision.endpoints.is_empty());
        let prepared =
            PreparedPromptCache::new(serde_json::json!({}), &request, seal, policy, decision);
        assert!(prepared.begin_attempt());
        let usage = if self.unknown {
            ModelUsage::default()
        } else {
            ModelUsage {
                input_tokens: Some(1000),
                output_tokens: Some(3),
                cached_input_tokens: Some(0),
                cache_write_input_tokens: Some(800),
                cache_write_tokens_by_ttl: Some(Box::new(CacheWriteTokensByTtl {
                    ttl_30m_tokens: Some(800),
                    ttl_12h_tokens: Some(0),
                })),
                ..Default::default()
            }
        };
        prepared.observe_attempt(Some(&usage));
        prepared.finish(true, 1);
        Ok(ModelOutput {
            content: "recorded cost".into(),
            tool_calls: vec![],
            usage,
            response_state: None,
        })
    }
}

async fn runtime(directory: &std::path::Path, unknown: bool) -> RuntimeInstance {
    let workspace = Arc::new(agent_workspace::Workspace::open(directory).await.unwrap());
    let services = RuntimeServices::try_new(
        CoreAuthorityConfig::default(),
        Arc::new(SimpleContextEngine::new(SimpleContextConfig::default())),
        Arc::new(ChargedModel { unknown }),
        Arc::new(tool_runtime::BuiltinToolDispatcher::new((*workspace).clone()).unwrap()),
        Arc::new(PolicyApprovalGate::read_only()),
        None,
        agent_runtime::AuthorityRecoveryServices::new(
            Arc::new(
                agent_storage::FileOperationJournal::open(directory.join("operations.jsonl"))
                    .unwrap()
                    .0,
            ),
            None,
        ),
    )
    .unwrap()
    .with_artifact_workspace(workspace)
    .with_prompt_layout(PromptLayout::ProtocolBeforeContext);
    let mut modules = ModuleHost::new();
    modules.start().await.unwrap();
    let instance = RuntimeInstance::spawn(modules, services);
    instance.start().await.unwrap();
    instance
}

async fn run(instance: &RuntimeInstance) {
    let mut events = instance.handle().subscribe();
    instance
        .handle()
        .user_message("inspect retained state".into())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap().event {
                RuntimeEvent::TurnCompleted => break,
                RuntimeEvent::TurnFailed { .. } => panic!("fixture turn failed"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn old_checkpoint_keeps_live_cache_known_and_unknown_debits() {
    for unknown in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let instance = runtime(directory.path(), unknown).await;
        instance
            .handle()
            .set_focus("retained task".into())
            .await
            .unwrap();
        let original = instance.checkpoint().await.unwrap();
        run(&instance).await;
        let before = instance.checkpoint().await.unwrap();
        let debit = before.tasks.tasks[0]
            .cache_ledger
            .premium_committed_or_reserved;
        assert_eq!(
            debit,
            if unknown {
                32_000 * 250_000
            } else {
                800 * 250_000
            }
        );
        instance.restore(original).await.unwrap();
        let after = instance.checkpoint().await.unwrap();
        assert_eq!(after.tasks.tasks[0].id, before.tasks.tasks[0].id);
        assert_eq!(
            after.tasks.tasks[0]
                .cache_ledger
                .premium_committed_or_reserved,
            debit
        );
        assert_eq!(after.tasks.tasks[0].cache_ledger.bootstrap_requests, 1);
        assert!(after.tasks.tasks[0].cache_ledger.suspended);
        instance.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn checkpoint_cannot_drop_a_task_with_observed_cache_budget() {
    let directory = tempfile::tempdir().unwrap();
    let instance = runtime(directory.path(), true).await;
    let empty = instance.checkpoint().await.unwrap();
    instance
        .handle()
        .set_focus("charged task".into())
        .await
        .unwrap();
    run(&instance).await;
    let before = instance.checkpoint().await.unwrap();
    let error = instance
        .restore(empty)
        .await
        .expect_err("retained budget cannot disappear");
    assert!(error.to_string().contains("cache budget"));
    let after = instance.checkpoint().await.unwrap();
    assert_eq!(after.current_task_id, before.current_task_id);
    assert_eq!(
        after.tasks.tasks[0].cache_ledger,
        before.tasks.tasks[0].cache_ledger
    );
    assert_eq!(after.context["focus"], before.context["focus"]);
    assert_eq!(after.focus_revision, before.focus_revision);
    assert_eq!(
        after.authority.unwrap().authority_epoch,
        before.authority.unwrap().authority_epoch
    );
    instance.shutdown().await.unwrap();
}
