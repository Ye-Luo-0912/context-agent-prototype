//! Pure, per-model-round tool-surface planning.
//!
//! Catalog lifecycle decides what is currently available. Task requirements
//! express demand. This module projects both into one immutable round
//! snapshot; it never calls load/unload or changes authority.

use std::collections::{BTreeMap, HashSet};

use agent_contracts::{
    MAX_TOOL_REQUIREMENT_NAME_CHARS, MAX_TOOL_SURFACE_REPORT_BLOCKED,
    MAX_TOOL_SURFACE_REPORT_NAME_BYTES, MAX_TOOL_SURFACE_REPORT_OMITTED,
    MAX_TOOL_SURFACE_REPORT_SELECTED, SchemaProfile, ToolSpec, ToolSurfaceBlock,
    ToolSurfaceBlockReason, ToolSurfaceDemand, ToolSurfaceOmission, ToolSurfaceOmissionReason,
    ToolSurfaceOrigin, ToolSurfacePlanReport, ToolSurfacePlanStatus, ToolSurfaceRequirement,
    ToolSurfaceSelection, ToolSurfaceSnapshot, ToolSurfaceSourceRevisions, TurnId,
};

use crate::budget::{MAX_TOOL_SURFACE_TOKENS, approx_layer_tokens};

const MAX_SNAPSHOT_OMISSIONS: usize = 128;

/// Why one model round is a text-only finalization instead of an ordinary
/// execution round. Both reasons share one rule set — the round carries no
/// tool execution obligations (a missing required tool cannot block it),
/// it must not send tools (schemas and the mandatory set stay empty), it
/// must not grow an implicit extra round, and it never announces durable
/// task acceptance or completion by itself. The reasons stay semantically
/// separate (BR4): a completion-repair terminal closes a refused-completion
/// repair episode, while a budget finalization spends the reserved last
/// host-permitted round on an ordinary restricted answer. One is never
/// folded into the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextOnlyFinalizationReason {
    /// The bounded completion-repair episode reached its terminal stage:
    /// Runtime asks for an ordinary final answer and the durable gate stays
    /// shut.
    CompletionRepairTerminal,
    /// The host decision budget is exhausted (`model_round >=
    /// max_tool_rounds`): the reserved last round answers in plain text.
    DecisionBudgetExhausted,
    /// Last settled allocation slot for a read-only investigation.
    LastProviderRequest,
    /// Repeated calls against a Core-confirmed exhausted grant are closed
    /// with an ordinary answer. Task completion remains operator-owned.
    AuthorityGrantExhausted,
    /// The requested test run produced a complete observation. Reply on
    /// that evidence while the task's durable acceptance stays separate.
    SuiteObservationReply,
}

mod continuity;

/// Mutable only while one round is being prepared. It is consumed into the
/// final immutable `ToolSurfaceSnapshot` before `ModelStarted` is emitted.
pub(crate) struct RoundSurfacePlan {
    specs: Vec<ToolSpec>,
    deferred_search: Option<Box<continuity::Search>>,
    demands: BTreeMap<String, ToolSurfaceDemand>,
    /// Per-tool authority source, so report rows can answer why the tool
    /// entered consideration (task intent vs dispatcher vs catalog load).
    origins: BTreeMap<String, ToolSurfaceOrigin>,
    omissions: Vec<ToolSurfaceOmission>,
    omitted_total: usize,
    mandatory: HashSet<String>,
    task_preferred: HashSet<String>,
    pending_loads: HashSet<String>,
    legacy_generation: u64,
    source_revisions: ToolSurfaceSourceRevisions,
    /// Compiled once per round before the model input is assembled; the
    /// execution snapshot reuses them so the request and tool-call
    /// validation consume the same final surface.
    schema_profiles: BTreeMap<String, SchemaProfile>,
    schema_rejected: Vec<String>,
    schema_compiled: bool,
    /// Explicit text-only mode of this round, set only through
    /// [`Self::force_completion_finalization`] /
    /// [`Self::force_budget_finalization`]. `None` marks an ordinary
    /// execution round whose MustSurface obligations stay enforced.
    text_only: Option<TextOnlyFinalizationReason>,
    validation_definitions: BTreeMap<String, String>,
}

/// Exact registered references are part of the schema that is budgeted and
/// compiled, rather than suggestions appended to tool-result prose. Null or
/// omission still denotes an explicitly unlinked diagnostic invocation.
pub(crate) fn bind_validation_references(
    snapshot: &mut ToolSurfaceSnapshot,
    checks: &[agent_contracts::ValidationCheckProposal],
) {
    snapshot.validation_definitions = checks
        .iter()
        .map(|check| {
            (
                check.id.clone(),
                agent_contracts::validation_check_definition(check),
            )
        })
        .collect();
    if checks.is_empty() {
        return;
    }
    // Reference membership has no ordering semantics. Use the same canonical
    // keys as the definition fence so a plan reorder does not churn schemas.
    let values: Vec<_> = snapshot
        .validation_definitions
        .keys()
        .map(|id| serde_json::json!(id))
        .chain(std::iter::once(serde_json::Value::Null))
        .collect();
    for spec in &mut snapshot.specs {
        if matches!(
            spec.name.as_str(),
            "process.run" | "process.session" | "verify.run"
        ) && let Some(field) = spec
            .input_schema
            .pointer_mut("/properties/validation_check_id")
        {
            field["enum"] = serde_json::json!(values);
        }
    }
}

/// A plan edit between model selection and dispatch may narrow references,
/// never retag an invocation with the replacement definition. Core performs
/// the normal typed schema refusal before approval and actual execution.
pub(crate) fn narrow_validation_reference(
    surface: &mut ToolSurfaceSnapshot,
    call: &agent_contracts::ToolCall,
    checks: &[agent_contracts::ValidationCheckProposal],
) -> Option<ValidationReferenceRepair> {
    if !matches!(
        call.name.as_str(),
        "process.run" | "process.session" | "verify.run"
    ) {
        return None;
    }
    let id = call.arguments["validation_check_id"].as_str()?;
    if surface.validation_definitions.is_empty() && checks.is_empty() {
        return None;
    }
    // Unknown ids are already excluded by the published enum. Retain that
    // profile so Core's existing structural repair carries the registered ids.
    if !surface.validation_definitions.is_empty()
        && !surface.validation_definitions.contains_key(id)
    {
        return None;
    }
    let stable = checks
        .iter()
        .find(|check| check.id == id)
        .is_some_and(|check| {
            surface.validation_definitions.get(id)
                == Some(&agent_contracts::validation_check_definition(check))
        });
    if stable {
        return None;
    }
    if let Some(spec) = surface.specs.iter().find(|spec| spec.name == call.name) {
        let mut schema = spec.input_schema.clone();
        if let Some(field) = schema.pointer_mut("/properties/validation_check_id") {
            field["enum"] = serde_json::json!([null]);
            // The same supported nullable field compiled in the round plan;
            // this replaces only its finite value set with a strict subset.
            let profile = SchemaProfile::compile(&schema)
                .expect("narrowing a compiled native enum is supported");
            surface.schema_profiles.insert(call.name.clone(), profile);
            return Some(ValidationReferenceRepair {
                check_id: agent_contracts::bounded_text_chars(
                    id,
                    agent_contracts::MAX_VALIDATION_CHECK_ID_CHARS,
                ),
                currently_registered: checks.iter().any(|check| check.id == id),
            });
        }
    }
    None
}

/// Runtime knows why it narrowed this round's reference. Preserve Core's
/// no-dispatch schema refusal and explain the temporal boundary before that
/// refusal is journaled or projected to the model.
pub(crate) struct ValidationReferenceRepair {
    check_id: String,
    currently_registered: bool,
}

impl ValidationReferenceRepair {
    pub(crate) fn annotate(&self, output: &mut agent_contracts::ToolOutput) {
        if output.ok
            || output.metadata["executed"] != false
            || output.metadata["schema"]["pointer"] != "/validation_check_id"
        {
            return;
        }
        let repair = serde_json::json!({
            "check_id":self.check_id,
            "reason":"definition_changed_since_model_request",
            "currently_registered":self.currently_registered,
            "action":"refresh_model_round",
            "automatic_retry":false,
        });
        output.model_content = format!(
            "validation_reference_repair: {repair}\nThe registered check changed after this model request (for example, an earlier task.manage in this batch). The null-only constraint applies to this stale call. On the next model round, use the current registered check definition and keep validation_check_id for a linked check. If the check was removed, resolve its intended scope through task.manage first. Normal Core validation and approval still apply.\n{}",
            output.model_content
        );
        output.metadata["validation_reference_repair"] = repair;
    }
}

#[derive(Clone, Copy)]
pub(crate) struct SurfaceReportContext {
    pub(crate) turn_id: TurnId,
    pub(crate) model_round: usize,
    pub(crate) surface_revision: u64,
    pub(crate) estimated_input_tokens: usize,
    pub(crate) input_budget_tokens: usize,
}

impl RoundSurfacePlan {
    #[cfg(test)]
    fn build(
        candidates: ToolSurfaceSnapshot,
        requirements: &[ToolSurfaceRequirement],
        may_omit: impl Fn(&str) -> bool,
    ) -> Self {
        Self::build_for_decision(candidates, requirements, &[], false, may_omit)
    }

