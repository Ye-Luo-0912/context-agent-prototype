use std::cmp::Ordering;
use std::collections::HashSet;

use std::path::Path;

use agent_contracts::{
    AttentionState, CONTEXT_CONSUMPTION_ACK_ITEM_CAP, CONTEXT_MAP_VIEW_CAP, ContextHints,
    ContextItem, ContextItemId, ContextMapView, ContextMaterializationIdentity,
    ContextMaterializationMiss, ContextMaterializationMissReason, ContextMaterializationMisses,
    ContextQuery, ContextRetention, ContextScope, ContextSelection, MAX_FOREGROUND_RESOURCES,
    MaterializedContext, MaterializedItem, ScopeId, ScopeKind, ScopeState, ScoreBreakdown, TaskId,
    checked_files_cover_path, normalize_resource_path,
};

use crate::diagnostics;
use crate::engine::{SimpleContextConfig, State};
use crate::gc::reachability::is_excluded;
use crate::index::dependency::MAX_DEPENDENCY_EDGES;
use crate::index::entity::{
    entities_match_exact, is_file_body_entry, is_file_body_observation, observation_file_path,
    observation_file_path_entry,
};
use crate::item::{approx_tokens, short_id};
use crate::policy::score_item_with_breakdown;
use crate::store;

mod dependency_packing;

/// One focus owns automatically selected task history. A current scope
/// also covers an item explicitly admitted there with its original task ID.
fn in_working_scope(
    state: &State,
    scope: ContextScope,
    task_id: Option<TaskId>,
    scope_id: Option<ScopeId>,
) -> bool {
    if matches!(scope, ContextScope::Session | ContextScope::Pinned) {
        return true;
    }
    let owner = scope_id
        .and_then(|id| state.scopes.by_id(id))
        .and_then(|scope| scope.task_id)
        .or(task_id);
    owner == state.focus.as_ref().map(|focus| focus.task_id)
}

fn item_in_working_scope(state: &State, item: &ContextItem) -> bool {
    item.retention == ContextRetention::Pinned
        || in_working_scope(state, item.scope, item.task_id, item.scope_id)
}

fn entry_in_working_scope(state: &State, entry: &agent_contracts::ExternalizedContext) -> bool {
    entry.retention == ContextRetention::Pinned
        || in_working_scope(state, entry.scope, entry.task_id, entry.scope_id)
}

/// Per-snapshot cap on items pulled in by dependency expansion.
const MAX_EXPANSION_ITEMS: usize = 8;
/// Token reserve carved from the primary budget only when some candidate
/// actually has a Continuation (prompt-body) edge. Frames with no such
/// edge keep the full working-set budget.
const EXPANSION_RESERVE_TOKENS: usize = 1024;
/// Assembler frame around a raw-evidence identity header (`[ToolObservation |
/// ... | path=...]`). Charged only when another layer of the same request
/// already carries this exact file body.
const FILE_BODY_DESCRIPTOR_FRAME_TOKENS: usize = 48;

/// One dependency-expansion candidate for the bounded top-K heap: ordered
/// by (score descending, slot ascending) so equal scores pop
/// deterministically. The heap never holds the whole expanded set sorted —
/// it pops exactly the best candidates until the expansion window is full.
struct ExpandedCandidate {
    index: usize,
    score: f32,
    tokens: usize,
    depends_on: ContextItemId,
    breakdown: ScoreBreakdown,
}

impl Ord for ExpandedCandidate {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.score
            .partial_cmp(&other.score)
            .unwrap_or(Ordering::Equal)
            .then_with(|| other.index.cmp(&self.index))
    }
}

