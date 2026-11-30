//! Shared internals for the baseline context engines.
//!
//! Baselines A and B intentionally model the *old* way of doing agent memory:
//! everything is appended to a transcript and stays there (A), or the oldest
//! part is periodically collapsed into a placeholder summary when a threshold
//! is crossed (B). Neither performs lifecycle maintenance — that contrast is
//! the point of the A/B/C experiment.

use agent_contracts::{
    AttentionState, ContextDiagnostics, ContextIngress, ContextItemId, ContextItemSummary,
    ContextKind, ContextResidency, ContextRetention, ContextScope, FileBodyWindow,
    MaterializedItem, SemanticState, TaskId,
};

/// Token estimator shared by the baseline engines. Must match the convention
/// in `context-simple` (ascii chars / 4 + non-ascii chars) so A, B and C
/// measure the same quantity.
pub(crate) fn approx_tokens(text: &str) -> usize {
    let mut ascii = 0usize;
    let mut non_ascii = 0usize;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else if !ch.is_whitespace() {
            non_ascii += 1;
        }
    }
    ascii.div_ceil(4) + non_ascii
}

/// One retained piece of history in a baseline engine.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Record {
    pub id: ContextItemId,
    pub kind: ContextKind,
    pub scope: ContextScope,
    pub content: String,
    pub created_turn: u64,
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<HistoryOwner>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_window: Option<FileBodyWindow>,
}

/// A missing owner marks legacy snapshots, which did not record task identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum HistoryOwner {
    Unscoped,
    Task(TaskId),
}

impl HistoryOwner {
    pub(crate) fn current(task: Option<TaskId>) -> Self {
        task.map_or(Self::Unscoped, Self::Task)
    }
}

impl Record {
    pub(crate) fn visible_in(&self, owner: HistoryOwner) -> bool {
        self.scope == ContextScope::Pinned || self.owner == Some(owner)
    }
}

impl Record {
    pub fn summary(&self) -> ContextItemSummary {
        ContextItemSummary {
            id: self.id,
            kind: self.kind,
            scope: self.scope,
            scope_id: None,
            attention: AttentionState::Active,
            semantic: SemanticState::Live,
            importance: 0.0,
            relevance: 0.0,
            created_tick: 0,
            created_turn: self.created_turn,
            last_access_turn: self.created_turn,
            last_selected_turn: 0,
            access_count: 0,
            dependencies: Vec::new(),
            keep_alive: false,
            lease_until_turn: None,
            source: self.source.clone(),
            // Baseline engines keep every record in memory: resident by
            // construction, and no materialized-surface tracking to speak
            // of — never claim "actually sent".
            residency: ContextResidency::Resident,
            selected_current_turn: false,
        }
    }
}

