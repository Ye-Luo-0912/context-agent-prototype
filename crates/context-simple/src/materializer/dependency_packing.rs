use agent_contracts::FocusState;

use super::*;

/// Pack the primary working set and a bounded, direct Continuation expansion.
/// The reserve is a preference within the same hard budget: it cannot take
/// the room needed by every affordable seed, and unused room returns to the
/// primary working set before this query finishes.
#[allow(clippy::too_many_arguments)]
pub(super) fn select(
    state: &State,
    config: &SimpleContextConfig,
    query: &ContextQuery,
    candidates: &[(usize, ScoreBreakdown, usize)],
    focus: Option<&FocusState>,
    turn: u64,
    latest: &HashSet<ContextItemId>,
    required: &HashSet<ContextItemId>,
    foreground_satisfied: &HashSet<ContextItemId>,
) -> (Vec<usize>, Vec<ContextSelection>) {
    let total = query.budget_tokens;
    let cheapest_seed = config.dependency_expansion.then(|| {
        candidates
            .iter()
            .filter(|(index, breakdown, tokens)| {
                let item = &state.items[*index];
                *tokens <= total
                    && primary_eligible(item, breakdown, config, latest, required)
                    && item.dependencies.iter().any(|edge| {
                        if !edge.kind.requires_prompt_body()
                            || edge.target == item.id
                            || foreground_satisfied.contains(&edge.target)
                        {
                            return false;
                        }
                        let Some(index) = state.items.indexes().get(edge.target) else {
                            return false;
                        };
                        let dependency = &state.items[index];
                        if !item_in_working_scope(state, dependency)
                            || !dependency.semantic.is_live()
                            || is_excluded(dependency)
                        {
                            return false;
                        }
                        let breakdown =
                            score_item_with_breakdown(dependency, focus, &state.hot_entities, turn);
                        !archived_below_cutoff(dependency, &breakdown, config, latest)
                            && packed_item_tokens(dependency, &query.hints)
                                <= total.saturating_sub(*tokens)
                    })
            })
            .map(|(_, _, tokens)| *tokens)
            .min()
    });
    let reserve = cheapest_seed
        .flatten()
        .map_or(0, |tokens| EXPANSION_RESERVE_TOKENS.min(total - tokens));
    let mut remaining = total - reserve;
    let mut indices = Vec::new();
    let mut selections = Vec::new();
    pack_primary(
        state,
        config,
        query,
        candidates,
        latest,
        required,
        &mut remaining,
        &mut indices,
        &mut selections,
    );
    if cheapest_seed.flatten().is_none() {
        // Ordinary Native history has affinity/provenance edges, so keep
        // its original single primary pass when no expansion can fit.
        return (indices, selections);
    }

    remaining += reserve;
    let mut expanded_count = 0;
    let mut examined_dependencies = HashSet::new();
    let seeds = indices.clone();
    expand(
        state,
        config,
        query,
        focus,
        turn,
        latest,
        &seeds,
        &mut remaining,
        &mut indices,
        &mut selections,
        &mut expanded_count,
        &mut examined_dependencies,
        foreground_satisfied,
    );

    // Anything expansion did not spend is ordinary working-set room. This
    // second primary pass uses the same priority and costs as the first.
    let before_backfill = indices.len();
    pack_primary(
        state,
        config,
        query,
        candidates,
        latest,
        required,
        &mut remaining,
        &mut indices,
        &mut selections,
    );
    // New primary seeds get their direct edges considered as well. Targets
    // added by expansion never recursively become seeds; both phases share
    // the same expansion cap and dependency deduplication set.
    let backfilled_seeds = indices[before_backfill..].to_vec();
    expand(
        state,
        config,
        query,
        focus,
        turn,
        latest,
        &backfilled_seeds,
        &mut remaining,
        &mut indices,
        &mut selections,
        &mut expanded_count,
        &mut examined_dependencies,
        foreground_satisfied,
    );
    (indices, selections)
}

fn primary_eligible(
    item: &ContextItem,
    breakdown: &ScoreBreakdown,
    config: &SimpleContextConfig,
    latest: &HashSet<ContextItemId>,
    required: &HashSet<ContextItemId>,
) -> bool {
    (item.retention != ContextRetention::Pinned && required.contains(&item.id))
        || !archived_below_cutoff(item, breakdown, config, latest)
}