impl PartialOrd for ExpandedCandidate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for ExpandedCandidate {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for ExpandedCandidate {}

/// Materialize the working set for one model request: score the heap, pack
/// the best candidates into the budget and expand along Continuation
/// edges using leftover budget. The result is structured items — prompt
/// rendering belongs to the runtime's prompt assembler. The runtime owns
/// the turn frame and CURRENT FOCUS; this only covers historical working
/// context.
pub(crate) fn materialize(
    state: &mut State,
    config: &SimpleContextConfig,
    query: &ContextQuery,
    foreground: &[MaterializedItem],
) -> MaterializedContext {
    // Event sequence orders the preview (created_tick comparisons); recency
    // scoring reads the user-turn clock, so a preview never ages items.
    let turn = state.turn;
    let engine_focus = state.focus.clone();

    // Candidate generation via the indexes instead of a full-heap scan: the
    // active scope subtree (session + the active task's open task/focus
    // scopes + open tool frames) plus hot-entity matches plus legacy
    // unscoped items. The selection universe is explainable: an item is
    // scoreable when it is a member of the current task's open scope
    // lineage, is pinned/durable in the session scope, or its entities are
    // hot. A *closed* scope is not a candidate — a closed tool frame's
    // observations re-enter through retention, affinity or dependency
    // edges, not task membership (the same rule the GC mark phase enforces
    // by never crossing a closed scope).
    state.items.ensure_consistent();
    // The external map's length guard: a direct mutation outside the
    // structured methods (restored checkpoints, tests) triggers a rebuild
    // before any indexed query reads it.
    state.external.ensure_consistent();
    // The scope tree's length guard, for the same reason.
    state.scopes.ensure_consistent();
    let active_task_id = engine_focus.as_ref().map(|f| f.task_id);
    let mut active_scopes: HashSet<ScopeId> = HashSet::new();
    for scope in &state.scopes {
        let open = scope.state != ScopeState::Closed;
        let candidate = match scope.kind {
            // The session scope is always a candidate: durable session
            // memory and pins live there; scoring and the budget decide
            // what actually reaches the frame.
            ScopeKind::Session => true,
            // The active task's own task/focus scopes are the working-set
            // container; a suspended or closed task's scopes are not.
            ScopeKind::Task | ScopeKind::Focus => {
                open && scope.task_id.is_some_and(|id| Some(id) == active_task_id)
            }
            // A tool frame is a candidate only while it is open — it is an
            // execution frame, not a task membership claim.
            ScopeKind::Tool => open,
        };
        if candidate {
            active_scopes.insert(scope.id);
        }
    }

    let mut candidate_ids = state
        .items
        .indexes()
        .candidate_ids(&active_scopes, &state.hot_entities);
    // 当前任务最近文件的最新正文：工具帧关闭后不再属于 active scopes，
    // 换文件时热实体也对不上旧路径，必须单独纳入候选，否则 Resident
    // 根进不了模型帧。
    let latest_file_bodies = state.latest_file_body_ids();
    if !latest_file_bodies.is_empty() {
        let mut seen: HashSet<ContextItemId> = candidate_ids.iter().copied().collect();
        for id in &latest_file_bodies {
            if seen.insert(*id) {
                candidate_ids.push(*id);
            }
        }
    }
    // Substring residual: the candidate index matches entities *exactly*,
    // but the scorer matches substrings (`hot.contains(entity) ||
    // entity.contains(hot)`), so an item whose signature contains the hot
    // entity as a substring (e.g. `src/auth/AuthService.rs` vs
    // `AuthService.rs`) is not in the exact bucket and would never be
    // scored. The heap is bounded by GC, so one residual pass keeps
    // candidate generation and scoring on the same matching universe —
    // the exact index answers the common case, this pass covers the
    // overlap the index cannot express.
    if !state.hot_entities.is_empty() {
        let seen: HashSet<ContextItemId> = candidate_ids.iter().copied().collect();
        for item in state.items.iter() {
            if seen.contains(&item.id) {
                continue;
            }
            let hot = item.entities.iter().any(|entity| {
                state
                    .hot_entities
                    .iter()
                    .any(|hot| hot.contains(entity) || entity.contains(hot))
            });
            if hot {
                candidate_ids.push(item.id);
            }
        }
    }
    // Include PromptRequired residents even outside the active scopes. A
    // reference can match both an item ID and other items' exact entities.
    // The live-state check below still applies to every candidate.
    let mut prompt_required_ids = HashSet::new();
    let indexes = state.items.indexes();
    for claim in query
        .hints
        .anchor_roots
        .iter()
        .filter(|claim| claim.strength.requires_prompt())
    {
        if let Ok(id) = ContextItemId::parse_ref(&claim.item_ref)
            && let Some(index) = indexes.get(id)
            && crate::engine::anchor_claim_matches_item(claim, &state.items[index])
        {
            prompt_required_ids.insert(id);
        }
        prompt_required_ids.extend(
            indexes
                .ids_for_entity(&claim.item_ref)
                .iter()
                .copied()
                .filter(|id| {
                    indexes
                        .get(*id)
                        .is_some_and(|index| item_in_working_scope(state, &state.items[index]))
                }),
        );
    }
    if !prompt_required_ids.is_empty() {
        let mut seen: HashSet<ContextItemId> = candidate_ids.iter().copied().collect();
        for id in &prompt_required_ids {
            if seen.insert(*id) {
                candidate_ids.push(*id);
            }
        }
    }
    // Foreground bodies have already spent their share of this request's
    // budget. Packing the exact same optional owner again, then removing
    // it after selection, would strand that second charge and hide other
    // fitting evidence. Keep required/pinned and partial representations
    // on their existing paths; only this exact complete copy is satisfied.
    let foreground_satisfied: HashSet<ContextItemId> = foreground
        .iter()
        .filter(|body| !body.partial_body)
        .filter_map(|body| {
            let index = state.items.indexes().get(body.item_id)?;
            let item = &state.items[index];
            (item.retention != ContextRetention::Pinned
                && !prompt_required_ids.contains(&item.id)
                // Its existing primary selection also seeds direct body
                // dependencies. Foreground exposure alone must not remove
                // that role; keep the prior packing path for such owners.
                && !item
                    .dependencies
                    .iter()
                    .any(|edge| edge.kind.requires_prompt_body())
                && item.content == body.content
                && item.kind == body.kind
                && item.scope == body.scope
                && item.retention == body.retention
                && item.attention == body.attention
                && item.source == body.source
                && item.semantic == body.semantic
                && item.file_path == body.file_path
                && item.file_revision == body.file_revision
                && item.file_start_line == body.file_start_line
                && item.file_end_line == body.file_end_line)
                .then_some(item.id)
        })
        .collect();
    let mut candidates: Vec<(usize, ScoreBreakdown, usize)> = Vec::new();
    let mut deferred_reads = Vec::new();
    // The recent-file cap adds candidates. It must not decide which of
    // those candidates need a body. After rotation an older observation
    // can still qualify through the hot-entity index or scope membership.
    // Keep unsourced/legacy observations on their existing path.
    let file_candidate = |item: &ContextItem| {
        latest_file_bodies.contains(&item.id)
            || (active_task_id.is_some()
                && item.task_id == active_task_id
                && item.kind == agent_contracts::ContextKind::ToolObservation
                && item.source.as_deref() == Some("tool:fs.read")
                && is_file_body_observation(item)
                && item
                    .file_path
                    .as_deref()
                    .is_some_and(agent_contracts::resource_path_has_exact_identity)
                && item
                    .file_revision
                    .as_deref()
                    .is_some_and(|rev| !rev.is_empty()))
    };
    // Use the same candidate population for group mentions. In particular
    // a request for two siblings still covers the one outside the ring.
    let reads = candidate_ids
        .iter()
        .filter_map(|id| state.items.indexes().get(*id))
        .map(|index| &state.items[index])
        .filter(|item| {
            file_candidate(item)
                && item.semantic.is_live()
                && !is_excluded(item)
                && item_in_working_scope(state, item)
        });
    let (prior_directive, group_paths) = if reads
        .clone()
        .any(|item| item.created_turn > 0 && item.created_turn < turn)
    {
        (
            previous_read_directive(state, query, turn),
            agent_contracts::mentioned_file_group_paths(
                &query.current_input,
                reads.filter_map(observation_file_path),
            ),
        )
    } else {
        (None, HashSet::new())
    };
    for id in candidate_ids {
        let Some(index) = state.items.indexes().get(id) else {
            continue;
        };
        let item = &state.items[index];
        if (!item_in_working_scope(state, item) && !prompt_required_ids.contains(&item.id))
            || foreground_satisfied.contains(&item.id)
            || !item.semantic.is_live()
            || (item.kind == agent_contracts::ContextKind::UserMessage
                && turn > 0
                && item.created_turn == turn)
            || (item.kind == agent_contracts::ContextKind::UserMessage
                && item.retention != agent_contracts::ContextRetention::Pinned
                && !prompt_required_ids.contains(&item.id)
                && query
                    .hints
                    .task
                    .as_ref()
                    .and_then(|task| task.user_directives.as_ref())
                    .is_some_and(|history| {
                        history.complete && item.task_id == Some(history.task_id)
                    }))
            || is_excluded(item)
        {
            continue;
        }
        if matches!(
            query.hints.prior_reply_mode,
            Some(
                agent_contracts::PriorReplyMode::Reference
                    | agent_contracts::PriorReplyMode::OnDemand
            )
        ) && !prompt_required_ids.contains(&id)
            && weak_dialogue_hit(state, item)
        {
            continue;
        }
        // The recent-file cache keeps a bounded number of bodies reachable
        // across turns. Recency alone is not demand to resend one. Required
        // items and model-admitted or otherwise protected evidence keep
        // their existing packing paths. A selected seed can still pull a
        // deferred target through a Continuation edge below.
        if file_candidate(item)
            && !prompt_required_ids.contains(&id)
            && defer_prior_read(item, query, turn, prior_directive, &group_paths)
        {
            deferred_reads.push(index);
            continue;
        }
        let breakdown =
            score_item_with_breakdown(item, engine_focus.as_ref(), &state.hot_entities, turn);
        let tokens = packed_item_tokens(item, &query.hints);
        candidates.push((index, breakdown, tokens));
    }

    // Deterministic candidate order: score descending, slot index as the
    // tie-break (the old unstable sort left equal-score order undefined).
    // The heap is bounded by GC, so sorting the whole candidate universe is
    // O(heap log heap), not O(total history). The candidate list is *not*
    // pre-trimmed to `max_selected_items`: fit packing runs after scoring,
    // and an oversized top item that cannot fit must not hide a lower-ranked
    // item that does fit — packing's own `selections.len() >= max` checks
    // enforce the cap, so trimming here would only lose candidates.
    let by_score = |a: &(usize, ScoreBreakdown, usize), b: &(usize, ScoreBreakdown, usize)| {
        b.1.total
            .partial_cmp(&a.1.total)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    };
    candidates.sort_by(by_score);

    // Keep primary priority and bounded direct dependencies on one budget.
    // Unused dependency reserve is returned to the primary candidate pass.
    let (mut selected_indices, selections) = dependency_packing::select(
        state,
        config,
        query,
        &candidates,
        engine_focus.as_ref(),
        turn,
        &latest_file_bodies,
        &prompt_required_ids,
        &foreground_satisfied,
    );

    selected_indices.sort_by_key(|index| state.items[*index].created_tick);
    state.selected_body_paths.clear();
    state.selected_descriptor_paths.clear();
    state.external_descriptor_paths.clear();
    for &index in &selected_indices {
        let item = &state.items[index];
        let Some(path) = crate::index::entity::observation_file_path(item) else {
            continue;
        };
        let path = normalize_resource_path(path);
        if path.is_empty() {
            continue;
        }
        if price_as_file_body_descriptor(item, &query.hints) {
            state.selected_descriptor_paths.insert(path);
        } else {
            state.selected_body_paths.insert(path);
        }
    }
    let items: Vec<MaterializedItem> = selected_indices
        .iter()
        .map(|index| {
            let item = &state.items[*index];
            let descriptor = price_as_file_body_descriptor(item, &query.hints);
            let content = if descriptor {
                file_body_descriptor_content(item)
            } else {
                item.content.clone()
            };
            MaterializedItem {
                item_id: item.id,
                kind: item.kind,
                scope: item.scope,
                attention: item.attention,
                semantic: item.semantic,
                retention: item.retention,
                content,
                source: item.source.clone(),
                file_path: item.file_path.clone(),
                file_revision: item.file_revision.clone(),
                file_start_line: item.file_start_line,
                file_end_line: item.file_end_line,
                // Selected bodies are never preview-clipped here, but the
                // stored body itself may be an ingest-time partial (the
                // engine clips at `max_item_chars`): the exposure must say
                // partial so required claims and downstream ledgers cannot
                // mistake it for the full revision (RANGE-PARTIAL). A
                // descriptor is an identity card, not a body, and is never
                // partial.
                partial_body: !descriptor && crate::item::content_was_clipped(&item.content),
            }
        })
        .collect();

    // Historical working-set tokens only. Focus/TaskAnchor rendering is
    // the runtime assembler's share and is charged after this snapshot.
    let checked_files = merged_checked_files(state, query);
    deferred_reads.retain(|index| !selected_indices.contains(index));
    deferred_reads
        .sort_unstable_by_key(|index| std::cmp::Reverse(state.items[*index].created_tick));
    let external = external_view(
        state,
        &state.hot_entities,
        &checked_files,
        &deferred_reads,
        matches!(
            query.hints.prior_reply_mode,
            Some(
                agent_contracts::PriorReplyMode::Reference
                    | agent_contracts::PriorReplyMode::OnDemand
            )
        ),
    );
    for entry in external.iter() {
        if let Some(path) = entry.file_path.as_deref() {
            let path = normalize_resource_path(path);
            if path.is_empty() {
                continue;
            }
            if state.selected_body_paths.contains(&path)
                || state.selected_descriptor_paths.contains(&path)
            {
                continue;
            }
            state.external_descriptor_paths.insert(path);
        }
    }
    let approx_tokens_total = selections
        .iter()
        .map(|selection| selection.approx_tokens)
        .sum::<usize>()
        + external.iter().map(external_ref_tokens).sum::<usize>();

    for sel in &selections {
        crate::reactivation::mark_selected(state, sel.item_id, sel.approx_tokens);
    }

    MaterializedContext {
        materialization_id: 0,
        focus: None,
        task: None,
        items,
        // The lightweight context map: a *bounded* slice of the external
        // entries, never the whole map. The full `state.external` stays in
        // the engine; cloning it per materialize would grow linearly with
        // the run (10K/100K refs) and the prompt does not use it anyway.
        // The view prefers hot-entity matches, open loops, then recency —
        // plus Warm items that are hot or already Checked, as identity
        // refs so skipped file bodies stay Fetch-able. The full
        // `state.external` stays in the engine.
        external,
        selected: selections,
        approx_tokens: approx_tokens_total,
        diagnostics: diagnostics::compute(state),
        foreground: Vec::new(),
        required_item_ids: Vec::new(),
        required_misses: ContextMaterializationMisses::default(),
        optional_misses: ContextMaterializationMisses::default(),
    }
}

/// Use Runtime's retained directions when available, including an explicitly
/// empty history. Standalone engines can use the adjacent live user turn.
fn previous_read_directive<'a>(
    state: &'a State,
    query: &'a ContextQuery,
    turn: u64,
) -> Option<&'a str> {
    let task_id = state.focus.as_ref()?.task_id;
    if let Some(history) = query
        .hints
        .task
        .as_ref()
        .and_then(|task| task.user_directives.as_ref())
    {
        return history
            .prior
            .last()
            .filter(|_| history.task_id == task_id)
            .map(|prior| prior.content.as_str());
    }
    state
        .items
        .iter()
        .rev()
        .find(|item| {
            item.kind == agent_contracts::ContextKind::UserMessage
                && item.task_id == Some(task_id)
                && item.created_turn.checked_add(1) == Some(turn)
                && item.semantic.is_live()
        })
        .map(|item| item.content.as_str())
}

fn defer_prior_read(
    item: &ContextItem,
    query: &ContextQuery,
    turn: u64,
    prior_directive: Option<&str>,
    group_paths: &HashSet<&str>,
) -> bool {
    item.created_turn > 0
        && item.created_turn < turn
        && item.scope == agent_contracts::ContextScope::Turn
        && !item.keep_alive
        && !item.lease_until_turn.is_some_and(|until| until >= turn)
        && !crate::scope::retention_or_tag_promotable(item.retention, &item.tags)
        && !item
            .dependencies
            .iter()
            .any(|edge| edge.kind.requires_prompt_body())
        && item.file_path.as_deref().is_some_and(|path| {
            !agent_contracts::path_exactly_in_directive(&query.current_input, path)
                && !group_paths.contains(path)
                && !(item.created_turn.checked_add(1) == Some(turn)
                    && prior_directive
                        .is_some_and(|text| agent_contracts::path_exactly_in_directive(text, path)))
                && !query
                    .hints
                    .foreground_resources
                    .iter()
                    .any(|key| key.path == path)
        })
}