    /// Build the initial 4096-token projection from the complete Loaded
    /// candidate set. Fail-closed dispatcher entries and Task MustSurface
    /// entries are mandatory; KeepReady stays catalog-ready but prompt-cold.
    /// Accepted loads awaiting their exact call have the first optional fit,
    /// above ordinary task preferences. They neither become mandatory nor
    /// grant permission; the actor owns consumption of these pending names.
    /// Known-unavailable closure authority is excluded before any fit test;
    /// every other dispatcher/Task MustSurface obligation remains enforced.
    pub(crate) fn build_for_decision(
        candidates: ToolSurfaceSnapshot,
        requirements: &[ToolSurfaceRequirement],
        pending_loads: &[String],
        unavailable_closure: bool,
        may_omit: impl Fn(&str) -> bool,
    ) -> Self {
        let mut requested = BTreeMap::new();
        for requirement in requirements {
            requested
                .entry(requirement.tool_name.clone())
                .and_modify(|demand: &mut ToolSurfaceDemand| {
                    if requirement.demand.rank() > demand.rank() {
                        *demand = requirement.demand;
                    }
                })
                .or_insert(requirement.demand);
        }

        let mut mandatory_specs = Vec::new();
        let mut optional_specs = Vec::new();
        let mut demands = BTreeMap::new();
        let mut origins = BTreeMap::new();
        let mut mandatory = HashSet::new();
        let mut task_preferred = HashSet::new();
        let pending_loads: HashSet<_> = pending_loads.iter().cloned().collect();
        let mut omissions = candidates.omissions;
        let mut omitted_total = candidates.omitted_total.max(omissions.len());
        for omission in &mut omissions {
            omission.tool_name = bounded_snapshot_name(&omission.tool_name);
        }
        omissions.truncate(MAX_SNAPSHOT_OMISSIONS);

        for spec in candidates.specs {
            let dispatcher_mandatory = !may_omit(&spec.name);
            let requested_demand = requested.get(&spec.name).copied();
            let demand = if dispatcher_mandatory
                || requested_demand == Some(ToolSurfaceDemand::MustSurface)
            {
                ToolSurfaceDemand::MustSurface
            } else if pending_loads.contains(&spec.name) {
                ToolSurfaceDemand::PreferSurface
            } else {
                requested_demand.unwrap_or(ToolSurfaceDemand::PreferSurface)
            };
            demands.insert(spec.name.clone(), demand);
            // Provenance: which authority put this tool into consideration.
            // A fail-closed dispatcher entry wins over task intent, and task
            // intent wins over a plain catalog load.
            let origin = if dispatcher_mandatory {
                ToolSurfaceOrigin::DispatcherRequired
            } else if requested_demand.is_some() {
                ToolSurfaceOrigin::TaskRequirement
            } else {
                ToolSurfaceOrigin::CatalogLoadedOptional
            };
            origins.insert(spec.name.clone(), origin);

            let spec = spec.compact_for_model_surface();

            // A known-unavailable action must not consume the mandatory
            // budget and evict legal optional work before being removed.
            // Preserve its demand/provenance in the same bounded audit lane.
            if unavailable_closure && spec.name == "task.complete" {
                let approx_tokens = approx_layer_tokens(&spec);
                if omissions.len() >= MAX_SNAPSHOT_OMISSIONS {
                    omissions.pop();
                }
                push_omission(
                    &mut omissions,
                    &mut omitted_total,
                    ToolSurfaceOmission {
                        tool_name: spec.name,
                        demand,
                        origin,
                        reason: ToolSurfaceOmissionReason::CompletionAuthorityUnavailable,
                        approx_tokens,
                    },
                );
            } else if demand == ToolSurfaceDemand::KeepReady {
                let approx_tokens = approx_layer_tokens(&spec);
                push_omission(
                    &mut omissions,
                    &mut omitted_total,
                    ToolSurfaceOmission {
                        tool_name: spec.name,
                        demand,
                        origin,
                        reason: ToolSurfaceOmissionReason::KeepReady,
                        approx_tokens,
                    },
                );
            } else if demand == ToolSurfaceDemand::MustSurface {
                mandatory.insert(spec.name.clone());
                mandatory_specs.push(spec);
            } else {
                let explicitly_preferred =
                    requested_demand == Some(ToolSurfaceDemand::PreferSurface);
                if explicitly_preferred {
                    task_preferred.insert(spec.name.clone());
                }
                let priority = if pending_loads.contains(&spec.name) {
                    2
                } else {
                    u8::from(explicitly_preferred)
                };
                optional_specs.push((priority, spec));
            }
        }

        mandatory_specs.sort_by(|a, b| a.name.cmp(&b.name));
        optional_specs.sort_by(|(left_priority, left), (right_priority, right)| {
            right_priority
                .cmp(left_priority)
                .then_with(|| approx_layer_tokens(left).cmp(&approx_layer_tokens(right)))
                .then_with(|| left.name.cmp(&right.name))
        });

        let mut specs = mandatory_specs;
        let mut saturated_group = None;
        for (priority, spec) in optional_specs {
            let cost = approx_layer_tokens(&spec);
            if saturated_group != Some(priority) {
                specs.push(spec);
                if approx_layer_tokens(&specs) <= MAX_TOOL_SURFACE_TOKENS {
                    continue;
                }
                // Candidates are ordered by exact single-schema wire cost.
                // Once one no longer fits, every later candidate in this
                // priority group is at least as expensive. A lower-priority
                // group still gets one fresh fit check because it may start
                // with a smaller schema.
                saturated_group = Some(priority);
                let spec = specs.pop().expect("the just-pushed schema exists");
                let origin = origins
                    .get(&spec.name)
                    .copied()
                    .unwrap_or(ToolSurfaceOrigin::Unknown);
                push_omission(
                    &mut omissions,
                    &mut omitted_total,
                    ToolSurfaceOmission {
                        tool_name: spec.name,
                        demand: ToolSurfaceDemand::PreferSurface,
                        origin,
                        reason: ToolSurfaceOmissionReason::SchemaBudget,
                        approx_tokens: cost,
                    },
                );
                continue;
            }
            let origin = origins
                .get(&spec.name)
                .copied()
                .unwrap_or(ToolSurfaceOrigin::Unknown);
            push_omission(
                &mut omissions,
                &mut omitted_total,
                ToolSurfaceOmission {
                    tool_name: spec.name,
                    demand: ToolSurfaceDemand::PreferSurface,
                    origin,
                    reason: ToolSurfaceOmissionReason::SchemaBudget,
                    approx_tokens: cost,
                },
            );
        }
        // Keep the configured base ahead of on-demand tools. A temporary
        // task requirement can change an optional tool's admission priority
        // without moving it into the base's serialized prefix.
        specs.sort_by(|a, b| {
            let key = |spec: &ToolSpec| {
                origins.get(&spec.name) != Some(&ToolSurfaceOrigin::DispatcherRequired)
            };
            (key(a), &a.name).cmp(&(key(b), &b.name))
        });

        let mut source_revisions = candidates.source_revisions;
        if source_revisions.builtin_catalog_generation == 0
            && source_revisions.capability_catalog_generation == 0
        {
            source_revisions.builtin_catalog_generation = candidates.generation;
        }

        let mut plan = Self {
            specs,
            deferred_search: None,
            demands,
            origins,
            omissions,
            omitted_total,
            mandatory,
            task_preferred,
            pending_loads,
            legacy_generation: candidates.generation,
            source_revisions,
            schema_profiles: BTreeMap::new(),
            schema_rejected: Vec::new(),
            schema_compiled: false,
            text_only: None,
            validation_definitions: candidates.validation_definitions,
        };
        if unavailable_closure {
            plan.record_unavailable_closure(
                requirements
                    .iter()
                    .find(|requirement| requirement.tool_name == "task.complete"),
            );
        }
        plan
    }

    pub(crate) fn specs(&self) -> &[ToolSpec] {
        &self.specs
    }

    /// The explicit text-only mode of this round, if any. The round
    /// preparation gate consults this instead of guessing from separate
    /// booleans: text-only rounds carry no tool execution obligations.
    pub(crate) fn text_only_finalization(&self) -> Option<TextOnlyFinalizationReason> {
        self.text_only
    }

    pub(crate) fn source_revisions_mut(&mut self) -> &mut ToolSurfaceSourceRevisions {
        &mut self.source_revisions
    }

    pub(crate) fn add_unavailable(&mut self, requirement: &ToolSurfaceRequirement) {
        push_omission(
            &mut self.omissions,
            &mut self.omitted_total,
            ToolSurfaceOmission {
                tool_name: requirement.tool_name.clone(),
                demand: requirement.demand,
                origin: ToolSurfaceOrigin::TaskRequirement,
                reason: ToolSurfaceOmissionReason::Unavailable,
                approx_tokens: 0,
            },
        );
    }

    /// Relabel requirements whose trust is a runtime-derived recovery
    /// signal. The model cannot mint `RecoverySurface`; only the typed
    /// recovery pipeline can mark an exact tool (for example `fs.mkdir`
    /// after a trusted `parent_path_not_found`).
    pub(crate) fn mark_recovery_tools(&mut self, tools: &HashSet<String>) {
        let mut relabel = Vec::new();
        for name in self.origins.keys() {
            if tools.contains(name) {
                relabel.push(name.clone());
            }
        }
        for name in relabel {
            self.origins
                .insert(name, ToolSurfaceOrigin::RecoverySurface);
        }
    }

    /// Convert this decision into a text-only completion finalization round.
    /// This is not budget degradation and does not unload any tool: Runtime
    /// has closed the bounded repair episode and is asking for an ordinary
    /// final answer. Every removed schema remains visible in the audit report
    /// with its original demand and authority origin.
    pub(crate) fn force_completion_finalization(&mut self) {
        self.force_text_finalization(
            TextOnlyFinalizationReason::CompletionRepairTerminal,
            ToolSurfaceOmissionReason::CompletionFinalization,
        );
    }

    /// Record the closure exclusion, including when absent from the catalog.
    /// The candidate was excluded before packing; this cannot free a budget
    /// slot after optional candidates have already been discarded.
    fn record_unavailable_closure(&mut self, requirement: Option<&ToolSurfaceRequirement>) {
        let name = "task.complete";
        debug_assert!(self.specs.iter().all(|spec| spec.name != name));
        debug_assert!(!self.mandatory.contains(name));
        self.pending_loads.remove(name);
        if let Some(omission) = self.omissions.iter_mut().find(|row| row.tool_name == name) {
            omission.reason = ToolSurfaceOmissionReason::CompletionAuthorityUnavailable;
        } else {
            if self.omissions.len() >= MAX_SNAPSHOT_OMISSIONS {
                self.omissions.pop();
            }
            push_omission(
                &mut self.omissions,
                &mut self.omitted_total,
                ToolSurfaceOmission {
                    tool_name: name.into(),
                    demand: self
                        .demands
                        .get(name)
                        .copied()
                        .or(requirement.map(|r| r.demand))
                        .unwrap_or(ToolSurfaceDemand::PreferSurface),
                    origin: self
                        .origins
                        .get(name)
                        .copied()
                        .unwrap_or(if requirement.is_some() {
                            ToolSurfaceOrigin::TaskRequirement
                        } else {
                            ToolSurfaceOrigin::Unknown
                        }),
                    reason: ToolSurfaceOmissionReason::CompletionAuthorityUnavailable,
                    approx_tokens: 0,
                },
            );
        }
    }

    /// Reserve this decision for the plain-text answer that closes the
    /// host-permitted round budget. No extra call, auto-acceptance or effect
    /// replay follows from the mode itself.
    pub(crate) fn force_budget_finalization(&mut self) {
        self.force_text_finalization(
            TextOnlyFinalizationReason::DecisionBudgetExhausted,
            ToolSurfaceOmissionReason::DecisionBudgetFinalization,
        );
    }

    pub(crate) fn force_provider_reply(&mut self) {
        self.force_text_finalization(
            TextOnlyFinalizationReason::LastProviderRequest,
            ToolSurfaceOmissionReason::ProviderBudgetFinalization,
        );
    }

    pub(crate) fn force_authority_finalization(&mut self) {
        self.force_text_finalization(
            TextOnlyFinalizationReason::AuthorityGrantExhausted,
            ToolSurfaceOmissionReason::AuthorityExhaustedFinalization,
        );
    }

    pub(crate) fn force_suite_observation_reply(&mut self) {
        self.force_text_finalization(
            TextOnlyFinalizationReason::SuiteObservationReply,
            ToolSurfaceOmissionReason::SuiteObservationReply,
        );
    }

