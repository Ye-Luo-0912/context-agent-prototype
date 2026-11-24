use agent_compose::{ContextPolicy, MaintenanceBudget, build_context_engine};
use agent_contracts::{
    AgentResult, ContextIngress, ContextMaintenanceTrigger, FocusState, ModelCapabilities,
    ModelOutput, ModelRequest, ModelTransport, ModelUsage, TaskId,
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct CountingModel(Arc<AtomicUsize>);
fn decision(index: usize) -> String {
    let subjects = [
        "use authentication token cache invalidation refresh credentials identities grants audiences",
        "adopt shard partition routing keys consistent hashing replicas quorum consensus",
        "prefer thermal sensor calibration temperature humidity pressure airflow voltage sampling",
        "switch invoice accounting ledger debit credit currency settlement payment reconciliation",
    ];
    format!("{} phase_{index}", subjects[index % subjects.len()])
}
#[async_trait::async_trait]
impl ModelTransport for CountingModel {
    fn capabilities(&self) -> ModelCapabilities {
        ModelCapabilities::default()
    }
    async fn complete(&self, _: ModelRequest) -> AgentResult<ModelOutput> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(ModelOutput {
            content: "Keep the task constraints and their source evidence.".into(),
            usage: ModelUsage {
                input_tokens: Some(11),
                output_tokens: Some(7),
                attempts: 1,
                ..Default::default()
            },
            tool_calls: Vec::new(),
            response_state: None,
        })
    }
}

#[tokio::test]
async fn tb155_dynamic_ingest_spends_the_composed_maintenance_budget() {
    for (call_limit, token_limit) in [(1, 100), (10, 18)] {
        let calls = Arc::new(AtomicUsize::new(0));
        let directory = tempfile::tempdir().unwrap();
        let engine = build_context_engine(
            ContextPolicy::Dynamic,
            directory.path(),
            Some(Arc::new(CountingModel(calls.clone()))),
            None,
            &MaintenanceBudget {
                max_calls_per_maintain: call_limit,
                max_tokens_per_maintain: token_limit,
                compact_failure_backoff_maintains: 2,
            },
            None,
        )
        .await
        .unwrap();
        engine
            .ingest(ContextIngress::FocusChanged {
                focus: FocusState::for_task(TaskId::new(), "preserve deployment decisions"),
            })
            .await
            .unwrap();
        for index in 0..32 {
            engine
                .ingest(ContextIngress::UserMessage {
                    content: decision(index),
                })
                .await
                .unwrap();
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "ingest must share the budget before maintain"
        );
        let report = engine
            .maintain(ContextMaintenanceTrigger::UserInput)
            .await
            .unwrap();
        assert_eq!(report.compactions.len(), 1);
        assert_eq!(report.compaction_input_tokens, 11);
        assert_eq!(report.compaction_output_tokens, 7);
        assert!(report.episode_distill_budget_exhausted);
        assert!(report.episode_distill_deferred_sources > 0);
        for index in 32..48 {
            engine
                .ingest(ContextIngress::UserMessage {
                    content: decision(index),
                })
                .await
                .unwrap();
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "a reported window permits a new bounded cycle"
        );
    }
}
