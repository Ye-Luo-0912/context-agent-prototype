//! Task-completion summary insert and episode-rotation distillation.
//! `TaskCompleted` stores the validated CompletionRecord summary verbatim;
//! only episode rotation may call the LLM compactor.

use agent_contracts::{
    CompactionReason, ContextItemId, ContextKind, ContextRetention, ContextScope, CoreLabel,
    DependencyEdge, DependencyKind, ScopeId, ScopeKind, ScopeState, TaskId,
    bound_compaction_source,
};

use crate::engine::{SimpleContextConfig, State};
use crate::index::dependency;
use crate::item;

pub(crate) struct DistillJob {
    pub(crate) task_id: Option<TaskId>,
    pub(crate) summary_scope_id: Option<ScopeId>,
    pub(crate) fallback: String,
    pub(crate) source: String,
    /// Exactly the sources whose bodies entered `source` — E04/CTX-3: a
    /// source the compactor never saw can not carry a `DerivedFrom` edge.
    pub(crate) source_ids: Vec<ContextItemId>,
    /// How many episode members were left out of the input by the source
    /// budget (rendered onto the card so the omission is visible).
    pub(crate) excluded_sources: usize,
    /// Included sources whose body exceeded the input limit. Provenance
    /// names the source, but must not imply that its complete body was read.
    pub(crate) partial_sources: usize,
    pub(crate) source_label: &'static str,
    pub(crate) reason: CompactionReason,
}

const MAX_DISTILL_SOURCES: usize = 8;
const TASK_SUMMARY_SOURCE: &str = "task-summary";
const EPISODE_DERIVED_SOURCE: &str = "episode-derived";

/// Plan a sourced distill of the *closing* focus episode. Called before
/// `close_focus_episode` so membership still uses the open focus scope's
/// `opened_tick`. Raw bodies stay; the compact result becomes a Durable
/// task-scope card. `None` when there is nothing to distill.
pub(crate) fn plan_episode_distill(
    state: &State,
    config: &SimpleContextConfig,
) -> Option<DistillJob> {
    let task = state.focus.as_ref()?.task_id;
    let opened_tick = state
        .scopes
        .iter()
        .find(|scope| {
            scope.kind == ScopeKind::Focus
                && scope.task_id == Some(task)
                && scope.state != ScopeState::Closed
        })
        .map(|scope| scope.opened_tick)?;
    // E04/CTX-3: the episode card is a CUMULATIVE note — the previous card
    // participates in the input like any other member, so a rotation that
    // supersedes it does so WITH coverage (its content was actually read).
    // A prior card that does not fit the budget is not superseded at all
    // and stays retrievable.
    let mut members: Vec<_> = state
        .items
        .iter()
        .filter(|item| {
            item.task_id == Some(task)
                && item.semantic.is_live()
                // E04/CTX-3: a prior episode card participates WHEREVER it
                // was created — the card is a cumulative note, so a
                // rotation supersedes it only with its content in the
                // input (source-level packing decides fit).
                && (item.source.as_deref() == Some(EPISODE_DERIVED_SOURCE)
                    || item.created_tick >= opened_tick)
        })
        .collect();
    // Keep task directions and semantic notes ahead of raw read output.
    // Within each class, creation order is independent of residency arrival.
    // Selected sources are rendered chronologically after packing.
    members.sort_unstable_by_key(|item| {
        (
            !item::is_raw_evidence_kind(item.kind),
            item.created_tick,
            item.id.0,
        )
    });
    if members.is_empty() {
        return None;
    }
    // Short episodes with no durable semantic payload are not worth a
    // provider round: raw tool dumps stay retrievable without an LLM card.
    // Long episodes may still rotate; generation count is not a distill
    // trigger. Ablation-only `force_episode_llm_distill` overrides this.
    if !config.force_episode_llm_distill && !episode_worth_llm_distill(state, opened_tick, task) {
        return None;
    }
    // Take a source whole when it fits. Only the first preferred source may
    // be truncated when it alone exceeds the budget.
    // `source_ids` therefore never names a source the compactor did not
    // see, and every left-out member is counted for the card's coverage
    // note.
    let mut picked = Vec::new();
    let mut excluded_sources = 0usize;
    let mut partial_sources = 0usize;
    let mut budget = agent_contracts::COMPACTION_SOURCE_CHARS;
    for item in members.iter().rev() {
        if picked.len() >= MAX_DISTILL_SOURCES {
            excluded_sources += 1;
            continue;
        }
        let chars = item.content.chars().take(budget + 1).count();
        let cost = chars + 1;
        if cost <= budget {
            budget -= cost;
            picked.push(*item);
        } else if picked.is_empty() {
            // The first preferred source alone exceeds the budget. Its
            // prefix is included and every other source remains retrievable.
            excluded_sources += members.len() - 1;
            partial_sources += usize::from(chars > budget);
            picked.push(*item);
            break;
        } else {
            excluded_sources += 1;
        }
    }
    picked.sort_unstable_by_key(|item| (item.created_tick, item.id.0));
    let mut source = String::new();
    let mut source_ids = Vec::new();
    if partial_sources > 0 {
        source.push_str(
            "[partial source: input contains a prefix only; full source remains retrievable]\n",
        );
    }
    let mut remaining = agent_contracts::COMPACTION_SOURCE_CHARS - source.chars().count();
    for item in &picked {
        source_ids.push(item.id);
        // Bound copying itself, including a potentially very large source.
        // The notice consumes the same character budget as the source body.
        for ch in item
            .content
            .chars()
            .chain(std::iter::once('\n'))
            .take(remaining)
        {
            source.push(ch);
            remaining -= 1;
        }
    }
    // Tell the compactor about the same missing suffix that the card will
    // disclose. The notice shares the existing input cap with the prefix.
    let source = bound_compaction_source(&source);
    let summary_scope_id = state
        .scopes
        .iter()
        .find(|scope| {
            scope.kind == ScopeKind::Task
                && scope.task_id == Some(task)
                && scope.state != ScopeState::Closed
        })
        .map(|scope| scope.id);
    Some(DistillJob {
        task_id: Some(task),
        summary_scope_id,
        // E04/CTX-3: a fallback card says plainly that the compaction did
        // not happen — the verbatim sources stay attached and retrievable,
        // and nothing claims summary coverage it does not have.
        fallback: format!(
            "[episode distill incomplete: compactor unavailable; raw sources follow, still retrievable]\n{source}"
        ),
        source,
        source_ids,
        excluded_sources,
        partial_sources,
        source_label: EPISODE_DERIVED_SOURCE,
        reason: CompactionReason::EpisodeRotation,
    })
}