#[allow(clippy::too_many_arguments)]
fn pack_primary(
    state: &State,
    config: &SimpleContextConfig,
    query: &ContextQuery,
    candidates: &[(usize, ScoreBreakdown, usize)],
    latest: &HashSet<ContextItemId>,
    required: &HashSet<ContextItemId>,
    remaining: &mut usize,
    indices: &mut Vec<usize>,
    selections: &mut Vec<ContextSelection>,
) {
    // Pinned, then PromptRequired, then ordinary scored candidates. Fit
    // checks run after scoring and never discard lower-ranked small items.
    for priority in 0..3 {
        for (index, breakdown, tokens) in candidates {
            if query
                .hints
                .max_selected_items
                .is_some_and(|max| selections.len() >= max)
            {
                return;
            }
            let item = &state.items[*index];
            let item_priority = if item.retention == ContextRetention::Pinned {
                0
            } else if required.contains(&item.id) {
                1
            } else {
                2
            };
            if item_priority != priority
                || indices.contains(index)
                || !primary_eligible(item, breakdown, config, latest, required)
                || *tokens > *remaining
            {
                continue;
            }
            *remaining -= *tokens;
            indices.push(*index);
            let reason = if priority == 1 {
                "anchor root requires it in the prompt".to_string()
            } else {
                selection_reason(item, breakdown, latest.contains(&item.id), &query.hints)
            };
            selections.push(selection_record(
                state,
                item,
                breakdown.total,
                *tokens,
                reason,
                breakdown.clone(),
            ));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn expand(
    state: &State,
    config: &SimpleContextConfig,
    query: &ContextQuery,
    focus: Option<&FocusState>,
    turn: u64,
    latest: &HashSet<ContextItemId>,
    seeds: &[usize],
    remaining: &mut usize,
    indices: &mut Vec<usize>,
    selections: &mut Vec<ContextSelection>,
    expanded_count: &mut usize,
    examined: &mut HashSet<usize>,
    foreground_satisfied: &HashSet<ContextItemId>,
) {
    if !config.dependency_expansion || *expanded_count >= MAX_EXPANSION_ITEMS {
        return;
    }
    let mut candidates = std::collections::BinaryHeap::with_capacity(
        seeds.len().saturating_mul(MAX_DEPENDENCY_EDGES),
    );
    for &index in seeds {
        let seed = &state.items[index];
        for edge in &seed.dependencies {
            if !edge.kind.requires_prompt_body() || foreground_satisfied.contains(&edge.target) {
                continue;
            }
            let Some(index) = state.items.indexes().get(edge.target) else {
                continue;
            };
            if indices.contains(&index) || examined.contains(&index) {
                continue;
            }
            let item = &state.items[index];
            if !item_in_working_scope(state, item) || !item.semantic.is_live() || is_excluded(item)
            {
                continue;
            }
            let breakdown = score_item_with_breakdown(item, focus, &state.hot_entities, turn);
            if archived_below_cutoff(item, &breakdown, config, latest) {
                continue;
            }
            candidates.push(ExpandedCandidate {
                index,
                score: breakdown.total,
                tokens: packed_item_tokens(item, &query.hints),
                depends_on: seed.id,
                breakdown,
            });
        }
    }
    while let Some(candidate) = candidates.pop() {
        if *expanded_count >= MAX_EXPANSION_ITEMS
            || query
                .hints
                .max_selected_items
                .is_some_and(|max| selections.len() >= max)
        {
            break;
        }
        if !examined.insert(candidate.index) || indices.contains(&candidate.index) {
            continue;
        }
        if candidate.tokens > *remaining {
            continue;
        }
        *remaining -= candidate.tokens;
        let item = &state.items[candidate.index];
        indices.push(candidate.index);
        selections.push(selection_record(
            state,
            item,
            candidate.score,
            candidate.tokens,
            format!(
                "included as dependency of item {}",
                short_id(&candidate.depends_on)
            ),
            candidate.breakdown,
        ));
        *expanded_count += 1;
    }
}