    fn force_text_finalization(
        &mut self,
        reason: TextOnlyFinalizationReason,
        omission_reason: ToolSurfaceOmissionReason,
    ) {
        self.text_only = Some(reason);
        self.deferred_search = None;
        let specs = std::mem::take(&mut self.specs);
        // The omission sample may already be full from earlier budget
        // decisions. Reserve one diagnostic slot so a text-only surface can
        // never lose the reason it became text-only; exact totals are kept
        // independently and remain unchanged by replacing a sample row.
        if !specs.is_empty() && self.omissions.len() >= MAX_SNAPSHOT_OMISSIONS {
            self.omissions.pop();
        }
        for spec in specs {
            let approx_tokens = approx_layer_tokens(&spec);
            let demand = self
                .demands
                .get(&spec.name)
                .copied()
                .unwrap_or(ToolSurfaceDemand::PreferSurface);
            let origin = self
                .origins
                .get(&spec.name)
                .copied()
                .unwrap_or(ToolSurfaceOrigin::Unknown);
            push_omission(
                &mut self.omissions,
                &mut self.omitted_total,
                ToolSurfaceOmission {
                    tool_name: spec.name,
                    demand,
                    origin,
                    reason: omission_reason,
                    approx_tokens,
                },
            );
        }
        self.mandatory.clear();
        self.task_preferred.clear();
        self.pending_loads.clear();
    }

    /// Index of the entry the provider-budget degradation removes:
    /// non-mandatory, catalog first, then task-preferred, then pending loads,
    /// then the largest schema, name as the tie-break. One selection shared
    /// by the omission and its peek, so the unified final-pack selector
    /// (T1/R1) weighs exactly the candidate this plan would drop.
    fn provider_budget_omission_index(&self) -> Option<usize> {
        self.specs
            .iter()
            .enumerate()
            .filter(|(_, spec)| !self.mandatory.contains(&spec.name))
            .max_by(|(_, left), (_, right)| {
                (
                    !self.pending_loads.contains(&left.name),
                    !self.task_preferred.contains(&left.name),
                )
                    .cmp(&(
                        !self.pending_loads.contains(&right.name),
                        !self.task_preferred.contains(&right.name),
                    ))
                    .then_with(|| {
                        approx_layer_tokens(*left)
                            .cmp(&approx_layer_tokens(*right))
                            .then_with(|| left.name.cmp(&right.name))
                    })
            })
            .map(|(index, _)| index)
    }

    /// T1 (R1): the candidate [`Self::omit_largest_for_provider_budget`]
    /// would remove, as `(tool name, approx tokens)`, WITHOUT mutating the
    /// plan. The final packing layer weighs it against body candidates
    /// first and only then asks the plan to perform the omission.
    pub(crate) fn peek_provider_budget_omission_candidate(&self) -> Option<(String, usize)> {
        let index = self.provider_budget_omission_index()?;
        let spec = &self.specs[index];
        Some((spec.name.clone(), approx_layer_tokens(spec)))
    }

    /// Final provider-window degradation: remove only a non-mandatory entry
    /// from this local plan. Catalog lifecycle and generation are unreachable.
    pub(crate) fn omit_largest_for_provider_budget(&mut self) -> Option<ToolSpec> {
        let index = self.provider_budget_omission_index()?;
        let spec = self.specs.remove(index);
        let demand = self
            .demands
            .get(&spec.name)
            .copied()
            .unwrap_or(ToolSurfaceDemand::PreferSurface);
        let origin = self
            .origins
            .get(&spec.name)
            .copied()
            .unwrap_or(ToolSurfaceOrigin::Unknown);
        push_omission(
            &mut self.omissions,
            &mut self.omitted_total,
            ToolSurfaceOmission {
                tool_name: spec.name.clone(),
                demand,
                origin,
                reason: ToolSurfaceOmissionReason::ProviderInputBudget,
                approx_tokens: approx_layer_tokens(&spec),
            },
        );
        Some(spec)
    }

    pub(crate) fn mandatory_schema_tokens(&self) -> usize {
        let specs: Vec<&ToolSpec> = self
            .specs
            .iter()
            .filter(|spec| self.mandatory.contains(&spec.name))
            .collect();
        // A text-only plan carries no schema cost at all: the empty-vector
        // JSON wrapper is an artifact of the approximation, not a token the
        // provider will bill for mandatory schemas.
        if specs.is_empty() {
            return 0;
        }
        approx_layer_tokens(&specs)
    }

    pub(crate) fn mandatory_blocks(&self, reason: ToolSurfaceBlockReason) -> Vec<ToolSurfaceBlock> {
        let mut blocks: Vec<_> = self
            .mandatory
            .iter()
            .map(|name| ToolSurfaceBlock {
                tool_name: bounded_name(name),
                demand: ToolSurfaceDemand::MustSurface,
                reason,
            })
            .collect();
        blocks.sort_by(|a, b| a.tool_name.cmp(&b.tool_name));
        blocks
    }

    pub(crate) fn ready_report(&self, context: SurfaceReportContext) -> ToolSurfacePlanReport {
        self.report(context, ToolSurfacePlanStatus::Ready, Vec::new())
    }

    pub(crate) fn unsatisfiable_report(
        &self,
        context: SurfaceReportContext,
        reason: ToolSurfaceBlockReason,
        mut blocked: Vec<ToolSurfaceBlock>,
    ) -> ToolSurfacePlanReport {
        blocked.sort_by(|a, b| a.tool_name.cmp(&b.tool_name));
        self.report(
            context,
            ToolSurfacePlanStatus::Unsatisfiable { reason },
            blocked,
        )
    }

    fn report(
        &self,
        context: SurfaceReportContext,
        status: ToolSurfacePlanStatus,
        blocked: Vec<ToolSurfaceBlock>,
    ) -> ToolSurfacePlanReport {
        let mut selected: Vec<_> = self
            .specs
            .iter()
            .map(|spec| ToolSurfaceSelection {
                tool_name: bounded_name(&spec.name),
                demand: self
                    .demands
                    .get(&spec.name)
                    .copied()
                    .unwrap_or(ToolSurfaceDemand::PreferSurface),
                origin: self
                    .origins
                    .get(&spec.name)
                    .copied()
                    .unwrap_or(ToolSurfaceOrigin::Unknown),
                approx_tokens: approx_layer_tokens(spec),
            })
            .collect();
        selected.sort_by(|a, b| {
            b.demand
                .rank()
                .cmp(&a.demand.rank())
                .then_with(|| a.tool_name.cmp(&b.tool_name))
        });
        let selected_total = selected.len();
        selected.truncate(MAX_TOOL_SURFACE_REPORT_SELECTED);

        let mut omitted = self.omissions.clone();
        omitted.sort_by(|a, b| {
            let is_control = |reason| {
                matches!(
                    reason,
                    ToolSurfaceOmissionReason::CompletionFinalization
                        | ToolSurfaceOmissionReason::DecisionBudgetFinalization
                        | ToolSurfaceOmissionReason::ProviderBudgetFinalization
                        | ToolSurfaceOmissionReason::AuthorityExhaustedFinalization
                        | ToolSurfaceOmissionReason::SuiteObservationReply
                        | ToolSurfaceOmissionReason::CompletionAuthorityUnavailable
                )
            };
            let a_final = is_control(a.reason);
            let b_final = is_control(b.reason);
            b_final
                .cmp(&a_final)
                .then_with(|| b.demand.rank().cmp(&a.demand.rank()))
                .then_with(|| a.reason.cmp(&b.reason))
                .then_with(|| a.tool_name.cmp(&b.tool_name))
        });
        for row in &mut omitted {
            row.tool_name = bounded_name(&row.tool_name);
        }
        omitted.truncate(MAX_TOOL_SURFACE_REPORT_OMITTED);

        let blocked_total = blocked.len();
        let mut blocked = blocked;
        for row in &mut blocked {
            row.tool_name = bounded_name(&row.tool_name);
        }
        blocked.truncate(MAX_TOOL_SURFACE_REPORT_BLOCKED);

        ToolSurfacePlanReport {
            memory_discovery: None,
            turn_id: context.turn_id,
            model_round: context.model_round,
            surface_revision: context.surface_revision,
            source_revisions: self.source_revisions.clone(),
            status,
            selected,
            selected_total,
            omitted,
            omitted_total: self.omitted_total,
            blocked,
            blocked_total,
            selected_schema_tokens: approx_layer_tokens(&self.specs),
            mandatory_schema_tokens: self.mandatory_schema_tokens(),
            estimated_input_tokens: context.estimated_input_tokens,
            input_budget_tokens: context.input_budget_tokens,
        }
    }

    /// Compile the bounded schema profile for every planned tool and remove
    /// the ones that fail. The model path runs this before the input is
    /// assembled, the budgets are computed and the Ready report is
    /// produced, so the provider request and the execution snapshot
    /// describe the same final surface (`names(ModelRequest.tools)` equals
    /// the snapshot's spec names). A schema that uses an unsupported
    /// keyword or exceeds the compile bounds fails capability admission
    /// here: the tool is not presented to the model, its rejection is
    /// recorded for diagnostics, and a MustSurface requirement it carried
    /// is returned as an explicit block so the caller refuses the round
    /// instead of silently dropping a required tool.
    pub(crate) fn compile_schema_profiles(&mut self) -> Vec<ToolSurfaceBlock> {
        let mut schema_profiles: BTreeMap<String, SchemaProfile> = BTreeMap::new();
        let mut schema_rejected: Vec<String> = Vec::new();
        let mut rejected: Vec<ToolSpec> = Vec::new();
        for spec in &self.specs {
            match SchemaProfile::compile(&spec.input_schema) {
                Ok(profile) => {
                    schema_profiles.insert(spec.name.clone(), profile);
                }
                Err(error) => {
                    if schema_rejected.len() < MAX_SCHEMA_REJECTED_ROWS {
                        schema_rejected
                            .push(format!("{}: {error}", bounded_schema_name(&spec.name)));
                    }
                    rejected.push(spec.clone());
                }
            }
        }
        let mut blocked = Vec::new();
        for spec in &rejected {
            if self.mandatory.contains(&spec.name) {
                blocked.push(ToolSurfaceBlock {
                    tool_name: bounded_name(&spec.name),
                    demand: ToolSurfaceDemand::MustSurface,
                    reason: ToolSurfaceBlockReason::Unavailable,
                });
            }
            push_omission(
                &mut self.omissions,
                &mut self.omitted_total,
                ToolSurfaceOmission {
                    tool_name: spec.name.clone(),
                    demand: self
                        .demands
                        .get(&spec.name)
                        .copied()
                        .unwrap_or(ToolSurfaceDemand::PreferSurface),
                    origin: self
                        .origins
                        .get(&spec.name)
                        .copied()
                        .unwrap_or(ToolSurfaceOrigin::Unknown),
                    reason: ToolSurfaceOmissionReason::Unavailable,
                    approx_tokens: approx_layer_tokens(spec),
                },
            );
        }
        self.specs
            .retain(|spec| schema_profiles.contains_key(&spec.name));
        self.mandatory
            .retain(|name| schema_profiles.contains_key(name));
        self.task_preferred
            .retain(|name| schema_profiles.contains_key(name));
        self.pending_loads
            .retain(|name| schema_profiles.contains_key(name));
        self.schema_profiles = schema_profiles;
        self.schema_rejected = schema_rejected;
        self.schema_compiled = true;
        blocked
    }