/// A lone sentence word or abbreviation can keep an entire earlier
/// episode hot. Suppress only that optional assistant projection. Leave
/// the catalog, GC, continuation edges and protected items alone.
fn weak_dialogue_hit(state: &State, item: &ContextItem) -> bool {
    if item.kind != agent_contracts::ContextKind::AssistantMessage
        || item.source.as_deref() != Some("assistant")
        || item.created_turn == 0
        || item.created_turn >= state.turn
        || item.keep_alive
        || item
            .lease_until_turn
            .is_some_and(|until| until >= state.turn)
        || crate::scope::retention_or_tag_promotable(item.retention, &item.tags)
        || item
            .dependencies
            .iter()
            .any(|e| e.kind.requires_prompt_body())
    {
        return false;
    }
    let mut hits = item
        .entities
        .iter()
        .filter(|name| state.hot_entities.contains(name));
    let Some(word) = hits.next() else {
        return false;
    };
    let word = word.trim_end_matches('.');
    // Paths, case identifiers, camel-case symbols and multiple hits are
    // stronger than a single ordinary title-case word (or UTC-like token).
    hits.next().is_none()
        && word.bytes().all(|c| c.is_ascii_alphabetic())
        && (word.bytes().all(|c| c.is_ascii_uppercase())
            || word.bytes().skip(1).all(|c| c.is_ascii_lowercase()))
}

/// Cap on external refs surfaced in one materialized context. The bound is
/// enforced by the [`ContextMapView`] type; this is the selection side that
/// keeps the producer within it.
const MAX_EXTERNAL_REFS: usize = CONTEXT_MAP_VIEW_CAP;

/// Token bound on the external refs surfaced in one materialized context.
/// Refs are model-visible (uri + summary), so the item-count cap alone does
/// not bound the prompt: 32 long summaries could still cost more than the
/// frame allows. The ranked selection is walked in order and stops when the
/// summaries would exceed this bound.
const EXTERNAL_REF_TOKENS: usize = 512;

/// Build a small, deterministic slice of reachable descriptors without
/// walking the whole store: hot-entity matches come from the store entity
/// index (O(bucket) per hot entity), Checked paths use the same index
/// (O(bucket) per unique path, cap 32), Warm-buffer items that are hot or
/// already Checked are projected as catalog refs (so skipped file bodies
/// stay Fetch/Admit-able), and the rest is the most-recently-externalized
/// tail. The map stores entries in externalize order, so the tail is a
/// bounded O(1) recency approximation. Raw ToolObservation / FileObservation
/// summaries are rewritten to path@revision identity so the prompt does not
/// dump stdout or file text under "refs only".
fn external_view(
    state: &State,
    hot_entities: &[String],
    checked_files: &[String],
    deferred_reads: &[usize],
    filter_dialogue: bool,
) -> ContextMapView {
    let mut seen: HashSet<ContextItemId> = HashSet::new();
    let mut ranked: Vec<agent_contracts::ExternalizedContext> = Vec::new();
    for hot in hot_entities {
        push_store_entity_hits(state, hot, &mut seen, &mut ranked);
    }
    let mut seen_checked_paths = HashSet::new();
    for row in checked_files {
        if ranked.len() >= MAX_EXTERNAL_REFS {
            break;
        }
        let Some(path) = checked_row_lookup_path(row) else {
            continue;
        };
        if !seen_checked_paths.insert(path.clone()) {
            continue;
        }
        push_store_entity_hits(state, &path, &mut seen, &mut ranked);
    }
    for item in state.eviction_buffer.iter().rev() {
        if ranked.len() >= MAX_EXTERNAL_REFS {
            break;
        }
        if !item_in_working_scope(state, item)
            || !item.semantic.is_live()
            || seen.contains(&item.id)
        {
            continue;
        }
        let hot = !hot_entities.is_empty() && entities_match_exact(&item.entities, hot_entities);
        let checked = observation_file_path(item)
            .is_some_and(|path| checked_files_cover_path(checked_files, path));
        if !(hot || checked) || (filter_dialogue && weak_dialogue_hit(state, item)) {
            continue;
        }
        let Some(entry) = crate::store::project_search_hit(state, item.id) else {
            continue;
        };
        seen.insert(item.id);
        ranked.push(crate::store::prompt_evidence_descriptor(entry));
    }
    let total = state.external.len();
    let tail_start = total.saturating_sub(MAX_EXTERNAL_REFS);
    for entry in state.external[tail_start..].iter().rev() {
        if ranked.len() >= MAX_EXTERNAL_REFS {
            break;
        }
        if entry_in_working_scope(state, entry)
            && seen.insert(entry.item_id)
            && crate::store::externally_retrievable(entry)
        {
            ranked.push(crate::store::prompt_evidence_descriptor(entry.clone()));
        }
    }
    ranked.sort_by(|a, b| {
        external_view_key(b, hot_entities, checked_files)
            .cmp(&external_view_key(a, hot_entities, checked_files))
            .then_with(|| a.item_id.0.cmp(&b.item_id.0))
    });
    let mut ref_tokens = 0usize;
    let mut capped = Vec::with_capacity(ranked.len());
    // Keep useful archive locators ahead of a scan of one-use reads. These
    // resident cards use the same bounded retrieval surface and count as
    // references on acknowledgement, never as bodies the model has seen.
    let deferred = deferred_reads.iter().filter_map(|index| {
        let id = state.items[*index].id;
        seen.insert(id)
            .then(|| store::project_search_hit(state, id))
            .flatten()
    });
    for entry in ranked.into_iter().chain(deferred) {
        if capped.len() >= MAX_EXTERNAL_REFS {
            break;
        }
        let tokens = external_ref_tokens(&entry);
        if ref_tokens.saturating_add(tokens) > EXTERNAL_REF_TOKENS {
            // An oversized optional ref cannot hide later refs that fit.
            continue;
        }
        ref_tokens += tokens;
        capped.push(entry);
    }
    ContextMapView::new(capped)
}

/// The model-visible token cost of one external ref: its uri plus its
/// bounded summary. The materializer charges the same amount against the
/// snapshot's `approx_tokens`, so the refs are no longer free.
fn external_ref_tokens(entry: &agent_contracts::ExternalizedContext) -> usize {
    approx_tokens(&entry.context_ref.uri) + approx_tokens(&entry.context_ref.summary)
}

/// (hot-entity match, open loop, checked path, recency) — higher sorts first.
/// Open loops stay above Checked so unfinished business is not displaced by
/// identity refs. Checked still beats the recency tail so a skipped Stored
/// file body remains Fetch-able after later overflow.
fn external_view_key(
    entry: &agent_contracts::ExternalizedContext,
    hot_entities: &[String],
    checked_files: &[String],
) -> (u8, u8, u8, u64) {
    let hot = u8::from(
        hot_entities
            .iter()
            .any(|hot| entry.entities.iter().any(|e| e == hot)),
    );
    let open_loop = u8::from(
        entry
            .tags
            .iter()
            .any(|tag| tag.is_core(agent_contracts::CoreLabel::OpenLoop)),
    );
    let checked = u8::from(entry_covers_checked_files(entry, checked_files));
    (hot, open_loop, checked, entry.last_access_tick)
}

fn push_store_entity_hits(
    state: &State,
    entity: &str,
    seen: &mut HashSet<ContextItemId>,
    ranked: &mut Vec<agent_contracts::ExternalizedContext>,
) {
    // Preserve the bounded candidate window, but start with the newest
    // externalized owners. Old rows must not fill it before new evidence
    // even becomes eligible for the bounded ranking pass.
    for id in state.external.ids_for_entity(entity).iter().rev() {
        if ranked.len() >= MAX_EXTERNAL_REFS {
            return;
        }
        if seen.insert(*id)
            && let Some(entry) = state.external.get(*id)
            && entry_in_working_scope(state, entry)
            && crate::store::externally_retrievable(entry)
        {
            ranked.push(crate::store::prompt_evidence_descriptor(entry.clone()));
        }
    }
}

/// Hint rows plus the engine's last `CheckedFiles` projection, so a skipped
/// Stored body stays reachable even when this `ContextQuery` omitted the hint.
fn merged_checked_files(state: &State, query: &ContextQuery) -> Vec<String> {
    let mut out = query.hints.checked_files.clone();
    for row in &state.checked_files {
        if !out.iter().any(|existing| existing == row) {
            out.push(row.clone());
        }
    }
    out
}

fn checked_row_lookup_path(row: &str) -> Option<String> {
    let row = normalize_resource_path(row);
    if row.is_empty() {
        return None;
    }
    let path = match row.split_once('@') {
        Some((path, _)) => path,
        None => row.as_str(),
    };
    if path.is_empty() {
        None
    } else {
        Some(path.to_string())
    }
}

fn entry_covers_checked_files(
    entry: &agent_contracts::ExternalizedContext,
    checked_files: &[String],
) -> bool {
    if checked_files.is_empty() {
        return false;
    }
    if let Some(path) = entry.file_path.as_deref()
        && checked_files_cover_path(checked_files, path)
    {
        return true;
    }
    entry
        .entities
        .iter()
        .any(|entity| checked_files_cover_path(checked_files, entity))
}

fn selection_record(
    state: &State,
    item: &ContextItem,
    score: f32,
    approx_tokens: usize,
    reason: String,
    breakdown: ScoreBreakdown,
) -> ContextSelection {
    ContextSelection {
        item_id: item.id,
        score,
        approx_tokens,
        reason,
        breakdown,
        kind: Some(item.kind),
        source: item.source.clone(),
        reactivated: state.reactivation_traces.contains_key(&item.id),
    }
}

fn archived_below_cutoff(
    item: &ContextItem,
    breakdown: &ScoreBreakdown,
    config: &SimpleContextConfig,
    latest_file_bodies: &HashSet<ContextItemId>,
) -> bool {
    item.attention == AttentionState::Archived
        && breakdown.total < config.active_threshold
        && !latest_file_bodies.contains(&item.id)
}