fn episode_worth_llm_distill(state: &State, opened_tick: u64, task: TaskId) -> bool {
    state
        .items
        .iter()
        .any(|item| item_carries_semantic_delta(item, opened_tick, task))
}

fn item_carries_semantic_delta(
    item: &agent_contracts::ContextItem,
    opened_tick: u64,
    task: TaskId,
) -> bool {
    if item.task_id != Some(task) || item.created_tick < opened_tick {
        return false;
    }
    if matches!(
        item.semantic,
        agent_contracts::SemanticState::VerifiedFixed { .. }
    ) {
        return true;
    }
    if !item.semantic.is_live() {
        return false;
    }
    if item.kind == ContextKind::Error {
        return true;
    }
    if item.tags.iter().any(|tag| {
        tag.is_core(CoreLabel::Decision)
            || tag.is_core(CoreLabel::Finding)
            || tag.is_core(CoreLabel::Constraint)
            || tag.is_core(CoreLabel::OpenLoop)
    }) {
        return true;
    }
    matches!(
        item.retention,
        ContextRetention::Durable | ContextRetention::Pinned
    ) && matches!(
        item.kind,
        ContextKind::Constraint | ContextKind::Decision | ContextKind::Summary | ContextKind::Goal
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn insert_derived_summary(
    state: &mut State,
    config: &SimpleContextConfig,
    task_id: Option<TaskId>,
    summary_scope_id: Option<ScopeId>,
    content: String,
    source_ids: &[ContextItemId],
    source_label: &str,
    can_replace_sources: bool,
) -> ContextItemId {
    let scope = if source_label == EPISODE_DERIVED_SOURCE && task_id.is_some() {
        ContextScope::Task
    } else {
        ContextScope::Session
    };
    let mut item = item::make_item(
        state,
        config,
        content,
        ContextKind::Summary,
        scope,
        ContextRetention::Durable,
        0.84,
        Some(source_label.to_string()),
    );
    item.task_id = task_id;
    if let Some(scope_id) = summary_scope_id {
        item.scope_id = Some(scope_id);
    }
    for source_id in source_ids {
        item.dependencies.push(DependencyEdge {
            target: *source_id,
            kind: DependencyKind::DerivedFrom,
        });
    }
    let id = dependency::push_linked(state, config, item);
    if source_label == EPISODE_DERIVED_SOURCE && can_replace_sources {
        // E04/CTX-3: a prior card is superseded only when its content
        // actually entered this card's input (it is among the sources) —
        // replacement WITH complete source coverage, never an unconditional
        // revocation. A partial prefix may establish provenance but cannot
        // authorize ending the unread prior card's semantic lifecycle.
        // A fallback also keeps prior cards live: no summary was produced.
        queue_prior_episode_cards(state, task_id, id, source_ids);
    }
    id
}

pub(crate) fn insert_task_summary(
    state: &mut State,
    config: &SimpleContextConfig,
    completed_task: Option<TaskId>,
    summary_scope_id: Option<ScopeId>,
    content: String,
    source_ids: &[ContextItemId],
) {
    insert_derived_summary(
        state,
        config,
        completed_task,
        summary_scope_id,
        content,
        source_ids,
        TASK_SUMMARY_SOURCE,
        true,
    );
}

/// One live episode card per task: a newer rotation supersedes the previous
/// card wherever its body sits. Terminal semantic death is drained by the
/// next maintain pass so the transition is observable. Raw episode bodies
/// stay retrievable; only the derived card is superseded.
fn queue_prior_episode_cards(
    state: &mut State,
    task: Option<TaskId>,
    by_id: ContextItemId,
    source_ids: &[ContextItemId],
) {
    let Some(task) = task else {
        return;
    };
    let reason = "episode rotated, prior episode card superseded with coverage".to_string();
    let covered = |id: ContextItemId| source_ids.contains(&id);
    let mut old = Vec::new();
    for item in state.items.iter() {
        if item.id != by_id
            && item.task_id == Some(task)
            && item.source.as_deref() == Some(EPISODE_DERIVED_SOURCE)
            && item.semantic.is_live()
            && covered(item.id)
        {
            old.push(item.id);
        }
    }
    for item in &state.eviction_buffer {
        if item.id != by_id
            && item.task_id == Some(task)
            && item.source.as_deref() == Some(EPISODE_DERIVED_SOURCE)
            && item.semantic.is_live()
            && covered(item.id)
        {
            old.push(item.id);
        }
    }
    for entry in state.external.iter() {
        if entry.item_id != by_id
            && entry.task_id == Some(task)
            && entry.source.as_deref() == Some(EPISODE_DERIVED_SOURCE)
            && entry.semantic.is_live()
            && covered(entry.item_id)
        {
            old.push(entry.item_id);
        }
    }
    for id in old {
        state
            .pending_supersessions
            .push((id, by_id, reason.clone()));
    }
}