    pub(crate) fn into_snapshot(mut self, surface_revision: u64) -> ToolSurfaceSnapshot {
        // The model path compiled the profiles before assembly, budget and
        // Ready reporting; direct snapshot consumers that skipped that step
        // still filter here. Either way the immutable round snapshot lists
        // exactly the tools whose schemas compiled.
        if !self.schema_compiled {
            let _ = self.compile_schema_profiles();
        }
        // Provider-budget omissions applied after compilation may have
        // removed specs from the plan; the snapshot carries profiles
        // exactly for the specs it lists.
        if !self.schema_profiles.is_empty() {
            let surfaced: HashSet<&String> = self.specs.iter().map(|spec| &spec.name).collect();
            self.schema_profiles
                .retain(|name, _| surfaced.contains(name));
        }
        ToolSurfaceSnapshot {
            specs: self.specs,
            generation: self.legacy_generation,
            surface_revision,
            source_revisions: self.source_revisions,
            omissions: self.omissions,
            omitted_total: self.omitted_total,
            schema_profiles: self.schema_profiles,
            schema_rejected: self.schema_rejected,
            validation_definitions: self.validation_definitions,
        }
    }
}

/// Keep rejected-schema diagnostics bounded without truncating an exact
/// tool name below its identity.
fn bounded_schema_name(name: &str) -> String {
    if name.chars().count() > 96 {
        let preview: String = name.chars().take(96).collect();
        format!("{preview}...")
    } else {
        name.to_string()
    }
}

const MAX_SCHEMA_REJECTED_ROWS: usize = 16;

fn push_omission(
    rows: &mut Vec<ToolSurfaceOmission>,
    total: &mut usize,
    mut row: ToolSurfaceOmission,
) {
    *total = total.saturating_add(1);
    if rows.len() < MAX_SNAPSHOT_OMISSIONS {
        // The immutable round snapshot is also the execution-time identity
        // ledger. Keep every valid tool name exact (up to the registration
        // bound); only the event projection below uses the tighter display
        // cap. Otherwise two 65..=96 byte names with the same prefix become
        // indistinguishable when a model attempts an omitted call.
        row.tool_name = bounded_snapshot_name(&row.tool_name);
        rows.push(row);
    }
}

fn bounded_snapshot_name(name: &str) -> String {
    bounded_utf8(name, MAX_TOOL_REQUIREMENT_NAME_CHARS)
}

fn bounded_name(name: &str) -> String {
    bounded_utf8(name, MAX_TOOL_SURFACE_REPORT_NAME_BYTES)
}

fn bounded_utf8(name: &str, max_bytes: usize) -> String {
    let mut bounded = String::new();
    for character in name.chars() {
        if bounded.len() + character.len_utf8() > max_bytes {
            break;
        }
        bounded.push(character);
    }
    bounded
}

#[cfg(test)]
mod tests {
    use agent_contracts::{
        MAX_TOOL_SURFACE_REPORT_WIRE_BYTES, ToolRisk, ToolSurfaceSourceRevisions,
    };
    use serde_json::json;

    use super::*;

