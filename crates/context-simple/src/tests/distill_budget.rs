use super::harness::open_focus;
use crate::{SimpleContextConfig, SimpleContextEngine};
use agent_contracts::{
    AgentResult, BoundedCompactor, CompactionOutput, CompactionRequest, ContextEngine,
    ContextIngress, ContextMaintenanceTrigger, UsageIdentity,
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct Counter {
    calls: Arc<AtomicUsize>,
    identity: UsageIdentity,
    retries: u32,
}
#[async_trait::async_trait]
impl BoundedCompactor for Counter {
    async fn compact(&self, _: CompactionRequest) -> AgentResult<CompactionOutput> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(CompactionOutput {
            text: "A bounded, sourced summary.".into(),
            input_tokens: 10,
            output_tokens: 5,
            usage_identity: self.identity,
            retries: self.retries,
            attempts: 1 + self.retries,
            ..Default::default()
        })
    }
}
fn config() -> SimpleContextConfig {
    SimpleContextConfig {
        episode_rotate_threshold: 0.0,
        episode_max_user_turns: 1,
        force_episode_llm_distill: true,
        max_compactor_calls_per_maintain: 4,
        ..Default::default()
    }
}
async fn message(engine: &SimpleContextEngine, content: &str) {
    engine
        .ingest(ContextIngress::UserMessage {
            content: content.into(),
        })
        .await
        .unwrap();
}
fn engine(
    config: SimpleContextConfig,
    identity: UsageIdentity,
    retries: u32,
) -> (SimpleContextEngine, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    (
        SimpleContextEngine::new(config).with_compactor(Arc::new(Counter {
            calls: calls.clone(),
            identity,
            retries,
        })),
        calls,
    )
}

#[tokio::test]
async fn zero_budget_preserves_sources_without_a_fake_compaction_or_card() {
    for (calls, tokens) in [(0, u64::MAX), (4, 0)] {
        let (engine, count) = engine(
            SimpleContextConfig {
                max_compactor_calls_per_maintain: calls,
                max_compactor_tokens_per_maintain: tokens,
                ..config()
            },
            UsageIdentity::Observed,
            0,
        );
        open_focus(&engine, "retain raw evidence").await;
        message(&engine, "original exact evidence").await;
        message(&engine, "next step").await;
        assert_eq!(count.load(Ordering::SeqCst), 0);
        {
            let state = engine.state.lock().await;
            assert!(
                state
                    .items
                    .iter()
                    .any(|i| i.content == "original exact evidence")
            );
            assert!(
                !state
                    .items
                    .iter()
                    .any(|i| i.source.as_deref() == Some("episode-derived"))
            );
        }
        let report = engine
            .maintain(ContextMaintenanceTrigger::UserInput)
            .await
            .unwrap();
        assert!(report.episode_distill_budget_exhausted);
        assert!(report.episode_distill_deferred_sources > 0);
        assert!(report.compactions.is_empty());
    }
}