fn selection_reason(
    item: &ContextItem,
    breakdown: &ScoreBreakdown,
    latest_file_body: bool,
    hints: &ContextHints,
) -> String {
    let mut reason = if item.retention == ContextRetention::Pinned {
        "explicitly pinned".to_string()
    } else if latest_file_body {
        format!(
            "latest body of a recent file in the active task; working-set score {:.2}; kind={:?}; scope={:?}; importance={:.2} focus={:.2} recency={:.2} access={:.2} scope_bonus={:.2} retention_bonus={:.2} affinity={:.2}",
            breakdown.total,
            item.kind,
            item.scope,
            breakdown.importance,
            breakdown.focus_match,
            breakdown.recency,
            breakdown.access,
            breakdown.scope_bonus,
            breakdown.retention_bonus,
            breakdown.entity_affinity,
        )
    } else {
        format!(
            "working-set score {:.2}; kind={:?}; scope={:?}; importance={:.2} focus={:.2} recency={:.2} access={:.2} scope_bonus={:.2} retention_bonus={:.2} affinity={:.2}",
            breakdown.total,
            item.kind,
            item.scope,
            breakdown.importance,
            breakdown.focus_match,
            breakdown.recency,
            breakdown.access,
            breakdown.scope_bonus,
            breakdown.retention_bonus,
            breakdown.entity_affinity,
        )
    };
    if price_as_file_body_descriptor(item, hints) {
        reason.push_str("; body omitted, exact body already visible");
    } else if projected_receipt_tokens(item, hints).is_some() {
        reason.push_str("; priced as exact request-local receipt projection; original preserved");
    } else if projected_user_text_tokens(item, hints).is_some() {
        reason.push_str("; priced as exact request-local User text projection; original preserved");
    }
    reason
}

fn price_as_file_body_descriptor(item: &ContextItem, hints: &ContextHints) -> bool {
    // CTX-1/E01: the interval-aware rule is the ONLY descriptor-pricing
    // rule. The request must carry a bounded, complete fs.read window of
    // the same revision whose union contains the record's own range; an
    // identity match alone (same path@revision) cannot prove the model
    // already sees this record's interval, so with no trustworthy window
    // nothing is priced as visible — unknown stays unknown and the body
    // keeps its real size (duplication beats loss).
    if item.kind == agent_contracts::ContextKind::Error
        || hints.visible_body_windows.is_empty()
        || !is_file_body_observation(item)
        || item
            .content
            .contains(crate::item::INEXACT_FILE_IDENTITY_MARK)
    {
        return false;
    }
    let Some(path) = observation_file_path(item) else {
        return false;
    };
    agent_contracts::visible_body_windows_cover(
        &hints.visible_body_windows,
        path,
        item.file_revision.as_deref(),
        item.file_start_line,
        item.file_end_line,
    )
}

fn file_body_descriptor_content(item: &ContextItem) -> String {
    let path = observation_file_path(item).unwrap_or("");
    match item
        .file_revision
        .as_deref()
        .map(str::trim)
        .filter(|revision| !revision.is_empty())
    {
        Some(revision) => format!("{path}@{revision}"),
        None => path.to_string(),
    }
}

fn packed_item_tokens(item: &ContextItem, hints: &ContextHints) -> usize {
    if price_as_file_body_descriptor(item, hints) {
        approx_tokens(&file_body_descriptor_content(item))
            .saturating_add(FILE_BODY_DESCRIPTOR_FRAME_TOKENS)
    } else {
        projected_receipt_tokens(item, hints)
            .or_else(|| projected_user_text_tokens(item, hints))
            .unwrap_or_else(|| approx_tokens(&item.content))
    }
}

/// Same-request User text sharing changes selection cost only. These guards
/// match the renderer's full, non-file UserMessage eligibility; the original
/// content and event identity still flow through materialization unchanged.
fn projected_user_text_tokens(item: &ContextItem, hints: &ContextHints) -> Option<usize> {
    if hints.user_text_projection_costs.is_empty()
        || item.kind != agent_contracts::ContextKind::UserMessage
        || crate::item::content_was_clipped(&item.content)
        || item.file_path.is_some()
        || item.file_revision.is_some()
        || item.file_start_line.is_some()
        || item.file_end_line.is_some()
    {
        return None;
    }
    agent_contracts::projected_user_text_tokens(&hints.user_text_projection_costs, &item.content)
}

/// The runtime's request-local cost hint never edits stored evidence. Only
/// an exact, complete successful observation receives its projected price;
/// Runtime independently rebuilds the projection for the final request.
fn projected_receipt_tokens(item: &ContextItem, hints: &ContextHints) -> Option<usize> {
    if hints.receipt_projection_costs.is_empty()
        || item.kind != agent_contracts::ContextKind::ToolObservation
        || crate::item::content_was_clipped(&item.content)
    {
        return None;
    }
    agent_contracts::projected_receipt_tokens(
        &hints.receipt_projection_costs,
        item.source.as_deref(),
        &item.content,
    )
}

/// One current-directive file body to project. Memory sources are cloned
/// under the state lock; store ids are read after the lock is dropped.
pub(crate) enum ForegroundPlanItem {
    Ready {
        item: Box<ContextItem>,
        identity: ContextMaterializationIdentity,
    },
    Store {
        item_id: ContextItemId,
        checksum: Option<String>,
        identity: ContextMaterializationIdentity,
        /// CTX-11 (R3-06): the entry's owner metadata snapshot captured at
        /// plan time; the checksum-verified blob read merges it over the
        /// frozen blob metadata, exactly like required/fetch/admit/recall.
        owner: Box<agent_contracts::ExternalizedContext>,
    },
}

pub(crate) struct ForegroundPlan {
    pub(crate) items: Vec<ForegroundPlanItem>,
    pub(crate) misses: ContextMaterializationMisses,
}

pub(crate) fn plan_foreground(
    state: &State,
    query: &ContextQuery,
    selected: &[MaterializedItem],
    // The bounded pending-card resolution supplies the honest reason for a
    // path miss: an unexamined cold remainder is `UnreadColdPage`, while a
    // fully examined directory permits `Missing`.
    resolution: &RequiredColdResolution,
) -> ForegroundPlan {
    let mut plan = Vec::new();
    let mut misses = ContextMaterializationMisses::default();
    for key in &query.hints.foreground_resources {
        let path = normalize_resource_path(&key.path);
        if path.is_empty() {
            continue;
        }
        // The runtime may already carry a complete body for this exact
        // path@revision in the same model request (for example, the
        // fs.read result that has not yet been ingested into the engine at
        // the end of the current turn). That body is already visible to the
        // model, so it must not be planned a second time or reported as a
        // Missing foreground body. A bounded/partial or mismatched window
        // deliberately does not satisfy this check.
        if foreground_body_already_visible(query, key, &path) {
            continue;
        }
        if plan.len() >= MAX_FOREGROUND_RESOURCES {
            misses.push(context_miss(
                resource_identity(key),
                ContextMaterializationMissReason::BudgetExcluded,
            ));
            break;
        }
        let revision = key.revision.as_deref();
        let identity = resource_identity(key);
        if let Some(item) = best_live_file_body(state.items.iter(), &path, revision) {
            if selected_includes_file_body(selected, &path, item.id) {
                continue;
            }
            plan.push(ForegroundPlanItem::Ready {
                item: Box::new(item.clone()),
                identity,
            });
            continue;
        }
        if let Some(item) = best_live_file_body(state.eviction_buffer.iter(), &path, revision) {
            if selected_includes_file_body(selected, &path, item.id) {
                continue;
            }
            plan.push(ForegroundPlanItem::Ready {
                item: Box::new(item.clone()),
                identity,
            });
            continue;
        }
        // CTX-11 (R3-05): the externalize-retry list owns full in-memory
        // bodies while the store is down — a current file the model must
        // edit is projected from there too, not reported Missing while
        // `fetch` would happily serve it.
        if let Some(item) =
            best_live_file_body(state.pending_externalize_retry.iter(), &path, revision)
        {
            if selected_includes_file_body(selected, &path, item.id) {
                continue;
            }
            plan.push(ForegroundPlanItem::Ready {
                item: Box::new(item.clone()),
                identity,
            });
            continue;
        }
        if let Some(entry) = best_stored_file_body(state, &path, revision) {
            if selected_includes_file_body(selected, &path, entry.item_id) {
                continue;
            }
            plan.push(ForegroundPlanItem::Store {
                item_id: entry.item_id,
                checksum: entry.blob_checksum.clone(),
                identity,
                owner: Box::new(entry.clone()),
            });
        } else if let Some(entry) = resolution
            .resolved
            .iter()
            .filter(|(_, entry)| {
                store::externally_retrievable(entry)
                    && is_foreground_file_entry(entry)
                    && observation_file_path_entry(entry)
                        .map(normalize_resource_path)
                        .as_deref()
                        == Some(path.as_str())
                    && revision_ok(entry.file_revision.as_deref(), revision)
            })
            .max_by_key(|(_, entry)| (entry.created_tick, entry.last_access_tick))
            .map(|(_, entry)| &**entry)
        {
            if selected_includes_file_body(selected, &path, entry.item_id) {
                continue;
            }
            // B1: the bounded scan read and installed this path's card
            // earlier in the same operation, and a later install demoted it
            // back to pending. The capture is the version the row
            // authorizes — serve it instead of a false absence.
            plan.push(ForegroundPlanItem::Store {
                item_id: entry.item_id,
                checksum: entry.blob_checksum.clone(),
                identity,
                owner: Box::new(entry.clone()),
            });
        } else {
            misses.push(context_miss(
                identity,
                if resolution.pending_unread > 0 {
                    // A bounded foreground scan that left cold cards unread
                    // cannot prove this path absent. Keep the miss resumable
                    // instead of claiming a permanent Missing result.
                    ContextMaterializationMissReason::UnreadColdPage
                } else {
                    ContextMaterializationMissReason::Missing
                },
            ));
        }
    }
    ForegroundPlan {
        items: plan,
        misses,
    }
}

