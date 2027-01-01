//! A single, freshly leased search candidate. It is deliberately outside
//! the initial fit so that neither tools nor context compete with it.
//! Only the original shape of a previously dispatched request can qualify.
use super::*;

pub(super) struct Search {
    spec: ToolSpec,
    profile: SchemaProfile,
    position: usize,
    size: usize,
}

pub(super) fn same(a: &[ToolSpec], b: &[ToolSpec]) -> bool {
    a.len() == b.len()
        && serde_json::to_vec(a)
            .is_ok_and(|specs| serde_json::to_vec(b).is_ok_and(|other| specs == other))
}

impl RoundSurfacePlan {
    /// Take only an optional, current read-only declaration. Neither
    /// a schema from a prior request nor a failed admission can supply it.
    pub(crate) fn defer_search(&mut self, spec: ToolSpec, prior: &[ToolSpec]) {
        if self.text_only.is_some()
            || !self.schema_compiled
            || spec.name != "search.grep"
            || spec.risk != agent_contracts::ToolRisk::ReadOnly
            || self.demands.contains_key(&spec.name)
            || self.pending_loads.contains(&spec.name)
            || prior.len() != self.specs.len() + 1
            || self.omitted_total != 0
            || self.specs.iter().any(|s| s.name == spec.name)
        {
            return;
        }
        let Some(position) = prior.iter().position(|s| s.name == spec.name) else {
            return;
        };
        let spec = spec.compact_for_model_surface();
        let mut complete = self.specs.clone();
        complete.insert(position, spec.clone());
        if approx_layer_tokens(&complete) > MAX_TOOL_SURFACE_TOKENS || !same(&complete, prior) {
            return;
        }
        let Ok(profile) = SchemaProfile::compile(&spec.input_schema) else {
            return;
        };
        self.deferred_search = Some(Box::new(Search {
            spec,
            profile,
            position,
            size: self.specs.len(),
        }));
    }

    /// Run exactly once, after the ordinary projection, drops and notices.
    /// Only commit the profile and selection if the caller priced the same
    /// set on the final input. A changed or refused surface wins.
    pub(crate) fn fit_search(
        &mut self,
        actual: &[ToolSpec],
        fit: impl FnOnce(&[ToolSpec]) -> bool,
    ) -> bool {
        let Some(search) = self.deferred_search.take() else {
            return false;
        };
        if self.text_only.is_some()
            || self.specs.len() != search.size
            || self.omitted_total != 0
            || !same(actual, &self.specs)
        {
            return false;
        }
        let name = search.spec.name.clone();
        self.specs.insert(search.position, search.spec);
        if !fit(&self.specs) {
            let skipped = self.specs.remove(search.position);
            push_omission(
                &mut self.omissions,
                &mut self.omitted_total,
                ToolSurfaceOmission {
                    tool_name: name,
                    demand: ToolSurfaceDemand::PreferSurface,
                    origin: ToolSurfaceOrigin::TaskRequirement,
                    reason: ToolSurfaceOmissionReason::ProviderInputBudget,
                    approx_tokens: approx_layer_tokens(&skipped),
                },
            );
            return false;
        }
        self.schema_profiles.insert(name.clone(), search.profile);
        self.demands
            .insert(name.clone(), ToolSurfaceDemand::PreferSurface);
        self.origins
            .insert(name, ToolSurfaceOrigin::TaskRequirement);
        true
    }
}
