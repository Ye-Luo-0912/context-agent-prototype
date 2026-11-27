//! Deterministic replay of a context lifecycle from a JSONL event journal.
//!
//! The runtime records every context-relevant action as a `RuntimeEvent`
//! (`UserMessageAccepted`, `Pinned`, `ToolFinished`, `ContextMaintained`,
//! `ContextPrepared`, ...). Replay walks those events in order and drives a
//! fresh context engine with the exact same ingest / maintain /
//! materialize calls, then reports, per item:
//!
//! - what entered and why (`source`, `kind`, entry turn);
//! - which model turns consumed it (from `ContextConsumed`; legacy traces
//!   without that event retain the old `ContextPrepared` behavior);
//! - every state transition, with the maintenance turn and reason;
//! - the final state.
//!
//! The same machinery powers the A/B/C comparison: `scenarios` synthesizes
//! deterministic task traces and `compare_scenario` runs each trace through
//! the append-only, rolling-summary and dynamic-working-set engines to
//! measure input-token cost, over-budget turns and context churn.

mod facts;
mod frame_report;
mod frontier;
mod recorded;
mod recovery;
mod run_summary;
mod scenarios;

use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
};

use agent_contracts::{
    AttentionState, ContextConsumptionAck, ContextDiagnostics, ContextEngine, ContextHints,
    ContextIngress, ContextItemId, ContextItemSummary, ContextKind, ContextQuery, ContextSelection,
    ExecutionFactsEnvelope, FocusState, InputKind, MAX_PINNED_CONTENT_CHARS,
    MAX_TASK_ANCHOR_TEXT_CHARS, MaterializedContext, MaterializedItem, OperationId, RunId,
    RuntimeEvent, RuntimeEventEnvelope, RuntimeInputEnvelope, ToolExecutionFacts, ToolOutput,
    TurnId, USER_INPUT_REPLAY_MAX_BYTES, bounded_text_chars, tokens,
};
use context_simple::{SimpleContextConfig, SimpleContextEngine};

pub use facts::{
    FactCoverage, FactOutcome, KeyFact, compare_facts, render_fact_comparison, scenario_key_facts,
};
pub use frame_report::{
    FrameComparisonReport, FrameRoundComparison, fold_frame_trace, frame_report_from_files,
    gate_frame_traces, render_frame_report,
};
pub use frontier::{FrontierRebuild, rebuild_frontier};
pub use recorded::{RecordedReplay, RecordedRound};
pub use recovery::{
    BatchInterruptionReport, InterruptedBatch, RecoveryBarrier, RecoveryFailure, RecoveryReport,
    ReplayEngineKind, RestoreConsistencyReport, RestoreTruthSource, SettleIntegrityViolation,
    analyze_barrier, analyze_batch_interruptions, first_seq_gap, rebuild_engine_state,
    recovery_replay, recovery_replay_file, render_recovery_report, verify_restore_consistency,
    verify_runtime_restore_consistency,
};
pub use run_summary::{
    RunTaskSummary, TaskSummaryRow, fold_run_summary, render_run_summary, run_summaries_from_files,
};
pub use scenarios::{
    Scenario, all_scenarios, compare_config, compare_scenario, engine_variants, render_comparison,
};

#[derive(Clone)]
pub struct ReplayConfig {
    pub system_prompt: String,
    pub budget_tokens: usize,
    /// 有 `body_ref` 的长用户消息从这里读全文。缺省时短 preview 仍可回放。
    pub artifact_workspace: Option<Arc<agent_workspace::Workspace>>,
}

impl Default for ReplayConfig {
    fn default() -> Self {
        Self {
            system_prompt: agent_contracts::DEFAULT_AGENT_SYSTEM_PROMPT.to_string(),
            budget_tokens: 24_000,
            artifact_workspace: None,
        }
    }
}