pub(crate) async fn realize_foreground(
    plan: ForegroundPlan,
    dir: &Path,
    budget_tokens: usize,
) -> (Vec<MaterializedItem>, ContextMaterializationMisses) {
    let mut bodies = Vec::with_capacity(plan.items.len());
    let mut misses = plan.misses;
    for source in plan.items {
        if budget_tokens == 0 {
            let identity = match source {
                ForegroundPlanItem::Ready { identity, .. }
                | ForegroundPlanItem::Store { identity, .. } => identity,
            };
            misses.push(context_miss(
                identity,
                ContextMaterializationMissReason::BudgetExcluded,
            ));
            continue;
        }
        let (item, identity) = match source {
            ForegroundPlanItem::Ready { item, identity } => (*item, identity),
            ForegroundPlanItem::Store {
                item_id,
                checksum,
                identity,
                owner,
            } => match store::read_item_checked_async(dir, item_id, checksum.as_deref()).await {
                // CTX-11 (R3-06): current owner metadata wins over the
                // blob's frozen snapshot (promotion/retention truth), the
                // blob stays authoritative for content and creation identity.
                Ok(item) => (store::reattach_owner_metadata(&owner, item), identity),
                Err(failure) => {
                    misses.push(context_miss(identity, store_miss_reason(failure)));
                    continue;
                }
            },
        };
        if !item.semantic.is_live() || !is_foreground_file_body(&item) {
            misses.push(context_miss(
                identity,
                ContextMaterializationMissReason::PolicyExcluded,
            ));
            continue;
        }
        let cost = approx_tokens(&item.content);
        bodies.push((item, identity, cost));
    }

    // Reserve space for the actual companion. If both bodies fit, both
    // remain whole. Under pressure a short companion leaves its spare
    // share to the larger file; two oversized files still get a share each.
    let count = bodies.len();
    let mut later_cost: usize = bodies.iter().map(|(_, _, cost)| cost).sum();
    let mut remaining = budget_tokens;
    let mut out = Vec::with_capacity(count);
    for (index, (item, identity, cost)) in bodies.into_iter().enumerate() {
        later_cost -= cost;
        let share = (remaining / (count - index)).max(remaining.saturating_sub(later_cost));
        let clipped = cost > share;
        let mut content = item.content;
        let partial_body = clipped || crate::item::content_was_clipped(&content);
        if clipped {
            content.truncate(agent_contracts::tokens::prefix_within_tokens(&content, share).len());
        }
        if content.is_empty() {
            misses.push(context_miss(
                identity,
                ContextMaterializationMissReason::BudgetExcluded,
            ));
            continue;
        }
        remaining -= if clipped {
            approx_tokens(&content)
        } else {
            cost
        };
        out.push(MaterializedItem {
            item_id: item.id,
            kind: item.kind,
            scope: item.scope,
            attention: item.attention,
            semantic: item.semantic,
            retention: item.retention,
            content,
            source: item.source.clone(),
            file_path: item.file_path.clone(),
            file_revision: item.file_revision.clone(),
            file_start_line: item.file_start_line,
            file_end_line: item.file_end_line,
            // A body clipped to this round's budget is an explicit partial
            // projection, and so is a body the engine already clipped at
            // ingest: either way it keeps its identity for display but must
            // never be treated as the full revision by required claims or
            // downstream ledgers (RANGE-PARTIAL).
            partial_body,
        });
    }
    (out, misses)
}

fn resource_identity(key: &agent_contracts::ResourceKey) -> ContextMaterializationIdentity {
    let path = normalize_resource_path(&key.path);
    let item_ref = match key
        .revision
        .as_deref()
        .map(str::trim)
        .filter(|revision| !revision.is_empty())
    {
        Some(revision) => format!("{path}@{revision}"),
        None => path,
    };
    ContextMaterializationIdentity::new(item_ref, None, "foreground_resources", 0)
}

fn context_miss(
    identity: ContextMaterializationIdentity,
    reason: ContextMaterializationMissReason,
) -> ContextMaterializationMiss {
    ContextMaterializationMiss { identity, reason }
}

fn store_miss_reason(failure: store::StoreReadFailure) -> ContextMaterializationMissReason {
    match failure {
        store::StoreReadFailure::Missing => ContextMaterializationMissReason::Missing,
        store::StoreReadFailure::Corrupt => ContextMaterializationMissReason::Corrupt,
        store::StoreReadFailure::IoFailed => ContextMaterializationMissReason::IoFailed,
    }
}

fn selected_includes_file_body(
    selected: &[MaterializedItem],
    path: &str,
    item_id: ContextItemId,
) -> bool {
    selected.iter().any(|item| {
        if item.item_id != item_id || item.partial_body {
            return false;
        }
        let Some(item_path) = item
            .file_path
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return false;
        };
        if normalize_resource_path(item_path) != path {
            return false;
        }
        let descriptor = match item
            .file_revision
            .as_deref()
            .map(str::trim)
            .filter(|revision| !revision.is_empty())
        {
            Some(revision) => format!("{path}@{revision}"),
            None => path.to_string(),
        };
        item.content != descriptor
    })
}

pub(crate) fn foreground_body_already_visible(
    query: &ContextQuery,
    key: &agent_contracts::ResourceKey,
    normalized_path: &str,
) -> bool {
    let Some(revision) = key
        .revision
        .as_deref()
        .map(str::trim)
        .filter(|revision| !revision.is_empty())
    else {
        // A path without a stamped revision cannot be matched to a specific
        // body version safely.
        return false;
    };
    query
        .hints
        .visible_body_windows
        .iter()
        .take(agent_contracts::MAX_VISIBLE_BODY_WINDOWS)
        .any(|window| {
            window.complete
                && window.covers_file
                && normalize_resource_path(&window.path) == normalized_path
                && window.revision.as_deref().map(str::trim) == Some(revision)
        })
}

fn revision_ok(item_revision: Option<&str>, wanted: Option<&str>) -> bool {
    let wanted = wanted.map(str::trim).filter(|value| !value.is_empty());
    let item_revision = item_revision
        .map(str::trim)
        .filter(|value| !value.is_empty());
    match (wanted, item_revision) {
        (None, _) | (Some(_), None) => true,
        (Some(wanted), Some(have)) => wanted == have,
    }
}

fn foreground_kind_can_carry_body(
    kind: agent_contracts::ContextKind,
    source: Option<&str>,
) -> bool {
    match kind {
        agent_contracts::ContextKind::ToolObservation
        | agent_contracts::ContextKind::FileObservation => true,
        // Older replay records used an unsourced Note with a path header
        // for a file body. Keep that contract; sourced notes and all Error
        // records remain in ordinary selection rather than foreground.
        agent_contracts::ContextKind::Note => source.is_none(),
        _ => false,
    }
}

fn is_foreground_file_body(item: &ContextItem) -> bool {
    foreground_kind_can_carry_body(item.kind, item.source.as_deref())
        && is_file_body_observation(item)
}

fn is_foreground_file_entry(entry: &agent_contracts::ExternalizedContext) -> bool {
    // Owner metadata chooses a candidate; the checked blob must also pass
    // the concrete item gate in realize_foreground before it is rendered.
    foreground_kind_can_carry_body(entry.kind, entry.source.as_deref()) && is_file_body_entry(entry)
}

fn best_live_file_body<'a>(
    items: impl Iterator<Item = &'a ContextItem>,
    path: &str,
    revision: Option<&str>,
) -> Option<&'a ContextItem> {
    items
        .filter(|item| item.semantic.is_live() && is_foreground_file_body(item))
        .filter(|item| {
            observation_file_path(item)
                .map(normalize_resource_path)
                .as_deref()
                == Some(path)
        })
        .filter(|item| revision_ok(item.file_revision.as_deref(), revision))
        .max_by_key(|item| (item.created_tick, item.last_access_tick))
}

fn best_stored_file_body<'a>(
    state: &'a State,
    path: &str,
    revision: Option<&str>,
) -> Option<&'a agent_contracts::ExternalizedContext> {
    state
        .external
        .iter()
        .filter(|entry| store::externally_retrievable(entry) && is_foreground_file_entry(entry))
        .filter(|entry| {
            observation_file_path_entry(entry)
                .map(normalize_resource_path)
                .as_deref()
                == Some(path)
        })
        .filter(|entry| revision_ok(entry.file_revision.as_deref(), revision))
        .max_by_key(|entry| (entry.created_tick, entry.last_access_tick))
}

enum RequiredPlanSource {
    Ready(Box<ContextItem>),
    Store {
        item_id: ContextItemId,
        checksum: Option<String>,
        /// CTX-7: the entry's owner metadata snapshot captured under the
        /// state lock at plan time. The blob read is checksum-verified
        /// against this same owner, and the read-back merges this snapshot
        /// over the blob's frozen metadata (promotion/terminal/access
        /// truth) — the required path serves current ownership, never the
        /// stale externalization-time snapshot.
        owner: Box<agent_contracts::ExternalizedContext>,
    },
}

struct RequiredPlanItem {
    identity: ContextMaterializationIdentity,
    source: RequiredPlanSource,
}

pub(crate) struct RequiredPlan {
    items: Vec<RequiredPlanItem>,
    misses: ContextMaterializationMisses,
}

#[cfg(test)]
impl RequiredPlan {
    pub(crate) fn body_count(&self) -> usize {
        self.items.len()
    }

    pub(crate) fn store_read_count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| matches!(&item.source, RequiredPlanSource::Store { .. }))
            .count()
    }

    pub(crate) fn miss_count(&self) -> u32 {
        self.misses.total()
    }
}

const MAX_REQUIRED_PLAN_OBSERVATIONS: usize =
    CONTEXT_CONSUMPTION_ACK_ITEM_CAP + agent_contracts::CONTEXT_MATERIALIZATION_MISS_CAP;

pub(crate) struct RequiredBody {
    item: ContextItem,
    identity: ContextMaterializationIdentity,
}

/// W1 (V2): what the pre-planning cold-directory resolution proved about
/// the bounded set of required refs. Produced by the engine's per-id lane
/// and bounded pending scan; consumed by
/// [`plan_required_with_resolution`] so a miss names its actual cause
/// instead of folding every unresolved state into `Missing`.
#[derive(Debug, Default)]
pub(crate) struct RequiredColdResolution {
    /// Typed per-id outcome for every exact-id claim that named a pending
    /// row. `Installed`/`AlreadyOwned` targets are served through
    /// `resolved` (below) or the normal planning lookups; the failure
    /// outcomes type the miss.
    pub(crate) per_id: std::collections::HashMap<ContextItemId, crate::engine::PendingIdOutcome>,
    /// B1: card entries the per-id lane (and the bounded scan) successfully
    /// read this operation, captured at read time. Each is the version its
    /// pending row authorizes — identity, checksum and owner metadata bound
    /// to that card hash — so planning can serve a claim whose install was
    /// demoted back to pending by a later install in the same batch.
    /// Residency is untouched by these captures; the bound keeps the plan
    /// no larger than what the required plan could carry anyway.
    pub(crate) resolved: Vec<(ContextItemId, Box<agent_contracts::ExternalizedContext>)>,
    /// Pending rows the bounded entity/path scan left unexamined. While
    /// nonzero, an entity/path claim matching nothing loaded is an
    /// *unproven absence* (`UnreadColdPage`), never `Missing`.
    pub(crate) pending_unread: usize,
}