/// Map one ingest event to the history records it should append.
pub(crate) fn records_for_ingress(
    ingress: &ContextIngress,
    turn: u64,
    owner: HistoryOwner,
) -> Vec<Record> {
    match ingress {
        ContextIngress::UserMessage { content } => vec![Record {
            id: ContextItemId::new(),
            kind: ContextKind::UserMessage,
            scope: ContextScope::Task,
            content: content.clone(),
            created_turn: turn,
            source: Some("user message".into()),
            owner: Some(owner),
            file_window: None,
        }],
        ContextIngress::AssistantMessage { content } => vec![Record {
            id: ContextItemId::new(),
            kind: ContextKind::AssistantMessage,
            scope: ContextScope::Task,
            content: content.clone(),
            created_turn: turn,
            source: Some("assistant message".into()),
            owner: Some(owner),
            file_window: None,
        }],
        ContextIngress::ToolObservation { output, facts, .. } => {
            let file_window = if output.ok && output.tool_name == "fs.read" {
                facts.as_deref().and_then(|facts| {
                    let [touch] = facts.resource_touches() else {
                        return None;
                    };
                    let window = agent_contracts::file_read_window_from_output(output, touch)?;
                    (facts.may_mutate_workspace() == Some(false)
                        && window.revision.as_deref() == output.file_revision()
                        && window.revision.is_some())
                    .then_some(window)
                })
            } else {
                None
            };
            vec![Record {
                id: ContextItemId::new(),
                kind: if file_window.is_some() {
                    ContextKind::FileObservation
                } else if output.ok {
                    ContextKind::ToolObservation
                } else {
                    ContextKind::Error
                },
                scope: ContextScope::Turn,
                content: format!("[{}] {}", output.tool_name, output.model_content),
                created_turn: turn,
                source: Some(format!("tool {}", output.tool_name)),
                owner: Some(owner),
                file_window,
            }]
        }
        ContextIngress::FocusChanged { .. } => {
            // Focus is runtime-owned (TurnFrame / FocusState). A/B must not
            // mint a Goal record that duplicates the current user input,
            // or the experiment compares current-turn representation as
            // well as history retention.
            Vec::new()
        }
        // Suspension produces no history record in the baselines.
        ContextIngress::FocusCleared => Vec::new(),
        ContextIngress::Pin { content, kind } => vec![Record {
            id: ContextItemId::new(),
            kind: *kind,
            scope: ContextScope::Pinned,
            content: content.clone(),
            created_turn: turn,
            source: Some("pinned".into()),
            owner: Some(HistoryOwner::Unscoped),
            file_window: None,
        }],
        ContextIngress::TaskCompleted { task_id, summary } => vec![Record {
            id: ContextItemId::new(),
            kind: ContextKind::Summary,
            scope: ContextScope::Task,
            content: format!("TASK COMPLETED: {summary}"),
            created_turn: turn,
            source: Some("task summary".into()),
            owner: Some(task_id.map_or(owner, HistoryOwner::Task)),
            file_window: None,
        }],
        // Directives modify existing items; they produce no records in the
        // append/rolling baselines (which only accumulate history).
        ContextIngress::ContextDirective { .. } => Vec::new(),
        // A working-set signal carries no body; baselines accumulate history
        // records, so it produces nothing (the tool observation that follows
        // at turn end is the record).
        ContextIngress::WorkingSetSignal { .. } => Vec::new(),
    }
}

/// Map the retained records to structured working-set items. Baselines never
/// render protocol messages themselves — the prompt assembler does that, so
/// A/B/C measure the selection policy, not the rendering.
///
/// Current-turn user input is runtime-owned (`TurnFrame`). Historical
/// UserMessages stay; the current turn's UserMessage is skipped by turn
/// stamp so A/B do not double-count what the turn frame already carries.
pub(crate) fn materialized_items(
    records: &[&Record],
    summary: Option<&Record>,
    current_turn: u64,
) -> Vec<MaterializedItem> {
    let mut items = Vec::with_capacity(records.len() + usize::from(summary.is_some()));
    if let Some(summary) = summary {
        items.push(MaterializedItem {
            item_id: summary.id,
            kind: summary.kind,
            scope: summary.scope,
            attention: AttentionState::Active,
            semantic: SemanticState::Live,
            retention: ContextRetention::Durable,
            content: summary.content.clone(),
            source: summary.source.clone(),
            file_path: None,
            file_revision: None,
            file_start_line: None,
            file_end_line: None,
            partial_body: false,
        });
    }
    items.extend(
        records
            .iter()
            .filter(|record| !is_current_user_input(record, current_turn))
            .map(|record| MaterializedItem {
                item_id: record.id,
                kind: record.kind,
                scope: record.scope,
                attention: AttentionState::Active,
                semantic: SemanticState::Live,
                retention: ContextRetention::Working,
                content: record.content.clone(),
                source: record.source.clone(),
                file_path: record
                    .file_window
                    .as_ref()
                    .map(|window| window.path.clone()),
                file_revision: record
                    .file_window
                    .as_ref()
                    .and_then(|window| window.revision.clone()),
                file_start_line: record
                    .file_window
                    .as_ref()
                    .and_then(|window| window.start_line),
                file_end_line: record
                    .file_window
                    .as_ref()
                    .and_then(|window| window.end_line),
                partial_body: record
                    .file_window
                    .as_ref()
                    .is_some_and(|window| !window.complete),
            }),
    );
    items
}

