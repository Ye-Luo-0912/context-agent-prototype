//! Keep a search for an explicitly named symbol callable during a short
//! read sequence. No hint, automatic search, enduring lease or authorization.
use super::*;

const SEARCH: &str = "search.grep";

impl RuntimeActor {
    pub(super) fn offer_search_preference(&self, read: &mut ToolSpec) {
        if self.services.request_search_continuity()
            && self.checkpoint_store().is_some()
            && read.risk == agent_contracts::ToolRisk::ReadOnly
            && self
                .state
                .turn
                .as_ref()
                .is_some_and(|t| t.has_quoted_names())
            && self
                .services
                .tools()
                .inspect_tool(SEARCH)
                .is_some_and(|t| t.risk == agent_contracts::ToolRisk::ReadOnly)
            && let Some(p) = read.input_schema["properties"].as_object_mut()
        {
            p.insert("keep_search".into(),serde_json::json!({"type":"boolean","description":"On one initial read, prefer keeping an offered search ready for callers. No automatic search."}));
        }
    }

    pub(super) fn can_continue_search(
        &self,
        visible: &HashSet<String>,
        requirements: &[ToolSurfaceRequirement],
    ) -> bool {
        if !self.services.search_continuity()
            || self.checkpoint_store().is_none()
            || visible.contains(SEARCH)
            || requirements.iter().any(|r| r.tool_name == SEARCH)
            || !self.services.tool_may_omit_from_round(SEARCH)
        {
            return false;
        }
        let Some(turn) = self.state.turn.as_ref() else {
            return false;
        };
        if turn.pending_loaded_tools.iter().any(|name| name == SEARCH)
            || turn.recovery_surface_request.is_some()
            || !turn.tool_surface.as_ref().is_some_and(|s| {
                s.specs
                    .iter()
                    .any(|t| t.name == SEARCH && t.risk == agent_contracts::ToolRisk::ReadOnly)
            })
            || !self
                .services
                .tools()
                .inspect_tool(SEARCH)
                .is_some_and(|t| t.risk == agent_contracts::ToolRisk::ReadOnly)
        {
            return false;
        }
        let requested = self.services.request_search_continuity();
        if requested
            && !turn.tool_surface.as_ref().is_some_and(|s| {
                s.specs.iter().any(|spec| {
                    spec.name == "fs.read"
                        && spec.input_schema["properties"]["keep_search"]["type"] == "boolean"
                })
            })
        {
            return false;
        }
        turn.short_read_sequence(requested)
    }

    /// Price after everything the normal path elected to keep. The
    /// caller's state and the pack stay identical on any rejected quote.
    pub(super) fn finish_read_surface(
        &self,
        plan: &mut RoundSurfacePlan,
        pack: &mut FinalPackInputs,
        wire: Option<&RunInputRoom>,
        limit: usize,
    ) {
        if pack.counterfactual.is_some()
            || !self.trial_room().is_some_and(|(actions, _)| actions > 0)
        {
            return;
        }
        let current = &pack.actual;
        let mut chosen = None;
        if plan.fit_search(&current.input.tool_schemas, |tools| {
            let mut proposed = current.input.clone();
            proposed.tool_schemas = tools.to_vec();
            let total = pack_estimate(&proposed, current.block_pricing);
            if total > limit {
                return false;
            }
            if let Some(room) = wire {
                let Some(bytes) = self.closeout_body_bytes(&proposed) else {
                    return false;
                };
                // Leave one same-size packet per reserved parent decision.
                let price = bytes.saturating_add(room.overhead);
                if price.saturating_mul(1 + self.parent_reserve()) > room.remaining {
                    return false;
                }
            } else if self
                .services
                .model_transport()
                .cumulative_budget_feedback()
                .is_some()
            {
                // A counted transport with no trustworthy quote cannot
                // donate spare bytes. Never turn a missing quote into zero.
                return false;
            }
            chosen = Some((proposed, total));
            true
        }) && let Some((input, total)) = chosen
        {
            pack.actual.input = input;
            pack.actual.total = total;
        }
    }
}