impl RequiredColdResolution {
    /// B1: capture one successfully read card entry. The first capture per
    /// id wins — the pending row authorizes exactly one card version — and
    /// captures past the required plan's observation bound are dropped:
    /// the plan cannot serve more bodies than that cap anyway, and the
    /// install itself already happened.
    pub(crate) fn capture(
        &mut self,
        id: ContextItemId,
        entry: Box<agent_contracts::ExternalizedContext>,
    ) {
        if self.resolved.iter().any(|(seen, _)| *seen == id) {
            return;
        }
        if self.resolved.len() >= MAX_REQUIRED_PLAN_OBSERVATIONS {
            return;
        }
        self.resolved.push((id, entry));
    }

    /// The captured entry for one id, if a per-id read decided in its
    /// favor this operation.
    pub(crate) fn resolved_entry(
        &self,
        id: ContextItemId,
    ) -> Option<&agent_contracts::ExternalizedContext> {
        self.resolved
            .iter()
            .find(|(seen, _)| *seen == id)
            .map(|(_, entry)| &**entry)
    }

    /// The typed miss reason for one exact-id resolution outcome.
    pub(crate) fn miss_reason(
        outcome: crate::engine::PendingIdOutcome,
    ) -> ContextMaterializationMissReason {
        match outcome {
            crate::engine::PendingIdOutcome::Corrupt => ContextMaterializationMissReason::Corrupt,
            crate::engine::PendingIdOutcome::IoFailed => ContextMaterializationMissReason::IoFailed,
            // Verified absent (or structurally invalid — the row was
            // consumed): a permanent fact, honestly `Missing`.
            crate::engine::PendingIdOutcome::Missing
            | crate::engine::PendingIdOutcome::NoPendingRow => {
                ContextMaterializationMissReason::Missing
            }
            // A decided-in-favor read is served through `resolved` or the
            // planning lookups; reaching the miss path with one means no
            // captured source exists (below the observation bound the
            // capture always exists), so the honest terminal answer stays
            // `Missing`.
            crate::engine::PendingIdOutcome::Installed
            | crate::engine::PendingIdOutcome::AlreadyOwned => {
                ContextMaterializationMissReason::Missing
            }
        }
    }
}

/// Plan every mandatory body under the state lock. This does not change
/// residency or scoring: it only makes the already-defined Pinned and
/// PromptRequired contract explicit when its body lives outside the heap.
///
/// W1 (V2): the engine's materialize path goes through
/// [`plan_required_with_resolution`] with the bounded cold-directory
/// resolution; this plain entry stays for unit tests that pin planning
/// arithmetic against a loaded state (no pending directory involved).
#[cfg(test)]
pub(crate) fn plan_required(state: &State, query: &ContextQuery) -> RequiredPlan {
    plan_required_with_resolution(state, query, &RequiredColdResolution::default())
}

/// W1 (V2): the planning entry the engine's materialize path uses. The
/// resolution carries what the bounded cold-directory pass proved:
/// - an exact-id claim whose pending card failed to read reports the typed
///   cause (`Corrupt`/`IoFailed`), not a blanket `Missing`;
/// - an entity/path claim matching nothing while `pending_unread` rows
///   stayed unexamined reports `UnreadColdPage` — absence is unproven —
///   and only a fully examined directory proves a zero-match `Missing`.
pub(crate) fn plan_required_with_resolution(
    state: &State,
    query: &ContextQuery,
    resolution: &RequiredColdResolution,
) -> RequiredPlan {
    let mut items = Vec::new();
    let mut misses = ContextMaterializationMisses::default();
    let mut seen = HashSet::new();

    // Pinned retention keeps its existing priority ahead of anchor roots.
    // CTX-6: the retry list owns full in-memory bodies while the store is
    // down, so a pinned body there is served like a warm one.
    for item in state
        .items
        .iter()
        .chain(state.eviction_buffer.iter())
        .chain(state.pending_externalize_retry.iter())
        .filter(|item| item.retention == ContextRetention::Pinned)
    {
        let identity = pinned_identity(item.id);
        if !plan_memory_required(
            state,
            query,
            item,
            identity,
            &mut seen,
            &mut items,
            &mut misses,
        ) {
            break;
        }
    }
    for item_id in state.external.pinned_ids().iter().copied() {
        let Some(entry) = state.external.get(item_id) else {
            continue;
        };
        let identity = pinned_identity(entry.item_id);
        if !plan_store_required(state, entry, identity, &mut seen, &mut items, &mut misses) {
            break;
        }
    }

    for claim in query
        .hints
        .anchor_roots
        .iter()
        .filter(|claim| claim.strength.requires_prompt())
        .take(agent_contracts::MAX_ANCHOR_ROOT_CLAIMS)
    {
        let mut matched = false;
        let mut bounded_out = false;

        // Direct id/uri lookup is O(1) in resident and stored catalogs.
        if let Ok(id) = ContextItemId::parse_ref(&claim.item_ref) {
            if let Some(index) = state.items.indexes().get(id) {
                matched = true;
                let item = &state.items[index];
                bounded_out = !plan_memory_required(
                    state,
                    query,
                    item,
                    claim_identity(claim, Some(id)),
                    &mut seen,
                    &mut items,
                    &mut misses,
                );
            } else if let Some(item) = state
                .eviction_buffer
                .iter()
                // CTX-6: the same required body must not read as searchable
                // (search covers the retry list) yet Missing to the required
                // planner.
                .chain(state.pending_externalize_retry.iter())
                .find(|item| item.id == id)
            {
                matched = true;
                bounded_out = !plan_memory_required(
                    state,
                    query,
                    item,
                    claim_identity(claim, Some(id)),
                    &mut seen,
                    &mut items,
                    &mut misses,
                );
            } else if let Some(entry) = state.external.get(id) {
                matched = true;
                bounded_out = !plan_store_required(
                    state,
                    entry,
                    claim_identity(claim, Some(id)),
                    &mut seen,
                    &mut items,
                    &mut misses,
                );
            } else if let Some(entry) = resolution.resolved_entry(id) {
                // B1: the per-id lane read this card earlier in the same
                // operation; a later install in the batch may have demoted
                // it back to pending. The capture is the version the row
                // authorizes — plan from it instead of a false `Missing`.
                matched = true;
                bounded_out = !plan_store_required(
                    state,
                    entry,
                    claim_identity(claim, Some(id)),
                    &mut seen,
                    &mut items,
                    &mut misses,
                );
            }
        }

        // Exact entity buckets preserve the established anchor matching
        // semantics without scanning a long resident/store catalog.
        for id in state.items.indexes().ids_for_entity(&claim.item_ref) {
            if bounded_out {
                break;
            }
            let Some(index) = state.items.indexes().get(*id) else {
                continue;
            };
            matched = true;
            let item = &state.items[index];
            let identity = claim_identity(claim, Some(item.id));
            bounded_out = !plan_memory_required(
                state,
                query,
                item,
                identity,
                &mut seen,
                &mut items,
                &mut misses,
            );
        }
        for item in state
            .eviction_buffer
            .iter()
            .chain(state.pending_externalize_retry.iter())
            .filter(|item| crate::engine::anchor_claim_matches_item(claim, item))
        {
            if bounded_out {
                break;
            }
            matched = true;
            bounded_out = !plan_memory_required(
                state,
                query,
                item,
                claim_identity(claim, Some(item.id)),
                &mut seen,
                &mut items,
                &mut misses,
            );
        }
        for id in state.external.ids_for_entity(&claim.item_ref) {
            if bounded_out {
                break;
            }
            let Some(entry) = state.external.get(*id) else {
                continue;
            };
            matched = true;
            bounded_out = !plan_store_required(
                state,
                entry,
                claim_identity(claim, Some(entry.item_id)),
                &mut seen,
                &mut items,
                &mut misses,
            );
        }
        // B1: captured cold reads whose entities match but whose install a
        // later batch install demoted back to pending — the same fallback
        // the exact-id branch uses.
        for (id, entry) in resolution.resolved.iter() {
            if bounded_out {
                break;
            }
            if !entry.entities.contains(&claim.item_ref) {
                continue;
            }
            matched = true;
            bounded_out = !plan_store_required(
                state,
                entry,
                claim_identity(claim, Some(*id)),
                &mut seen,
                &mut items,
                &mut misses,
            );
        }
        if bounded_out {
            break;
        }
        if !matched {
            // W1 (V2): name the actual cause instead of a blanket Missing.
            // An exact-id claim whose pending card was resolved through the
            // per-id lane reports the typed read outcome; an entity/path
            // claim over an unexamined cold remainder is an unproven
            // absence (`UnreadColdPage`) — only a fully examined directory
            // proves a zero-match.
            let reason = match ContextItemId::parse_ref(&claim.item_ref) {
                Ok(id) => resolution
                    .per_id
                    .get(&id)
                    .map(|outcome| RequiredColdResolution::miss_reason(*outcome))
                    .unwrap_or(ContextMaterializationMissReason::Missing),
                Err(_) if resolution.pending_unread > 0 => {
                    ContextMaterializationMissReason::UnreadColdPage
                }
                Err(_) => ContextMaterializationMissReason::Missing,
            };
            misses.push(context_miss(claim_identity(claim, None), reason));
        }
    }

    RequiredPlan { items, misses }
}