impl std::fmt::Debug for ReplayConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReplayConfig")
            .field("system_prompt", &self.system_prompt)
            .field("budget_tokens", &self.budget_tokens)
            .field(
                "artifact_workspace",
                &self.artifact_workspace.as_ref().map(|_| "<workspace>"),
            )
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct ReplayedTransition {
    pub turn: u64,
    pub from: AttentionState,
    pub to: AttentionState,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct ReplayedItem {
    pub id: ContextItemId,
    pub kind: ContextKind,
    pub scope: agent_contracts::ContextScope,
    pub attention: AttentionState,
    pub source: Option<String>,
    pub created_turn: u64,
    pub access_count: u32,
    /// Ids of prior items this item explicitly depends on (shared entities).
    pub dependencies: Vec<ContextItemId>,
    pub consumed_turns: Vec<u64>,
    pub transitions: Vec<ReplayedTransition>,
}

#[derive(Debug, Clone, Default)]
pub struct ReplayOutcome {
    /// Native journals carry recorded operation and exposure identities.
    /// Engine-only simulations instead populate the lifecycle metrics below.
    pub recorded: Option<RecordedReplay>,
    pub events_consumed: usize,
    pub items: Vec<ReplayedItem>,
    pub turns: u64,
    pub tool_rounds: u64,
    pub snapshot_builds: usize,
    pub final_diagnostics: ContextDiagnostics,
    /// Measurement: total input tokens across all snapshot builds.
    pub input_tokens_total: usize,
    /// Measurement: largest single snapshot (worst single model request).
    pub input_tokens_max: usize,
    /// Measurement: snapshots that exceeded the configured budget.
    pub over_budget_snapshots: usize,
    /// Measurement: total lifecycle transitions emitted by maintenance.
    pub transitions_total: usize,
    /// Measurement: total GC evictions / reactivations (reversible, so they
    /// are part of the lifecycle story, not an error).
    pub gc_evictions: usize,
    pub gc_reactivations: usize,
    /// 各次 materialize 时 Resident 堆正文的峰值字节（不是 selected/prompt）。
    pub peak_resident_bytes: usize,
}

async fn resolve_user_message_body(
    input: &RuntimeInputEnvelope,
    run_id: RunId,
    workspace: Option<&agent_workspace::Workspace>,
) -> anyhow::Result<String> {
    let Some(body_ref) = input.body_ref.as_deref() else {
        // A preview is never a full instruction merely because it is a
        // continuation. Legacy truncated records need the original body.
        anyhow::ensure!(
            input.preview_covers_body(),
            "replay cannot resolve truncated user input without an artifact workspace (recorded {} bytes, preview {} chars)",
            input.bytes,
            input.preview.chars().count()
        );
        return Ok(input.preview.clone());
    };
    let Some(workspace) = workspace else {
        anyhow::ensure!(
            input.preview_covers_body(),
            "replay cannot resolve truncated user input {body_ref} without an artifact workspace"
        );
        return Ok(input.preview.clone());
    };
    let artifact_run = if input.kind == InputKind::TaskContinuation {
        // A restored task's continuation retains its original sealed input
        // rather than copying it into the fresh run. Ordinary new dialogue
        // remains strictly bound to the event's run below.
        let locator = agent_contracts::ArtifactLocator::parse_sealed(body_ref)?;
        anyhow::ensure!(
            locator.owner() == agent_contracts::USER_INPUT_ARTIFACT_OWNER,
            "continuation must reference a sealed user-input artifact"
        );
        anyhow::ensure!(
            input.digest.as_deref() == locator.digest().map(|digest| digest.to_string()).as_deref(),
            "continuation input digest does not match its artifact"
        );
        locator.run_id()
    } else {
        run_id
    };
    let (_normalized, file) = workspace
        .open_artifact_for_run(body_ref, artifact_run)
        .await
        .map_err(|error| anyhow::anyhow!("read user-input artifact {body_ref}: {error}"))?;
    // Stream under the same byte cap instead of materializing an unbounded
    // artifact first: read at most cap+1 bytes and fail on oversize.
    let mut file = file.into_tokio();
    let mut bytes = Vec::new();
    {
        use tokio::io::AsyncReadExt;
        let mut bounded = (&mut file).take(USER_INPUT_REPLAY_MAX_BYTES as u64 + 1);
        bounded.read_to_end(&mut bytes).await?;
    }
    anyhow::ensure!(
        bytes.len() <= USER_INPUT_REPLAY_MAX_BYTES,
        "user-input artifact {body_ref} exceeds the replay cap of {USER_INPUT_REPLAY_MAX_BYTES} bytes"
    );
    if input.bytes > 0 {
        anyhow::ensure!(
            bytes.len() as u64 == input.bytes,
            "user-input artifact {body_ref} size {} != recorded {}",
            bytes.len(),
            input.bytes
        );
    }
    String::from_utf8(bytes)
        .map_err(|error| anyhow::anyhow!("user-input artifact {body_ref} is not utf-8: {error}"))
}

/// Resolve the trusted execution facts for one finished tool: the
/// versioned top-level event carrier wins over the output's reserved
/// metadata key, which stays the fallback for older journals. Rejected
/// envelopes are a replay integrity error, never a silent decode.
pub(crate) fn resolve_observation_facts(
    output: &ToolOutput,
    facts: Option<ExecutionFactsEnvelope>,
) -> anyhow::Result<Option<Box<ToolExecutionFacts>>> {
    let native = match facts {
        Some(envelope) => {
            envelope.validate().map_err(|error| {
                anyhow::anyhow!(
                    "replay rejected ToolFinished facts from call {}: {error}",
                    output.call_id
                )
            })?;
            Some(envelope.facts)
        }
        None => output.native_execution_facts(),
    };
    Ok(native.map(Box::new))
}

/// Replay a slice of envelopes through the dynamic working-set engine.
/// Deterministic: same events, same engine version, same story.
pub async fn replay_events(
    events: &[RuntimeEventEnvelope],
    config: &ReplayConfig,
) -> anyhow::Result<ReplayOutcome> {
    let engine = Arc::new(SimpleContextEngine::new(SimpleContextConfig::default()));
    run_engine(engine, events, config).await
}

/// Replay a slice of envelopes through any `ContextEngine` implementation and
/// collect lifecycle + token-cost measurements. Used by both single-engine
/// replay and the A/B/C comparison.
pub async fn run_engine(
    engine: Arc<dyn ContextEngine>,
    events: &[RuntimeEventEnvelope],
    config: &ReplayConfig,
) -> anyhow::Result<ReplayOutcome> {
    run_engine_observing(engine, events, config, |_, _| {}).await
}

/// Like [`run_engine`], but hands every materialized snapshot to an
/// observer alongside the turn that produced it. The observer sees exactly
/// the working-set items the model would have received (`MaterializedItem`
/// carries content), which is what the fact-coverage evaluation keys on.
pub(crate) async fn run_engine_observing(
    engine: Arc<dyn ContextEngine>,
    events: &[RuntimeEventEnvelope],
    config: &ReplayConfig,
    observe: impl FnMut(u64, &[MaterializedItem]),
) -> anyhow::Result<ReplayOutcome> {
    run_engine_with_consumption_mode(
        engine,
        events,
        config,
        uses_explicit_consumption(events),
        observe,
    )
    .await
}

pub(crate) fn uses_explicit_consumption(events: &[RuntimeEventEnvelope]) -> bool {
    events.iter().any(|envelope| {
        matches!(
            envelope.event,
            RuntimeEvent::ContextConsumed { .. }
                | RuntimeEvent::RuntimeCommitBarrier {
                    kind: agent_contracts::RuntimeCommitKind::RunStart,
                    ..
                }
        )
    })
}

pub(crate) async fn run_engine_with_consumption_mode(
    engine: Arc<dyn ContextEngine>,
    events: &[RuntimeEventEnvelope],
    config: &ReplayConfig,
    has_explicit_consumption: bool,
    mut observe: impl FnMut(u64, &[MaterializedItem]),
) -> anyhow::Result<ReplayOutcome> {
    struct PendingReplayContext {
        materialized: MaterializedContext,
        selected_item_ids: Vec<ContextItemId>,
    }

    let mut current_input = String::new();
    let mut current_turn = 0u64;
    let mut total_tool_rounds = 0u64;
    let mut consumed: HashMap<ContextItemId, Vec<u64>> = HashMap::new();
    let mut transitions: HashMap<ContextItemId, Vec<ReplayedTransition>> = HashMap::new();
    let mut snapshot_builds = 0usize;
    let mut events_consumed = 0usize;
    let mut input_tokens_total = 0usize;
    let mut input_tokens_max = 0usize;
    let mut over_budget_snapshots = 0usize;
    let mut transitions_total = 0usize;
    let mut gc_evictions = 0usize;
    let mut gc_reactivations = 0usize;
    let mut peak_resident_bytes = 0usize;
    let mut pending_context: Option<PendingReplayContext> = None;

    for envelope in events {
        events_consumed += 1;
        match &envelope.event {
            RuntimeEvent::UserMessageAccepted { input } => {
                if !input.is_applied() {
                    // Queued / Rejected / Consumed / Archived / Interrupt 不重复 ingest。
                    continue;
                }
                current_turn += 1;
                let body = resolve_user_message_body(
                    input,
                    envelope.run_id,
                    config.artifact_workspace.as_deref(),
                )
                .await?;
                current_input = body.clone();
                engine
                    .ingest(ContextIngress::UserMessage { content: body })
                    .await?;
            }
            RuntimeEvent::FocusChanged { task_id, goal } => {
                // Replay preserves the task identity: re-focusing a task
                // with the same id resumes its scopes exactly like the live
                // runtime, instead of minting a fresh task per event.
                // Legacy journals may carry goals recorded before the anchor
                // bound existed; apply the same bounded policy the live
                // runtime uses so an oversized goal cannot enter the engine.
                let focus = FocusState::for_task(
                    *task_id,
                    bounded_text_chars(goal, MAX_TASK_ANCHOR_TEXT_CHARS),
                );
                engine
                    .ingest(ContextIngress::FocusChanged { focus })
                    .await?;
            }
            RuntimeEvent::FocusCleared => {
                engine.ingest(ContextIngress::FocusCleared).await?;
            }
            RuntimeEvent::Pinned { content } => {
                engine
                    .ingest(ContextIngress::Pin {
                        content: bounded_text_chars(content, MAX_PINNED_CONTENT_CHARS),
                        kind: ContextKind::Constraint,
                    })
                    .await?;
            }
            RuntimeEvent::TaskCompleted {
                task_id, summary, ..
            } => {
                engine
                    .ingest(ContextIngress::TaskCompleted {
                        task_id: Some(*task_id),
                        summary: summary.clone(),
                    })
                    .await?;
            }
            RuntimeEvent::AssistantMessage { content } => {
                engine
                    .ingest(ContextIngress::AssistantMessage {
                        content: content.clone(),
                    })
                    .await?;
            }
            RuntimeEvent::ToolFinished { output, facts } => {
                total_tool_rounds += 1;
                let facts = resolve_observation_facts(output, facts.clone())?;
                engine
                    .ingest(ContextIngress::ToolObservation {
                        facts,
                        output: output.clone(),
                        scope_id: None,
                    })
                    .await?;
            }
            RuntimeEvent::ContextMaintained { trigger, .. } => {
                let report = engine.maintain(*trigger).await?;
                transitions_total += report.transitions.len();
                for transition in report.transitions {
                    transitions
                        .entry(transition.item_id)
                        .or_default()
                        .push(ReplayedTransition {
                            turn: transition.turn,
                            from: transition.from,
                            to: transition.to,
                            reason: transition.reason,
                        });
                }
            }
            RuntimeEvent::ContextCompacted { .. } => {}
            RuntimeEvent::ContextPrepared { selected, .. } => {
                let snapshot =
                    prepare_replay_snapshot(engine.as_ref(), &current_input, config).await?;
                snapshot_builds += 1;
                input_tokens_total += snapshot.input_tokens;
                input_tokens_max = input_tokens_max.max(snapshot.input_tokens);
                if snapshot.input_tokens > config.budget_tokens {
                    over_budget_snapshots += 1;
                }
                peak_resident_bytes = peak_resident_bytes.max(snapshot.resident_bytes);
                let materialized = snapshot.materialized;
                if has_explicit_consumption {
                    // Runtime ids are random and cannot be replayed directly.
                    // ContextPrepared carries the final selection metadata in
                    // engine order, so map that subsequence onto the fresh
                    // engine's preview and wait for ContextConsumed to commit.
                    let selected_item_ids = map_recorded_selection(&materialized, selected)?;
                    pending_context = Some(PendingReplayContext {
                        materialized,
                        selected_item_ids,
                    });
                } else {
                    // Compatibility for journals written before consumption
                    // acknowledgements existed: materialize used to reinforce
                    // its whole preview immediately.
                    let ack = ContextConsumptionAck {
                        file_body_windows: Vec::new(),
                        turn_id: TurnId::new(),
                        operation_id: OperationId::new(),
                        model_round: snapshot_builds,
                        materialization_id: materialized.materialization_id,
                        item_ids: materialized.items.iter().map(|item| item.item_id).collect(),
                        external_item_ids: materialized
                            .external
                            .iter()
                            .map(|entry| entry.item_id)
                            .collect(),
                        foreground_item_ids: materialized
                            .foreground
                            .iter()
                            .map(|item| item.item_id)
                            .collect(),
                    };
                    engine.acknowledge_consumption(ack).await?;
                    observe(current_turn, &materialized.items);
                    for item in materialized.items {
                        consumed.entry(item.item_id).or_default().push(current_turn);
                    }
                }
            }
            RuntimeEvent::ContextConsumed { ack } => {
                let pending = pending_context.take().ok_or_else(|| {
                    anyhow::anyhow!(
                        "ContextConsumed for operation {} has no pending ContextPrepared preview",
                        ack.operation_id
                    )
                })?;
                if ack.item_ids.len() != pending.selected_item_ids.len() {
                    anyhow::bail!(
                        "ContextConsumed item count {} differs from the replayed final selection count {}",
                        ack.item_ids.len(),
                        pending.selected_item_ids.len()
                    );
                }
                if ack.external_item_ids.len() != pending.materialized.external.len() {
                    anyhow::bail!(
                        "ContextConsumed external-ref count {} differs from the replayed preview count {}",
                        ack.external_item_ids.len(),
                        pending.materialized.external.len()
                    );
                }
                let local_ack = ContextConsumptionAck {
                    file_body_windows: Vec::new(),
                    turn_id: ack.turn_id,
                    operation_id: ack.operation_id,
                    model_round: ack.model_round,
                    materialization_id: pending.materialized.materialization_id,
                    item_ids: pending.selected_item_ids.clone(),
                    external_item_ids: pending
                        .materialized
                        .external
                        .iter()
                        .map(|entry| entry.item_id)
                        .collect(),
                    // Historical journals predate foreground accounting;
                    // the pending preview recorded none, so the ack carries
                    // none either (engine validation would reject a
                    // foreground id outside the preview).
                    foreground_item_ids: Vec::new(),
                };
                engine.acknowledge_consumption(local_ack).await?;

                let selected_ids: HashSet<_> = pending.selected_item_ids.iter().copied().collect();
                let visible: Vec<_> = pending
                    .materialized
                    .items
                    .into_iter()
                    .filter(|item| selected_ids.contains(&item.item_id))
                    .collect();
                observe(current_turn, &visible);
                for item_id in pending.selected_item_ids {
                    consumed.entry(item_id).or_default().push(current_turn);
                }
            }
            RuntimeEvent::ContextGc { .. } => {
                // Replay the GC pass exactly like the runtime does at turn
                // boundaries, and count what it evicted/reactivated so the
                // report can explain the residency story.
                let gc_report = engine.gc().await?;
                gc_evictions += gc_report.evictions.len();
                gc_reactivations += gc_report.reactivations.len();
            }
            _ => {}
        }
    }

    let final_diagnostics = engine.diagnostics().await?;
    let summaries = engine.inspect(usize::MAX).await?;
    let items = build_replayed_items(summaries, consumed, transitions);

    Ok(ReplayOutcome {
        recorded: None,
        events_consumed,
        items,
        turns: current_turn,
        tool_rounds: total_tool_rounds,
        snapshot_builds,
        final_diagnostics,
        input_tokens_total,
        input_tokens_max,
        over_budget_snapshots,
        transitions_total,
        gc_evictions,
        gc_reactivations,
        peak_resident_bytes,
    })
}

/// 把 materialize + Resident 字节采样拆出 `run_engine_observing`，避免
/// Windows 上 `#[tokio::main]` 在 1MiB 主线程栈上把巨大 state machine 撑爆。
struct PreparedSnapshot {
    materialized: MaterializedContext,
    input_tokens: usize,
    resident_bytes: usize,
}

async fn prepare_replay_snapshot(
    engine: &dyn ContextEngine,
    current_input: &str,
    config: &ReplayConfig,
) -> anyhow::Result<PreparedSnapshot> {
    let materialized = engine
        .materialize(ContextQuery {
            current_input: current_input.to_string(),
            budget_tokens: config.budget_tokens,
            hints: ContextHints::default(),
        })
        .await?;
    let input_tokens = tokens::approx_tokens(&config.system_prompt) + materialized.approx_tokens;
    let resident_bytes = engine.diagnostics().await?.resident_bytes;
    Ok(PreparedSnapshot {
        materialized,
        input_tokens,
        resident_bytes,
    })
}

/// Map the final selection recorded by a live run onto a fresh replay
/// engine. Runtime budget packing only removes entries from the engine's
/// ordered preview, so the event must be an exact metadata subsequence.
fn map_recorded_selection(
    materialized: &MaterializedContext,
    recorded: &[ContextSelection],
) -> anyhow::Result<Vec<ContextItemId>> {
    let mut cursor = 0usize;
    let mut mapped = Vec::with_capacity(recorded.len());
    for expected in recorded {
        let Some((offset, local)) = materialized.selected[cursor..]
            .iter()
            .enumerate()
            .find(|(_, local)| selection_metadata_matches(local, expected))
        else {
            anyhow::bail!(
                "recorded ContextPrepared selection cannot be mapped to the replay preview (tokens={}, reason={:?})",
                expected.approx_tokens,
                expected.reason
            );
        };
        cursor += offset + 1;
        mapped.push(local.item_id);
    }
    Ok(mapped)
}

fn selection_metadata_matches(left: &ContextSelection, right: &ContextSelection) -> bool {
    left.approx_tokens == right.approx_tokens
        && left.reason == right.reason
        && (left.score - right.score).abs() <= SELECTION_SCORE_TOLERANCE
}

/// Score tolerance for mapping recorded selections onto replay previews.
/// serde_json round-trips f32 exactly, so a same-version replay matches
/// bit-for-bit; the tolerance only absorbs benign summation-order drift
/// across engine patch versions. `f32::EPSILON` was too tight for scores
/// accumulated from several weighted terms.
const SELECTION_SCORE_TOLERANCE: f32 = 1e-4;

/// Read a JSONL trace file (one `RuntimeEventEnvelope` per line) and replay it.
/// If the file contains multiple runs, only the first run's events are used.
pub async fn replay_file(path: &Path, config: &ReplayConfig) -> anyhow::Result<ReplayOutcome> {
    let envelopes = read_envelopes(path).await?;
    if let Some((expected, found)) = first_seq_gap(&envelopes) {
        anyhow::bail!(
            "trace sequence gap: expected {expected}, found {found}; consumption is unknown"
        );
    }
    if recorded::is_native_trace(&envelopes) {
        return recorded_outcome(&envelopes);
    }
    replay_events(&envelopes, config).await
}

pub(crate) fn recorded_outcome(events: &[RuntimeEventEnvelope]) -> anyhow::Result<ReplayOutcome> {
    let recorded = recorded::read_recorded(events)?;
    Ok(ReplayOutcome {
        recorded: Some(recorded),
        events_consumed: events.len(),
        ..ReplayOutcome::default()
    })
}

pub(crate) async fn read_envelopes(path: &Path) -> anyhow::Result<Vec<RuntimeEventEnvelope>> {
    let lines = read_trace_lines(path).await?;

    let mut envelopes: Vec<RuntimeEventEnvelope> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let envelope: RuntimeEventEnvelope = serde_json::from_str(line)
            .map_err(|e| anyhow::anyhow!("parse trace line {}: {e}", index + 1))?;
        envelopes.push(envelope);
    }

    let Some(first) = envelopes.first() else {
        anyhow::bail!("trace {} contains no events", path.display());
    };
    let run_id = first.run_id;
    envelopes.retain(|envelope| envelope.run_id == run_id);

    Ok(envelopes)
}

