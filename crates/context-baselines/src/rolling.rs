//! Baseline B: append + periodic summary at a threshold.
//!
//! Everything is appended like baseline A, but when the retained history
//! crosses `summary_threshold_tokens` the oldest records — those strictly
//! older than the newest `keep_most_recent_tokens` verbatim window — are
//! folded into a single rolling summary marker. This models the classic
//! "summarize when the window fills" baseline. The marker defaults to a
//! bounded placeholder; inject a [`BoundedCompactor`] so live B uses the
//! same model-backed operator as C's task and episode distillation. CI keeps a
//! scripted digest. Fold work is taken under the mutex, then the
//! compactor runs without holding it.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex as StdMutex};

use agent_contracts::{
    AgentError, AgentResult, AttentionState, BoundedCompactor, COMPACTION_SOURCE_CHARS,
    CompactionOutput, CompactionReason, CompactionRequest, ContextCheckpointBlobStore,
    ContextCompaction, ContextDiagnostics, ContextEngine, ContextIngress, ContextKind,
    ContextMaintenanceReport, ContextMaintenanceTrigger, ContextQuery, ContextScope,
    ContextSelection, ContextStateTransition, FocusState, MaterializedContext, ScopeId, ScopeKind,
    ScoreBreakdown, UsageIdentity, bound_compaction_output, bound_compaction_source,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::shared::{
    HistoryOwner, Record, active_diagnostics, approx_tokens, materialized_items,
    records_for_ingress,
};

mod checkpoint;
use checkpoint::TaskTranscript;
pub use checkpoint::rolling_checkpoint_body_digests;

/// Configuration for the rolling-summary baseline.
#[derive(Debug, Clone)]
pub struct RollingConfig {
    /// Collapse oldest history while total retained tokens exceed this.
    pub summary_threshold_tokens: usize,
    /// The newest records covering up to this many tokens stay verbatim;
    /// anything older is a fold candidate.
    pub keep_most_recent_tokens: usize,
    /// W04: compactor calls one maintain may make serially. Each call has a
    /// hard-bounded input (`SUMMARIZER_PRIOR_CAP`) and output
    /// (`COMPACTION_OUTPUT_CHARS`), so this bounds the whole pass; anything
    /// the threshold still demands is reported as `deferred_folds` and
    /// consumed by the next maintain instead of one unbounded serial run.
    pub max_compactor_calls_per_maintain: usize,
    /// COST-4: the pass's cumulative compactor token budget (input＋output,
    /// observed/estimated counters only — unknown rows carry no numbers and
    /// stay covered by the CALL budget). When the running total reaches the
    /// limit the pass defers the remaining folds (reported with
    /// `compaction_budget_exhausted`) instead of an unbounded serial run.
    /// Default: unlimited — the explicit budget is an opt-in profile.
    pub max_compactor_tokens_per_maintain: u64,
    /// COST-8: after a failed compactor call, the SAME fold request (same
    /// prior summary + same candidate records) is deferred for this many
    /// fold-eligible maintain passes before it is retried — every
    /// BeforeModel/AfterTool/AfterModel trigger must not re-hit a request
    /// that just failed. Changed folded content invalidates the backoff
    /// and retries immediately. `0` restores the retry-every-pass behavior.
    pub compact_failure_backoff_maintains: u32,
}

impl Default for RollingConfig {
    fn default() -> Self {
        Self {
            summary_threshold_tokens: 9_000,
            keep_most_recent_tokens: 8_000,
            max_compactor_calls_per_maintain: 4,
            max_compactor_tokens_per_maintain: u64::MAX,
            compact_failure_backoff_maintains: 4,
        }
    }
}

/// 兼容旧名：折叠正文交给压缩器之前的字符上限。
pub const SUMMARIZER_PRIOR_CAP: usize = COMPACTION_SOURCE_CHARS;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RollingTranscript {
    /// Oldest first.
    records: Vec<Record>,
    /// Running collapse marker (None until the first collapse).
    summary: Option<Record>,
    /// Total number of records folded into the marker.
    collapsed: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RollingState {
    // Keep the previous top-level checkpoint fields for unscoped operation.
    #[serde(flatten)]
    unscoped: RollingTranscript,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    tasks: BTreeMap<String, TaskTranscript>,
    #[serde(skip)]
    pending_folds: usize,
    #[serde(skip)]
    restore_generation: Arc<()>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pins: Vec<Record>,
    // Older checkpoints did not identify the owner of individual records.
    // Preserve them for inspection without automatically reusing their bodies.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    legacy: Vec<Record>,
    turn: u64,
    /// ROLLING-FOCUS：runtime 经 FocusChanged 安装的聚焦任务。恢复侧的
    /// focus 权威校验读 `diagnostics.focus_task_id`；不跟踪时默认 profile
    /// （Rolling）的活动任务检查点会被不可恢复地拒绝。
    #[serde(default)]
    focus: Option<FocusState>,
    #[serde(default)]
    materialization_revision: u64,
    #[serde(default)]
    compaction_input_tokens: u64,
    #[serde(default)]
    compaction_output_tokens: u64,
    /// COST-8: the failed fold request currently backing off (serde default
    /// keeps older checkpoints loading).
    #[serde(default)]
    last_failed_fold: Option<FailedFoldBackoff>,
}

/// COST-8 残余 (R3-13): 一次折叠的只读装箱结果——实际能进入
/// 本次输入的内容（退避与取料共用）。
struct FoldPacking {
    consumed: usize,
    partial: Option<(usize, usize)>,
}

/// COST-8: one failed fold request's identity and its remaining deferral.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct FailedFoldBackoff {
    candidates_digest: u64,
    maintains_left: u32,
}

impl RollingTranscript {
    fn total_tokens(&self) -> usize {
        let records: usize = self
            .records
            .iter()
            .map(|record| approx_tokens(&record.content))
            .sum();
        let summary = self
            .summary
            .as_ref()
            .map_or(0, |record| approx_tokens(&record.content));
        records + summary
    }
}

impl RollingState {
    fn owner(&self) -> HistoryOwner {
        HistoryOwner::current(self.focus.as_ref().map(|focus| focus.task_id))
    }

    fn transcript(&self, owner: HistoryOwner) -> Option<&RollingTranscript> {
        match owner {
            HistoryOwner::Unscoped => Some(&self.unscoped),
            HistoryOwner::Task(task) => self
                .tasks
                .get(&task.to_string())
                .and_then(TaskTranscript::resident),
        }
    }

    fn transcript_mut(&mut self, owner: HistoryOwner) -> &mut RollingTranscript {
        match owner {
            HistoryOwner::Unscoped => &mut self.unscoped,
            HistoryOwner::Task(task) => match self.tasks.entry(task.to_string()).or_default() {
                TaskTranscript::Resident(transcript) => Arc::make_mut(transcript),
                TaskTranscript::Stored { .. } => {
                    unreachable!("focused or folding history is hydrated")
                }
            },
        }
    }

    fn focus_key(&self) -> Option<String> {
        self.focus.as_ref().map(|focus| focus.task_id.to_string())
    }

    fn set_focus(&mut self, mut focus: FocusState) {
        focus.generation += 1;
        self.focus = Some(focus);
    }

    fn quarantine_legacy_records(&mut self) {
        let mut records = Vec::new();
        for record in self.unscoped.records.drain(..) {
            if record.scope == ContextScope::Pinned {
                self.pins.push(record);
            } else if record.owner.is_some() {
                records.push(record);
            } else {
                self.legacy.push(record);
            }
        }
        self.unscoped.records = records;
        if self
            .unscoped
            .summary
            .as_ref()
            .is_some_and(|record| record.owner.is_none())
        {
            self.legacy.extend(self.unscoped.summary.take());
        }
    }

    fn diagnostics(&self) -> ContextDiagnostics {
        let mut diagnostics = active_diagnostics(&self.pins, None, 0);
        let mut hot = self
            .tasks
            .values()
            .filter_map(TaskTranscript::resident)
            .chain(std::iter::once(&self.unscoped));
        for history in &mut hot {
            let totals = active_diagnostics(
                &history.records,
                history.summary.as_ref(),
                history.collapsed,
            );
            diagnostics.total_items += totals.total_items;
            diagnostics.active_items += totals.active_items;
            diagnostics.tombstoned_items += totals.tombstoned_items;
            diagnostics.approx_active_tokens += totals.approx_active_tokens;
            diagnostics.resident_items += totals.resident_items;
            diagnostics.resident_bytes += totals.resident_bytes;
        }
        for history in self.tasks.values() {
            if let TaskTranscript::Stored { archive } = history {
                diagnostics.total_items = diagnostics.total_items.saturating_add(archive.live);
                diagnostics.active_items = diagnostics.active_items.saturating_add(archive.live);
                diagnostics.cold_items = diagnostics.cold_items.saturating_add(archive.live);
                diagnostics.tombstoned_items = diagnostics
                    .tombstoned_items
                    .saturating_add(archive.collapsed);
                diagnostics.approx_active_tokens = diagnostics
                    .approx_active_tokens
                    .saturating_add(archive.approximate_tokens);
            }
        }
        diagnostics.total_items += self.legacy.len();
        diagnostics.archived_items += self.legacy.len();
        diagnostics.resident_items += self.legacy.len();
        diagnostics.resident_bytes += self
            .legacy
            .iter()
            .map(|record| record.content.len())
            .sum::<usize>();
        diagnostics.compaction_input_tokens = self.compaction_input_tokens;
        diagnostics.compaction_output_tokens = self.compaction_output_tokens;
        diagnostics.focus_generation = self.focus.as_ref().map_or(0, |focus| focus.generation);
        diagnostics.focus_task_id = self.focus.as_ref().map(|focus| focus.task_id);
        diagnostics
    }
}

/// Baseline B context engine: append, then collapse the oldest history into a
/// rolling summary once a token threshold is crossed.
pub struct RollingSummaryEngine {
    /// `Arc` 共享给折叠取消守卫：压缩期间 maintain future 被丢弃时，守卫
    /// 需要把移出的记录还回这里，而不是让它们随 future 一起消失。
    state: Arc<StdMutex<RollingState>>,
    config: RollingConfig,
    /// 注入后每次折叠走有界压缩器；缺省仍用固定占位标记。
    compactor: Option<Arc<dyn BoundedCompactor>>,
    checkpoint_store: Option<Arc<dyn ContextCheckpointBlobStore>>,
}

impl RollingSummaryEngine {
    pub fn new() -> Self {
        Self::with_config(RollingConfig::default())
    }

    pub fn with_config(config: RollingConfig) -> Self {
        Self {
            state: Arc::new(StdMutex::new(RollingState::default())),
            config,
            compactor: None,
            checkpoint_store: None,
        }
    }

    /// B 与 C 共用的有界压缩器。脚本化实现留给 CI；live 注入模型实现。
    pub fn with_compactor(mut self, compactor: Arc<dyn BoundedCompactor>) -> Self {
        self.compactor = Some(compactor);
        self
    }

    /// Pure (non-mutating) count of records that a fold would remove from
    /// the working set right now. Zero means the threshold is satisfied or
    /// nothing older than the keep-window exists. W04 uses it to report
    /// deferral when the per-maintain call budget stops the loop early.
    /// COST-8 残余 (R3-13): 只读装箱计划——描述**实际会进入一次折叠
    /// 输入**的内容（整取数＋切分前缀），退避摘要与实际取料共用这一份
    /// 计划。未发送的候选尾部变化不再解除退避；实际输入变化才解除。
    /// Use the trusted workspace state store for suspended histories. Standalone
    /// benchmark engines without one keep the self-contained checkpoint format.
    pub fn with_checkpoint_store(mut self, store: Arc<dyn ContextCheckpointBlobStore>) -> Self {
        self.checkpoint_store = Some(store);
        self
    }

    async fn change_focus(&self, focus: FocusState) -> AgentResult<()> {
        let key = focus.task_id.to_string();
        let (archive, generation) = {
            let mut state = self.state.lock().expect("rolling state poisoned");
            match state.tasks.get(&key) {
                Some(TaskTranscript::Stored { archive }) => {
                    (archive.clone(), Arc::clone(&state.restore_generation))
                }
                _ => {
                    state.set_focus(focus);
                    return Ok(());
                }
            }
        };
        let store = self
            .checkpoint_store
            .clone()
            .ok_or_else(checkpoint::stored_without_store)?;
        let expected = archive.clone();
        let owner = key.clone();
        let transcript = tokio::task::spawn_blocking(move || archive.load(&owner, &*store))
            .await
            .map_err(|error| AgentError::Context(format!("load rolling transcript: {error}")))??;
        let mut state = self.state.lock().expect("rolling state poisoned");
        if !Arc::ptr_eq(&state.restore_generation, &generation)
            || !matches!(state.tasks.get(&key), Some(TaskTranscript::Stored { archive }) if archive == &expected)
        {
            return Err(AgentError::Context(
                "rolling transcript changed during focus; retry from current state".into(),
            ));
        }
        state
            .tasks
            .insert(key, TaskTranscript::Resident(Arc::new(transcript)));
        state.set_focus(focus);
        Ok(())
    }

    fn plan_fold_packing(state: &RollingTranscript, config: &RollingConfig) -> Option<FoldPacking> {
        if state.total_tokens() <= config.summary_threshold_tokens {
            return None;
        }
        let mut kept_tokens = 0usize;
        let mut fold_candidates = 0usize;
        for record in state.records.iter().rev() {
            if kept_tokens >= config.keep_most_recent_tokens {
                fold_candidates += 1;
            }
            kept_tokens += approx_tokens(&record.content);
        }
        if fold_candidates == 0 {
            return None;
        }
        let mut prior_chars = if let Some(summary) = &state.summary {
            summary.content.chars().count() + 1
        } else {
            0
        };
        let mut consumed = 0usize;
        let mut partial: Option<(usize, usize)> = None;
        for index in 0..fold_candidates {
            let chars = state.records[index].content.chars().count() + 1;
            if prior_chars.saturating_add(chars) <= SUMMARIZER_PRIOR_CAP {
                prior_chars = prior_chars.saturating_add(chars);
                consumed += 1;
                continue;
            }
            let room = SUMMARIZER_PRIOR_CAP.saturating_sub(prior_chars + 1);
            if room > 0 {
                partial = Some((index, room));
            }
            break;
        }
        if consumed == 0 && partial.is_none() {
            return None;
        }
        Some(FoldPacking { consumed, partial })
    }

    /// COST-8: the identity of the fold request the engine would make now —
    /// the prior summary plus EXACTLY the records that fit into this pass's
    /// bounded input (and the partial prefix split). Appended records that
    /// cannot enter the source do not change this digest; only the actual
    /// input changing does. `None` when nothing can honestly fold.
    fn fold_request_digest(&self) -> Option<u64> {
        use std::hash::{Hash, Hasher};
        let state = self.state.lock().expect("rolling state poisoned");
        let state = state.transcript(state.owner())?;
        let packing = Self::plan_fold_packing(state, &self.config)?;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        if let Some(summary) = &state.summary {
            summary.id.hash(&mut hasher);
        }
        for record in state.records.iter().take(packing.consumed) {
            record.id.hash(&mut hasher);
        }
        if let Some((index, chars)) = packing.partial {
            state.records[index].id.hash(&mut hasher);
            chars.hash(&mut hasher);
        }
        Some(hasher.finish())
    }

    /// COST-8: `true` when this exact request just failed and its backoff
    /// still has deferrals left (each fold-eligible pass consumes one).
    /// A changed digest — different folded content — clears the backoff and
    /// lets the pass retry immediately.
    fn same_source_failure_backoff(&self, digest: u64) -> bool {
        let mut state = self.state.lock().expect("rolling state poisoned");
        match &mut state.last_failed_fold {
            Some(failure) if failure.candidates_digest == digest => {
                if failure.maintains_left == 0 {
                    state.last_failed_fold = None;
                    false
                } else {
                    failure.maintains_left = failure.maintains_left.saturating_sub(1);
                    true
                }
            }
            Some(_) => {
                state.last_failed_fold = None;
                false
            }
            None => false,
        }
    }

    /// COST-8: remember this request as failed so later maintain passes
    /// defer it instead of re-hitting the compactor with the same bytes.
    fn register_failed_fold(&self, digest: u64) {
        let mut state = self.state.lock().expect("rolling state poisoned");
        state.last_failed_fold = Some(FailedFoldBackoff {
            candidates_digest: digest,
            maintains_left: self.config.compact_failure_backoff_maintains,
        });
    }

    /// COST-8: a successful fold retires any running backoff.
    fn clear_failed_fold(&self) {
        let mut state = self.state.lock().expect("rolling state poisoned");
        state.last_failed_fold = None;
    }

    fn fold_candidates_pending(&self) -> usize {
        let state = self.state.lock().expect("rolling state poisoned");
        let Some(state) = state.transcript(state.owner()) else {
            return 0;
        };
        if state.total_tokens() <= self.config.summary_threshold_tokens {
            return 0;
        }
        let mut kept_tokens = 0usize;
        let mut fold_candidates = 0usize;
        for record in state.records.iter().rev() {
            if kept_tokens >= self.config.keep_most_recent_tokens {
                fold_candidates += 1;
            }
            kept_tokens += approx_tokens(&record.content);
        }
        fold_candidates
    }

    fn take_fold_job(&self) -> Option<FoldJob> {
        let mut locked = self.state.lock().expect("rolling state poisoned");
        let owner = locked.owner();
        let turn = locked.turn;
        let state = locked.transcript_mut(owner);
        if state.total_tokens() <= self.config.summary_threshold_tokens {
            return None;
        }
        let mut kept_tokens = 0usize;
        let mut fold_candidates = 0usize;
        for record in state.records.iter().rev() {
            if kept_tokens >= self.config.keep_most_recent_tokens {
                fold_candidates += 1;
            }
            kept_tokens += approx_tokens(&record.content);
        }
        if fold_candidates == 0 {
            return None;
        }
        // ROLLING-PRIOR：下次折叠输入 = 旧摘要（先入，保证在字符上限内
        // 保留）＋ 本次移出的最旧记录。旧摘要是更早折叠的唯一残余，截掉
        // 它等于无声丢弃已折叠历史。
        //
        // R08：压缩器的输入容量（SUMMARIZER_PRIOR_CAP）只够装下旧摘要
        // 加最前面的若干条旧记录。诚实消费分两档：能**完整**进入输入
        // 的记录整条折叠（F ⊆ I）；装不下的记录按容量**切分**——前缀进
        // 输入（partial coverage，本次消费即可恢复），剩余后缀作为同 id
        // 残余留在 working set 队首，下次折叠继续消费。绝不带"未读也退
        // 出工作集"的覆盖声明整体移出；残余始终可见/可恢复。
        // COST-8 残余 (R3-13)：取料与退避共用同一只读装箱计划——
        // 实际发送的 source 由这份计划决定，digest 不再看未发送的候选。
        let packing = Self::plan_fold_packing(state, &self.config)?;
        let mut prior = String::new();
        if let Some(summary) = &state.summary {
            prior.push_str(&summary.content);
            prior.push('\n');
        }
        let merged_prior_summary = state.summary.is_some();
        let consumed = packing.consumed;
        let partial_prefix: Option<(usize, String)> = packing.partial.map(|(index, room)| {
            (
                index,
                state.records[index]
                    .content
                    .chars()
                    .take(room)
                    .collect::<String>(),
            )
        });
        if consumed == 0 && partial_prefix.is_none() {
            // 最旧记录本身超过输入容量且无切分空间：无法诚实折叠，
            // 保留工作集。
            return None;
        }
        let mut folded_records =
            Vec::with_capacity(consumed + usize::from(partial_prefix.is_some()));
        let mut transitions = Vec::new();
        for _ in 0..consumed {
            let record = state.records.remove(0);
            prior.push_str(&record.content);
            prior.push('\n');
            state.collapsed += 1;
            folded_records.push(record.clone());
            transitions.push(ContextStateTransition {
                item_id: record.id,
                kind: record.kind,
                scope: record.scope,
                from: AttentionState::Active,
                to: AttentionState::Archived,
                turn,
                reason:
                    "collapsed into rolling summary (baseline B, fully consumed by the compactor)"
                        .into(),
            });
        }
        // Partial fold: the consumed prefix becomes part of this job's
        // input, and the same id's residual tail is written back in the
        // commit phase. The job carries both so the guard can restore the
        // untouched record on failure and the commit can apply the write.
        // `index` was captured before the `consumed` removals above; the
        // residual now lives at `index - consumed`.
        let partial = partial_prefix.clone().map(|(index, content)| {
            let stable_index = index.saturating_sub(consumed);
            let id = state.records[stable_index].id;
            let kind = state.records[stable_index].kind;
            let scope = state.records[stable_index].scope;
            let tail: String = state.records[stable_index]
                .content
                .chars()
                .skip(content.chars().count())
                .collect();
            state.collapsed += 1;
            transitions.push(ContextStateTransition {
                item_id: id,
                kind,
                scope,
                from: AttentionState::Active,
                to: AttentionState::Active,
                turn,
                reason: "partially collapsed into the rolling summary (baseline B, R08): prefix consumed, residual tail kept".into(),
            });
            prior.push_str(&content);
            prior.push('\n');
            PartialFold {
                index: stable_index,
                tail,
            }
        });
        let summary_id = state
            .summary
            .as_ref()
            .map(|summary| summary.id)
            .unwrap_or_default();
        // 守卫回退的计数必须覆盖 plan 阶段的全部自增：完整消费的每条
        // ＋切分记录自己的那一条。漏掉切分增量会让折叠失败时 collapsed
        // （诊断里的 tombstoned 总数）永久虚高 1。
        let collapsed_delta = consumed + usize::from(partial.is_some());
        let collapsed = state.collapsed;
        locked.pending_folds += 1;
        Some(FoldJob {
            prior: bound_compaction_source(&prior),
            collapsed,
            folded_now: consumed,
            partial,
            merged_prior_summary,
            summary_id,
            transitions,
            restore: FoldRestore {
                state: Arc::clone(&self.state),
                owner,
                records: folded_records,
                collapsed_delta,
                armed: true,
            },
        })
    }

    async fn compact_fold(&self, job: &FoldJob) -> Result<CompactionOutput, AgentError> {
        let fallback = fallback_marker(job.collapsed, &job.prior);
        let Some(compactor) = &self.compactor else {
            return Ok(CompactionOutput {
                text: fallback,
                ..CompactionOutput::default()
            });
        };
        match compactor
            .compact(CompactionRequest {
                folded_items: job.collapsed,
                source: job.prior.clone(),
            })
            .await
        {
            Ok(mut output) => {
                output.text = bound_compaction_output(&output.text);
                if output.text.is_empty() {
                    output.text = fallback;
                }
                Ok(output)
            }
            // 压缩失败：不写占位覆盖旧摘要。返回 Err 让调用方丢弃 job，
            // 守卫把移出的记录还回 working set，折叠前状态完整保留，
            // 下一个维护触发再试。失败携带的 usage 证据由调用方入账。
            Err(error) => Err(error),
        }
    }
}

/// COST-7 (R2-11): the cost row for a FAILED compactor call, built from
/// whatever evidence the typed error carries — an empty-summary error keeps
/// the provider's real counters under their honest identity (partial
/// reports degrade to Unknown with the known values as the lower bound);
/// any other failure stays an explicit Unknown row, never a silent zero.
fn failed_fold_compaction_row(
    source_items: usize,
    error: Option<&AgentError>,
) -> ContextCompaction {
    match error.and_then(AgentError::reported_usage) {
        Some(usage) => ContextCompaction {
            reason: CompactionReason::RollingFold,
            input_tokens: usage.input_tokens.unwrap_or(0),
            output_tokens: usage.output_tokens.unwrap_or(0),
            source_items,
            usage_identity: usage.usage_identity(),
            cached_input_tokens: usage.cached_input_tokens,
            cache_write_input_tokens: usage.cache_write_input_tokens,
            cache_miss_input_tokens: usage.cache_miss_input_tokens,
            attempts: usage.attempts,
            retries: usage.retries,
        },
        None => ContextCompaction {
            reason: CompactionReason::RollingFold,
            input_tokens: 0,
            output_tokens: 0,
            source_items,
            usage_identity: UsageIdentity::Unknown,
            cached_input_tokens: None,
            cache_write_input_tokens: None,
            cache_miss_input_tokens: None,
            attempts: 0,
            retries: 0,
        },
    }
}

/// 一次折叠的取消守卫：job 未提交（压缩失败或 maintain future 在压缩
/// await 点被丢弃）时，把移出的记录按原顺序还回 working set 并回退
/// `collapsed` 计数；旧摘要只在提交时才被覆盖，因此折叠前状态不丢。
struct FoldRestore {
    state: Arc<StdMutex<RollingState>>,
    owner: HistoryOwner,
    /// 本次移出的记录（最旧优先），归还时插回队首。
    records: Vec<Record>,
    collapsed_delta: usize,
    armed: bool,
}

impl FoldRestore {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for FoldRestore {
    fn drop(&mut self) {
        // 锁中毒说明别的线程已在 panic 路径上；守卫不在 Drop 里二次 panic。
        if let Ok(mut state) = self.state.lock() {
            state.pending_folds = state.pending_folds.saturating_sub(1);
            if self.armed && self.collapsed_delta != 0 {
                let transcript = state.transcript_mut(self.owner);
                transcript.records.splice(0..0, self.records.drain(..));
                transcript.collapsed = transcript.collapsed.saturating_sub(self.collapsed_delta);
            }
        }
    }
}

struct FoldJob {
    prior: String,
    collapsed: usize,
    /// 本次新移出（完整消费）的记录数（`collapsed` 是累计值）。
    folded_now: usize,
    /// 一次部分消费：一条超容记录的前缀进入本次输入，残余尾部在同一次
    /// 提交写回工作集（同 id）。`None` 表示没有切分。
    partial: Option<PartialFold>,
    merged_prior_summary: bool,
    summary_id: agent_contracts::ContextItemId,
    transitions: Vec<ContextStateTransition>,
    restore: FoldRestore,
}

/// 一条被切分的记录：消费前缀已并入作业输入（随后进压缩器），提交时把
/// 残余 `tail` 写回 `index`（`index` 是 remove 移动后的稳定索引，见
/// `take_fold_job` 提交注释）。`id`/`kind`/`scope`/`content` 在 plan 阶段
/// 已消费（transitions 与 prior），不需要在作业里携带。
struct PartialFold {
    index: usize,
    tail: String,
}

/// 摘要的来源覆盖记录：它合并了哪些输入（本次折叠记录＋是否有旧摘要）。
/// R08：`folded_now` 是**实际完整进入压缩输入并退役**的记录数（`F ⊆ I`）；
/// `partial` 为真表示另有超容记录这次只消费了前缀（其残余尾部留在工作集）。
/// 覆盖声明绝不超出压缩器真正消费的范围，残余始终可恢复。
fn summary_source(folded_now: usize, partial: bool, merged_prior_summary: bool) -> String {
    let partial_note = if partial {
        " + one record partially consumed (its residual tail stays in the working set)"
    } else {
        "; records beyond the compactor input capacity stay in the working set"
    };
    if merged_prior_summary {
        format!(
            "rolling summary (covers {folded_now} consumed records + prior summary{partial_note})"
        )
    } else {
        format!("rolling summary (covers {folded_now} consumed records{partial_note})")
    }
}

fn fallback_marker(collapsed: usize, prior: &str) -> String {
    bound_compaction_output(&format!(
        "Earlier context: {collapsed} prior messages collapsed. {prior}"
    ))
}

impl Default for RollingSummaryEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ContextEngine for RollingSummaryEngine {
    async fn ingest(&self, ingress: ContextIngress) -> AgentResult<()> {
        if let ContextIngress::FocusChanged { focus } = ingress {
            return self.change_focus(focus).await;
        }
        let mut state = self.state.lock().expect("rolling state poisoned");
        let owner = state.owner();
        if matches!(ingress, ContextIngress::UserMessage { .. }) {
            state.turn += 1;
        }
        match &ingress {
            ContextIngress::FocusCleared => {
                state.focus = None;
            }
            ContextIngress::TaskCompleted { task_id, .. } => {
                let completed = task_id.or_else(|| state.focus.as_ref().map(|focus| focus.task_id));
                if let Some(completed) = completed
                    && state.focus.as_ref().map(|focus| focus.task_id) == Some(completed)
                {
                    state.focus = None;
                }
            }
            _ => {}
        }
        for record in records_for_ingress(&ingress, state.turn, owner) {
            if record.scope == ContextScope::Pinned {
                state.pins.push(record);
            } else if let Some(owner) = record.owner {
                state.transcript_mut(owner).records.push(record);
            }
        }
        Ok(())
    }

    async fn maintain(
        &self,
        _trigger: ContextMaintenanceTrigger,
    ) -> AgentResult<ContextMaintenanceReport> {
        // 折叠从锁里取出源文本后必须放开锁再调压缩器：模型调用不能占着
        // StdMutex。记录随 job 移出 working set，但由 FoldRestore 守卫持有：
        // 压缩失败或 future 被丢弃时按原样归还；只有压缩结果写回后才撤防。
        let mut transitions: Vec<ContextStateTransition> = Vec::new();
        let mut pass_in = 0u64;
        let mut pass_out = 0u64;
        let mut compactions = Vec::new();
        // W04: 一次维护最多发起 budget 次压缩器调用。每次调用的输入/输出
        // 都有硬上限，整个 pass 的模型开销因此有界；阈值仍未满足的残余
        // 留在工作集，如实报告为 deferred_folds，由下一次维护继续消费。
        let mut calls = 0usize;
        let mut deferred_folds = 0usize;
        let mut tokens_used = 0u64;
        let mut budget_exhausted = false;
        loop {
            // W04(P2)：预算检查必须发生在 take_fold_job 把候选移出工作集
            // **之前**——移出之后再数延期会看到空工作集而误报 0，随后守卫
            // 又把候选还回去。零调用预算的反例：两条候选留在工作集，
            // deferred_folds 必须如实报告 2。
            if self.compactor.is_some() && calls >= self.config.max_compactor_calls_per_maintain {
                // The CALL budget keeps its W04 shape: `deferred_folds`
                // already reports it. `compaction_budget_exhausted` stays
                // dedicated to the TOKEN budget so the two mechanisms stay
                // distinguishable in reports.
                deferred_folds = self.fold_candidates_pending();
                break;
            }
            // COST-4: the same defer semantics for the cumulative token
            // budget — checked BEFORE candidates leave the working set, so
            // the deferral count stays honest. Output length is not known
            // in advance (the provider-side request cap bounds it); a call
            // that overshoots the remaining budget is billed and folded,
            // and the NEXT iteration defers.
            if self.compactor.is_some()
                && tokens_used >= self.config.max_compactor_tokens_per_maintain
            {
                deferred_folds = self.fold_candidates_pending();
                budget_exhausted = true;
                break;
            }
            // COST-8: a failed fold request backs off. The digest is taken
            // BEFORE `take_fold_job` moves candidates (the guard restores
            // them on failure, so the digest stays valid); changed content
            // clears the backoff inside the check and retries at once.
            let mut request_digest = None;
            if self.compactor.is_some() {
                request_digest = self.fold_request_digest();
                if let Some(digest) = request_digest
                    && self.same_source_failure_backoff(digest)
                {
                    deferred_folds = self.fold_candidates_pending();
                    break;
                }
            }
            let Some(mut job) = self.take_fold_job() else {
                break;
            };
            let compacted = match self.compact_fold(&job).await {
                Ok(compacted) => compacted,
                Err(error) => {
                    // 压缩失败：job 在此丢弃，守卫归还记录、旧摘要未被触碰，
                    // 折叠前状态保留。本回合不再重试同一折叠，避免对失败
                    // 压缩器空转。
                    // COST-1 (E05.2)/COST-7 (R2-11)：失败的压缩器调用仍是
                    // 真实成本——provider 可能已为被中断的调用计费，空摘要
                    // 错误还会携带已收到的 usage。账目按证据入账：有类型化
                    // 报告走真实数字与身份，其余带一条显式 Unknown 行，而
                    // 不是静默零；保源回退语义不变。
                    if self.compactor.is_some() {
                        compactions.push(failed_fold_compaction_row(job.collapsed, Some(&error)));
                        // COST-8: this exact request now backs off (a zero
                        // backoff config registers nothing to defer).
                        if let Some(digest) = request_digest
                            && self.config.compact_failure_backoff_maintains > 0
                        {
                            self.register_failed_fold(digest);
                        }
                    }
                    break;
                }
            };
            if self.compactor.is_some() {
                // COST-8: a successful fold retires any backoff.
                self.clear_failed_fold();
            }
            if self.compactor.is_some() {
                calls += 1;
                tokens_used = tokens_used
                    .saturating_add(compacted.input_tokens)
                    .saturating_add(compacted.output_tokens);
                pass_in = pass_in.saturating_add(compacted.input_tokens);
                pass_out = pass_out.saturating_add(compacted.output_tokens);
                // COST-1 (E05.2)：每次压缩器调用都入账（身份随结果）——
                // 零用量的成功调用（provider 未报 usage）也不再被静默
                // 丢弃；分类由消费端按身份完成。
                compactions.push(ContextCompaction {
                    reason: CompactionReason::RollingFold,
                    input_tokens: compacted.input_tokens,
                    output_tokens: compacted.output_tokens,
                    source_items: job.collapsed,
                    usage_identity: compacted.usage_identity,
                    cached_input_tokens: compacted.cached_input_tokens,
                    cache_write_input_tokens: compacted.cache_write_input_tokens,
                    cache_miss_input_tokens: compacted.cache_miss_input_tokens,
                    attempts: compacted.attempts,
                    retries: compacted.retries,
                });
            }
            {
                let mut state = self.state.lock().expect("rolling state poisoned");
                state.compaction_input_tokens = state
                    .compaction_input_tokens
                    .saturating_add(compacted.input_tokens);
                state.compaction_output_tokens = state
                    .compaction_output_tokens
                    .saturating_add(compacted.output_tokens);
                let transcript = state.transcript_mut(job.restore.owner);
                // R08: 部分消费的记录——前缀已进压缩输入，残余尾部按同 id
                // 写回工作集（可恢复、不被覆盖声明隐瞒）。只有压缩成功才
                // 提交这次切分；失败路径守卫原样保留整条记录。
                if let Some(partial) = &job.partial
                    && let Some(record) = transcript.records.get_mut(partial.index)
                {
                    record.content = partial.tail.clone();
                    if let Some(window) = &mut record.file_window {
                        window.complete = false;
                        window.covers_file = false;
                    }
                }
                transcript.summary = Some(Record {
                    id: job.summary_id,
                    kind: ContextKind::Summary,
                    scope: ContextScope::Task,
                    content: compacted.text,
                    created_turn: 0,
                    owner: Some(job.restore.owner),
                    source: Some(summary_source(
                        job.folded_now,
                        job.partial.is_some(),
                        job.merged_prior_summary,
                    )),
                    file_window: None,
                });
            }
            // 摘要已写回：撤防守卫，随后 job 丢弃不再归还记录。
            job.restore.disarm();
            transitions.extend(job.transitions);
        }

        let state = self.state.lock().expect("rolling state poisoned");
        Ok(ContextMaintenanceReport {
            archived: transitions.len(),
            turn: state.turn,
            transitions,
            diagnostics: state.diagnostics(),
            compaction_input_tokens: pass_in,
            compaction_output_tokens: pass_out,
            compactions,
            deferred_folds,
            compaction_budget_exhausted: budget_exhausted,
            ..ContextMaintenanceReport::default()
        })
    }

    // The baseline retains no scope tree: scope ids are accepted so the
    // runtime's execution-frame protocol works against any engine, and
    // closing is a no-op because nothing is ever scoped.
    async fn open_scope(&self, _kind: ScopeKind, _parent: Option<ScopeId>) -> AgentResult<ScopeId> {
        Ok(ScopeId::new())
    }

    async fn close_scope(&self, _scope_id: ScopeId) -> AgentResult<Vec<ContextStateTransition>> {
        Ok(Vec::new())
    }

    async fn materialize(&self, query: ContextQuery) -> AgentResult<MaterializedContext> {
        let mut state = self.state.lock().expect("rolling state poisoned");
        state.materialization_revision =
            state
                .materialization_revision
                .checked_add(1)
                .ok_or_else(|| {
                    AgentError::Internal("context materialization id is exhausted".into())
                })?;
        let history = state.transcript(state.owner());
        let prior = crate::shared::bounded_prior(
            state
                .pins
                .iter()
                .chain(history.into_iter().flat_map(|value| value.records.iter())),
            state.turn,
            query.hints.max_selected_items,
        );
        let summary = history.and_then(|value| value.summary.as_ref());
        let items = materialized_items(&prior, summary, state.turn);
        let approx_tokens_total: usize = items
            .iter()
            .map(|item| approx_tokens(&item.content))
            .sum::<usize>();
        let mut selected: Vec<ContextSelection> = Vec::new();
        if let Some(summary) = summary {
            selected.push(ContextSelection {
                item_id: summary.id,
                score: 1.0,
                approx_tokens: approx_tokens(&summary.content),
                reason: "rolling summary (baseline B)".into(),
                breakdown: ScoreBreakdown::default(),
                ..Default::default()
            });
        }
        selected.extend(prior.iter().map(|record| ContextSelection {
            item_id: record.id,
            score: 1.0,
            approx_tokens: approx_tokens(&record.content),
            reason: "append + rolling summary baseline: prior history".into(),
            breakdown: ScoreBreakdown::default(),
            ..Default::default()
        }));
        Ok(MaterializedContext {
            materialization_id: state.materialization_revision,
            focus: state.focus.clone(),
            task: None,
            items,
            external: agent_contracts::ContextMapView::default(),
            selected,
            approx_tokens: approx_tokens_total,
            foreground: Vec::new(),
            required_item_ids: Vec::new(),
            // F03: this engine does not resolve mandatory anchor claims; it
            // reports every `PromptRequired` claim as unmet instead of
            // returning an empty miss set that would read as "all satisfied".
            required_misses: crate::shared::required_claim_misses(&query.hints),
            optional_misses: Default::default(),
            diagnostics: state.diagnostics(),
        })
    }

    async fn diagnostics(&self) -> AgentResult<ContextDiagnostics> {
        let state = self.state.lock().expect("rolling state poisoned");
        Ok(state.diagnostics())
    }

    async fn inspect(&self, limit: usize) -> AgentResult<Vec<agent_contracts::ContextItemSummary>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let snapshot = self.state.lock().expect("rolling state poisoned").clone();
        let store = self.checkpoint_store.clone();
        tokio::task::spawn_blocking(move || {
            let mut items = Vec::new();
            items.extend(snapshot.pins.iter().take(limit).map(Record::summary));
            let append = |items: &mut Vec<_>, history: &RollingTranscript| {
                items.extend(
                    history
                        .summary
                        .iter()
                        .chain(&history.records)
                        .take(limit.saturating_sub(items.len()))
                        .map(Record::summary),
                );
            };
            for (key, history) in snapshot.tasks {
                if items.len() == limit {
                    break;
                }
                match history {
                    TaskTranscript::Resident(history) => append(&mut items, &history),
                    TaskTranscript::Stored { archive } => {
                        let store = store
                            .as_deref()
                            .ok_or_else(checkpoint::stored_without_store)?;
                        append(&mut items, &archive.load(&key, store)?);
                    }
                }
            }
            append(&mut items, &snapshot.unscoped);
            items.extend(
                snapshot
                    .legacy
                    .iter()
                    .take(limit.saturating_sub(items.len()))
                    .map(|record| {
                        let mut item = record.summary();
                        item.attention = AttentionState::Archived;
                        item
                    }),
            );
            Ok(items)
        })
        .await
        .map_err(|error| AgentError::Context(format!("inspect rolling history: {error}")))?
    }

    async fn checkpoint(&self) -> AgentResult<serde_json::Value> {
        let Some(store) = self.checkpoint_store.clone() else {
            return checkpoint::encode(&self.state.lock().expect("rolling state poisoned"));
        };
        let snapshot =
            {
                let state = self.state.lock().expect("rolling state poisoned");
                if state.pending_folds != 0 {
                    return Err(AgentError::Context("rolling fold has not settled".into()));
                }
                let focused = state.focus_key();
                if !state.tasks.iter().any(|(key, history)| {
                    focused.as_ref() != Some(key) && history.resident().is_some()
                }) {
                    return checkpoint::encode(&state);
                }
                state.clone()
            };
        let (data, stored) =
            tokio::task::spawn_blocking(move || checkpoint::snapshot(snapshot, &*store))
                .await
                .map_err(|error| {
                    AgentError::Context(format!("save rolling checkpoint: {error}"))
                })??;

        // The captured snapshot is already durable. Only evict an unchanged
        // body that still belongs to a non-focused task in the live engine.
        let mut state = self.state.lock().expect("rolling state poisoned");
        if state.pending_folds == 0 {
            let focused = state.focus_key();
            for archived in stored {
                if focused.as_ref() == Some(&archived.key) {
                    continue;
                }
                if let Some(value @ TaskTranscript::Resident(_)) =
                    state.tasks.get_mut(&archived.key)
                    && matches!(value, TaskTranscript::Resident(body) if Arc::ptr_eq(body, &archived.original))
                {
                    *value = TaskTranscript::Stored {
                        archive: archived.archive,
                    };
                }
            }
        }
        Ok(data)
    }

    async fn restore(&self, data: serde_json::Value) -> AgentResult<()> {
        let mut restored: RollingState = serde_json::from_value(data)
            .map_err(|e| AgentError::Internal(format!("rolling restore: {e}")))?;
        let focused = restored.focus_key();
        for (key, value) in &restored.tasks {
            if let TaskTranscript::Stored { archive } = value {
                if self.checkpoint_store.is_none() {
                    return Err(checkpoint::stored_without_store());
                }
                if !archive.valid() || focused.as_ref() == Some(key) {
                    return Err(AgentError::Context(
                        "invalid archived rolling transcript reference".into(),
                    ));
                }
            }
        }
        restored.quarantine_legacy_records();
        let mut state = self.state.lock().expect("rolling state poisoned");
        if state.pending_folds != 0 {
            return Err(AgentError::Context("rolling fold has not settled".into()));
        }
        *state = restored;
        Ok(())
    }
}