fn plan_memory_required(
    state: &State,
    query: &ContextQuery,
    item: &ContextItem,
    identity: ContextMaterializationIdentity,
    seen: &mut HashSet<ContextItemId>,
    items: &mut Vec<RequiredPlanItem>,
    misses: &mut ContextMaterializationMisses,
) -> bool {
    if !item_in_working_scope(state, item)
        && ContextItemId::parse_ref(&identity.item_ref).ok() != Some(item.id)
    {
        misses.push(context_miss(
            identity,
            ContextMaterializationMissReason::PolicyExcluded,
        ));
        return true;
    }
    if seen.contains(&item.id) {
        return true;
    }
    if seen.len() >= MAX_REQUIRED_PLAN_OBSERVATIONS {
        push_required_plan_overflow(misses);
        return false;
    }
    seen.insert(item.id);
    if is_excluded(item) {
        misses.push(context_miss(
            identity,
            ContextMaterializationMissReason::PolicyExcluded,
        ));
        return true;
    }
    // The current user message is already carried by the fixed TurnFrame;
    // duplicating it as historical context is neither necessary nor a miss.
    if item.kind == agent_contracts::ContextKind::UserMessage
        && state.turn > 0
        && item.created_turn == state.turn
        && item.content == query.current_input
    {
        return true;
    }
    if items.len() >= CONTEXT_CONSUMPTION_ACK_ITEM_CAP {
        misses.push(context_miss(
            identity,
            ContextMaterializationMissReason::BudgetExcluded,
        ));
        return true;
    }
    items.push(RequiredPlanItem {
        identity,
        source: RequiredPlanSource::Ready(Box::new(item.clone())),
    });
    true
}

fn plan_store_required(
    state: &State,
    entry: &agent_contracts::ExternalizedContext,
    identity: ContextMaterializationIdentity,
    seen: &mut HashSet<ContextItemId>,
    items: &mut Vec<RequiredPlanItem>,
    misses: &mut ContextMaterializationMisses,
) -> bool {
    if !entry_in_working_scope(state, entry)
        && ContextItemId::parse_ref(&identity.item_ref).ok() != Some(entry.item_id)
    {
        misses.push(context_miss(
            identity,
            ContextMaterializationMissReason::PolicyExcluded,
        ));
        return true;
    }
    if seen.contains(&entry.item_id) {
        return true;
    }
    if seen.len() >= MAX_REQUIRED_PLAN_OBSERVATIONS {
        push_required_plan_overflow(misses);
        return false;
    }
    seen.insert(entry.item_id);
    let legacy_excluded = entry.tags.iter().any(|tag| {
        tag.is_lifecycle(agent_contracts::LifecycleLabel::Superseded)
            || tag.is_lifecycle(agent_contracts::LifecycleLabel::VerifiedFixed)
    });
    if !entry.semantic.is_live() || legacy_excluded {
        misses.push(context_miss(
            identity,
            ContextMaterializationMissReason::PolicyExcluded,
        ));
        return true;
    }
    if items.len() >= CONTEXT_CONSUMPTION_ACK_ITEM_CAP {
        misses.push(context_miss(
            identity,
            ContextMaterializationMissReason::BudgetExcluded,
        ));
        return true;
    }
    items.push(RequiredPlanItem {
        identity,
        source: RequiredPlanSource::Store {
            item_id: entry.item_id,
            checksum: entry.blob_checksum.clone(),
            owner: Box::new(entry.clone()),
        },
    });
    true
}

fn push_required_plan_overflow(misses: &mut ContextMaterializationMisses) {
    misses.push(context_miss(
        ContextMaterializationIdentity::new(
            "context://required-set-overflow",
            None,
            "materialization",
            0,
        ),
        ContextMaterializationMissReason::BudgetExcluded,
    ));
}

fn pinned_identity(item_id: ContextItemId) -> ContextMaterializationIdentity {
    ContextMaterializationIdentity::new(
        format!("context://run/{item_id}"),
        Some(item_id),
        "retention:pinned",
        0,
    )
}

fn claim_identity(
    claim: &agent_contracts::AnchorRootClaim,
    item_id: Option<ContextItemId>,
) -> ContextMaterializationIdentity {
    ContextMaterializationIdentity::new(
        claim.item_ref.clone(),
        item_id,
        claim.source_field_id.clone(),
        claim.anchor_revision,
    )
}

/// One `realize_required` slot: the plan identity, the read outcome (or
/// `None` until its store read lands), and the plan-time owner metadata
/// snapshot a store read merges over the blob (CTX-7).
type RealizeSlot = (
    ContextMaterializationIdentity,
    Option<Result<ContextItem, store::StoreReadFailure>>,
    Option<Box<agent_contracts::ExternalizedContext>>,
);

/// Execute required store reads outside the state lock with the same bounded
/// concurrency as GC. Result order is restored by plan ordinal so events and
/// packing stay deterministic even when disk completion order differs.
pub(crate) async fn realize_required(
    plan: RequiredPlan,
    dir: &Path,
) -> (Vec<RequiredBody>, ContextMaterializationMisses) {
    let mut slots: Vec<RealizeSlot> = Vec::with_capacity(plan.items.len());
    let mut jobs = std::collections::VecDeque::new();
    for (ordinal, item) in plan.items.into_iter().enumerate() {
        match item.source {
            RequiredPlanSource::Ready(body) => {
                slots.push((item.identity, Some(Ok(*body)), None));
            }
            RequiredPlanSource::Store {
                item_id,
                checksum,
                owner,
            } => {
                slots.push((item.identity, None, Some(owner)));
                jobs.push_back((ordinal, item_id, checksum));
            }
        }
    }

    let mut reads = tokio::task::JoinSet::new();
    while !jobs.is_empty() || !reads.is_empty() {
        while reads.len() < store::MAX_STORE_IO_CONCURRENCY {
            let Some((ordinal, item_id, checksum)) = jobs.pop_front() else {
                break;
            };
            let dir = dir.to_path_buf();
            reads.spawn(async move {
                let result =
                    store::read_item_checked_async(&dir, item_id, checksum.as_deref()).await;
                (ordinal, result)
            });
        }
        if let Some(Ok((ordinal, result))) = reads.join_next().await
            && let Some(slot) = slots.get_mut(ordinal)
        {
            slot.1 = Some(result);
        }
    }

    let mut bodies = Vec::new();
    let mut misses = plan.misses;
    for (identity, result, owner) in slots {
        match result {
            Some(Ok(mut item)) => {
                // CTX-7: the blob supplies the body; the plan-time owner
                // snapshot supplies the current metadata. Terminal/policy
                // exclusion is then judged on the merged item, so a stale
                // live-looking blob can never resurrect a dead owner and a
                // promoted entry keeps its promotion in the frame.
                if let Some(owner) = owner {
                    item = store::reattach_owner_metadata(&owner, item);
                }
                if item.semantic.is_live() && !is_excluded(&item) {
                    bodies.push(RequiredBody { item, identity });
                } else {
                    misses.push(context_miss(
                        identity,
                        ContextMaterializationMissReason::PolicyExcluded,
                    ));
                }
            }
            Some(Err(failure)) => misses.push(context_miss(identity, store_miss_reason(failure))),
            None => misses.push(context_miss(
                identity,
                ContextMaterializationMissReason::IoFailed,
            )),
        }
    }
    (bodies, misses)
}

/// Overlay mandatory bodies onto the unchanged scored selection. Optional
/// selections are displaced only when needed to uphold a pre-existing
/// Pinned/PromptRequired contract; scoring thresholds and GC state do not
/// move. Anything that still cannot fit becomes an explicit hard miss.
pub(crate) fn apply_required(
    materialized: &mut MaterializedContext,
    query: &ContextQuery,
    bodies: &[RequiredBody],
    mut misses: ContextMaterializationMisses,
) {
    for required in bodies {
        let item_id = required.item.id;
        if materialized.required_item_ids.len() >= CONTEXT_CONSUMPTION_ACK_ITEM_CAP {
            misses.push(context_miss(
                required.identity.clone(),
                ContextMaterializationMissReason::BudgetExcluded,
            ));
            continue;
        }

        // The overlay would embed exactly this content (the stored body, or
        // a descriptor when the exact body is already visible by identity).
        let descriptor = price_as_file_body_descriptor(&required.item, &query.hints);
        let content = if descriptor {
            file_body_descriptor_content(&required.item)
        } else {
            required.item.content.clone()
        };
        // A visible copy satisfies the claim when it is not a partial
        // projection, or when it exposes exactly the content the overlay
        // would embed — an ingest-clipped body is all the engine ever
        // retained, so re-embedding it would only duplicate the exposure.
        // A copy clipped to this round's budget exposes strictly less and
        // does not satisfy the claim.
        let already_visible = materialized
            .items
            .iter()
            .chain(materialized.foreground.iter())
            .any(|item| item.item_id == item_id && (!item.partial_body || item.content == content));
        if already_visible {
            materialized.required_item_ids.push(item_id);
            remove_external_descriptor(materialized, item_id);
            continue;
        }

        let tokens = packed_item_tokens(&required.item, &query.hints);
        let max_items = query.hints.max_selected_items.unwrap_or(usize::MAX);
        let Some(evictions) =
            plan_required_evictions(materialized, tokens, query.budget_tokens, max_items)
        else {
            misses.push(context_miss(
                required.identity.clone(),
                ContextMaterializationMissReason::BudgetExcluded,
            ));
            continue;
        };
        for item_id in evictions {
            drop_optional_item(materialized, item_id);
        }

        materialized.items.push(MaterializedItem {
            item_id,
            kind: required.item.kind,
            scope: required.item.scope,
            attention: required.item.attention,
            semantic: required.item.semantic,
            retention: required.item.retention,
            content,
            source: required.item.source.clone(),
            file_path: required.item.file_path.clone(),
            file_revision: required.item.file_revision.clone(),
            file_start_line: required.item.file_start_line,
            file_end_line: required.item.file_end_line,
            // The overlay always embeds the full stored body (a partial
            // foreground copy was already rejected above), but the stored
            // body itself may be an ingest-time partial: the flag must
            // propagate so the claim cannot be mistaken for full-revision
            // coverage (RANGE-PARTIAL). A descriptor is an identity card,
            // not a body, and is never partial.
            partial_body: !descriptor && crate::item::content_was_clipped(&required.item.content),
        });
        materialized.selected.push(ContextSelection {
            item_id,
            score: 0.0,
            approx_tokens: tokens,
            reason: "required context body included by Pinned/PromptRequired contract".into(),
            breakdown: ScoreBreakdown::default(),
            kind: Some(required.item.kind),
            source: required.item.source.clone(),
            reactivated: false,
        });
        materialized.required_item_ids.push(item_id);
        remove_external_descriptor(materialized, item_id);
    }

    materialized.approx_tokens = packed_selected_tokens(materialized)
        + materialized
            .external
            .iter()
            .map(external_ref_tokens)
            .sum::<usize>();
    materialized.required_misses = misses;
}