#[tokio::test]
async fn token_threshold_blocks_the_next_call_and_maintenance_opens_a_new_window() {
    let (engine, count) = engine(
        SimpleContextConfig {
            max_compactor_tokens_per_maintain: 14,
            ..config()
        },
        UsageIdentity::Observed,
        0,
    );
    open_focus(&engine, "retain raw evidence").await;
    for text in ["first", "second", "third"] {
        message(&engine, text).await;
    }
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let report = engine
        .maintain(ContextMaintenanceTrigger::UserInput)
        .await
        .unwrap();
    assert!(report.episode_distill_budget_exhausted);
    assert_eq!(
        report.compaction_input_tokens + report.compaction_output_tokens,
        15
    );
    assert_eq!(report.compactions.len(), 1);
    message(&engine, "fourth").await;
    assert_eq!(count.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn unknown_or_retry_lower_bounds_cannot_open_another_finite_budget_call() {
    for (identity, retries) in [(UsageIdentity::Unknown, 0), (UsageIdentity::Observed, 1)] {
        let (engine, count) = engine(
            SimpleContextConfig {
                max_compactor_tokens_per_maintain: 1000,
                ..config()
            },
            identity,
            retries,
        );
        open_focus(&engine, "retain raw evidence").await;
        for text in ["first", "second", "third"] {
            message(&engine, text).await;
        }
        assert_eq!(count.load(Ordering::SeqCst), 1);
        let report = engine
            .maintain(ContextMaintenanceTrigger::UserInput)
            .await
            .unwrap();
        assert_eq!(report.compactions[0].usage_identity, identity);
        assert_eq!(report.compactions[0].retries, retries);
        assert!(report.episode_distill_budget_exhausted);
    }
}

#[tokio::test]
async fn checkpoint_restore_does_not_replenish_live_admission() {
    let (engine, count) = engine(
        SimpleContextConfig {
            max_compactor_calls_per_maintain: 1,
            ..config()
        },
        UsageIdentity::Observed,
        0,
    );
    open_focus(&engine, "retain raw evidence").await;
    message(&engine, "seed").await;
    let checkpoint = engine.checkpoint().await.unwrap();
    message(&engine, "first attempt").await;
    engine.restore(checkpoint).await.unwrap();
    message(&engine, "after restore").await;
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert!(
        engine
            .maintain(ContextMaintenanceTrigger::UserInput)
            .await
            .unwrap()
            .episode_distill_budget_exhausted
    );
}

struct Gated {
    entered: Arc<tokio::sync::Notify>,
    calls: Arc<AtomicUsize>,
}
#[async_trait::async_trait]
impl BoundedCompactor for Gated {
    async fn compact(&self, _: CompactionRequest) -> AgentResult<CompactionOutput> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.entered.notify_one();
        std::future::pending().await
    }
}

#[tokio::test]
async fn aborted_ingest_keeps_unknown_admission_and_reports_it_after_rollback() {
    let calls = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(tokio::sync::Notify::new());
    let engine = Arc::new(
        SimpleContextEngine::new(SimpleContextConfig {
            max_compactor_calls_per_maintain: 1,
            ..config()
        })
        .with_compactor(Arc::new(Gated {
            entered: entered.clone(),
            calls: calls.clone(),
        })),
    );
    open_focus(&engine, "retain raw evidence").await;
    message(&engine, "seed").await;
    let checkpoint = engine.checkpoint().await.unwrap();
    let pending = tokio::spawn({
        let engine = engine.clone();
        async move {
            message(&engine, "pending").await;
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), entered.notified())
        .await
        .unwrap();
    pending.abort();
    assert!(pending.await.unwrap_err().is_cancelled());
    engine.restore(checkpoint).await.unwrap();
    message(&engine, "retry must remain withheld").await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let report = engine
        .maintain(ContextMaintenanceTrigger::UserInput)
        .await
        .unwrap();
    assert_eq!(report.compactions.len(), 1);
    assert_eq!(report.compactions[0].usage_identity, UsageIdentity::Unknown);
    assert!(report.episode_distill_budget_exhausted);
    assert!(
        engine
            .maintain(ContextMaintenanceTrigger::BeforeModel)
            .await
            .unwrap()
            .compactions
            .is_empty()
    );
}

struct Failing(Arc<AtomicUsize>);
#[async_trait::async_trait]
impl BoundedCompactor for Failing {
    async fn compact(&self, _: CompactionRequest) -> AgentResult<CompactionOutput> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(agent_contracts::AgentError::Model(
            "scripted unavailable".into(),
        ))
    }
}

#[tokio::test]
async fn matching_failed_source_backs_off_across_windows_but_new_task_is_independent() {
    let calls = Arc::new(AtomicUsize::new(0));
    let engine = SimpleContextEngine::new(SimpleContextConfig {
        compact_failure_backoff_maintains: 2,
        ..config()
    })
    .with_compactor(Arc::new(Failing(calls.clone())));
    open_focus(&engine, "first task").await;
    message(&engine, "seed evidence").await;
    let checkpoint = engine.checkpoint().await.unwrap();
    message(&engine, "attempt").await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    engine
        .maintain(ContextMaintenanceTrigger::UserInput)
        .await
        .unwrap();
    for _ in 0..2 {
        engine.restore(checkpoint.clone()).await.unwrap();
        message(&engine, "attempt").await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let report = engine
            .maintain(ContextMaintenanceTrigger::UserInput)
            .await
            .unwrap();
        assert!(report.episode_distill_deferred_sources > 0);
        assert!(!report.episode_distill_budget_exhausted);
        assert!(report.compactions.is_empty());
    }
    engine.restore(checkpoint).await.unwrap();
    message(&engine, "attempt").await;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    engine
        .maintain(ContextMaintenanceTrigger::UserInput)
        .await
        .unwrap();
    open_focus(&engine, "different task").await;
    message(&engine, "different evidence").await;
    message(&engine, "attempt").await;
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn no_deferral_keeps_the_legacy_report_wire_shape() {
    let value = serde_json::to_value(agent_contracts::ContextMaintenanceReport::default()).unwrap();
    assert!(value.get("episode_distill_deferred_sources").is_none());
    assert!(value.get("episode_distill_budget_exhausted").is_none());
    let report: agent_contracts::ContextMaintenanceReport = serde_json::from_value(value).unwrap();
    assert_eq!(report.episode_distill_deferred_sources, 0);
    assert!(!report.episode_distill_budget_exhausted);
}

#[test]
fn backoff_identity_includes_the_compactor_folded_item_count() {
    use agent_contracts::{CompactionReason, ContextCompaction, ContextItemId, TaskId};
    let budget = Arc::new(crate::distill_budget::DistillBudget::default());
    let config = SimpleContextConfig {
        compact_failure_backoff_maintains: 2,
        ..config()
    };
    let mut job = crate::distill::DistillJob {
        task_id: Some(TaskId::new()),
        summary_scope_id: None,
        fallback: String::new(),
        source: "alpha\nbeta\n".into(),
        source_ids: vec![ContextItemId::new()],
        excluded_sources: 0,
        partial_sources: 0,
        source_label: "episode-derived",
        reason: CompactionReason::EpisodeRotation,
    };
    let mut permit = budget.admit(&job, &config).unwrap();
    permit.observe(
        ContextCompaction {
            reason: job.reason,
            source_items: 1,
            usage_identity: UsageIdentity::Unknown,
            input_tokens: 0,
            output_tokens: 0,
            cached_input_tokens: None,
            cache_write_input_tokens: None,
            cache_miss_input_tokens: None,
            attempts: 0,
            retries: 0,
        },
        false,
    );
    permit.commit();
    // Source concatenation can match while the model's folded_items metadata
    // differs. A new request shape must not inherit the old request's failure.
    job.source_ids.push(ContextItemId::new());
    assert!(budget.admit(&job, &config).is_some());
}