    fn spec(name: &str, payload_chars: usize) -> ToolSpec {
        // Pad the schema payload, not the description: round-surface compact
        // truncates narrative purpose but preserves schema parameter semantics.
        ToolSpec {
            name: name.into(),
            description: "tool".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "pad": {"type": "string", "enum": ["x".repeat(payload_chars)]}
                }
            }),
            risk: ToolRisk::ReadOnly,
            output_budget: None,
            roles: Vec::new(),
        }
    }

    fn requirement(name: &str, demand: ToolSurfaceDemand) -> ToolSurfaceRequirement {
        ToolSurfaceRequirement {
            tool_name: name.into(),
            demand,
            reason: String::new(),
        }
    }

    #[test]
    fn search_continuity_prices_the_previous_table_and_binds_only_the_new_profile() {
        let base = vec![spec("fs.read", 5), spec("task.manage", 4)];
        let mut prior = base.clone();
        prior.insert(1, spec("search.grep", 4));
        let make = || {
            let mut plan = RoundSurfacePlan::build(
                ToolSurfaceSnapshot {
                    specs: base.clone(),
                    ..Default::default()
                },
                &[],
                |_| false,
            );
            assert!(plan.compile_schema_profiles().is_empty());
            plan
        };
        let mut accepted = make();
        accepted.defer_search(spec("search.grep", 4), &prior);
        assert_eq!(accepted.specs().len(), 2);
        assert!(accepted.fit_search(&base, |proposal| {
            assert_eq!(
                serde_json::to_vec(proposal).unwrap(),
                serde_json::to_vec(&prior).unwrap()
            );
            true
        }));
        let snapshot = accepted.into_snapshot(8);
        assert_eq!(snapshot.specs.len(), 3);
        assert_eq!(snapshot.schema_profiles.len(), 3);
        assert!(snapshot.schema_profiles.contains_key("search.grep"));

        let mut low = make();
        low.defer_search(spec("search.grep", 4), &prior);
        assert!(!low.fit_search(&base, |_| false));
        assert!(!low.fit_search(&base, |_| true));
        let snapshot = low.into_snapshot(9);
        assert_eq!(snapshot.specs.len(), 2);
        assert_eq!(snapshot.omissions.len(), 1);
        assert_eq!(
            snapshot.omissions[0].reason,
            ToolSurfaceOmissionReason::ProviderInputBudget
        );
        assert!(!snapshot.schema_profiles.contains_key("search.grep"));
    }

    #[test]
    fn search_continuity_never_overrides_text_only_changed_tools_or_schema_limits() {
        let base = vec![spec("fs.read", 2)];
        for mode in 0..7 {
            let mut actual = base.clone();
            let mut plan = RoundSurfacePlan::build(
                ToolSurfaceSnapshot {
                    specs: base.clone(),
                    ..Default::default()
                },
                &[],
                |_| false,
            );
            assert!(plan.compile_schema_profiles().is_empty());
            let mut search = spec("search.grep", 4);
            let mut prior = base.clone();
            prior.push(search.clone());
            match mode {
                0 => prior[0].description.push('!'),
                1 => search.risk = ToolRisk::WorkspaceWrite,
                2 => actual[0] = spec("fs.read", 6),
                3 => {
                    search = spec("search.grep", 30_000);
                    prior[1] = search.clone();
                }
                4 => {
                    search.input_schema = json!({"type":"object","unsupportedNewKeyword":true});
                    prior[1] = search.clone();
                }
                5 => search.description.push('?'),
                _ => {}
            }
            plan.defer_search(search, &prior);
            if mode == 6 {
                plan.force_budget_finalization();
            }
            assert!(!plan.fit_search(&actual, |_| panic!(
                "offered an ineligible candidate {mode}"
            )));
            let snapshot = plan.into_snapshot(7);
            assert_eq!(snapshot.specs.len(), usize::from(mode != 6));
            assert!(!snapshot.schema_profiles.contains_key("search.grep"));
        }
    }

    #[test]
    fn loading_optional_tool_preserves_the_ordered_required_schema_prefix() {
        let base = vec![spec("z.read", 8), spec("b.manage", 4)];
        let may_omit = |name: &str| name == "a.optional";
        let surface = |specs| ToolSurfaceSnapshot {
            specs,
            ..Default::default()
        };
        let before = RoundSurfacePlan::build(surface(base.clone()), &[], may_omit);
        let mut candidates = base;
        candidates.insert(0, spec("a.optional", 12));
        let after = RoundSurfacePlan::build_for_decision(
            surface(candidates),
            &[],
            &["a.optional".into()],
            false,
            may_omit,
        );
        assert_eq!(after.specs().len(), 3);
        let canonical = |plan: &RoundSurfacePlan| {
            plan.specs()
                .iter()
                .map(|spec| serde_json::to_vec(spec).unwrap())
                .collect::<Vec<_>>()
        };
        assert!(canonical(&after).starts_with(&canonical(&before)));
        assert_eq!(after.specs()[2].name, "a.optional");
        let active = RoundSurfacePlan::build(
            surface(after.specs().to_vec()),
            &[requirement("a.optional", ToolSurfaceDemand::MustSurface)],
            may_omit,
        );
        assert!(active.mandatory.contains("a.optional"));
        assert_eq!(canonical(&active), canonical(&after));
    }

    #[tokio::test]
    async fn unavailable_closure_releases_budget_before_real_tool_selection() {
        use agent_contracts::ToolDispatcher;
        let dir = tempfile::tempdir().unwrap();
        let workspace = agent_workspace::Workspace::open(dir.path()).await.unwrap();
        let builtin = tool_runtime::BuiltinToolDispatcher::new(workspace).unwrap();
        for name in [
            "process.run",
            "process.session",
            "context.manage",
            "task.manage",
            "fs.mkdir",
        ] {
            builtin.load(name).unwrap();
        }
        let requirements = [
            requirement("process.run", ToolSurfaceDemand::MustSurface),
            requirement("process.session", ToolSurfaceDemand::MustSurface),
            requirement("context.manage", ToolSurfaceDemand::PreferSurface),
        ];
        let plan = RoundSurfacePlan::build_for_decision(
            builtin.snapshot(),
            &requirements,
            &[],
            true,
            |name| builtin.may_omit_from_round(name),
        );
        assert!(
            plan.specs().iter().any(|spec| spec.name == "task.manage"),
            "{:?}",
            plan.omissions
        );
        assert!(approx_layer_tokens(&plan.specs()) <= MAX_TOOL_SURFACE_TOKENS);
        assert!(!plan.specs().iter().any(|spec| spec.name == "task.complete"));
        assert!(
            plan.mandatory.contains("process.run") && plan.mandatory.contains("process.session")
        );
    }

    #[tokio::test]
    async fn maximal_check_references_are_budgeted_before_packing_and_definition_narrowing_is_immutable()
     {
        use agent_contracts::{ToolCall, ToolDispatcher, ValidationCheckProposal};
        let dir = tempfile::tempdir().unwrap();
        let workspace = agent_workspace::Workspace::open(dir.path()).await.unwrap();
        let builtin = tool_runtime::BuiltinToolDispatcher::new(workspace).unwrap();
        for name in [
            "process.run",
            "process.session",
            "context.manage",
            "task.manage",
            "fs.mkdir",
        ] {
            builtin.load(name).unwrap();
        }
        let checks = (0..agent_contracts::MAX_VALIDATION_CHECKS)
            .map(|index| ValidationCheckProposal {
                id: format!("{index:048}"),
                requirement: "bounded registered check".into(),
                ..Default::default()
            })
            .collect::<Vec<_>>();
        let mut candidates = builtin.snapshot();
        bind_validation_references(&mut candidates, &checks);
        let requirements = [
            requirement("process.run", ToolSurfaceDemand::MustSurface),
            requirement("process.session", ToolSurfaceDemand::MustSurface),
            requirement("context.manage", ToolSurfaceDemand::PreferSurface),
            requirement("task.manage", ToolSurfaceDemand::PreferSurface),
        ];
        let plan =
            RoundSurfacePlan::build_for_decision(candidates, &requirements, &[], true, |name| {
                builtin.may_omit_from_round(name)
            });
        assert!(approx_layer_tokens(&plan.specs()) <= MAX_TOOL_SURFACE_TOKENS);
        assert!(plan.specs().iter().any(|spec| spec.name == "task.manage"));
        let original = plan.into_snapshot(1);
        let call = ToolCall {
            id: "named".into(),
            name: "process.run".into(),
            arguments: serde_json::json!({"argv":["fixture"],"validation_check_id":checks[0].id}),
        };
        assert!(
            original.schema_profiles["process.run"]
                .validate(&call.arguments)
                .is_ok()
        );
        let mut changed = checks.clone();
        changed[0].requirement = "changed definition".into();
        let mut narrowed = original.clone();
        assert!(narrow_validation_reference(&mut narrowed, &call, &changed).is_some());
        assert!(
            narrowed.schema_profiles["process.run"]
                .validate(&call.arguments)
                .is_err()
        );
        assert!(
            original.schema_profiles["process.run"]
                .validate(&call.arguments)
                .is_ok()
        );
        let mut unknown = call.clone();
        unknown.arguments["validation_check_id"] = serde_json::json!("wrong-check");
        assert!(narrow_validation_reference(&mut original.clone(), &call, &checks).is_none());
        assert!(narrow_validation_reference(&mut original.clone(), &unknown, &checks).is_none());
        assert!(narrow_validation_reference(&mut original.clone(), &call, &[]).is_some());
        let violation = original.schema_profiles["process.run"]
            .validate(&unknown.arguments)
            .unwrap_err();
        assert_eq!(violation.pointer, "/validation_check_id");
    }

    #[test]
    fn reordered_validation_checks_keep_identical_schema_and_reference_authority() {
        let original = ToolSurfaceSnapshot {
            specs: vec![ToolSpec {
                name: "process.run".into(),
                input_schema: serde_json::json!({"type":"object","properties":{"validation_check_id":{"type":["string","null"]}}}),
                ..Default::default()
            }],
            ..Default::default()
        };
        let checks = vec![
            agent_contracts::ValidationCheckProposal {
                id: "z-last".into(),
                requirement: "last check".into(),
                ..Default::default()
            },
            agent_contracts::ValidationCheckProposal {
                id: "a-first".into(),
                requirement: "first check".into(),
                ..Default::default()
            },
        ];
        let mut reordered = checks.clone();
        reordered.reverse();
        let mut left = original.clone();
        let mut right = original;
        bind_validation_references(&mut left, &checks);
        bind_validation_references(&mut right, &reordered);
        assert_eq!(
            serde_json::to_value(&left.specs).unwrap(),
            serde_json::to_value(&right.specs).unwrap()
        );
        assert_eq!(left.validation_definitions, right.validation_definitions);
        let profile = SchemaProfile::compile(&left.specs[0].input_schema).unwrap();
        for id in [
            serde_json::json!("a-first"),
            serde_json::json!("z-last"),
            serde_json::Value::Null,
        ] {
            assert!(
                profile
                    .validate(&serde_json::json!({"validation_check_id":id}))
                    .is_ok()
            );
        }
        assert!(
            profile
                .validate(&serde_json::json!({"validation_check_id":"unregistered"}))
                .is_err()
        );
    }

    #[tokio::test]
    async fn real_process_and_control_specs_fit_the_bounded_task_surface() {
        use agent_contracts::ToolDispatcher;
        use std::sync::Arc;
        use tool_runtime::{BuiltinToolDispatcher, ToolLifecycleConfig, VerificationRecipes};

        let dir = tempfile::tempdir().unwrap();
        let workspace = agent_workspace::Workspace::open(dir.path()).await.unwrap();
        let builtin = Arc::new(BuiltinToolDispatcher::with_config_and_verification_recipes(
            workspace,
            ToolLifecycleConfig::default(),
            VerificationRecipes::default(),
        ));
        for name in [
            "process.run",
            "process.session",
            "context.manage",
            "task.manage",
        ] {
            builtin.load(name).unwrap();
        }
        let dispatcher = crate::capability::CapabilityAwareDispatcher::new(
            builtin,
            Arc::new(crate::capability::CapabilityRegistry::new()),
        );
        let requirements = vec![
            requirement("process.run", ToolSurfaceDemand::MustSurface),
            requirement("process.session", ToolSurfaceDemand::MustSurface),
            requirement("context.manage", ToolSurfaceDemand::PreferSurface),
        ];
        let plan = RoundSurfacePlan::build(dispatcher.snapshot(), &requirements, |name| {
            dispatcher.may_omit_from_round(name)
        });
        let names: Vec<_> = plan.specs().iter().map(|spec| spec.name.as_str()).collect();
        assert!(
            names.contains(&"task.manage") && names.contains(&"context.manage"),
            "selected={names:?}, selected_tokens={}, task_manage_cost={}, omitted={:?}",
            approx_layer_tokens(&plan.specs()),
            plan.omissions
                .iter()
                .find(|row| row.tool_name == "task.manage")
                .map(|row| row.approx_tokens)
                .unwrap_or_default(),
            plan.omissions
                .iter()
                .map(|row| (&row.tool_name, row.reason))
                .collect::<Vec<_>>()
        );
        assert!(names.contains(&"process.run") && names.contains(&"process.session"));
        let selected_tokens = approx_layer_tokens(&plan.specs());
        assert!(
            selected_tokens + 64 <= MAX_TOOL_SURFACE_TOKENS,
            "the full real tool set needs room for small schema changes: {selected_tokens}/{MAX_TOOL_SURFACE_TOKENS}"
        );
        assert!(
            plan.omissions
                .iter()
                .all(|row| { row.tool_name != "task.manage" && row.tool_name != "context.manage" })
        );
        for tool in plan
            .specs()
            .iter()
            .filter(|spec| matches!(spec.name.as_str(), "process.run" | "process.session"))
        {
            let root = tool.input_schema["description"].as_str().unwrap();
            for required in [
                "agent.validation.v1",
                "positive_passed",
                "negative_passed",
                "reference",
                "candidate",
                "delivery",
                "recheck_of",
                "Host/Core/judge",
                "grants",
            ] {
                assert!(
                    root.contains(required),
                    "{} root lost {required}",
                    tool.name
                );
            }
            assert_eq!(
                tool.input_schema["properties"]["validation_scope"]["required"],
                serde_json::json!(["phase", "target"])
            );
        }

        // A larger context schema can still create pressure in a future
        // cohort. An accepted explicit load must change the next bounded
        // selection, while leaving Core admission and the 4096 cap intact.
        let mut pressured = dispatcher.snapshot();
        pressured
            .specs
            .iter_mut()
            .find(|spec| spec.name == "context.manage")
            .unwrap()
            .input_schema["properties"]["pressure_fixture"] =
            serde_json::json!({"type":"string","enum":["x".repeat(500)]});
        let unpreferred = RoundSurfacePlan::build(pressured.clone(), &requirements, |name| {
            dispatcher.may_omit_from_round(name)
        });
        assert!(
            unpreferred
                .specs()
                .iter()
                .any(|spec| spec.name == "context.manage")
        );
        assert!(
            unpreferred
                .omissions
                .iter()
                .any(|row| row.tool_name == "task.manage"
                    && row.reason == ToolSurfaceOmissionReason::SchemaBudget)
        );
        let loaded = RoundSurfacePlan::build_for_decision(
            pressured,
            &requirements,
            &["task.manage".into()],
            false,
            |name| dispatcher.may_omit_from_round(name),
        );
        assert!(loaded.specs().iter().any(|spec| spec.name == "task.manage"));
        assert!(approx_layer_tokens(&loaded.specs()) <= MAX_TOOL_SURFACE_TOKENS);
        assert!(
            loaded.mandatory.contains("process.run")
                && loaded.mandatory.contains("process.session")
        );
    }

    #[test]
    fn pending_load_can_replace_a_cheaper_task_preference_without_becoming_must() {
        let candidates = ToolSurfaceSnapshot {
            specs: vec![
                spec("must", 8_000),
                spec("task.cheaper", 3_600),
                spec("loaded.larger", 7_000),
            ],
            ..Default::default()
        };
        let requirements = vec![requirement(
            "task.cheaper",
            ToolSurfaceDemand::PreferSurface,
        )];
        let unpreferred =
            RoundSurfacePlan::build(candidates.clone(), &requirements, |name| name != "must");
        assert!(unpreferred.specs().iter().any(|s| s.name == "task.cheaper"));
        assert!(unpreferred.omissions.iter().any(|o| {
            o.tool_name == "loaded.larger" && o.reason == ToolSurfaceOmissionReason::SchemaBudget
        }));

        let loaded = RoundSurfacePlan::build_for_decision(
            candidates,
            &requirements,
            &["loaded.larger".into(), "missing.tool".into()],
            false,
            |name| name != "must",
        );
        assert_eq!(
            loaded
                .specs()
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            ["must", "loaded.larger"]
        );
        assert!(approx_layer_tokens(&loaded.specs()) <= MAX_TOOL_SURFACE_TOKENS);
        assert_eq!(loaded.mandatory, HashSet::from(["must".into()]));
        assert_eq!(
            loaded.demands["loaded.larger"],
            ToolSurfaceDemand::PreferSurface
        );
        assert_eq!(
            loaded.origins["loaded.larger"],
            ToolSurfaceOrigin::CatalogLoadedOptional
        );
        assert!(!loaded.origins.contains_key("missing.tool"));
    }

    #[test]
    fn oversized_pending_load_is_omitted_and_smaller_preferences_can_still_fit() {
        let loaded = RoundSurfacePlan::build_for_decision(
            ToolSurfaceSnapshot {
                specs: vec![
                    spec("must", 8_000),
                    spec("loaded.oversized", 20_000),
                    spec("task.smaller", 1_000),
                ],
                ..Default::default()
            },
            &[requirement(
                "task.smaller",
                ToolSurfaceDemand::PreferSurface,
            )],
            &["loaded.oversized".into()],
            false,
            |name| name != "must",
        );
        assert!(loaded.specs().iter().any(|s| s.name == "task.smaller"));
        assert!(loaded.specs().iter().any(|s| s.name == "must"));
        assert!(approx_layer_tokens(&loaded.specs()) <= MAX_TOOL_SURFACE_TOKENS);
        assert!(loaded.omissions.iter().any(|o| {
            o.tool_name == "loaded.oversized"
                && o.demand == ToolSurfaceDemand::PreferSurface
                && o.reason == ToolSurfaceOmissionReason::SchemaBudget
        }));
    }

    #[test]
    fn provider_degradation_preserves_pending_loads_after_other_preferences() {
        let mut plan = RoundSurfacePlan::build_for_decision(
            ToolSurfaceSnapshot {
                specs: vec![
                    spec("must", 1),
                    spec("catalog", 10),
                    spec("task.preferred", 10),
                    spec("loaded.larger", 1_000),
                ],
                ..Default::default()
            },
            &[requirement(
                "task.preferred",
                ToolSurfaceDemand::PreferSurface,
            )],
            &["loaded.larger".into()],
            false,
            |name| name != "must",
        );
        for expected in ["catalog", "task.preferred", "loaded.larger"] {
            assert_eq!(
                plan.peek_provider_budget_omission_candidate().unwrap().0,
                expected
            );
            assert_eq!(
                plan.omit_largest_for_provider_budget().unwrap().name,
                expected
            );
        }
        assert!(plan.omit_largest_for_provider_budget().is_none());
        assert_eq!(plan.specs()[0].name, "must");
    }

    #[test]
    fn must_is_never_trimmed_and_keep_ready_never_enters_the_prompt() {
        let candidates = ToolSurfaceSnapshot {
            specs: vec![
                spec("optional.large", 20_000),
                spec("required.large", 20_000),
                spec("ready.only", 10),
            ],
            generation: 7,
            source_revisions: ToolSurfaceSourceRevisions {
                builtin_catalog_generation: 7,
                ..Default::default()
            },
            ..Default::default()
        };
        let requirements = vec![
            requirement("required.large", ToolSurfaceDemand::MustSurface),
            requirement("ready.only", ToolSurfaceDemand::KeepReady),
        ];
        let plan = RoundSurfacePlan::build(candidates, &requirements, |_| true);

        let names: Vec<_> = plan.specs().iter().map(|spec| spec.name.as_str()).collect();
        assert_eq!(names, ["required.large"]);
        assert!(plan.omissions.iter().any(|row| {
            row.tool_name == "ready.only" && row.reason == ToolSurfaceOmissionReason::KeepReady
        }));
        assert!(plan.omissions.iter().any(|row| {
            row.tool_name == "optional.large"
                && row.reason == ToolSurfaceOmissionReason::SchemaBudget
        }));
    }

    #[test]
    fn closure_exclusion_keeps_an_audit_slot_without_double_counting_a_full_sample() {
        let omissions = (0..MAX_SNAPSHOT_OMISSIONS)
            .map(|index| ToolSurfaceOmission {
                tool_name: format!("old.{index}"),
                demand: ToolSurfaceDemand::KeepReady,
                origin: ToolSurfaceOrigin::CatalogLoadedOptional,
                reason: ToolSurfaceOmissionReason::KeepReady,
                approx_tokens: 1,
            })
            .collect();
        let plan = RoundSurfacePlan::build_for_decision(
            ToolSurfaceSnapshot {
                specs: vec![spec("task.complete", 10), spec("business.run", 10)],
                omissions,
                omitted_total: MAX_SNAPSHOT_OMISSIONS,
                ..Default::default()
            },
            &[],
            &["task.complete".into()],
            true,
            |_| false,
        );
        assert_eq!(plan.omitted_total, MAX_SNAPSHOT_OMISSIONS + 1);
        assert_eq!(plan.omissions.len(), MAX_SNAPSHOT_OMISSIONS);
        assert_eq!(
            plan.omissions
                .iter()
                .filter(|row| row.tool_name == "task.complete")
                .count(),
            1
        );
        assert!(!plan.pending_loads.contains("task.complete"));
        assert!(plan.mandatory.contains("business.run"));
        let closure = plan
            .omissions
            .iter()
            .find(|row| row.tool_name == "task.complete")
            .unwrap();
        assert_eq!(
            closure.reason,
            ToolSurfaceOmissionReason::CompletionAuthorityUnavailable
        );
        assert!(closure.approx_tokens > 0);
    }

    #[test]
    fn closure_authority_omission_preserves_business_must_and_remains_visible_when_unavailable() {
        let requirements = vec![
            requirement("task.complete", ToolSurfaceDemand::MustSurface),
            requirement("business.run", ToolSurfaceDemand::MustSurface),
        ];
        let plan = RoundSurfacePlan::build_for_decision(
            ToolSurfaceSnapshot {
                specs: vec![spec("task.complete", 10), spec("business.run", 10)],
                ..Default::default()
            },
            &requirements,
            &[],
            true,
            |_| true,
        );
        assert_eq!(
            plan.specs()
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            ["business.run"]
        );
        assert!(
            plan.mandatory.contains("business.run") && !plan.mandatory.contains("task.complete")
        );
        assert!(plan.text_only_finalization().is_none());
        assert!(plan.omissions.iter().any(|o| o.tool_name == "task.complete"
            && o.reason == ToolSurfaceOmissionReason::CompletionAuthorityUnavailable));
        let absent = RoundSurfacePlan::build_for_decision(
            ToolSurfaceSnapshot {
                specs: vec![spec("business.run", 10)],
                ..Default::default()
            },
            &requirements,
            &[],
            true,
            |_| true,
        );
        assert!(
            absent
                .omissions
                .iter()
                .any(|o| o.tool_name == "task.complete"
                    && o.demand == ToolSurfaceDemand::MustSurface
                    && o.reason == ToolSurfaceOmissionReason::CompletionAuthorityUnavailable)
        );
        assert!(absent.mandatory.contains("business.run"));
    }

    #[test]
    fn provider_degradation_is_deterministic_and_cannot_remove_must() {
        let candidates = ToolSurfaceSnapshot {
            specs: vec![
                spec("z.optional", 100),
                spec("a.optional", 100),
                spec("must", 1),
            ],
            ..Default::default()
        };
        let requirements = vec![requirement("must", ToolSurfaceDemand::MustSurface)];
        let mut plan = RoundSurfacePlan::build(candidates, &requirements, |_| true);

        let first = plan.omit_largest_for_provider_budget().unwrap();
        let second = plan.omit_largest_for_provider_budget().unwrap();
        assert_eq!(first.name, "z.optional");
        assert_eq!(second.name, "a.optional");
        assert!(plan.omit_largest_for_provider_budget().is_none());
        assert_eq!(plan.specs()[0].name, "must");
    }

    #[test]
    fn completion_finalization_is_a_text_only_audited_surface() {
        let candidates = ToolSurfaceSnapshot {
            specs: vec![spec("task.complete", 10), spec("edit.patch", 10)],
            ..Default::default()
        };
        let requirements = vec![requirement("task.complete", ToolSurfaceDemand::MustSurface)];
        let mut plan = RoundSurfacePlan::build(candidates, &requirements, |_| false);
        plan.force_completion_finalization();

        assert!(plan.specs().is_empty());
        assert_eq!(plan.omitted_total, 2);
        assert!(
            plan.omissions
                .iter()
                .all(|row| { row.reason == ToolSurfaceOmissionReason::CompletionFinalization })
        );
        assert!(plan.omissions.iter().any(|row| {
            row.tool_name == "task.complete" && row.demand == ToolSurfaceDemand::MustSurface
        }));
    }

    #[test]
    fn completion_finalization_keeps_a_reason_when_the_sample_is_full() {
        let candidates = ToolSurfaceSnapshot {
            specs: vec![spec("task.complete", 10)],
            omissions: (0..MAX_SNAPSHOT_OMISSIONS)
                .map(|index| ToolSurfaceOmission {
                    tool_name: format!("old.{index}"),
                    demand: ToolSurfaceDemand::PreferSurface,
                    origin: ToolSurfaceOrigin::CatalogLoadedOptional,
                    reason: ToolSurfaceOmissionReason::SchemaBudget,
                    approx_tokens: 10,
                })
                .collect(),
            omitted_total: MAX_SNAPSHOT_OMISSIONS,
            ..Default::default()
        };
        let requirements = vec![requirement("task.complete", ToolSurfaceDemand::MustSurface)];
        let mut plan = RoundSurfacePlan::build(candidates, &requirements, |_| false);
        plan.force_completion_finalization();

        assert!(plan.specs().is_empty());
        assert_eq!(plan.omitted_total, MAX_SNAPSHOT_OMISSIONS + 1);
        assert!(plan.omissions.iter().any(|row| {
            row.reason == ToolSurfaceOmissionReason::CompletionFinalization
                && row.tool_name == "task.complete"
        }));
        let report = plan.ready_report(SurfaceReportContext {
            turn_id: TurnId::new(),
            model_round: 1,
            surface_revision: 1,
            estimated_input_tokens: 0,
            input_budget_tokens: 0,
        });
        assert!(report.omitted.iter().any(|row| {
            row.reason == ToolSurfaceOmissionReason::CompletionFinalization
                && row.tool_name == "task.complete"
        }));
    }

    #[test]
    fn task_prefer_packs_before_catalog_defaults() {
        let candidates = ToolSurfaceSnapshot {
            specs: vec![spec("catalog.default", 4_000), spec("task.prefer", 14_000)],
            ..Default::default()
        };
        let requirements = vec![requirement("task.prefer", ToolSurfaceDemand::PreferSurface)];
        let plan = RoundSurfacePlan::build(candidates, &requirements, |_| true);

        assert!(plan.specs().iter().any(|spec| spec.name == "task.prefer"));
        assert!(
            plan.omissions
                .iter()
                .any(|row| row.tool_name == "catalog.default")
        );
    }

    #[test]
    fn oversized_prefer_does_not_waste_space_available_to_a_smaller_default() {
        let candidates = ToolSurfaceSnapshot {
            specs: vec![spec("catalog.small", 10), spec("task.too-large", 20_000)],
            ..Default::default()
        };
        let requirements = vec![requirement(
            "task.too-large",
            ToolSurfaceDemand::PreferSurface,
        )];
        let plan = RoundSurfacePlan::build(candidates, &requirements, |_| true);

        assert!(plan.specs().iter().any(|spec| spec.name == "catalog.small"));
        assert!(
            plan.omissions
                .iter()
                .any(|row| row.tool_name == "task.too-large")
        );
    }

    #[test]
    fn report_rows_are_bounded_but_totals_are_exact() {
        let candidates = ToolSurfaceSnapshot {
            specs: (0..200)
                .map(|index| spec(&format!("optional.{index:03}"), 2_000))
                .collect(),
            ..Default::default()
        };
        let plan = RoundSurfacePlan::build(candidates, &[], |_| true);
        let report = plan.ready_report(SurfaceReportContext {
            turn_id: TurnId::new(),
            model_round: 1,
            surface_revision: 1,
            estimated_input_tokens: 1_000,
            input_budget_tokens: 1_000,
        });
        assert!(report.selected.len() <= MAX_TOOL_SURFACE_REPORT_SELECTED);
        assert!(report.omitted.len() <= MAX_TOOL_SURFACE_REPORT_OMITTED);
        assert_eq!(report.selected_total + report.omitted_total, 200);
        assert!(serde_json::to_vec(&report).unwrap().len() < MAX_TOOL_SURFACE_REPORT_WIRE_BYTES);
    }

    #[test]
    fn hostile_dispatcher_omissions_are_bounded_before_entering_turn_state() {
        let candidates = ToolSurfaceSnapshot {
            omissions: (0..1_000)
                .map(|index| ToolSurfaceOmission {
                    tool_name: format!("{}-{index}", "x".repeat(1_000)),
                    demand: ToolSurfaceDemand::PreferSurface,
                    origin: ToolSurfaceOrigin::DispatcherRequired,
                    reason: ToolSurfaceOmissionReason::SchemaBudget,
                    approx_tokens: usize::MAX,
                })
                .collect(),
            ..Default::default()
        };
        let plan = RoundSurfacePlan::build(candidates, &[], |_| true);
        let report = plan.ready_report(SurfaceReportContext {
            turn_id: TurnId::new(),
            model_round: 1,
            surface_revision: 1,
            estimated_input_tokens: 0,
            input_budget_tokens: 0,
        });
        assert_eq!(report.omitted_total, 1_000);
        assert_eq!(report.omitted.len(), MAX_TOOL_SURFACE_REPORT_OMITTED);

        let snapshot = plan.into_snapshot(1);
        assert_eq!(snapshot.omitted_total, 1_000);
        assert_eq!(snapshot.omissions.len(), MAX_SNAPSHOT_OMISSIONS);
        assert!(
            snapshot
                .omissions
                .iter()
                .all(|row| row.tool_name.len() <= MAX_TOOL_REQUIREMENT_NAME_CHARS)
        );
    }

    #[test]
    fn locally_generated_omission_names_are_defensively_bounded() {
        let candidates = ToolSurfaceSnapshot {
            specs: vec![spec(&"z".repeat(1_000), 20_000)],
            ..Default::default()
        };
        let snapshot = RoundSurfacePlan::build(candidates, &[], |_| true).into_snapshot(1);
        assert_eq!(snapshot.omissions.len(), 1);
        assert_eq!(
            snapshot.omissions[0].tool_name.len(),
            MAX_TOOL_REQUIREMENT_NAME_CHARS
        );
    }

    #[test]
    fn snapshot_keeps_a_valid_long_tool_identity_while_the_event_stays_bounded() {
        let exact_name = format!("{}tail", "x".repeat(MAX_TOOL_REQUIREMENT_NAME_CHARS - 4));
        assert!(exact_name.len() > MAX_TOOL_SURFACE_REPORT_NAME_BYTES);
        let candidates = ToolSurfaceSnapshot {
            specs: vec![spec(&exact_name, 20_000)],
            ..Default::default()
        };
        let plan = RoundSurfacePlan::build(candidates, &[], |_| true);
        let report = plan.ready_report(SurfaceReportContext {
            turn_id: TurnId::new(),
            model_round: 1,
            surface_revision: 1,
            estimated_input_tokens: 0,
            input_budget_tokens: 0,
        });
        assert_eq!(
            report.omitted[0].tool_name.len(),
            MAX_TOOL_SURFACE_REPORT_NAME_BYTES
        );

        let snapshot = plan.into_snapshot(1);
        assert_eq!(snapshot.omissions[0].tool_name, exact_name);
    }

    #[test]
    fn maximal_multibyte_report_stays_below_the_wire_cap() {
        let long_name = "🦀".repeat(300);
        let candidates = ToolSurfaceSnapshot {
            specs: (0..MAX_TOOL_SURFACE_REPORT_SELECTED)
                .map(|index| spec(&format!("{long_name}{index}"), 1))
                .collect(),
            omissions: (0..MAX_TOOL_SURFACE_REPORT_OMITTED)
                .map(|index| ToolSurfaceOmission {
                    tool_name: format!("{long_name}{index}"),
                    demand: ToolSurfaceDemand::PreferSurface,
                    origin: ToolSurfaceOrigin::CatalogLoadedOptional,
                    reason: ToolSurfaceOmissionReason::ProviderInputBudget,
                    approx_tokens: usize::MAX,
                })
                .collect(),
            ..Default::default()
        };
        let plan = RoundSurfacePlan::build(candidates, &[], |_| false);
        let blocked = (0..MAX_TOOL_SURFACE_REPORT_BLOCKED)
            .map(|index| ToolSurfaceBlock {
                tool_name: format!("{long_name}{index}"),
                demand: ToolSurfaceDemand::MustSurface,
                reason: ToolSurfaceBlockReason::ProviderInputBudget,
            })
            .collect();
        let report = plan.unsatisfiable_report(
            SurfaceReportContext {
                turn_id: TurnId::new(),
                model_round: usize::MAX,
                surface_revision: u64::MAX,
                estimated_input_tokens: usize::MAX,
                input_budget_tokens: usize::MAX,
            },
            ToolSurfaceBlockReason::ProviderInputBudget,
            blocked,
        );

        assert_eq!(report.selected.len(), MAX_TOOL_SURFACE_REPORT_SELECTED);
        assert_eq!(report.omitted.len(), MAX_TOOL_SURFACE_REPORT_OMITTED);
        assert_eq!(report.blocked.len(), MAX_TOOL_SURFACE_REPORT_BLOCKED);
        let wire_len = serde_json::to_vec(&report).unwrap().len();
        assert!(
            wire_len <= MAX_TOOL_SURFACE_REPORT_WIRE_BYTES,
            "the documented event wire bound must hold at all row/name maxima \
             (wire_len={wire_len}, bound={MAX_TOOL_SURFACE_REPORT_WIRE_BYTES})"
        );
    }

    #[test]
    fn selected_rows_distinguish_task_intent_from_catalog_loads() {
        // Two candidates with the same surface demand: one task-preferred,
        // one a legacy catalog-loaded optional. The report must say which
        // authority put each into consideration.
        let candidates = ToolSurfaceSnapshot {
            specs: vec![
                spec("task.pick", 100),
                spec("catalog.pick", 100),
                spec("core.mandatory", 100),
            ],
            ..Default::default()
        };
        let requirements = vec![requirement("task.pick", ToolSurfaceDemand::PreferSurface)];
        let plan =
            RoundSurfacePlan::build(candidates, &requirements, |name| name != "core.mandatory");
        let report = plan.ready_report(SurfaceReportContext {
            turn_id: TurnId::new(),
            model_round: 1,
            surface_revision: 1,
            estimated_input_tokens: 0,
            input_budget_tokens: 0,
        });
        let by_name = |name: &str| {
            report
                .selected
                .iter()
                .find(|row| row.tool_name == name)
                .unwrap_or_else(|| panic!("{name} must be selected"))
        };
        let task_row = by_name("task.pick");
        let catalog_row = by_name("catalog.pick");
        let core_row = by_name("core.mandatory");
        assert_eq!(task_row.demand, ToolSurfaceDemand::PreferSurface);
        assert_eq!(task_row.origin, ToolSurfaceOrigin::TaskRequirement);
        assert_eq!(catalog_row.demand, ToolSurfaceDemand::PreferSurface);
        assert_eq!(catalog_row.origin, ToolSurfaceOrigin::CatalogLoadedOptional);
        assert_eq!(core_row.demand, ToolSurfaceDemand::MustSurface);
        assert_eq!(core_row.origin, ToolSurfaceOrigin::DispatcherRequired);
    }

    #[test]
    fn omitted_rows_carry_their_authority_origin() {
        // Budget omission must keep provenance too: a task-preferred
        // candidate and a catalog-loaded candidate omitted for the same
        // schema-budget reason remain distinguishable.
        let candidates = ToolSurfaceSnapshot {
            specs: vec![spec("task.big", 40_000), spec("catalog.big", 40_000)],
            ..Default::default()
        };
        let requirements = vec![requirement("task.big", ToolSurfaceDemand::PreferSurface)];
        let plan = RoundSurfacePlan::build(candidates, &requirements, |_| true);
        let report = plan.ready_report(SurfaceReportContext {
            turn_id: TurnId::new(),
            model_round: 1,
            surface_revision: 1,
            estimated_input_tokens: 0,
            input_budget_tokens: 0,
        });
        let by_name = |name: &str| {
            report
                .omitted
                .iter()
                .find(|row| row.tool_name == name)
                .unwrap_or_else(|| panic!("{name} must be omitted"))
        };
        let task_row = by_name("task.big");
        let catalog_row = by_name("catalog.big");
        assert_eq!(task_row.demand, ToolSurfaceDemand::PreferSurface);
        assert_eq!(task_row.origin, ToolSurfaceOrigin::TaskRequirement);
        assert_eq!(task_row.reason, ToolSurfaceOmissionReason::SchemaBudget);
        assert_eq!(catalog_row.demand, ToolSurfaceDemand::PreferSurface);
        assert_eq!(catalog_row.origin, ToolSurfaceOrigin::CatalogLoadedOptional);
        assert_eq!(catalog_row.reason, ToolSurfaceOmissionReason::SchemaBudget);
    }

    #[test]
    fn keep_ready_omissions_name_their_authority() {
        let candidates = ToolSurfaceSnapshot {
            specs: vec![spec("ready.only", 10)],
            ..Default::default()
        };
        let requirements = vec![requirement("ready.only", ToolSurfaceDemand::KeepReady)];
        let plan = RoundSurfacePlan::build(candidates, &requirements, |_| true);
        let report = plan.ready_report(SurfaceReportContext {
            turn_id: TurnId::new(),
            model_round: 1,
            surface_revision: 1,
            estimated_input_tokens: 0,
            input_budget_tokens: 0,
        });
        let row = report
            .omitted
            .iter()
            .find(|row| row.tool_name == "ready.only")
            .expect("keep-ready must be omitted");
        assert_eq!(row.reason, ToolSurfaceOmissionReason::KeepReady);
        assert_eq!(row.origin, ToolSurfaceOrigin::TaskRequirement);
    }

    #[test]
    fn legacy_omission_rows_default_to_unknown_origin() {
        // Old journal events lack provenance; deserializing them must yield
        // `Unknown`, never a fabricated authority claim.
        let json = serde_json::json!({
            "tool_name": "legacy.tool",
            "demand": "prefer_surface",
            "reason": "schema_budget",
            "approx_tokens": 100
        });
        let row: ToolSurfaceOmission = serde_json::from_value(json).unwrap();
        assert_eq!(row.origin, ToolSurfaceOrigin::Unknown);
    }

    #[test]
    fn recovery_mark_relabels_only_the_exact_tool() {
        let candidates = ToolSurfaceSnapshot {
            specs: vec![
                spec("fs.mkdir", 100),
                spec("task.pick", 100),
                spec("catalog.pick", 100),
                spec("core.mandatory", 100),
            ],
            ..Default::default()
        };
        let requirements = vec![
            requirement("fs.mkdir", ToolSurfaceDemand::PreferSurface),
            requirement("task.pick", ToolSurfaceDemand::PreferSurface),
        ];
        let mut plan =
            RoundSurfacePlan::build(candidates, &requirements, |name| name != "core.mandatory");
        plan.mark_recovery_tools(&std::collections::HashSet::from(["fs.mkdir".to_string()]));

        assert_eq!(
            plan.origins.get("fs.mkdir"),
            Some(&ToolSurfaceOrigin::RecoverySurface)
        );
        assert_eq!(
            plan.origins.get("task.pick"),
            Some(&ToolSurfaceOrigin::TaskRequirement)
        );
        assert_eq!(
            plan.origins.get("catalog.pick"),
            Some(&ToolSurfaceOrigin::CatalogLoadedOptional)
        );
        assert_eq!(
            plan.origins.get("core.mandatory"),
            Some(&ToolSurfaceOrigin::DispatcherRequired)
        );

        // The report row answers "why" truthfully: provenance is
        // runtime-derived recovery, not a task pin or a catalog load.
        let report = plan.ready_report(SurfaceReportContext {
            turn_id: TurnId::new(),
            model_round: 1,
            surface_revision: 1,
            estimated_input_tokens: 0,
            input_budget_tokens: 0,
        });
        let mkdir_row = report
            .selected
            .iter()
            .find(|row| row.tool_name == "fs.mkdir")
            .expect("fs.mkdir stays selected after relabel");
        assert_eq!(mkdir_row.origin, ToolSurfaceOrigin::RecoverySurface);
        assert_eq!(mkdir_row.demand, ToolSurfaceDemand::PreferSurface);
    }

    #[test]
    fn recovery_mark_never_touches_absent_or_unrelated_tools() {
        let candidates = ToolSurfaceSnapshot {
            specs: vec![spec("fs.read", 100), spec("fs.write", 100)],
            ..Default::default()
        };
        let mut plan = RoundSurfacePlan::build(candidates, &[], |_| true);
        plan.mark_recovery_tools(&std::collections::HashSet::from(["fs.mkdir".to_string()]));

        // `fs.mkdir` is not in this plan at all; marking an absent tool must
        // not fabricate an origin entry. `fs.write` here is a plain catalog
        // load and must not be relabeled by a recovery claim either.
        assert_eq!(
            plan.origins.get("fs.mkdir"),
            None,
            "marking an absent tool must not fabricate an origin entry"
        );
        assert_eq!(
            plan.origins.get("fs.write"),
            Some(&ToolSurfaceOrigin::CatalogLoadedOptional)
        );
        assert_eq!(
            plan.origins.get("fs.read"),
            Some(&ToolSurfaceOrigin::CatalogLoadedOptional)
        );
    }

    /// A tool whose schema uses an unsupported JSON-schema keyword fails
    /// capability admission: it is not presented on the round surface and
    /// the rejection is recorded, so the model can neither see nor call it.
    #[test]
    fn unsupported_schema_keywords_exclude_the_tool_from_the_surface() {
        let mut broken = spec("plugin.broken", 10);
        broken.input_schema = json!({
            "type": "object",
            "properties": {"x": {"anyOf": [{"type": "string"}]}}
        });
        let snapshot = RoundSurfacePlan::build(
            ToolSurfaceSnapshot {
                specs: vec![spec("fs.read", 10), broken],
                ..Default::default()
            },
            &[],
            |_| true,
        )
        .into_snapshot(7);
        let names: Vec<&str> = snapshot
            .specs
            .iter()
            .map(|spec| spec.name.as_str())
            .collect();
        assert!(
            !names.contains(&"plugin.broken"),
            "a schema-rejected tool must not be surfaced: {names:?}"
        );
        assert!(names.contains(&"fs.read"));
        assert_eq!(snapshot.surface_revision, 7);
        assert!(
            snapshot
                .schema_rejected
                .iter()
                .any(|row| row.contains("plugin.broken")),
            "the rejection must be recorded: {:?}",
            snapshot.schema_rejected
        );
        assert!(!snapshot.schema_profiles.contains_key("plugin.broken"));
        assert!(snapshot.schema_profiles.contains_key("fs.read"));
    }

    fn broken_spec(name: &str) -> ToolSpec {
        let mut spec = spec(name, 10);
        spec.input_schema = json!({
            "type": "object",
            "properties": {"x": {"anyOf": [{"type": "string"}]}}
        });
        spec
    }

    /// The pre-assembly compile step feeds every downstream consumer: the
    /// plan specs, the Ready report and the execution snapshot all stop
    /// listing the rejected tool, and a MustSurface requirement it carried
    /// comes back as an explicit block instead of a silent drop.
    #[test]
    fn compile_schema_profiles_blocks_must_surface_and_filters_the_plan() {
        let candidates = ToolSurfaceSnapshot {
            specs: vec![spec("fs.read", 10), broken_spec("plugin.broken")],
            ..Default::default()
        };
        let requirements = vec![requirement("plugin.broken", ToolSurfaceDemand::MustSurface)];
        let mut plan = RoundSurfacePlan::build(candidates, &requirements, |name| name != "fs.read");

        let blocked = plan.compile_schema_profiles();
        assert_eq!(blocked.len(), 1, "a rejected MustSurface tool must block");
        assert_eq!(blocked[0].tool_name, "plugin.broken");
        assert_eq!(blocked[0].demand, ToolSurfaceDemand::MustSurface);

        let names: Vec<&str> = plan.specs().iter().map(|spec| spec.name.as_str()).collect();
        assert_eq!(names, ["fs.read"]);
        assert!(plan.omissions.iter().any(|row| {
            row.tool_name == "plugin.broken"
                && row.reason == ToolSurfaceOmissionReason::Unavailable
                && row.demand == ToolSurfaceDemand::MustSurface
        }));

        // The snapshot reuses the compiled profiles instead of recompiling.
        let snapshot = plan.into_snapshot(3);
        let snapshot_names: Vec<&str> = snapshot
            .specs
            .iter()
            .map(|spec| spec.name.as_str())
            .collect();
        assert_eq!(snapshot_names, ["fs.read"]);
        assert_eq!(snapshot.schema_profiles.len(), 1);
        assert!(snapshot.schema_profiles.contains_key("fs.read"));
        assert!(
            snapshot
                .schema_rejected
                .iter()
                .any(|row| row.contains("plugin.broken"))
        );
    }

    /// An optional tool with a rejected schema is filtered before the Ready
    /// report: the report's selected set equals the compiled final surface
    /// and the rejection is an explicit omission row, not a disappearance.
    #[test]
    fn optional_schema_rejection_stays_out_of_the_ready_report() {
        let candidates = ToolSurfaceSnapshot {
            specs: vec![spec("fs.read", 10), broken_spec("plugin.broken")],
            ..Default::default()
        };
        let mut plan = RoundSurfacePlan::build(candidates, &[], |name| name != "fs.read");

        assert!(
            plan.compile_schema_profiles().is_empty(),
            "an optional rejection must not block the round"
        );
        let names: Vec<&str> = plan.specs().iter().map(|spec| spec.name.as_str()).collect();
        assert_eq!(names, ["fs.read"]);

        let report = plan.ready_report(SurfaceReportContext {
            turn_id: TurnId::new(),
            model_round: 1,
            surface_revision: 1,
            estimated_input_tokens: 0,
            input_budget_tokens: 0,
        });
        assert_eq!(report.status, ToolSurfacePlanStatus::Ready);
        let selected: Vec<&str> = report
            .selected
            .iter()
            .map(|row| row.tool_name.as_str())
            .collect();
        assert_eq!(
            selected, names,
            "the Ready report must describe the same final set as the request"
        );
        assert!(report.omitted.iter().any(|row| {
            row.tool_name == "plugin.broken" && row.reason == ToolSurfaceOmissionReason::Unavailable
        }));
    }

    /// Provider-budget omission after compilation must not leave a stale
    /// profile in the snapshot: the snapshot's profiles match its specs
    /// exactly, so names(ModelRequest.tools) == names(snapshot.specs)
    /// survives the degradation path too.
    #[test]
    fn budget_omission_after_compilation_drops_the_stale_profile() {
        let candidates = ToolSurfaceSnapshot {
            specs: vec![spec("core.read", 10), spec("optional.large", 10)],
            ..Default::default()
        };
        let mut plan = RoundSurfacePlan::build(candidates, &[], |name| name != "core.read");
        assert!(plan.compile_schema_profiles().is_empty());
        assert!(plan.omit_largest_for_provider_budget().is_some());

        let snapshot = plan.into_snapshot(2);
        let snapshot_names: Vec<&str> = snapshot
            .specs
            .iter()
            .map(|spec| spec.name.as_str())
            .collect();
        assert_eq!(snapshot_names, ["core.read"]);
        assert_eq!(
            snapshot.schema_profiles.len(),
            snapshot.specs.len(),
            "profiles must match the surviving specs exactly"
        );
    }
    #[test]
    fn text_only_finalization_modes_are_explicit_and_distinct() {
        let build = |requirements: &[ToolSurfaceRequirement]| {
            let candidates = ToolSurfaceSnapshot {
                specs: vec![spec("required.must", 10)],
                generation: 7,
                source_revisions: ToolSurfaceSourceRevisions {
                    builtin_catalog_generation: 7,
                    ..Default::default()
                },
                ..Default::default()
            };
            RoundSurfacePlan::build(candidates, requirements, |_| true)
        };
        let requirements = vec![requirement("required.must", ToolSurfaceDemand::MustSurface)];

        let ordinary = build(&requirements);
        assert_eq!(
            ordinary.text_only_finalization(),
            None,
            "a built plan is an ordinary execution round"
        );
        assert_eq!(ordinary.specs().len(), 1);

        let mut budget = build(&requirements);
        budget.force_budget_finalization();
        assert_eq!(
            budget.text_only_finalization(),
            Some(TextOnlyFinalizationReason::DecisionBudgetExhausted)
        );
        assert!(
            budget.specs().is_empty(),
            "a text-only round must not send any tool schema"
        );
        assert_eq!(budget.mandatory_schema_tokens(), 0);
        assert!(
            budget
                .omissions
                .iter()
                .any(|row| { row.reason == ToolSurfaceOmissionReason::DecisionBudgetFinalization })
        );

        let mut exhausted = build(&requirements);
        exhausted.force_authority_finalization();
        assert_eq!(
            exhausted.text_only_finalization(),
            Some(TextOnlyFinalizationReason::AuthorityGrantExhausted)
        );
        assert!(exhausted.specs().is_empty());
        assert!(exhausted.omissions.iter().any(|row| {
            row.reason == ToolSurfaceOmissionReason::AuthorityExhaustedFinalization
        }));

        let mut repair = build(&requirements);
        repair.force_completion_finalization();
        assert_eq!(
            repair.text_only_finalization(),
            Some(TextOnlyFinalizationReason::CompletionRepairTerminal)
        );
        assert_ne!(
            budget.text_only_finalization(),
            repair.text_only_finalization(),
            "completion-repair terminal and budget finalization stay semantically separate"
        );
    }
}