/// A rotated conversation may still be in the reversible buffer. Project
/// one complete public answer using leftover space only. Do not stamp a
/// fetch, admit the body, read a cold blob or alter the reference catalog.
pub(crate) fn add_prior_reply(state: &State, query: &ContextQuery, out: &mut MaterializedContext) {
    use agent_contracts::{ContentDigest, ContextKind};
    let Some(digest) = query.hints.prior_reply_to else {
        return;
    };
    let Some(task_id) = state.focus.as_ref().map(|focus| focus.task_id) else {
        return;
    };
    if let Some(history) = query
        .hints
        .task
        .as_ref()
        .and_then(|t| t.user_directives.as_deref())
        && (history.task_id != task_id || !history.complete || history.explicitly_edited)
    {
        return;
    }
    let max_items = query
        .hints
        .max_selected_items
        .unwrap_or(usize::MAX)
        .min(CONTEXT_CONSUMPTION_ACK_ITEM_CAP);
    if out.items.len().max(out.selected.len()) >= max_items
        || out.approx_tokens >= query.budget_tokens
    {
        return;
    }
    let eligible = |item: &ContextItem| {
        item.task_id == Some(task_id)
            && item.scope == ContextScope::Task
            && item_in_working_scope(state, item)
            && item.created_turn > 0
            && item.created_turn < state.turn
            && item.semantic.is_live()
            && !is_excluded(item)
            && item.file_path.is_none()
            && !crate::item::content_was_clipped(&item.content)
    };
    // Same text may occur in multiple turns. A duplicate or an unpaired
    // row is not a license to pick a more convenient older answer.
    let mut questions = state
        .eviction_buffer
        .iter()
        .chain(state.items.iter())
        .filter(|item| {
            item.kind == ContextKind::UserMessage
                && item.source.as_deref() == Some("user")
                && item.task_id == Some(task_id)
                && item.created_turn < state.turn
                && item.content.len() <= 4096
                && ContentDigest::sha256_bytes(item.content.as_bytes()) == digest
        });
    let Some(question) = questions.next() else {
        return;
    };
    if questions.next().is_some() || !eligible(question) {
        return;
    }
    let mut answers = state
        .eviction_buffer
        .iter()
        .chain(state.items.iter())
        .filter(|item| {
            item.kind == ContextKind::AssistantMessage
                && item.task_id == Some(task_id)
                && item.created_turn == question.created_turn
        });
    let Some(answer) = answers.next() else { return };
    if answers.next().is_some()
        || !(answer.residency == agent_contracts::ContextResidency::Warm
            || query.hints.prior_reply_mode.is_some() && weak_dialogue_hit(state, answer))
        || answer.source.as_deref() != Some("assistant")
        || !eligible(answer)
        || answer.created_tick <= question.created_tick
        || answer.scope_id != question.scope_id
        || answer.content.is_empty()
        || out
            .items
            .iter()
            .chain(&out.foreground)
            .any(|row| row.item_id == answer.id)
    {
        return;
    }
    let reference = matches!(
        query.hints.prior_reply_mode,
        Some(
            agent_contracts::PriorReplyMode::Reference | agent_contracts::PriorReplyMode::OnDemand
        )
    );
    let tokens = approx_tokens(&answer.content);
    if reference
        || answer.content.len() > 2048
        || tokens > 512
        || tokens > query.budget_tokens.saturating_sub(out.approx_tokens)
    {
        if query.hints.prior_reply_mode.is_some() {
            add_reply_ref(state, out, query, answer.id);
        }
        return;
    }
    let item_id = answer.id;
    out.items.push(MaterializedItem {
        item_id,
        kind: answer.kind,
        scope: answer.scope,
        attention: answer.attention,
        semantic: answer.semantic,
        retention: answer.retention,
        content: answer.content.clone(),
        source: answer.source.clone(),
        file_path: None,
        file_revision: None,
        file_start_line: None,
        file_end_line: None,
        partial_body: false,
    });
    out.selected.push(ContextSelection {
        item_id,
        score: 0.0,
        approx_tokens: tokens,
        reason: "prior assistant reply to related user question".into(),
        breakdown: ScoreBreakdown::default(),
        kind: Some(answer.kind),
        source: answer.source.clone(),
        reactivated: false,
    });
    remove_external_descriptor(out, item_id);
    out.approx_tokens =
        packed_selected_tokens(out) + out.external.iter().map(external_ref_tokens).sum::<usize>();
}

fn add_reply_ref(
    state: &State,
    out: &mut MaterializedContext,
    query: &ContextQuery,
    id: ContextItemId,
) {
    let position = out.external.iter().position(|e| e.item_id == id);
    if out.external.len() >= MAX_EXTERNAL_REFS && position.is_none() {
        return;
    }
    let Some(mut entry) = store::project_search_hit(state, id) else {
        return;
    };
    // This projection never changes the catalog summary or creates a
    // second identity. Preview text is neither current nor a body receipt.
    let origin = format!("reply_turn={} currency=not_revalidated", entry.created_turn);
    entry.context_ref.summary =
        if query.hints.prior_reply_mode == Some(agent_contracts::PriorReplyMode::Reference) {
            origin
        } else {
            format!("{origin} preview={}", entry.context_ref.summary)
        };
    let old_tokens = position.map_or(0, |i| external_ref_tokens(&out.external[i]));
    let tokens = external_ref_tokens(&entry);
    let used = out.external.iter().map(external_ref_tokens).sum::<usize>();
    let increase = tokens.saturating_sub(old_tokens);
    if increase > EXTERNAL_REF_TOKENS.saturating_sub(used)
        || increase > query.budget_tokens.saturating_sub(out.approx_tokens)
    {
        return;
    }
    let mut entries = out.external.to_vec();
    if let Some(index) = position {
        entries[index] = entry;
    } else {
        entries.push(entry);
    }
    out.external = ContextMapView::new(entries);
    out.approx_tokens = out.approx_tokens.saturating_sub(old_tokens) + tokens;
}

fn packed_selected_tokens(materialized: &MaterializedContext) -> usize {
    materialized
        .items
        .iter()
        .map(|item| {
            materialized
                .selected
                .iter()
                .find(|selection| selection.item_id == item.item_id)
                .map_or_else(
                    || approx_tokens(&item.content),
                    |selection| selection.approx_tokens,
                )
        })
        .sum()
}

pub(crate) fn required_preview_budget(preview: &MaterializedContext, total: usize) -> usize {
    total.saturating_sub(packed_selected_tokens(preview))
}

pub(crate) fn remove_duplicate_foreground(materialized: &mut MaterializedContext) {
    // Prefer the transient representation for an optional duplicate, so a
    // foreground preview never starts reinforcing a Warm/Stored body.
    let optional_duplicates: Vec<_> = materialized
        .items
        .iter()
        .filter(|selected| {
            selected.retention != ContextRetention::Pinned
                && !materialized.required_item_ids.contains(&selected.item_id)
                && materialized.foreground.iter().any(|foreground| {
                    foreground.item_id == selected.item_id && foreground.content == selected.content
                })
        })
        .map(|item| item.item_id)
        .collect();
    for id in optional_duplicates {
        drop_optional_item(materialized, id);
    }
    materialized.foreground.retain(|foreground| {
        !materialized
            .items
            .iter()
            .any(|selected| selected.item_id == foreground.item_id && !selected.partial_body)
    });
    materialized.approx_tokens = packed_selected_tokens(materialized)
        + materialized
            .foreground
            .iter()
            .map(|item| approx_tokens(&item.content))
            .sum::<usize>()
        + materialized
            .external
            .iter()
            .map(external_ref_tokens)
            .sum::<usize>();
}

/// Plan displacement without mutating the current frame. Required bodies are
/// applied one at a time; if this body cannot fit even after every eligible
/// optional item is removed, the existing visible set must remain intact.
/// This makes each required-body overlay transactional while preserving the
/// established largest-first displacement order.
fn plan_required_evictions(
    materialized: &MaterializedContext,
    required_tokens: usize,
    budget_tokens: usize,
    max_items: usize,
) -> Option<Vec<ContextItemId>> {
    let mut packed_tokens = packed_selected_tokens(materialized);
    let mut item_count = materialized.items.len();
    if item_count < max_items && packed_tokens.saturating_add(required_tokens) <= budget_tokens {
        return Some(Vec::new());
    }

    let mut optional: Vec<(ContextItemId, usize, usize)> = materialized
        .items
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            item.retention != ContextRetention::Pinned
                && !materialized.required_item_ids.contains(&item.item_id)
        })
        .map(|(ordinal, item)| {
            let tokens = materialized
                .selected
                .iter()
                .find(|selection| selection.item_id == item.item_id)
                .map(|selection| selection.approx_tokens)
                .unwrap_or_else(|| approx_tokens(&item.content));
            (item.item_id, tokens, ordinal)
        })
        .collect();
    optional.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.2.cmp(&right.2)));

    let mut evictions = Vec::new();
    for (item_id, tokens, _) in optional {
        packed_tokens = packed_tokens.saturating_sub(tokens);
        item_count = item_count.saturating_sub(1);
        evictions.push(item_id);
        if item_count < max_items && packed_tokens.saturating_add(required_tokens) <= budget_tokens
        {
            return Some(evictions);
        }
    }
    None
}

fn drop_optional_item(materialized: &mut MaterializedContext, item_id: ContextItemId) {
    materialized.items.retain(|item| item.item_id != item_id);
    materialized
        .selected
        .retain(|selection| selection.item_id != item_id);
}

fn remove_external_descriptor(materialized: &mut MaterializedContext, item_id: ContextItemId) {
    if materialized
        .external
        .iter()
        .all(|entry| entry.item_id != item_id)
    {
        return;
    }
    materialized.external = ContextMapView::new(
        materialized
            .external
            .iter()
            .filter(|entry| entry.item_id != item_id)
            .cloned()
            .collect(),
    );
}