/// Cap on a single JSONL trace line. Every journaled event is bounded by
/// construction (previews, reports, bounded tool output), so a larger line
/// means a corrupt or hostile trace; the reader fails closed instead of
/// allocating it without bound.
pub(crate) const MAX_REPLAY_LINE_BYTES: usize = 1024 * 1024;

/// Read a JSONL trace one line at a time, failing closed when any single
/// line exceeds [`MAX_REPLAY_LINE_BYTES`]. Unlike `read_to_string`, no
/// whole-file buffer is allocated and a hostile line cannot grow past the
/// cap. Lines have their trailing newline/CR stripped, like `str::lines`.
pub(crate) async fn read_trace_lines(path: &Path) -> anyhow::Result<Vec<String>> {
    use tokio::io::AsyncBufReadExt;

    let file = tokio::fs::File::open(path)
        .await
        .map_err(|e| anyhow::anyhow!("read trace {}: {e}", path.display()))?;
    let mut reader = tokio::io::BufReader::new(file);
    let mut lines = Vec::new();
    let mut line: Vec<u8> = Vec::with_capacity(16 * 1024);
    let mut line_number = 0usize;
    loop {
        line.clear();
        let mut complete = false;
        loop {
            let buf = reader
                .fill_buf()
                .await
                .map_err(|e| anyhow::anyhow!("read trace {}: {e}", path.display()))?;
            if buf.is_empty() {
                break;
            }
            let newline = buf.iter().position(|byte| *byte == b'\n');
            match newline {
                Some(index) => {
                    line.extend_from_slice(&buf[..=index]);
                    reader.consume(index + 1);
                    complete = true;
                }
                None => {
                    let len = buf.len();
                    line.extend_from_slice(buf);
                    reader.consume(len);
                }
            }
            // The cap check must run before the completed line is accepted:
            // the chunk that carries the trailing newline can push the line
            // past the cap in a single extend.
            anyhow::ensure!(
                line.len() <= MAX_REPLAY_LINE_BYTES,
                "trace line {} exceeds the {MAX_REPLAY_LINE_BYTES} byte cap",
                line_number + 1
            );
            if complete {
                break;
            }
        }
        if !complete && line.is_empty() {
            break;
        }
        line_number += 1;
        if line.iter().all(|byte| byte.is_ascii_whitespace()) {
            continue;
        }
        let mut content = line.as_slice();
        if let Some(stripped) = content.strip_suffix(b"\n") {
            content = stripped;
        }
        if let Some(stripped) = content.strip_suffix(b"\r") {
            content = stripped;
        }
        let text = String::from_utf8(content.to_vec())
            .map_err(|e| anyhow::anyhow!("trace line {} is not utf-8: {e}", line_number))?;
        lines.push(text);
        if !complete {
            break;
        }
    }
    Ok(lines)
}

