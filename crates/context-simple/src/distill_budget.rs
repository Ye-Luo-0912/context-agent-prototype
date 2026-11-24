//! Admission for episode calls made between maintenance reports. This is
//! engine-local spend control, not task state or a durable billing ledger.
use std::sync::{Arc, Mutex};

use agent_contracts::{ContentDigest, ContextCompaction, ContextMaintenanceReport, UsageIdentity};

use crate::{distill::DistillJob, engine::SimpleContextConfig};

#[derive(Default)]
struct Window {
    calls: usize,
    tokens: u64,
    uncertain: bool,
    failed: Option<(ContentDigest, u32)>,
    deferred_sources: usize,
    budget_exhausted: bool,
    interrupted: Vec<ContextCompaction>,
}

#[derive(Default)]
pub(crate) struct DistillBudget(Mutex<Window>);

impl DistillBudget {
    pub(crate) fn admit(
        self: &Arc<Self>,
        job: &DistillJob,
        config: &SimpleContextConfig,
    ) -> Option<DistillPermit> {
        let key = ContentDigest::sha256_bytes(
            &serde_json::to_vec(&(job.task_id, job.source_ids.len(), &job.source))
                .expect("fixed distill identity"),
        );
        let mut window = self.0.lock().expect("distill budget poisoned");
        let exhausted = window.calls >= config.max_compactor_calls_per_maintain
            || window.tokens >= config.max_compactor_tokens_per_maintain
            || window.uncertain && config.max_compactor_tokens_per_maintain != u64::MAX;
        if exhausted {
            window.deferred_sources = window.deferred_sources.saturating_add(job.source_ids.len());
            window.budget_exhausted = true;
            return None;
        }
        let backoff = match &mut window.failed {
            Some((previous, remaining)) if *previous == key && *remaining > 0 => {
                *remaining -= 1;
                true
            }
            Some((previous, _)) if *previous != key => {
                window.failed = None;
                false
            }
            _ => false,
        };
        if backoff {
            window.deferred_sources = window.deferred_sources.saturating_add(job.source_ids.len());
            return None;
        }
        // Even an interrupted call must fit the bounded pending-report queue.
        if window.interrupted.len() >= crate::engine::MAX_REPORT_ROWS {
            window.deferred_sources = window.deferred_sources.saturating_add(job.source_ids.len());
            window.budget_exhausted = true;
            return None;
        }
        window.calls = window.calls.saturating_add(1);
        Some(DistillPermit {
            budget: Arc::clone(self),
            key,
            source_items: job.source_ids.len(),
            backoff: config.compact_failure_backoff_maintains,
            row: None,
            committed: false,
        })
    }

    /// A successful maintenance report closes the window, including calls
    /// already made by ingest. GC, capture and restore cannot replenish it.
    pub(crate) fn report(&self, report: &mut ContextMaintenanceReport) {
        let mut window = self.0.lock().expect("distill budget poisoned");
        report.episode_distill_deferred_sources = window.deferred_sources;
        report.episode_distill_budget_exhausted = window.budget_exhausted;
        for row in window.interrupted.drain(..) {
            report.compaction_input_tokens = report
                .compaction_input_tokens
                .saturating_add(row.input_tokens);
            report.compaction_output_tokens = report
                .compaction_output_tokens
                .saturating_add(row.output_tokens);
            report.compactions.push(row);
        }
        report.compactions_truncated =
            report
                .compactions_truncated
                .saturating_add(crate::engine::truncate_report_rows(
                    &mut report.compactions,
                    crate::engine::MAX_REPORT_ROWS,
                ));
        window.calls = 0;
        window.tokens = 0;
        window.uncertain = false;
        window.deferred_sources = 0;
        window.budget_exhausted = false;
        // Same-source failure backoff spans windows, and advances only at
        // a matching episode opportunity, not from unrelated maintain calls.
    }
}

pub(crate) struct DistillPermit {
    budget: Arc<DistillBudget>,
    key: ContentDigest,
    source_items: usize,
    backoff: u32,
    row: Option<ContextCompaction>,
    committed: bool,
}

impl DistillPermit {
    pub(crate) fn observe(&mut self, row: ContextCompaction, summarized: bool) {
        let mut window = self.budget.0.lock().expect("distill budget poisoned");
        window.tokens = window
            .tokens
            .saturating_add(row.input_tokens)
            .saturating_add(row.output_tokens);
        // Retry usage can be a lower bound even when the last attempt reports
        // numbers. A finite token budget cannot assume the missing part is zero.
        window.uncertain |= row.usage_identity == UsageIdentity::Unknown || row.retries > 0;
        window.failed = if summarized {
            None
        } else {
            Some((self.key, self.backoff))
        };
        self.row = Some(row);
    }

    pub(crate) fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for DistillPermit {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let mut window = self.budget.0.lock().expect("distill budget poisoned");
        let row = self.row.take().unwrap_or_else(|| {
            window.uncertain = true;
            window.failed = Some((self.key, self.backoff));
            ContextCompaction {
                reason: agent_contracts::CompactionReason::EpisodeRotation,
                source_items: self.source_items,
                usage_identity: UsageIdentity::Unknown,
                input_tokens: 0,
                output_tokens: 0,
                cached_input_tokens: None,
                cache_write_input_tokens: None,
                cache_miss_input_tokens: None,
                attempts: 0,
                retries: 0,
            }
        });
        // Runtime aborts/joins ingest before restoring its checkpoint. This
        // record and admission survive that in-place rollback; they confer
        // no source coverage and authorize no provider replay.
        window.interrupted.push(row);
    }
}