pub(crate) fn is_current_user_input(record: &Record, current_turn: u64) -> bool {
    current_turn > 0
        && record.kind == ContextKind::UserMessage
        && record.created_turn == current_turn
}

/// The prior-history slice one baseline materialization may surface.
/// Excludes the current user input and keeps the most recent records,
/// honoring the same selected-item cap the production engine enforces:
/// never more than `max_selected_items` records, so a long append-only
/// history can no longer produce a consumption ACK above the frame cap.
/// Baseline semantics deliberately ignore the token budget: the unbounded
/// "everything retained" cost is the point of the A/B/C comparison.
pub(crate) fn bounded_prior<'a>(
    records: impl DoubleEndedIterator<Item = &'a Record>,
    current_turn: u64,
    max_selected_items: Option<usize>,
) -> Vec<&'a Record> {
    let cap = max_selected_items.unwrap_or(usize::MAX);
    let mut chosen: Vec<&Record> = Vec::new();
    for record in records.rev() {
        if chosen.len() >= cap {
            break;
        }
        if is_current_user_input(record, current_turn) {
            continue;
        }
        chosen.push(record);
    }
    chosen.reverse();
    chosen
}

/// Diagnostics for engines where everything retained counts as active.
pub(crate) fn active_diagnostics(
    records: &[Record],
    summary: Option<&Record>,
    dropped: usize,
) -> ContextDiagnostics {
    let mut total = records.len();
    if summary.is_some() {
        total += 1;
    }
    let approx_active_tokens: usize = records
        .iter()
        .map(|record| approx_tokens(&record.content))
        .sum::<usize>()
        + summary.map_or(0, |record| approx_tokens(&record.content));
    // 基线把仍保留的正文都算 Resident：A 随 transcript 涨，B 只留窗口+摘要。
    let resident_bytes: usize = records
        .iter()
        .map(|record| record.content.len())
        .sum::<usize>()
        + summary.map_or(0, |record| record.content.len());
    ContextDiagnostics {
        total_items: total,
        active_items: total,
        cooling_items: 0,
        archived_items: 0,
        tombstoned_items: dropped,
        approx_active_tokens,
        resident_items: total,
        resident_bytes,
        ..ContextDiagnostics::default()
    }
}

/// Required-claim misses for a baseline engine (F03).
///
/// Baselines A and B keep a flat transcript; they do not implement
/// anchor-root resolution or mandatory-body projection. Reporting an *empty*
/// miss set would claim "every required body is satisfied", which is false
/// — the runtime consumes only this miss set and would then treat an
/// unfulfilled obligation as met. Instead every `PromptRequired` claim is
/// reported as `Missing`, so the unmet obligation is visible to the caller
/// even though this engine cannot do anything about it.
///
/// This is deliberately a truthful "unsupported" signal, not a silent
/// success and not an implementation of mandatory-claim resolution.
pub(crate) fn required_claim_misses(
    hints: &agent_contracts::ContextHints,
) -> agent_contracts::ContextMaterializationMisses {
    use agent_contracts::{
        AnchorRootStrength, ContextMaterializationIdentity, ContextMaterializationMiss,
        ContextMaterializationMissReason, ContextMaterializationMisses,
    };
    let mut misses = ContextMaterializationMisses::default();
    for claim in &hints.anchor_roots {
        if claim.strength != AnchorRootStrength::PromptRequired {
            continue;
        }
        misses.push(ContextMaterializationMiss {
            identity: ContextMaterializationIdentity::new(
                claim.item_ref.clone(),
                None,
                claim.source_field_id.clone(),
                claim.anchor_revision,
            ),
            reason: ContextMaterializationMissReason::Missing,
        });
    }
    misses
}