fn build_replayed_items(
    summaries: Vec<ContextItemSummary>,
    mut consumed: HashMap<ContextItemId, Vec<u64>>,
    mut transitions: HashMap<ContextItemId, Vec<ReplayedTransition>>,
) -> Vec<ReplayedItem> {
    summaries
        .into_iter()
        .map(|summary| ReplayedItem {
            id: summary.id,
            kind: summary.kind,
            scope: summary.scope,
            attention: summary.attention,
            source: summary.source,
            created_turn: summary.created_turn,
            access_count: summary.access_count,
            dependencies: summary.dependencies,
            consumed_turns: consumed.remove(&summary.id).unwrap_or_default(),
            transitions: transitions.remove(&summary.id).unwrap_or_default(),
        })
        .collect()
}

/// Human-readable lifecycle report answering the acceptance questions.
pub fn render_report(outcome: &ReplayOutcome) -> String {
    if let Some(recorded) = &outcome.recorded {
        return format!(
            "replay of {} events\n{}",
            outcome.events_consumed,
            recorded::render_recorded(recorded),
        );
    }
    let mut out = String::new();
    out.push_str(&format!(
        "replay: consumed {} events | {} turns | {} tool rounds | {} snapshot builds\n",
        outcome.events_consumed, outcome.turns, outcome.tool_rounds, outcome.snapshot_builds
    ));
    let diagnostics = &outcome.final_diagnostics;
    out.push_str(&format!(
        "final context: total={} active={} cooling={} archived={} dropped={} active~{} tok | resident={} bytes={} peak_bytes={} evicted={} gc(evict={} react={})\n\n",
        diagnostics.total_items,
        diagnostics.active_items,
        diagnostics.cooling_items,
        diagnostics.archived_items,
        diagnostics.tombstoned_items,
        diagnostics.approx_active_tokens,
        diagnostics.resident_items,
        diagnostics.resident_bytes,
        outcome.peak_resident_bytes,
        diagnostics.warm_items,
        outcome.gc_evictions,
        outcome.gc_reactivations,
    ));

    for item in &outcome.items {
        out.push_str(&format!(
            "item {} [{} | {:?} | {:?}] entered turn {} (source: {})\n",
            short_id(&item.id),
            debug_kind(item.kind),
            item.scope,
            item.attention,
            item.created_turn,
            item.source.as_deref().unwrap_or("-"),
        ));
        if !item.dependencies.is_empty() {
            out.push_str(&format!(
                "  depends on: {}\n",
                item.dependencies
                    .iter()
                    .map(short_id)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !item.consumed_turns.is_empty() {
            out.push_str(&format!(
                "  consumed by turns: {}\n",
                join_turns(&item.consumed_turns)
            ));
        }
        for transition in &item.transitions {
            out.push_str(&format!(
                "  turn {}: {:?} -> {:?}: {}\n",
                transition.turn, transition.from, transition.to, transition.reason
            ));
        }
        out.push_str(&format!("  final state: {:?}\n", item.attention));
    }
    out
}

fn short_id(id: &ContextItemId) -> String {
    id.to_string().chars().take(8).collect()
}

fn debug_kind(kind: ContextKind) -> &'static str {
    match kind {
        ContextKind::Goal => "Goal",
        ContextKind::Constraint => "Constraint",
        ContextKind::Decision => "Decision",
        ContextKind::UserMessage => "UserMessage",
        ContextKind::AssistantMessage => "AssistantMessage",
        ContextKind::ToolObservation => "ToolObservation",
        ContextKind::FileObservation => "FileObservation",
        ContextKind::Error => "Error",
        ContextKind::Summary => "Summary",
        ContextKind::Note => "Note",
    }
}

fn join_turns(turns: &[u64]) -> String {
    turns
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{
        ContextMaintenanceReport, ContextMaintenanceTrigger, ContextScope, ExecutionFactsEnvelope,
        RunId, RuntimeEvent, TaskId, ToolExecutionFacts, ToolOutput,
    };
    use serde_json::json;

    fn envelope(run: RunId, seq: u64, event: RuntimeEvent) -> RuntimeEventEnvelope {
        RuntimeEventEnvelope {
            run_id: run,
            seq,
            timestamp_ms: seq,
            event,
        }
    }

    fn dummy_report() -> ContextMaintenanceReport {
        ContextMaintenanceReport::default()
    }

    fn tool_output_at(ok: bool, model_content: &str, path: Option<&str>) -> ToolOutput {
        // The trusted verification flow (M17-B3/F08): the failing gate
        // records the error with its recipe id, and only the SAME recipe's
        // success is proof enough to archive it.
        let mut output = tool_output_named("verify.run", ok, model_content, path);
        if let Some(metadata) = output.metadata.as_object_mut() {
            metadata.insert("recipe_id".into(), json!("replay.tests"));
        }
        output
    }

    /// Typed verification facts matching `tool_output_at`'s recipe — the
    /// channel the runtime uses instead of raw metadata.
    fn verification_facts() -> Option<agent_contracts::ExecutionFactsEnvelope> {
        Some(agent_contracts::ExecutionFactsEnvelope::new(
            agent_contracts::ToolExecutionFacts::empty().with_verification_probe(
                agent_contracts::VerificationProbe {
                    recipe_id: "replay.tests".into(),
                    recipe_revision: "1".into(),
                    definition_digest: "replay.tests".into(),
                },
            ),
        ))
    }

    fn tool_output_named(
        tool_name: &str,
        ok: bool,
        model_content: &str,
        path: Option<&str>,
    ) -> ToolOutput {
        ToolOutput {
            call_id: "call-1".into(),
            tool_name: tool_name.into(),
            ok,
            summary: if ok { "ok" } else { "failed" }.into(),
            model_content: model_content.into(),
            artifact_ref: Some("artifact://run/test.log".into()),
            metadata: path
                .map(|path| json!({"path": path}))
                .unwrap_or_else(|| json!({})),
        }
    }

    async fn recorded_pin_preview(contents: &[&str]) -> MaterializedContext {
        let engine = SimpleContextEngine::new(SimpleContextConfig::default());
        for content in contents {
            engine
                .ingest(ContextIngress::Pin {
                    content: (*content).into(),
                    kind: ContextKind::Constraint,
                })
                .await
                .unwrap();
        }
        engine
            .ingest(ContextIngress::UserMessage {
                content: "continue".into(),
            })
            .await
            .unwrap();
        engine
            .materialize(ContextQuery {
                current_input: "continue".into(),
                budget_tokens: ReplayConfig::default().budget_tokens,
                hints: ContextHints::default(),
            })
            .await
            .unwrap()
    }

    #[test]
    fn top_level_facts_win_over_the_metadata_fallback() {
        // The output carries its own native facts under the reserved key;
        // the top-level envelope disagrees on purpose.
        let mut output = ToolOutput {
            call_id: "call-1".into(),
            tool_name: "fs.read".into(),
            ok: true,
            summary: "ok".into(),
            model_content: String::new(),
            artifact_ref: None,
            metadata: json!({"path": "legacy.rs"}),
        };
        output.set_native_execution_facts(
            ToolExecutionFacts::from_resource_touches([("legacy.rs", None)])
                .with_verification(false),
        );
        let top_level = ExecutionFactsEnvelope::new(
            ToolExecutionFacts::from_resource_touches([("typed.rs", Some("r9".to_owned()))])
                .with_verification(true),
        );

        let resolved = resolve_observation_facts(&output, Some(top_level)).unwrap();
        let facts = resolved.expect("the top-level envelope resolves");
        assert_eq!(facts.resource_touches()[0].path, "typed.rs");
        assert_eq!(facts.resource_touches()[0].revision.as_deref(), Some("r9"));
        assert_eq!(facts.is_verification(), Some(true));
    }

    #[test]
    fn legacy_metadata_fallback_still_resolves_without_a_top_level_envelope() {
        let mut output = ToolOutput {
            call_id: "call-1".into(),
            tool_name: "edit.patch".into(),
            ok: true,
            summary: "patched".into(),
            model_content: String::new(),
            artifact_ref: None,
            metadata: json!({"path": "src/auth.rs", "revision": "r3"}),
        };
        output.set_native_execution_facts(
            ToolExecutionFacts::from_resource_touches([("src/auth.rs", Some("r3".to_owned()))])
                .with_mutation_bound(true),
        );

        let resolved = resolve_observation_facts(&output, None).unwrap();
        let facts = resolved.expect("the metadata fallback resolves");
        assert_eq!(facts.resource_touches()[0].path, "src/auth.rs");
        assert_eq!(facts.may_mutate_workspace(), Some(true));
    }

    #[test]
    fn old_and_new_event_forms_rebuild_identical_facts() {
        let mut output = ToolOutput {
            call_id: "call-1".into(),
            tool_name: "edit.patch".into(),
            ok: true,
            summary: "patched".into(),
            model_content: String::new(),
            artifact_ref: None,
            metadata: json!({"path": "src/auth.rs", "revision": "r3"}),
        };
        // The new event form carries the same facts as a typed envelope;
        // the legacy form carries them only under the reserved key.
        let stamped =
            ToolExecutionFacts::from_resource_touches([("src/auth.rs", Some("r3".to_owned()))])
                .with_mutation_bound(true);
        output.set_native_execution_facts(stamped.clone());

        let legacy = resolve_observation_facts(&output, None).unwrap();
        let current =
            resolve_observation_facts(&output, Some(ExecutionFactsEnvelope::new(stamped))).unwrap();
        assert_eq!(
            serde_json::to_value(legacy.unwrap()).unwrap(),
            serde_json::to_value(current.unwrap()).unwrap()
        );
    }

    #[test]
    fn invalid_facts_envelope_fails_the_replay_resolution() {
        let output = ToolOutput {
            call_id: "call-1".into(),
            tool_name: "fs.read".into(),
            ok: true,
            summary: "ok".into(),
            model_content: String::new(),
            artifact_ref: None,
            metadata: json!({}),
        };
        let mut envelope = ExecutionFactsEnvelope::new(ToolExecutionFacts::empty());
        envelope.version = 99;
        let error = resolve_observation_facts(&output, Some(envelope)).unwrap_err();
        assert!(
            error.to_string().contains("unsupported"),
            "resolved with an unknown envelope version: {error}"
        );
    }

    #[tokio::test]
    async fn replay_answers_lifecycle_questions() {
        let run = RunId::new();
        let events = vec![
            envelope(run, 1, RuntimeEvent::RunStarted),
            // The runtime establishes focus (an implicit task) before the
            // first message is ingested.
            envelope(
                run,
                2,
                RuntimeEvent::FocusChanged {
                    task_id: TaskId::new(),
                    goal: "fix AuthService.rs".into(),
                },
            ),
            // Turn 1: user message + one model round.
            envelope(
                run,
                3,
                RuntimeEvent::user_message_accepted("fix AuthService.rs"),
            ),
            envelope(
                run,
                4,
                RuntimeEvent::ContextMaintained {
                    trigger: ContextMaintenanceTrigger::UserInput,
                    report: dummy_report(),
                },
            ),
            envelope(
                run,
                5,
                RuntimeEvent::ContextPrepared {
                    diagnostics: ContextDiagnostics::default(),
                    selected: Vec::new(),
                    materialize_ms: 0,
                },
            ),
            envelope(
                run,
                6,
                RuntimeEvent::ContextMaintained {
                    trigger: ContextMaintenanceTrigger::BeforeModel,
                    report: dummy_report(),
                },
            ),
            envelope(
                run,
                7,
                RuntimeEvent::ContextMaintained {
                    trigger: ContextMaintenanceTrigger::AfterModel,
                    report: dummy_report(),
                },
            ),
            envelope(
                run,
                8,
                RuntimeEvent::AssistantMessage {
                    content: "fixed AuthService".into(),
                },
            ),
            envelope(
                run,
                9,
                RuntimeEvent::ContextMaintained {
                    trigger: ContextMaintenanceTrigger::AfterModel,
                    report: dummy_report(),
                },
            ),
            envelope(run, 10, RuntimeEvent::TurnCompleted),
            // Turn 2: the assistant message from turn 1 becomes prior working
            // context and is consumed by this turn's model request.
            envelope(run, 11, RuntimeEvent::user_message_accepted("continue")),
            envelope(
                run,
                12,
                RuntimeEvent::ContextMaintained {
                    trigger: ContextMaintenanceTrigger::UserInput,
                    report: dummy_report(),
                },
            ),
            envelope(
                run,
                13,
                RuntimeEvent::ContextPrepared {
                    diagnostics: ContextDiagnostics::default(),
                    selected: Vec::new(),
                    materialize_ms: 0,
                },
            ),
            envelope(
                run,
                14,
                RuntimeEvent::ContextMaintained {
                    trigger: ContextMaintenanceTrigger::AfterModel,
                    report: dummy_report(),
                },
            ),
            envelope(
                run,
                15,
                RuntimeEvent::AssistantMessage {
                    content: "done".into(),
                },
            ),
            envelope(run, 16, RuntimeEvent::TurnCompleted),
        ];

        let outcome = replay_events(&events, &ReplayConfig::default())
            .await
            .unwrap();

        assert_eq!(outcome.turns, 2);
        assert_eq!(outcome.snapshot_builds, 2);

        // The current turn's user message is excluded from its own working set
        // by design (it is appended as the final user message), so it is never
        // consumed by turn 1 — but as prior context in turn 2 it is consumed.
        let user_item = outcome
            .items
            .iter()
            .find(|item| item.kind == ContextKind::UserMessage && item.created_turn == 1)
            .expect("user message item should exist");
        assert_eq!(user_item.scope, ContextScope::Task);
        assert!(!user_item.consumed_turns.contains(&1));
        assert!(
            user_item.consumed_turns.contains(&2),
            "turn-1 user message should be consumed as prior context in turn 2, got {:?}",
            user_item.consumed_turns
        );

        // The assistant message from turn 1 is prior context for turn 2 and
        // must be recorded as consumed by turn 2.
        let assistant_item = outcome
            .items
            .iter()
            .find(|item| item.kind == ContextKind::AssistantMessage)
            .expect("assistant message item should exist");
        assert_eq!(assistant_item.created_turn, 1);
        assert!(
            assistant_item.consumed_turns.contains(&2),
            "assistant message should be consumed by turn 2, got {:?}",
            assistant_item.consumed_turns
        );

        // The report renders without panicking and mentions both items.
        let report = render_report(&outcome);
        assert!(report.contains("UserMessage"));
        assert!(report.contains("AssistantMessage"));
    }

    #[tokio::test]
    async fn modern_trace_with_no_ack_does_not_consume_preview_items() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/reviews/core-verification-audit-20261125/zero-ack.ndjson");
        let mut events = read_trace_lines(&path)
            .await
            .unwrap()
            .iter()
            .map(|line| serde_json::from_str::<RuntimeEventEnvelope>(line).unwrap())
            .collect::<Vec<_>>();
        assert!(events.iter().any(|entry| matches!(
            entry.event,
            RuntimeEvent::RuntimeCommitBarrier {
                kind: agent_contracts::RuntimeCommitKind::RunStart,
                ..
            }
        )));
        assert!(
            !events
                .iter()
                .any(|entry| matches!(entry.event, RuntimeEvent::ContextConsumed { .. }))
        );
        let modern = replay_events(&events, &ReplayConfig::default())
            .await
            .unwrap();
        assert_eq!(modern.snapshot_builds, 2);
        assert!(
            modern
                .items
                .iter()
                .all(|item| item.consumed_turns.is_empty())
        );

        events.retain(|entry| !matches!(entry.event, RuntimeEvent::RuntimeCommitBarrier { .. }));
        let legacy = replay_events(&events, &ReplayConfig::default())
            .await
            .unwrap();
        assert_eq!(legacy.snapshot_builds, 2);
        assert!(
            legacy
                .items
                .iter()
                .any(|item| !item.consumed_turns.is_empty())
        );
    }

    #[tokio::test]
    async fn explicit_consumption_replays_only_the_final_recorded_subset() {
        let preview = recorded_pin_preview(&["constraint alpha", "constraint beta"]).await;
        assert_eq!(preview.selected.len(), 2);
        let recorded = preview.selected[1].clone();
        let run = RunId::new();
        let events = vec![
            envelope(
                run,
                1,
                RuntimeEvent::Pinned {
                    content: "constraint alpha".into(),
                },
            ),
            envelope(
                run,
                2,
                RuntimeEvent::Pinned {
                    content: "constraint beta".into(),
                },
            ),
            envelope(run, 3, RuntimeEvent::user_message_accepted("continue")),
            envelope(
                run,
                4,
                RuntimeEvent::ContextPrepared {
                    diagnostics: ContextDiagnostics::default(),
                    selected: vec![recorded.clone()],
                    materialize_ms: 0,
                },
            ),
            envelope(
                run,
                5,
                RuntimeEvent::ContextConsumed {
                    ack: ContextConsumptionAck {
                        file_body_windows: Vec::new(),
                        turn_id: TurnId::new(),
                        operation_id: OperationId::new(),
                        model_round: 0,
                        materialization_id: preview.materialization_id,
                        item_ids: vec![recorded.item_id],
                        external_item_ids: Vec::new(),
                        foreground_item_ids: Vec::new(),
                    },
                },
            ),
        ];

        let outcome = replay_events(&events, &ReplayConfig::default())
            .await
            .unwrap();
        let constraints: Vec<_> = outcome
            .items
            .iter()
            .filter(|item| item.kind == ContextKind::Constraint)
            .collect();
        assert_eq!(constraints.len(), 2);
        assert_eq!(
            constraints
                .iter()
                .filter(|item| item.consumed_turns == vec![1])
                .count(),
            1,
            "only the final post-packing subset may be recorded as consumed"
        );
        assert_eq!(
            constraints
                .iter()
                .map(|item| item.access_count)
                .sum::<u32>(),
            1,
            "only one replay item may receive access reinforcement"
        );
    }

    #[tokio::test]
    async fn an_unacknowledged_preview_receives_no_replay_reinforcement() {
        let preview = recorded_pin_preview(&["preview only constraint"]).await;
        let run = RunId::new();
        let events = vec![
            envelope(
                run,
                1,
                RuntimeEvent::Pinned {
                    content: "preview only constraint".into(),
                },
            ),
            envelope(run, 2, RuntimeEvent::user_message_accepted("continue")),
            envelope(
                run,
                3,
                RuntimeEvent::ContextPrepared {
                    diagnostics: ContextDiagnostics::default(),
                    selected: preview.selected,
                    materialize_ms: 0,
                },
            ),
            // A later empty frame succeeds. It supersedes the first pending
            // preview; the first provider attempt never produced an ack.
            envelope(
                run,
                4,
                RuntimeEvent::ContextPrepared {
                    diagnostics: ContextDiagnostics::default(),
                    selected: Vec::new(),
                    materialize_ms: 0,
                },
            ),
            envelope(
                run,
                5,
                RuntimeEvent::ContextConsumed {
                    ack: ContextConsumptionAck {
                        file_body_windows: Vec::new(),
                        turn_id: TurnId::new(),
                        operation_id: OperationId::new(),
                        model_round: 1,
                        materialization_id: 2,
                        item_ids: Vec::new(),
                        external_item_ids: Vec::new(),
                        foreground_item_ids: Vec::new(),
                    },
                },
            ),
        ];

        let outcome = replay_events(&events, &ReplayConfig::default())
            .await
            .unwrap();
        let constraint = outcome
            .items
            .iter()
            .find(|item| item.kind == ContextKind::Constraint)
            .unwrap();
        assert!(constraint.consumed_turns.is_empty());
        assert_eq!(constraint.access_count, 0);
    }

    #[tokio::test]
    async fn replay_tracks_pin_and_task_completion() {
        let run = RunId::new();
        let task_id = TaskId::new();
        let events = vec![
            envelope(
                run,
                1,
                RuntimeEvent::FocusChanged {
                    task_id,
                    goal: "task one".into(),
                },
            ),
            envelope(run, 2, RuntimeEvent::user_message_accepted("task one")),
            envelope(
                run,
                3,
                RuntimeEvent::ContextMaintained {
                    trigger: ContextMaintenanceTrigger::UserInput,
                    report: dummy_report(),
                },
            ),
            envelope(
                run,
                4,
                RuntimeEvent::Pinned {
                    content: "never edit generated files".into(),
                },
            ),
            envelope(
                run,
                5,
                RuntimeEvent::ContextMaintained {
                    trigger: ContextMaintenanceTrigger::FocusChanged,
                    report: dummy_report(),
                },
            ),
            envelope(
                run,
                6,
                RuntimeEvent::TaskCompleted {
                    task_id,
                    anchor_revision: 0,
                    summary: "task one done".into(),
                    artifacts: Vec::new(),
                    final_output_digest: None,
                },
            ),
            envelope(
                run,
                7,
                RuntimeEvent::ContextMaintained {
                    trigger: ContextMaintenanceTrigger::TaskCompleted,
                    report: dummy_report(),
                },
            ),
            envelope(run, 8, RuntimeEvent::user_message_accepted("task two")),
            envelope(
                run,
                9,
                RuntimeEvent::ContextMaintained {
                    trigger: ContextMaintenanceTrigger::UserInput,
                    report: dummy_report(),
                },
            ),
            envelope(
                run,
                10,
                RuntimeEvent::ContextPrepared {
                    diagnostics: ContextDiagnostics::default(),
                    selected: Vec::new(),
                    materialize_ms: 0,
                },
            ),
            envelope(
                run,
                11,
                RuntimeEvent::ContextMaintained {
                    trigger: ContextMaintenanceTrigger::AfterModel,
                    report: dummy_report(),
                },
            ),
            envelope(
                run,
                12,
                RuntimeEvent::AssistantMessage {
                    content: "ok".into(),
                },
            ),
            envelope(run, 13, RuntimeEvent::TurnCompleted),
        ];

        let outcome = replay_events(&events, &ReplayConfig::default())
            .await
            .unwrap();
        assert_eq!(outcome.turns, 2);

        let pinned = outcome
            .items
            .iter()
            .find(|item| item.kind == ContextKind::Constraint)
            .expect("pinned constraint should exist");
        assert_eq!(pinned.attention, AttentionState::Active, "pinned survives");

        let task_one = outcome
            .items
            .iter()
            .find(|item| item.kind == ContextKind::UserMessage && item.created_turn == 1)
            .expect("task-one user message should exist");
        assert_eq!(
            task_one.attention,
            AttentionState::Archived,
            "completed task details should be archived"
        );
        let archive = task_one
            .transitions
            .iter()
            .find(|t| t.to == AttentionState::Archived)
            .expect("archival must be recorded as a transition");
        assert!(
            archive.reason.contains("task completed"),
            "unexpected archive reason: {}",
            archive.reason
        );

        let summary_item = outcome
            .items
            .iter()
            .find(|item| item.kind == ContextKind::Summary)
            .expect("task summary should exist");
        assert_eq!(summary_item.created_turn, 1);
    }

    #[tokio::test]
    async fn replay_persists_error_until_verified_then_archives() {
        let run = RunId::new();
        // The runtime establishes task focus before the work: the task id is
        // part of the verification association (same task + same probe).
        let task_id = TaskId::new();
        let events = vec![
            envelope(
                run,
                0,
                RuntimeEvent::FocusChanged {
                    task_id,
                    goal: "fix the failing tests".into(),
                },
            ),
            // Turn 1: first attempt fails.
            envelope(run, 1, RuntimeEvent::user_message_accepted("run tests")),
            envelope(
                run,
                2,
                RuntimeEvent::ContextMaintained {
                    trigger: ContextMaintenanceTrigger::UserInput,
                    report: dummy_report(),
                },
            ),
            envelope(
                run,
                3,
                RuntimeEvent::ContextPrepared {
                    diagnostics: ContextDiagnostics::default(),
                    selected: Vec::new(),
                    materialize_ms: 0,
                },
            ),
            envelope(
                run,
                4,
                RuntimeEvent::ContextMaintained {
                    trigger: ContextMaintenanceTrigger::BeforeModel,
                    report: dummy_report(),
                },
            ),
            envelope(
                run,
                5,
                RuntimeEvent::ToolFinished {
                    output: tool_output_at(
                        false,
                        "tests failed: AuthService.rs:42",
                        Some("AuthService.rs"),
                    ),
                    facts: verification_facts(),
                },
            ),
            envelope(
                run,
                6,
                RuntimeEvent::ContextMaintained {
                    trigger: ContextMaintenanceTrigger::AfterTool,
                    report: dummy_report(),
                },
            ),
            envelope(
                run,
                7,
                RuntimeEvent::ContextPrepared {
                    diagnostics: ContextDiagnostics::default(),
                    selected: Vec::new(),
                    materialize_ms: 0,
                },
            ),
            envelope(
                run,
                8,
                RuntimeEvent::ContextMaintained {
                    trigger: ContextMaintenanceTrigger::AfterModel,
                    report: dummy_report(),
                },
            ),
            envelope(
                run,
                9,
                RuntimeEvent::AssistantMessage {
                    content: "fixed the test".into(),
                },
            ),
            envelope(run, 10, RuntimeEvent::TurnCompleted),
            // Turn 2: retry passes on the same entity — the error is verified
            // and archived; the successful observation stays ephemeral.
            envelope(run, 11, RuntimeEvent::user_message_accepted("retry")),
            envelope(
                run,
                12,
                RuntimeEvent::ContextMaintained {
                    trigger: ContextMaintenanceTrigger::UserInput,
                    report: dummy_report(),
                },
            ),
            envelope(
                run,
                13,
                RuntimeEvent::ContextPrepared {
                    diagnostics: ContextDiagnostics::default(),
                    selected: Vec::new(),
                    materialize_ms: 0,
                },
            ),
            envelope(
                run,
                14,
                RuntimeEvent::ToolFinished {
                    output: tool_output_at(
                        true,
                        "tests passed in AuthService.rs",
                        Some("AuthService.rs"),
                    ),
                    facts: verification_facts(),
                },
            ),
            envelope(
                run,
                15,
                RuntimeEvent::ContextMaintained {
                    trigger: ContextMaintenanceTrigger::AfterTool,
                    report: dummy_report(),
                },
            ),
            envelope(
                run,
                16,
                RuntimeEvent::ContextPrepared {
                    diagnostics: ContextDiagnostics::default(),
                    selected: Vec::new(),
                    materialize_ms: 0,
                },
            ),
            envelope(
                run,
                17,
                RuntimeEvent::ContextMaintained {
                    trigger: ContextMaintenanceTrigger::AfterModel,
                    report: dummy_report(),
                },
            ),
            envelope(
                run,
                18,
                RuntimeEvent::AssistantMessage {
                    content: "done".into(),
                },
            ),
            envelope(run, 19, RuntimeEvent::TurnCompleted),
        ];

        let outcome = replay_events(&events, &ReplayConfig::default())
            .await
            .unwrap();
        assert_eq!(outcome.turns, 2);

        // The failed observation is a real item: it survives the model turn
        // (Working retention) and is only archived once the fix is verified.
        let tool_item = outcome
            .items
            .iter()
            .find(|item| item.kind == ContextKind::Error)
            .expect("failed tool observation should be an Error item");
        assert_eq!(tool_item.created_turn, 1);
        assert_eq!(
            tool_item.attention,
            AttentionState::Archived,
            "verified error should be archived, not dropped"
        );
        let verify = tool_item
            .transitions
            .iter()
            .find(|t| t.reason.contains("verified fixed"))
            .expect("verification must be recorded as a transition");
        assert!(verify.to == AttentionState::Archived);
        assert!(
            tool_item.consumed_turns.contains(&1),
            "observation must be consumed before being archived"
        );

        // The successful observation is ephemeral: consumed after the model
        // turn — leaves attention (Archived), stays semantically live.
        let ok_item = outcome
            .items
            .iter()
            .find(|item| item.kind == ContextKind::ToolObservation)
            .expect("successful observation should exist");
        assert_eq!(
            ok_item.attention,
            AttentionState::Archived,
            "successful observation leaves attention after consumption"
        );
        // Dependency graph: successful identity is the stamped path, which
        // shares AuthService.rs with the earlier error.
        assert!(
            ok_item.dependencies.contains(&tool_item.id),
            "successful observation must depend on the error it verifies, got {:?}",
            ok_item.dependencies
        );
        assert_eq!(outcome.tool_rounds, 2);
    }

    #[tokio::test]
    async fn replay_file_ignores_other_runs() {
        let run = RunId::new();
        let other = RunId::new();
        let mut events = vec![
            envelope(run, 1, RuntimeEvent::RunStarted),
            envelope(run, 2, RuntimeEvent::user_message_accepted("hello")),
            envelope(run, 3, RuntimeEvent::TurnCompleted),
        ];
        events.push(envelope(
            other,
            1,
            RuntimeEvent::user_message_accepted("other run"),
        ));

        let jsonl: String = events
            .iter()
            .map(|event| serde_json::to_string(event).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        let path = std::env::temp_dir().join(format!("replay-{}.jsonl", run));
        std::fs::write(&path, jsonl).unwrap();

        let outcome = replay_file(&path, &ReplayConfig::default()).await.unwrap();
        let _ = std::fs::remove_file(&path);

        assert_eq!(outcome.turns, 1);
        assert_eq!(outcome.items.len(), 1);
    }

    #[tokio::test]
    async fn replay_reads_truncated_user_input_from_body_ref() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
        let run = RunId::new();
        let body = "unique-replay-body-".to_string() + &"y".repeat(400);
        let body_ref = workspace
            .write_artifact(
                run,
                agent_contracts::USER_INPUT_ARTIFACT_OWNER,
                "txt",
                body.as_bytes(),
            )
            .await
            .unwrap();
        let input = RuntimeInputEnvelope::user_dialogue(
            body.clone(),
            None,
            None,
            None,
            Some(body_ref),
            None,
        );
        assert!(
            input.preview.len() < body.len(),
            "the journal preview must be truncated"
        );
        assert_eq!(
            resolve_user_message_body(&input, run, Some(workspace.as_ref()))
                .await
                .unwrap(),
            body
        );
        assert!(
            resolve_user_message_body(&input, run, None).await.is_err(),
            "truncated body_ref without a workspace must fail closed"
        );
        let events = vec![
            envelope(run, 1, RuntimeEvent::RunStarted),
            envelope(
                run,
                2,
                RuntimeEvent::FocusChanged {
                    task_id: TaskId::new(),
                    goal: "task".into(),
                },
            ),
            envelope(
                run,
                3,
                RuntimeEvent::UserMessageAccepted {
                    input: input.clone(),
                },
            ),
            envelope(
                run,
                4,
                RuntimeEvent::ContextMaintained {
                    trigger: ContextMaintenanceTrigger::UserInput,
                    report: dummy_report(),
                },
            ),
        ];
        let config = ReplayConfig {
            artifact_workspace: Some(workspace),
            ..ReplayConfig::default()
        };
        let outcome = replay_events(&events, &config).await.unwrap();
        assert_eq!(outcome.turns, 1);
        assert!(
            outcome
                .items
                .iter()
                .any(|item| item.kind == ContextKind::UserMessage),
            "replay must ingest the user message from body_ref"
        );
        assert!(
            replay_events(&events, &ReplayConfig::default())
                .await
                .is_err(),
            "truncated body_ref without a workspace must fail closed"
        );
    }

    #[tokio::test]
    async fn truncated_preview_without_body_ref_fails_closed() {
        let run = RunId::new();
        // The journal only ever carries the bounded preview, and there is
        // no artifact workspace and no body_ref: replaying the preview as
        // the full input would fabricate a body.
        let input =
            RuntimeInputEnvelope::user_dialogue("a".repeat(300), None, None, None, None, None);
        assert!(
            !input.preview_covers_body(),
            "the truncated preview must not cover the recorded body"
        );
        let events = vec![
            envelope(run, 1, RuntimeEvent::RunStarted),
            envelope(
                run,
                2,
                RuntimeEvent::UserMessageAccepted {
                    input: input.clone(),
                },
            ),
        ];
        let error = replay_events(&events, &ReplayConfig::default())
            .await
            .expect_err("truncated preview with no body_ref must fail closed");
        assert!(error.to_string().contains("truncated"), "{error}");
    }

    #[tokio::test]
    async fn user_input_artifact_over_the_replay_cap_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Arc::new(agent_workspace::Workspace::open(dir.path()).await.unwrap());
        let run = RunId::new();
        let body = "x".repeat(USER_INPUT_REPLAY_MAX_BYTES + 1);
        let body_ref = workspace
            .write_artifact(
                run,
                agent_contracts::USER_INPUT_ARTIFACT_OWNER,
                "txt",
                body.as_bytes(),
            )
            .await
            .unwrap();
        let input = RuntimeInputEnvelope::user_dialogue(
            body.clone(),
            None,
            None,
            None,
            Some(body_ref),
            None,
        );
        assert!(
            resolve_user_message_body(&input, run, Some(workspace.as_ref()))
                .await
                .is_err(),
            "an artifact over the replay cap must fail closed even with a workspace"
        );
    }

    #[tokio::test]
    async fn trace_line_over_the_cap_fails_closed() {
        use std::io::Write;

        let run = RunId::new();
        let path = std::env::temp_dir().join(format!("replay-huge-line-{run}.jsonl"));
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(
            serde_json::to_string(&envelope(run, 1, RuntimeEvent::RunStarted))
                .unwrap()
                .as_bytes(),
        )
        .unwrap();
        file.write_all(b"\n").unwrap();
        drop(file);

        let before = read_trace_lines(&path).await.unwrap();
        assert_eq!(before.len(), 1, "start line reads back");

        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(&vec![b'x'; MAX_REPLAY_LINE_BYTES + 1])
            .unwrap();
        file.write_all(b"\n").unwrap();
        drop(file);

        let error = replay_file(&path, &ReplayConfig::default())
            .await
            .expect_err("an oversized trace line must fail closed");
        assert!(error.to_string().contains("cap"), "{error}");
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn legacy_oversized_focus_and_pin_replay_without_failing() {
        // Journals written before the event bounds existed may carry long
        // focus goals and pinned constraints; replay bounds them to the same
        // policy instead of failing the whole trace.
        let run = RunId::new();
        let events = vec![
            envelope(run, 1, RuntimeEvent::RunStarted),
            envelope(
                run,
                2,
                RuntimeEvent::FocusChanged {
                    task_id: TaskId::new(),
                    goal: "g".repeat(MAX_TASK_ANCHOR_TEXT_CHARS + 5_000),
                },
            ),
            envelope(
                run,
                3,
                RuntimeEvent::Pinned {
                    content: "p".repeat(MAX_PINNED_CONTENT_CHARS + 5_000),
                },
            ),
        ];
        let outcome = replay_events(&events, &ReplayConfig::default())
            .await
            .expect("bounded replay of oversized legacy focus/pin text must succeed");
        assert_eq!(outcome.events_consumed, 3);
    }
}
