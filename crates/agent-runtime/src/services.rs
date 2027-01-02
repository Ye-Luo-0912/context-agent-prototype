//! The composition seam: the concrete implementations one run
//! needs, resolved from the module host's typed registry or built directly
//! in tests. A composition root constructs one `RuntimeServices` and hands
//! it to the runtime; the runtime uses it for *all* scheduling — context
//! maintenance and focus transactions, model calls, tool lifecycle and
//! surface scheduling, config access — while the CorePort it derives from
//! the services stays authority-only (events, approval, effects, output, and
//! the tool-execution wiring that combines them). The concrete Core stays
//! private to `agent-core`; it never constructs or schedules Runtime services.

use std::{path::Path, sync::Arc};

/// Display policy for rejected, never-dispatched note text in model history.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RejectedNoteHistory {
    #[default]
    Full,
    Deduplicate,
    Changes,
}

/// Operator-selected review of a verified, single-document handoff.
/// Solo retains the same earlier readback without spending a review decision.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DecisionReview {
    #[default]
    Off,
    Solo,
    Shared,
    Blind,
    /// Only a request on the actual write can spend the review slot.
    Choice,
}

use agent_contracts::{
    AgentError, AgentResult, ApprovalGate, ContextEngine, ContextIngress, ContextItemId,
    ContextItemSummary, ContextMaintenanceReport, ContextMaintenanceTrigger,
    ContextStateTransition, EffectReconciler, EventJournal, FocusState, FsRereadClass,
    ModelCapabilities, ModelTransport, PromptLayout, ScopeId, ScopeKind, StorageGcReport,
    StoreReconcileReport, TaskId, ToolCall, ToolCatalogEntry, ToolDispatcher,
    ToolExecutionAttribution, ToolLeaseReconcileReport, ToolSpec, ToolSurfaceSnapshot,
    VerificationCoverageDeclaration, VerificationProbe,
};
use agent_core::{CoreAuthorityConfig, CorePort, build_core_port, try_build_core_port};
use agent_workspace::Workspace;

use crate::host::ServiceRegistry;

/// Host policy for reversible working-set pressure passes in a long turn.
/// This does not advance semantic age, delete storage or grant effects.
#[derive(Debug, Clone, Copy)]
pub struct ContextPressurePolicy {
    pub resident_item_limit: usize,
    pub resident_byte_limit: u64,
    pub min_model_round_interval: usize,
    pub max_passes_per_turn: usize,
}

impl Default for ContextPressurePolicy {
    fn default() -> Self {
        Self {
            resident_item_limit: 512,
            resident_byte_limit: 2 * 1024 * 1024,
            min_model_round_interval: 32,
            max_passes_per_turn: 8,
        }
    }
}

/// The concrete implementations one run needs, plus the CorePort derived from
/// them. Scheduling — context maintenance, model calls, tool lifecycle —
/// lives here in the runtime; CorePort is the authority seam
/// (`services.core_port()`) the actor consults for events, approval, effects,
/// output and tool-execution wiring.
/// The fields are grouped in construction order: the product configuration
/// (services, durable plumbing and product behavior switches) first, then
/// the frozen experiment-projection switches. The two groups are also the
/// two constructor bundles ([`ProductServicesConfig`] and
/// [`ExperimentProjection`]); `new` and `try_new` converge on
/// [`RuntimeServices::from_parts`] so there is exactly one initialization
/// path for both.
pub struct RuntimeServices {
    // --- product configuration ---
    core: Arc<dyn CorePort>,
    kernel_config: CoreAuthorityConfig,
    context: Arc<dyn ContextEngine>,
    model: Arc<dyn ModelTransport>,
    tools: Arc<dyn ToolDispatcher>,
    /// EXEC-8 (R2-09): the durable event journal, retained for bounded
    /// read-back (cold completion lookups). `None` = this composition has
    /// no journal and lookups answer beyond-window honestly.
    event_journal: Option<Arc<dyn EventJournal>>,
    /// Immutable, bounded construction-time projection of the concrete
    /// host's coverage table. Completion reads this narrow contract rather
    /// than reaching into a tool implementation, and re-composition takes a
    /// fresh snapshot so persisted receipts cannot follow an upgraded table.
    verification_coverage_declarations: Arc<[VerificationCoverageDeclaration]>,
    verification_recipe_probes: Option<Arc<[VerificationProbe]>>,
    evidence_review: bool,
    research: Option<(crate::research::ResearchConfig, Arc<Workspace>)>,
    /// Optional artifact destination (the run's workspace). When set, the
    /// actor persists each final assistant response in full before the
    /// bounded ContextItem is built, so the raw output survives ContextItem
    /// truncation (raw-evidence retention). `None` skips the persistence
    /// (tests and bare compositions).
    artifact_workspace: Option<Arc<Workspace>>,
    state_file_publisher: Option<crate::autonomous_budget_store::Publisher>,
    resource_version_oracle: Option<Arc<dyn agent_contracts::ResourceVersionOracle>>,
    /// Shared project memory follows the host's task workspace binding.
    /// A separately configured artifact broker cannot select another project.
    project_memory_workspace: Option<Arc<Workspace>>,
    /// Host workspace for source revalidation and optional isolated-task binding.
    task_workspace: Option<Arc<Workspace>>,
    pub(crate) workspace_watch: Option<crate::workspace_changes::Watch>,
    task_runtime_lease: Option<Arc<agent_workspace::TaskRuntimeLease>>,
    context_pressure_policy: Option<ContextPressurePolicy>,
    system_policy_pin: Option<agent_contracts::ContentDigest>,
    /// Key-free serving identity from the composition root, persisted into
    /// every checkpoint's run metadata. Absent when the composition did
    /// not provide one.
    provider_profile_digest: Option<String>,
    /// N04: the composition root's stable cache-routing namespace. When
    /// present, the actor stamps every main-lane model request with the
    /// derived per-task key; `None` keeps requests keyless (unknown-
    /// capability endpoints and bare compositions keep the historical
    /// payload).
    cache_routing: Option<agent_contracts::PromptCacheRouting>,
    /// Read-only handle onto the host capability registry, injected at
    /// spawn so the actor's safe-point checkpoints capture the full plane
    /// set. The actor snapshots it; it never mutates through this handle.
    capability_registry: Option<Arc<crate::capability::CapabilityRegistry>>,
    /// Optional host-side exact verifier for the completion-gate
    /// proof-refresh transaction. `None` keeps ordinary refusals.
    proof_verifier: Option<Arc<dyn crate::verification::ProofVerifier>>,
    /// Legacy composition preference, retained for source compatibility.
    /// Proof refresh now always runs outside the actor so cancellation and
    /// status remain responsive, regardless of this configured value.
    defer_proof_refresh: bool,
    /// Product opt-in: compile the shadow Context Frame manifest and emit
    /// it as `ContextFrameShadow` diagnostics. Never changes model input.
    shadow_context_frame: bool,
    /// Product surface choice: message placement only; Context selection
    /// and focus policy are unchanged.
    prompt_layout: PromptLayout,
    pub(crate) compact_background_reads: bool,
    pub(crate) handoff_reserve: bool,
    pub(crate) independent_handoff: bool,
    pub(crate) handoff_choice: bool,
    pub(crate) decision_basis: bool,
    pub(crate) decision_review: DecisionReview,
    pub(crate) delivery_receipts: bool,
    pub(crate) verified_file_context: bool,
    pub(crate) decision_checks: bool,
    pub(crate) goal_outcomes: bool,
    pub(crate) project_basis: bool,
    pub(crate) direction_history: bool,
    pub(crate) committed_reply_history: bool,
    pub(crate) context_blocks: bool,
    pub(crate) context_choices: bool,
    pub(crate) dense_input: bool,
    pub(crate) natural_focus: bool,
    pub(crate) read_view: bool,
    read_together: bool,
    read_balance: bool,
    pub(crate) hold_reads: bool,
    pub(crate) batch_gaps: bool,
    pub(crate) answer_review: bool,
    pub(crate) independent_recalculation: bool,
    pub(crate) peer_review: bool,
    pub(crate) resolve_fields: bool,
    pub(crate) derive_fields: bool,
    pub(crate) grounded_fields: bool,
    pub(crate) link_fields: bool,
    pub(crate) challenge_fields: bool,
    pub(crate) reconcile_fields: bool,
    pub(crate) follow_fields: bool,
    rule_candidates: bool,
    verification_notes: bool,
    pub(crate) delayed_notes: bool,
    pub(crate) reassess_notes: bool,
    decision_notes: bool,
    investigation_lessons: bool,
    inquiry: bool,
    learning: bool,
    transfer: bool,
    adaptive: bool,
    deliberate: bool,
    effort_guidance: agent_contracts::EffortGuidance,
    search_continuity: agent_contracts::SearchContinuity,
    learning_review: bool,
    pub(crate) investigation_views: bool,
    view_evidence: bool,
    question_context: bool,
    pub(crate) hypothesis_context: bool,
    pub(crate) prior_reply_mode: Option<agent_contracts::PriorReplyMode>,
    pub(crate) pair_workspace_reply: bool,
    pub(crate) delivery_state: bool,
    pub(crate) search_scope: bool,
    pub(crate) rejected_note_history: RejectedNoteHistory,
    pub(crate) file_review: bool,
    pub(crate) counterexample_review: bool,
    pub(crate) project_recall: bool,
    /// Offer one bounded, optional memory-maintenance opportunity after a
    /// verified source-backed correction. This exposes task.notes and the
    /// separately authorized project.memory tool, but never creates or
    /// publishes a memory entry by itself.
    pub(crate) memory_autonomy: bool,
    pub(crate) reply_source_refresh: bool,
    pub(crate) reply_search_refresh: bool,
    pub(crate) compact_receipts: bool,
    /// Product gate (default off, promotion-gated): when false the gate
    /// never runs the proof-refresh transaction even with a verifier
    /// injected.
    project_proof_refresh: bool,
    // --- frozen experiment projection (ablation switches; never deleted) ---
    /// Ablation: when false, PromptAssembler omits TaskProgress. Default true.
    project_task_progress: bool,
    /// Ablation: when true, a settled-candidate fact is projected into the
    /// otherwise unchanged TaskProgress view. Kept separate from
    /// `project_task_progress` so paired evaluation arms do not remove the
    /// runtime's progress memory as a confound.
    project_settlement: bool,
    /// Expensive causal-evaluation diagnostics. When enabled, both
    /// settlement arms pack against the treatment-sized envelope and the
    /// runtime emits a same-state counterfactual digest in request metadata.
    /// Product runs keep this false: an off candidate must not pay for or
    /// execute experiment-only packing, cloning, assembly, or hashing.
    settlement_projection_diagnostics: bool,
    /// Completion-opportunity advisory: when false (the default), the
    /// runtime never derives completion-opportunity facts, never leases
    /// `task.complete` from derived readiness and emits no opportunity
    /// events.
    project_completion_opportunity: bool,
    /// Directory-tool admission candidate: when false (the default), a
    /// typed missing-parent refusal never changes the model surface, so
    /// `fs.mkdir` stays catalog-cold exactly as the baseline. When true,
    /// the trusted recovery source surfaces the exact host-owned tool for
    /// one decision. Promotion requires the isolation paired live gate.
    recovery_surface: bool,
}

/// The product-configuration half of a [`RuntimeServices`] construction:
/// the durable plumbing a composition root resolves plus the
/// product-visible behavior switches. Grouping these apart from
/// [`ExperimentProjection`] states in one place which switches a product
/// entry point sets; the defaults here are the product baseline every
/// constructor starts from.
struct ProductServicesConfig {
    event_journal: Option<Arc<dyn EventJournal>>,
    verification_coverage_declarations: Arc<[VerificationCoverageDeclaration]>,
    artifact_workspace: Option<Arc<Workspace>>,
    provider_profile_digest: Option<String>,
    cache_routing: Option<agent_contracts::PromptCacheRouting>,
    capability_registry: Option<Arc<crate::capability::CapabilityRegistry>>,
    proof_verifier: Option<Arc<dyn crate::verification::ProofVerifier>>,
    defer_proof_refresh: bool,
    shadow_context_frame: bool,
    prompt_layout: PromptLayout,
    project_proof_refresh: bool,
}

impl Default for ProductServicesConfig {
    fn default() -> Self {
        Self {
            event_journal: None,
            verification_coverage_declarations: Arc::from([]),
            artifact_workspace: None,
            provider_profile_digest: None,
            cache_routing: None,
            capability_registry: None,
            proof_verifier: None,
            defer_proof_refresh: false,
            shadow_context_frame: false,
            prompt_layout: PromptLayout::CurrentStateLast,
            project_proof_refresh: false,
        }
    }
}

/// The frozen experiment-projection switches of a [`RuntimeServices`]
/// construction. These are ablation/projection bools with paired-evaluation
/// semantics; they are grouped (not removed) so a product baseline and an
/// experiment arm differ by exactly one explicit switch. The baseline is
/// the product configuration: TaskProgress on, every projection off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExperimentProjection {
    project_task_progress: bool,
    project_settlement: bool,
    settlement_projection_diagnostics: bool,
    project_completion_opportunity: bool,
    recovery_surface: bool,
}

impl Default for ExperimentProjection {
    fn default() -> Self {
        Self::baseline()
    }
}

impl ExperimentProjection {
    /// The frozen product baseline every composition starts from.
    const fn baseline() -> Self {
        Self {
            project_task_progress: true,
            project_settlement: false,
            settlement_projection_diagnostics: false,
            project_completion_opportunity: false,
            recovery_surface: false,
        }
    }
}

fn snapshot_verification_coverage_declarations(
    tools: &dyn ToolDispatcher,
) -> Arc<[VerificationCoverageDeclaration]> {
    let declarations = tools.verification_coverage_declarations();
    let canonical = declarations.len() <= agent_contracts::MAX_VERIFICATION_COVERAGE_DECLARATIONS
        && declarations
            .iter()
            .all(VerificationCoverageDeclaration::is_valid)
        && declarations
            .windows(2)
            .all(|pair| pair[0].domain_id < pair[1].domain_id);
    if canonical {
        declarations.into()
    } else {
        // A partially usable host table is more dangerous than no table:
        // keep the run operational but make every evidence closure fail.
        Arc::from([])
    }
}

/// A post-completion context plane that is live but not yet authorized by
/// the terminal runtime checkpoint. RuntimeActor either consumes its report
/// after that durable freeze or restores `before`; no other component can
/// commit the cross-plane transaction.
pub(crate) struct PreparedTaskCompletion {
    before: serde_json::Value,
    pub(crate) report: ContextMaintenanceReport,
}

impl RuntimeServices {
    /// The single initialization path [`Self::new`] and [`Self::try_new`]
    /// converge on: the two constructors differ only in how the Core port
    /// is built (plain vs recoverable authority); everything else — product
    /// configuration and frozen experiment projection — is assembled here
    /// exactly once, so the two paths cannot drift apart.
    fn from_parts(
        core: Arc<dyn CorePort>,
        kernel_config: CoreAuthorityConfig,
        context: Arc<dyn ContextEngine>,
        model: Arc<dyn ModelTransport>,
        tools: Arc<dyn ToolDispatcher>,
        product: ProductServicesConfig,
        experiments: ExperimentProjection,
    ) -> Self {
        let ProductServicesConfig {
            event_journal,
            verification_coverage_declarations,
            artifact_workspace,
            provider_profile_digest,
            cache_routing,
            capability_registry,
            proof_verifier,
            defer_proof_refresh,
            shadow_context_frame,
            prompt_layout,
            project_proof_refresh,
        } = product;
        let ExperimentProjection {
            project_task_progress,
            project_settlement,
            settlement_projection_diagnostics,
            project_completion_opportunity,
            recovery_surface,
        } = experiments;
        let verification_recipe_probes =
            tools
                .verification_recipe_probes()
                .map(|mut probes| -> Arc<[VerificationProbe]> {
                    probes.sort_unstable_by(|left, right| left.recipe_id.cmp(&right.recipe_id));
                    if probes.len() <= agent_contracts::MAX_VERIFICATION_RECIPES
                        && probes.iter().all(VerificationProbe::is_valid)
                        && probes
                            .windows(2)
                            .all(|pair| pair[0].recipe_id != pair[1].recipe_id)
                    {
                        Arc::from(probes)
                    } else {
                        Arc::from([])
                    }
                });
        Self {
            core,
            kernel_config,
            context,
            model,
            tools,
            event_journal,
            verification_coverage_declarations,
            verification_recipe_probes,
            evidence_review: false,
            research: None,
            artifact_workspace,
            state_file_publisher: None,
            resource_version_oracle: None,
            project_memory_workspace: None,
            task_workspace: None,
            workspace_watch: None,
            task_runtime_lease: None,
            context_pressure_policy: None,
            system_policy_pin: None,
            compact_background_reads: false,
            handoff_reserve: false,
            independent_handoff: false,
            handoff_choice: false,
            decision_basis: false,
            decision_review: DecisionReview::Off,
            delivery_receipts: false,
            verified_file_context: false,
            decision_checks: false,
            goal_outcomes: false,
            project_basis: false,
            direction_history: false,
            committed_reply_history: false,
            context_blocks: false,
            context_choices: false,
            dense_input: false,
            natural_focus: false,
            read_view: false,
            read_together: false,
            read_balance: false,
            hold_reads: false,
            batch_gaps: false,
            answer_review: false,
            independent_recalculation: false,
            peer_review: false,
            resolve_fields: false,
            derive_fields: false,
            grounded_fields: false,
            link_fields: false,
            challenge_fields: false,
            reconcile_fields: false,
            follow_fields: false,
            rule_candidates: false,
            verification_notes: false,
            delayed_notes: false,
            reassess_notes: false,
            decision_notes: false,
            investigation_lessons: false,
            inquiry: false,
            learning: false,
            transfer: false,
            adaptive: false,
            deliberate: false,
            effort_guidance: agent_contracts::EffortGuidance::Off,
            search_continuity: agent_contracts::SearchContinuity::Off,
            learning_review: false,
            investigation_views: false,
            view_evidence: false,
            question_context: false,
            hypothesis_context: false,
            prior_reply_mode: None,
            pair_workspace_reply: false,
            delivery_state: false,
            search_scope: false,
            rejected_note_history: RejectedNoteHistory::Full,
            file_review: false,
            counterexample_review: false,
            project_recall: false,
            memory_autonomy: false,
            reply_source_refresh: false,
            reply_search_refresh: false,
            compact_receipts: false,
            provider_profile_digest,
            cache_routing,
            capability_registry,
            proof_verifier,
            defer_proof_refresh,
            shadow_context_frame,
            prompt_layout,
            project_proof_refresh,
            project_task_progress,
            project_settlement,
            settlement_projection_diagnostics,
            project_completion_opportunity,
            recovery_surface,
        }
    }

    /// Live registry handle for the capture-side generation handshake.
    pub(crate) fn capability_registry(
        &self,
    ) -> Option<&Arc<crate::capability::CapabilityRegistry>> {
        self.capability_registry.as_ref()
    }

    /// Spawn-time injection probe and setter (crate-private).
    pub(crate) fn capability_snapshot_for_spawn(
        &self,
    ) -> Option<&Arc<crate::capability::CapabilityRegistry>> {
        self.capability_registry.as_ref()
    }

    pub(crate) fn set_capability_registry(
        &mut self,
        registry: Arc<crate::capability::CapabilityRegistry>,
    ) {
        self.capability_registry = Some(registry);
    }
}

/// Trusted, construction-time recovery dependencies for Core authority.
/// Grouping these prevents the normal scheduling service constructor from
/// growing one parameter per recovery adapter.
pub struct AuthorityRecoveryServices {
    operation_journal: Arc<dyn agent_contracts::OperationJournal>,
    effect_reconciler: Option<Arc<dyn EffectReconciler>>,
}

impl AuthorityRecoveryServices {
    pub fn new(
        operation_journal: Arc<dyn agent_contracts::OperationJournal>,
        effect_reconciler: Option<Arc<dyn EffectReconciler>>,
    ) -> Self {
        Self {
            operation_journal,
            effect_reconciler,
        }
    }
}

impl RuntimeServices {
    /// Build services directly (tests, standalone composition roots). The
    /// CorePort is derived once here, so the actor and handle share one
    /// authority instance (same run id, sequence and
    /// event channel). The model transport is a *scheduling* service: the
    /// Core authority does not call the provider, so it is not part of
    /// Core's inputs.
    pub fn new(
        kernel_config: CoreAuthorityConfig,
        context: Arc<dyn ContextEngine>,
        model: Arc<dyn ModelTransport>,
        tools: Arc<dyn ToolDispatcher>,
        approval: Arc<dyn ApprovalGate>,
        journal: Option<Arc<dyn EventJournal>>,
    ) -> Self {
        let verification_coverage_declarations =
            snapshot_verification_coverage_declarations(tools.as_ref());
        let core = build_core_port(
            kernel_config.clone(),
            context.clone(),
            tools.clone(),
            approval,
            journal.clone(),
        );
        Self::from_parts(
            core,
            kernel_config,
            context,
            model,
            tools,
            ProductServicesConfig {
                event_journal: journal,
                verification_coverage_declarations,
                ..ProductServicesConfig::default()
            },
            ExperimentProjection::default(),
        )
    }

    /// Fallible construction for a Core configured with recoverable
    /// operation authority. Journal recovery and the startup epoch fence
    /// complete before the services become visible to Runtime.
    pub fn try_new(
        kernel_config: CoreAuthorityConfig,
        context: Arc<dyn ContextEngine>,
        model: Arc<dyn ModelTransport>,
        tools: Arc<dyn ToolDispatcher>,
        approval: Arc<dyn ApprovalGate>,
        journal: Option<Arc<dyn EventJournal>>,
        authority_recovery: AuthorityRecoveryServices,
    ) -> AgentResult<Self> {
        let verification_coverage_declarations =
            snapshot_verification_coverage_declarations(tools.as_ref());
        let core = try_build_core_port(
            kernel_config.clone(),
            context.clone(),
            tools.clone(),
            approval,
            journal.clone(),
            Some(authority_recovery.operation_journal),
            authority_recovery.effect_reconciler,
        )?;
        Ok(Self::from_parts(
            core,
            kernel_config,
            context,
            model,
            tools,
            ProductServicesConfig {
                event_journal: journal,
                verification_coverage_declarations,
                ..ProductServicesConfig::default()
            },
            ExperimentProjection::default(),
        ))
    }

    /// Resolve every service from the module host's typed registry. The
    /// kernel configuration stays with the composition root (the broker,
    /// shadow gate and lease TTL are root decisions, not registry
    /// services).
    pub fn from_registry(
        registry: &ServiceRegistry,
        kernel_config: CoreAuthorityConfig,
    ) -> AgentResult<Self> {
        let mut services = Self::new(
            kernel_config,
            registry.context_service()?,
            registry.model_provider()?,
            registry.tool_provider()?,
            registry.approval_policy()?,
            registry.event_store()?,
        );
        // Raw-evidence retention destination: the run's artifact store,
        // when the composition root wired one.
        services.artifact_workspace = registry.artifact_store()?;
        Ok(services)
    }

    /// Resolve services while installing a recoverable Core authority WAL.
    /// Recovery and the startup epoch fence must complete before Runtime is
    /// exposed, so this path is explicitly fallible.
    pub fn from_registry_with_operation_journal(
        registry: &ServiceRegistry,
        kernel_config: CoreAuthorityConfig,
        authority_recovery: AuthorityRecoveryServices,
    ) -> AgentResult<Self> {
        let mut services = Self::try_new(
            kernel_config,
            registry.context_service()?,
            registry.model_provider()?,
            registry.tool_provider()?,
            registry.approval_policy()?,
            registry.event_store()?,
            authority_recovery,
        )?;
        services.artifact_workspace = registry.artifact_store()?;
        Ok(services)
    }

    /// Attach the workspace used for exact assistant-response artifacts.
    ///
    /// This consuming builder is intended for trusted, direct composition
    /// roots that do not use [`Self::from_registry`]. Runtime consumers do
    /// not receive the workspace handle back; only the actor's bounded
    /// artifact-write path may access it.
    pub fn with_artifact_workspace(mut self, workspace: Arc<Workspace>) -> Self {
        self.artifact_workspace = Some(workspace);
        self
    }

    /// Trusted host injection of the hash-only resource version seam. This
    /// does not grant access or provide file bodies; Core owns execution.
    /// Compositions without an override keep using the artifact workspace.
    pub fn with_resource_version_oracle(
        mut self,
        oracle: Arc<dyn agent_contracts::ResourceVersionOracle>,
    ) -> Self {
        self.resource_version_oracle = Some(oracle);
        self
    }

    pub(crate) fn resource_version_oracle(
        &self,
    ) -> Option<&dyn agent_contracts::ResourceVersionOracle> {
        self.resource_version_oracle.as_deref().or_else(|| {
            self.artifact_workspace()
                .map(|workspace| workspace as &dyn agent_contracts::ResourceVersionOracle)
        })
    }

    /// Host-only activation of an allocated workspace. Exclusive lease and
    /// immutable binding precede serving; no restored record grants ownership.
    pub fn with_task_workspace(mut self, workspace: Arc<Workspace>) -> AgentResult<Self> {
        let lease = workspace.claim_task_runtime()?;
        self = self.with_claimed_task_workspace(workspace, lease)?;
        Ok(self)
    }

    /// Composition claims this before any child reconciliation. The lease
    /// remains owned by the services through Actor/host ordered shutdown.
    pub fn with_claimed_task_workspace(
        mut self,
        workspace: Arc<Workspace>,
        lease: Option<agent_workspace::TaskRuntimeLease>,
    ) -> AgentResult<Self> {
        if self.task_workspace_binding().is_some_and(|current| {
            workspace
                .task_binding()
                .is_none_or(|next| current.fingerprint() != next.fingerprint())
        }) {
            return Err(AgentError::InvalidRequest(
                "cannot replace or downgrade an isolated runtime workspace binding".into(),
            ));
        }
        if workspace.task_binding().is_some() != lease.is_some() {
            return Err(AgentError::InvalidRequest(
                "isolated workspace requires its live runtime lease".into(),
            ));
        }
        if let Some(binding) = workspace.task_binding()
            && self.tools.workspace_scope_identity().as_deref()
                != Some(binding.fingerprint().as_str())
        {
            return Err(AgentError::InvalidRequest(
                "tool dispatcher is not bound to this isolated task workspace".into(),
            ));
        }
        if let (Some(binding), Some(lease)) = (workspace.task_binding(), lease.as_ref())
            && !lease.belongs_to(binding)
        {
            return Err(AgentError::InvalidRequest(
                "runtime lease belongs to a different task workspace".into(),
            ));
        }
        self.task_runtime_lease = lease.map(Arc::new);
        self.project_memory_workspace = workspace.has_project_memory().then(|| workspace.clone());
        self.task_workspace = Some(workspace);
        Ok(self)
    }

    pub(crate) fn isolated_task_id(&self) -> Option<TaskId> {
        self.task_runtime_lease.as_ref()?;
        self.task_workspace
            .as_ref()?
            .task_binding()
            .map(|binding| binding.task_id)
    }

    pub(crate) fn task_workspace_binding(&self) -> Option<&agent_workspace::TaskWorkspaceBinding> {
        self.task_workspace.as_ref()?.task_binding()
    }

    /// Host-only, explicitly bounded scopes. Enabling this never grants
    /// file access. The live read policies and Core still have to allow it.
    pub fn with_workspace_watch(mut self, directories: Vec<String>) -> AgentResult<Self> {
        self.workspace_watch = Some(crate::workspace_changes::Watch::new(directories)?);
        Ok(self)
    }

    pub(crate) fn watch_workspace(&self) -> Option<Arc<Workspace>> {
        self.task_workspace.clone()
    }

    pub(crate) fn watch_read_spec(&self, name: &str) -> Option<agent_contracts::ToolSpec> {
        let policy = self
            .kernel_config
            .host_policies
            .as_ref()?
            .policy_for(name)?;
        if policy.tool_name != name
            || !matches!(policy.binding, agent_contracts::HostEffectBinding::ReadOnly)
        {
            return None;
        }
        self.tools
            .inspect_tool(name)
            .filter(|s| s.name == name && s.risk == agent_contracts::ToolRisk::ReadOnly)
    }

    pub(crate) fn project_memory_workspace(&self) -> Option<&Workspace> {
        self.project_memory_workspace.as_deref()
    }

    pub(crate) fn validate_task_workspace(&self) -> AgentResult<()> {
        let binding = self.task_workspace_binding();
        let scope = binding.map(|binding| binding.fingerprint());
        if binding.is_some() != self.task_runtime_lease.is_some()
            || self.tools.workspace_scope_identity() != scope
            || self.artifact_workspace.as_ref().is_some_and(|workspace| {
                workspace
                    .task_binding()
                    .map(|binding| binding.fingerprint())
                    != scope
            })
            || self
                .kernel_config
                .output_broker
                .as_ref()
                .is_some_and(|broker| broker.workspace_scope_identity() != scope)
            || self
                .proof_verifier
                .as_ref()
                .is_some_and(|verifier| verifier.workspace_scope_identity() != scope)
        {
            return Err(AgentError::RecoveryRequired("runtime task, lease, tools, artifact broker or proof route have inconsistent workspace bindings".into()));
        }
        if let (Some(lease), Some(binding)) = (self.task_runtime_lease.as_ref(), binding) {
            if !lease.belongs_to(binding) {
                return Err(AgentError::RecoveryRequired(
                    "runtime lease has a different physical allocation".into(),
                ));
            }
            lease.validate_binding().map_err(|error| {
                AgentError::RecoveryRequired(format!("task workspace identity changed: {error}"))
            })?;
        }
        Ok(())
    }

    pub fn with_context_pressure_policy(
        mut self,
        policy: ContextPressurePolicy,
    ) -> AgentResult<Self> {
        if policy.resident_item_limit == 0
            || policy.resident_byte_limit == 0
            || policy.min_model_round_interval == 0
            || policy.max_passes_per_turn == 0
            || policy.max_passes_per_turn > 64
        {
            return Err(AgentError::InvalidRequest(
                "context pressure limits must be positive and at most 64 passes per turn".into(),
            ));
        }
        self.context_pressure_policy = Some(policy);
        Ok(self)
    }

    pub(crate) fn context_pressure_policy(&self) -> Option<ContextPressurePolicy> {
        self.context_pressure_policy
    }

    /// Composition-root-provided key-free serving identity, persisted with
    /// every checkpoint's run metadata.
    pub fn set_provider_profile_digest(&mut self, digest: String) {
        self.provider_profile_digest = Some(digest);
    }

    pub fn set_system_policy_pin(&mut self, pin: Option<agent_contracts::ContentDigest>) {
        self.system_policy_pin = pin;
    }

    pub(crate) fn system_policy_pin(&self) -> Option<agent_contracts::ContentDigest> {
        self.system_policy_pin
    }

    /// The host publishes a synced budget file with its storage durability
    /// barrier. Runtime owns the record and admission policy.
    pub fn set_autonomous_budget_publisher(
        &mut self,
        publisher: fn(&Path, &Path) -> AgentResult<()>,
    ) {
        self.set_state_file_publisher(publisher);
    }

    pub fn set_state_file_publisher(&mut self, publisher: fn(&Path, &Path) -> AgentResult<()>) {
        self.state_file_publisher = Some(publisher);
    }

    pub(crate) fn state_file_publisher(&self) -> Option<crate::autonomous_budget_store::Publisher> {
        self.state_file_publisher
    }

    /// N04: inject the stable cache-routing namespace (composition root).
    pub fn set_cache_routing(&mut self, routing: agent_contracts::PromptCacheRouting) {
        self.cache_routing = Some(routing);
    }

    /// N04: the routing namespace for the main model lane, if configured.
    pub fn cache_routing(&self) -> Option<&agent_contracts::PromptCacheRouting> {
        self.cache_routing.as_ref()
    }

    pub fn provider_profile_digest(&self) -> Option<&str> {
        self.provider_profile_digest.as_deref()
    }

    /// Legacy configured preference. Completion-time verification always
    /// uses the background operation channel, including when this is false.
    pub fn defer_proof_refresh(&self) -> bool {
        self.defer_proof_refresh
    }

    pub fn with_defer_proof_refresh(mut self, defer: bool) -> Self {
        self.defer_proof_refresh = defer;
        self
    }

    /// Opt-in shadow Context Frame manifest emission (see the field doc).
    pub fn shadow_context_frame(&self) -> bool {
        self.shadow_context_frame
    }

    pub fn with_shadow_context_frame(mut self, shadow: bool) -> Self {
        self.shadow_context_frame = shadow;
        self
    }

    pub fn with_project_task_progress(mut self, project: bool) -> Self {
        self.project_task_progress = project;
        self
    }

    /// Opt-in prompt projection of recoverable background read windows.
    pub fn with_compact_background_reads(mut self, enabled: bool) -> Self {
        self.compact_background_reads = enabled;
        self
    }

    /// Leave up to three decisions in the original task ledger for the
    /// next turn of a multi-turn investigation.
    pub fn with_handoff_reserve(mut self, enabled: bool) -> Self {
        self.handoff_reserve = enabled;
        self
    }

    /// Offer a single read-only second opinion on changed handoff evidence.
    /// Only effective with the handoff policy and its write receipts enabled.
    pub fn with_independent_handoff(mut self, enabled: bool) -> Self {
        self.independent_handoff = enabled;
        self
    }

    /// Within independent handoffs only, let the parent explicitly spend
    /// the review slot on changed records or on a pair of written documents.
    pub fn with_handoff_choice(mut self, enabled: bool) -> Self {
        self.handoff_choice = enabled;
        self
    }

    /// During independent handoffs, relate an explicitly named record to
    /// the current inputs it cites while the model can still edit the draft.
    pub fn with_decision_basis(mut self, enabled: bool) -> Self {
        self.decision_basis = enabled;
        self
    }

    pub fn with_decision_review(mut self, mode: DecisionReview) -> Self {
        self.decision_review = mode;
        self
    }

    /// Surface version-bound write/readback facts during a resumed handoff.
    pub fn with_delivery_receipts(mut self, enabled: bool) -> Self {
        self.delivery_receipts = enabled;
        self
    }

    /// Distinguish a fully exposed, revalidated file from the absence
    /// of a new tool invocation. Does not suppress explicit reads.
    pub fn with_verified_file_context(mut self, enabled: bool) -> Self {
        self.verified_file_context = enabled;
        self
    }

    /// Offer a check before a draft becomes the basis for another decision.
    pub fn with_decision_checks(mut self, enabled: bool) -> Self {
        self.decision_checks = enabled;
        self
    }

    /// Identify source version checks separately from a shared judgment.
    pub fn with_project_basis(mut self, enabled: bool) -> Self {
        self.project_basis = enabled;
        self
    }

    /// Reconstruct prior observations and budget their source windows.
    /// Choices additionally allow a read to express a restoration preference.
    pub fn with_context_blocks(mut self, enabled: bool, choices: bool) -> Self {
        self.context_blocks = enabled;
        self.context_choices = enabled && choices;
        self
    }

    /// Permit pricing-only comparisons. Existing block users always retain
    /// their conservative input reserve.
    pub fn with_dense_input(mut self, enabled: bool) -> Self {
        self.dense_input = enabled;
        self
    }

    pub(crate) fn price_dense_input(&self) -> bool {
        self.context_blocks || self.dense_input
    }

    /// Bounded current-turn restoration choices, independent of read-time hints.
    pub fn with_read_focus(mut self, natural: bool, explicit: bool) -> Self {
        self.natural_focus = natural;
        self.read_view = explicit;
        self
    }

    /// Allow a read to replace the turn's line selection after displacement.
    /// This does not request or load the separate context control tool.
    pub fn with_read_together(mut self, enabled: bool) -> Self {
        self.read_together = enabled;
        self
    }

    pub(crate) fn read_together(&self) -> bool {
        self.context_blocks && self.read_together && self.resource_version_oracle().is_some()
    }

    /// Reconsider optional restoration order on overlapping follow-up reads.
    pub fn with_read_balance(mut self, enabled: bool) -> Self {
        self.read_balance = enabled;
        self.hold_reads = false;
        self
    }

    /// Remember a consumed refill's versioned windows until this turn ends.
    pub fn with_held_reads(mut self, enabled: bool) -> Self {
        self.hold_reads = enabled;
        self.read_balance |= enabled;
        self
    }

    pub(crate) fn read_balance(&self) -> bool {
        self.read_balance && self.context_blocks && self.resource_version_oracle().is_some()
    }

    /// Optional observations on existing decisions. Neither switch grants
    /// tool access or creates a review, retry, or completion requirement.
    pub fn with_read_review(
        mut self,
        batch_gaps: bool,
        answer_review: bool,
        independent: bool,
    ) -> Self {
        self.batch_gaps = batch_gaps;
        self.answer_review = answer_review || independent;
        self.independent_recalculation = independent;
        self
    }

    pub(crate) fn range_views(&self) -> bool {
        (self.context_blocks && self.read_view) || self.read_together()
    }

    /// Compare an isolated second calculation with a retained parent draft.
    pub fn with_peer_review(mut self, enabled: bool) -> Self {
        self.link_fields = false;
        self.challenge_fields = false;
        self.reconcile_fields = false;
        self.follow_fields = false;
        self.grounded_fields = false;
        self.resolve_fields = false;
        self.derive_fields = false;
        self.peer_review = enabled;
        if enabled {
            self.answer_review = true;
            self.independent_recalculation = false;
        }
        self
    }

    /// Resolve each disputed value against its source, preserving the draft.
    pub fn with_field_review(mut self, enabled: bool) -> Self {
        self.grounded_fields = false;
        self.derive_fields = false;
        if enabled {
            self = self.with_peer_review(true);
        }
        self.resolve_fields = enabled;
        self
    }

    /// One independent derivation on numeric disagreement, within the
    /// existing shared decision and input/output budgets.
    pub fn with_field_derivation(mut self, enabled: bool) -> Self {
        self.grounded_fields = false;
        if enabled {
            self = self.with_field_review(true);
        }
        self.derive_fields = enabled;
        self
    }

    /// Let an independent reviewer reference actual operands and test a
    /// branch. A missing binding never falls back to an unbound formula.
    pub fn with_grounded_fields(mut self, enabled: bool) -> Self {
        if enabled {
            self = self.with_field_derivation(true);
        }
        self.grounded_fields = enabled;
        self
    }

    /// Attach request-local source links. Optionally spend the existing
    /// derivation decision on a branch challenge instead of a reconstruction.
    pub fn with_evidence_links(mut self, enabled: bool, challenge: bool) -> Self {
        if enabled || challenge {
            self = self.with_field_review(true);
            self.derive_fields = challenge;
        }
        self.link_fields = enabled || challenge;
        self.challenge_fields = challenge;
        self.reconcile_fields = false;
        self.follow_fields = false;
        self
    }

    /// Reopen a field when a packed check contradicts both proposed values.
    pub fn with_reconciliation(mut self, enabled: bool) -> Self {
        if enabled {
            self = self.with_evidence_links(true, true);
        }
        self.reconcile_fields = enabled;
        self.follow_fields = false;
        self
    }

    /// Keep an open comparison available across bounded, same-source reads.
    pub fn with_review_followup(mut self, enabled: bool) -> Self {
        if enabled {
            self = self.with_reconciliation(true);
        }
        self.follow_fields = enabled;
        self
    }

    pub fn with_decision_notes(mut self, enabled: bool) -> Self {
        self.decision_notes = enabled;
        self.investigation_lessons = false;
        self.inquiry = false;
        self.learning = false;
        self.transfer = false;
        self.adaptive = false;
        self.deliberate = false;
        self.rule_candidates = false;
        self
    }

    /// Offer a source-bound lesson after a multi-step investigation and
    /// an exact lookup for possibly relevant published experience.
    pub fn with_investigation_lessons(mut self, enabled: bool) -> Self {
        self.investigation_lessons = enabled;
        self.inquiry = false;
        self.learning = false;
        self.transfer = false;
        self.adaptive = false;
        self.deliberate = false;
        self
    }

    /// Let a parent save a scoped open question or a testable conditional rule.
    pub fn with_inquiry(mut self, enabled: bool) -> Self {
        self.inquiry = enabled;
        self.learning = false;
        self.transfer = false;
        self.adaptive = false;
        self.deliberate = false;
        self
    }

    /// Offer reversible, source-backed suggestions and contrast recalled
    /// rules with independent read evidence. No extra model dispatch.
    pub fn with_learning(mut self, enabled: bool) -> Self {
        self.learning = enabled;
        self.transfer = false;
        self.adaptive = false;
        self.deliberate = false;
        self
    }

    /// Expose reusable line guides, early read preferences and bounded
    /// comparisons of parent and delegated coverage. No implicit tools.
    pub fn with_transfer(mut self, enabled: bool) -> Self {
        self.transfer = enabled;
        self.adaptive = false;
        self.deliberate = false;
        self
    }

    /// Measure consumed guide use and allow explicit lower-cost choices.
    /// These require the same memory and version checks as transfer.
    pub fn with_adaptive_guides(mut self, enabled: bool) -> Self {
        self.adaptive = enabled;
        self.deliberate = false;
        self
    }

    /// Let models evaluate exact guide versions, recover a first action
    /// and delegate a bounded check. It grants no new tool permissions.
    pub fn with_deliberate_guides(mut self, enabled: bool) -> Self {
        self.deliberate = enabled;
        self
    }

    pub fn with_effort_guidance(mut self, preference: agent_contracts::EffortGuidance) -> Self {
        self.effort_guidance = preference;
        self
    }

    /// Keep an already offered symbol search available across a short
    /// inspection only when the complete previous surface still fits.
    pub fn with_search_continuity(mut self, mode: agent_contracts::SearchContinuity) -> Self {
        self.search_continuity = mode;
        self
    }

    /// Optional accounting and review for model-proposed read trials.
    pub fn with_learning_review(mut self, enabled: bool) -> Self {
        self.learning_review = enabled;
        self
    }

    pub(crate) fn learning_review(&self) -> bool {
        self.learning_review && self.effort_profile().is_some()
    }

    pub(crate) fn search_continuity(&self) -> bool {
        self.search_continuity != agent_contracts::SearchContinuity::Off
            && self.effort_profile().is_some()
    }
    pub(crate) fn request_search_continuity(&self) -> bool {
        self.search_continuity == agent_contracts::SearchContinuity::Requested
            && self.effort_profile().is_some()
    }

    /// Bind learning to the configured, key-free serving profile. An
    /// unprofiled adapter cannot pool unrelated models under an empty key.
    pub(crate) fn effort_profile(
        &self,
    ) -> Option<(
        agent_contracts::EffortGuidance,
        agent_contracts::ContentDigest,
    )> {
        if self.effort_guidance == agent_contracts::EffortGuidance::Off || !self.deliberate_guides()
        {
            return None;
        }
        let digest = self
            .provider_profile_digest()?
            .parse::<agent_contracts::ContentDigest>()
            .ok()?;
        (digest.as_bytes() != &[0; 32]).then_some((self.effort_guidance, digest))
    }

    pub(crate) fn deliberate_guides(&self) -> bool {
        self.deliberate && self.decision_notes() && self.project_memory_workspace().is_some()
    }

    pub(crate) fn adaptive_guides(&self) -> bool {
        self.deliberate_guides() || self.adaptive && self.transfer()
    }

    pub(crate) fn transfer(&self) -> bool {
        self.deliberate_guides() || (self.transfer || self.adaptive) && self.decision_notes()
    }

    pub(crate) fn learning(&self) -> bool {
        self.transfer() || self.learning && self.decision_notes()
    }

    pub(crate) fn inquiry(&self) -> bool {
        self.learning() || self.inquiry && self.decision_notes()
    }

    pub(crate) fn investigation_lessons(&self) -> bool {
        self.inquiry() || self.investigation_lessons && self.decision_notes()
    }

    pub fn with_rule_candidates(mut self, enabled: bool) -> Self {
        self.rule_candidates = enabled;
        self
    }

    pub fn with_verification_notes(mut self, enabled: bool) -> Self {
        self.verification_notes = enabled;
        self.delayed_notes = false;
        self.reassess_notes = false;
        self
    }

    /// Only propose a record when an independent task has seen the same
    /// successful check. Prior observations never authorize reuse.
    pub fn with_delayed_notes(mut self, enabled: bool) -> Self {
        self.delayed_notes = enabled;
        self.reassess_notes = false;
        self
    }

    /// A fresh check on changed inputs can prompt review of a matching
    /// local note. The model still owns every edit or attention change.
    pub fn with_note_reassessment(mut self, enabled: bool) -> Self {
        self.delayed_notes |= enabled;
        self.reassess_notes = enabled;
        self
    }

    pub(crate) fn verification_notes(&self) -> bool {
        self.memory_autonomy
            && (self.verification_notes || self.delayed_notes)
            && self.resource_version_oracle().is_some()
    }

    pub(crate) fn rule_candidates(&self) -> bool {
        self.rule_candidates && self.derive_fields && self.decision_notes()
    }

    pub(crate) fn decision_notes(&self) -> bool {
        self.memory_autonomy
            && (self.decision_notes
                || self.investigation_lessons
                || self.inquiry
                || self.learning
                || self.transfer
                || self.adaptive
                || self.deliberate && self.project_memory_workspace().is_some()
                || self.rule_candidates && self.derive_fields)
            && self.resource_version_oracle().is_some()
    }

    pub fn with_investigation_views(mut self, enabled: bool) -> Self {
        self.investigation_views = enabled;
        self
    }

    pub(crate) fn named_views(&self) -> bool {
        self.context_blocks && self.read_view && self.investigation_views
    }

    pub fn with_view_evidence(mut self, enabled: bool) -> Self {
        self.view_evidence = enabled;
        self
    }

    pub(crate) fn view_evidence(&self) -> bool {
        self.named_views() && self.view_evidence && self.resource_version_oracle().is_some()
    }

    /// Let a new question reprioritize verified intervals of an implicit view.
    pub fn with_question_context(mut self, enabled: bool) -> Self {
        self.question_context = enabled;
        self
    }

    /// Consider co-relevant, public task hypotheses in the existing note budget.
    pub fn with_hypothesis_context(mut self, enabled: bool) -> Self {
        self.hypothesis_context = enabled;
        self
    }

    /// Match earlier questions during investigation. No extra tool authority.
    pub fn with_prior_reply_mode(mut self, mode: Option<agent_contracts::PriorReplyMode>) -> Self {
        self.prior_reply_mode = mode;
        self
    }

    /// Optional comparison of a uniquely bound earlier exchange and a
    /// workspace observation. Regular on-demand lookup remains unchanged.
    pub fn with_workspace_reply_pairing(mut self, enabled: bool) -> Self {
        self.pair_workspace_reply = enabled;
        self
    }

    pub(crate) fn question_context(&self) -> bool {
        self.question_context && self.view_evidence()
    }

    /// Explain native search scope and account for a single newly written
    /// and fully read back deliverable in a current answer.
    pub fn with_search_scope(mut self, enabled: bool) -> Self {
        self.search_scope = enabled;
        self
    }

    pub fn with_delivery_state(mut self, enabled: bool) -> Self {
        self.delivery_state = enabled;
        self
    }

    /// Associate prior user inputs with committed responses and native reads.
    pub fn with_direction_history(mut self, enabled: bool) -> Self {
        self.direction_history = enabled;
        self
    }

    /// Show prior user inputs with an observed, committed public response.
    pub fn with_committed_reply_history(mut self, enabled: bool) -> Self {
        self.committed_reply_history = enabled;
        self
    }

    pub fn with_goal_outcomes(mut self, enabled: bool) -> Self {
        self.goal_outcomes = enabled;
        self
    }

    pub fn with_rejected_note_history(mut self, policy: RejectedNoteHistory) -> Self {
        self.rejected_note_history = policy;
        self
    }

    pub fn with_prompt_layout(mut self, layout: PromptLayout) -> Self {
        self.prompt_layout = layout;
        self
    }

    pub fn with_compact_verification_receipts(mut self, enabled: bool) -> Self {
        self.compact_receipts = enabled;
        self
    }

    pub fn with_reply_source_refresh(mut self, enabled: bool) -> Self {
        self.reply_source_refresh = enabled;
        self
    }

    pub fn with_reply_search_refresh(mut self, enabled: bool) -> Self {
        self.reply_search_refresh = enabled;
        self
    }

    pub fn with_counterexample_review(mut self, enabled: bool) -> Self {
        self.counterexample_review = enabled;
        self
    }

    pub fn with_project_recall(mut self, enabled: bool) -> Self {
        self.project_recall = enabled;
        self
    }

    pub fn with_memory_autonomy(mut self, enabled: bool) -> Self {
        self.memory_autonomy = enabled;
        self
    }

    pub fn with_file_review(mut self, enabled: bool) -> Self {
        self.file_review = enabled;
        self
    }

    pub fn with_evidence_review(mut self, enabled: bool) -> Self {
        self.evidence_review = enabled;
        self
    }

    pub(crate) fn evidence_review(&self) -> bool {
        self.evidence_review
    }

    pub fn with_research(
        mut self,
        config: crate::research::ResearchConfig,
        workspace: Arc<Workspace>,
    ) -> AgentResult<Self> {
        if self
            .task_workspace_binding()
            .map(|binding| binding.fingerprint())
            != workspace
                .task_binding()
                .map(|binding| binding.fingerprint())
        {
            return Err(AgentError::InvalidRequest(
                "read-only research must use the runtime task workspace".into(),
            ));
        }
        self.research = Some((config, workspace));
        Ok(self)
    }

    pub(crate) fn research(&self) -> Option<&crate::research::ResearchConfig> {
        self.research.as_ref().map(|(config, _)| config)
    }

    pub(crate) fn research_workspace(&self) -> Option<&Workspace> {
        self.research
            .as_ref()
            .map(|(_, workspace)| workspace.as_ref())
    }

    pub fn prompt_layout(&self) -> PromptLayout {
        self.prompt_layout
    }

    pub(crate) fn project_task_progress(&self) -> bool {
        self.project_task_progress
    }

    /// Opt the runtime into projecting the neutral settled-candidate fact.
    /// TaskProgress itself stays independently enabled so an off/on pair
    /// changes only this one fact.
    pub fn with_project_settlement(mut self, project: bool) -> Self {
        self.project_settlement = project;
        self
    }

    pub(crate) fn project_settlement(&self) -> bool {
        self.project_settlement
    }

    /// Enable the expensive same-state settlement comparison used by the
    /// paired causal harness. This is deliberately independent of the arm:
    /// a valid pair enables it identically in both cells.
    pub fn with_settlement_projection_diagnostics(mut self, enabled: bool) -> Self {
        self.settlement_projection_diagnostics = enabled;
        self
    }

    pub(crate) fn settlement_projection_diagnostics(&self) -> bool {
        self.settlement_projection_diagnostics
    }

    /// Opt the runtime into deriving advisory completion-opportunity facts.
    /// Default off; promotion requires the ROADMAP item-8 off/on paired
    /// live gate before this may ship enabled.
    pub fn with_project_completion_opportunity(mut self, project: bool) -> Self {
        self.project_completion_opportunity = project;
        self
    }

    pub(crate) fn project_completion_opportunity(&self) -> bool {
        self.project_completion_opportunity
    }

    /// Opt the runtime into the trusted recovery surface for directory
    /// topology. Default off: `fs.mkdir` stays catalog-cold exactly as the
    /// baseline until the isolated paired live gate promotes it. The switch
    /// is the only variable between the two gate arms.
    pub fn with_recovery_surface(mut self, enabled: bool) -> Self {
        self.recovery_surface = enabled;
        self
    }

    pub(crate) fn recovery_surface(&self) -> bool {
        self.recovery_surface
    }

    /// Inject the host-side exact verifier for the completion-gate
    /// proof-refresh transaction. Without it (the default) the gate always
    /// returns ordinary refusals even when the switch is on.
    pub fn with_proof_verifier(
        mut self,
        verifier: Arc<dyn crate::verification::ProofVerifier>,
    ) -> Self {
        self.proof_verifier = Some(verifier);
        self
    }

    /// Opt the gate into the runtime-owned proof-refresh transaction.
    /// Default off; only a consciously injected host verifier may enable it.
    pub fn with_project_proof_refresh(mut self, project: bool) -> Self {
        self.project_proof_refresh = project;
        self
    }

    pub(crate) fn proof_verifier(&self) -> Option<&Arc<dyn crate::verification::ProofVerifier>> {
        self.proof_verifier.as_ref()
    }

    pub(crate) fn project_proof_refresh(&self) -> bool {
        self.project_proof_refresh
    }

    pub(crate) fn artifact_workspace(&self) -> Option<&Workspace> {
        self.artifact_workspace.as_deref()
    }

    /// Source inventory access follows the tool workspace even in a
    /// composition with no artifact store.
    pub(crate) fn verification_source_root(&self) -> Option<&Path> {
        self.task_workspace
            .as_deref()
            .or_else(|| self.artifact_workspace())
            .map(Workspace::root)
    }

    /// The tool dispatcher lane, for typed execution facts at settlement
    /// time. Dispatch itself stays behind the Core port.
    pub(crate) fn tools(&self) -> Arc<dyn ToolDispatcher> {
        self.tools.clone()
    }

    pub(crate) fn verification_coverage_declarations(&self) -> &[VerificationCoverageDeclaration] {
        &self.verification_coverage_declarations
    }

    pub(crate) fn verification_recipe_probes(&self) -> Option<&[VerificationProbe]> {
        self.verification_recipe_probes.as_deref()
    }

    /// Narrow authority port shared by the actor and spawn seam. It exposes
    /// no concrete Core implementation or component-authority handles.
    pub(crate) fn core_port(&self) -> Arc<dyn CorePort> {
        self.core.clone()
    }

    // --- configuration (moved out of the kernel) ---

    pub(crate) fn system_prompt(&self) -> String {
        self.kernel_config.system_prompt.clone()
    }

    pub(crate) fn context_budget_tokens(&self) -> usize {
        self.kernel_config.context_budget_tokens
    }

    pub(crate) fn max_tool_rounds(&self) -> usize {
        self.kernel_config.max_tool_rounds
    }

    // --- model scheduling (moved out of the kernel) ---

    pub(crate) fn model_capabilities(&self) -> ModelCapabilities {
        self.model.capabilities()
    }

    /// Clone only the engine lane for a spawned maintenance operation.
    /// Engines serialize their own state; no tool/workspace authority moves
    /// into this task with the Arc.
    /// EXEC-8: bounded read-back access to the durable event journal.
    pub(crate) fn event_journal(&self) -> Option<Arc<dyn EventJournal>> {
        self.event_journal.clone()
    }

    pub(crate) fn context_engine(&self) -> Arc<dyn ContextEngine> {
        Arc::clone(&self.context)
    }

    /// Clone only the model scheduling lane for a detached request. A
    /// provider may take time to observe cancellation, so the detached task
    /// must not retain the complete service bundle or workspace authority.
    pub(crate) fn model_transport(&self) -> Arc<dyn ModelTransport> {
        self.model.clone()
    }

    // --- context scheduling (moved out of the kernel) ---

    /// Context primitives: the actor decides when they run.
    pub(crate) async fn context_ingest(&self, ingress: ContextIngress) -> AgentResult<()> {
        self.context.ingest(ingress).await
    }

    pub(crate) async fn context_fs_read_residency_for(
        &self,
        path: &str,
        revision: Option<&str>,
        range: Option<(u32, u32)>,
    ) -> AgentResult<FsRereadClass> {
        self.context
            .fs_read_residency_for(path, revision, range)
            .await
    }

    /// Run one conservative Storage GC pass (the only place information is
    /// permanently deleted). The runtime schedules it only at explicit
    /// boundaries — task completion, checkpoint — never on the per-model
    /// hot path.
    /// W03: Storage GC under the shared retained-root invariant — the
    /// same protected recovery roots reconcile honors also guard the
    /// completion-boundary deletion pass.
    pub(crate) async fn context_storage_gc_protecting(
        &self,
        protected_recovery_roots: &[ContextItemId],
        roots_complete: bool,
    ) -> AgentResult<StorageGcReport> {
        self.context
            .storage_gc_protecting(protected_recovery_roots, roots_complete)
            .await
    }

    /// Reconcile the store while keeping `protected` ids' blobs alive:
    /// item ids still referenced by retained, restorable checkpoints must
    /// survive even when a newer snapshot made the id resident (R03).
    /// `roots_complete` is false when that enumeration failed — the same
    /// W03 invariant as Storage GC: an unknown owner defers deletion.
    pub(crate) async fn context_reconcile_store_protecting(
        &self,
        protected: &[ContextItemId],
        roots_complete: bool,
    ) -> AgentResult<StoreReconcileReport> {
        self.context
            .reconcile_store_protecting(protected, roots_complete)
            .await
    }

    /// The external item ids one stored context checkpoint references —
    /// strong recovery roots a reconcile must not delete while the
    /// checkpoint is retained (R03).
    pub(crate) async fn context_checkpoint_recovery_item_ids(
        &self,
        checkpoint: &serde_json::Value,
    ) -> AgentResult<Vec<ContextItemId>> {
        self.context.checkpoint_recovery_item_ids(checkpoint).await
    }

    /// Materialize the working set for one model request. The result is
    /// structured items; prompt assembly happens in the runtime actor.
    pub(crate) async fn context_open_scope(
        &self,
        kind: ScopeKind,
        parent: Option<ScopeId>,
    ) -> AgentResult<ScopeId> {
        self.context.open_scope(kind, parent).await
    }

    /// Close a scope the runtime opened; returns the close transitions.
    pub(crate) async fn context_close_scope(
        &self,
        scope_id: ScopeId,
    ) -> AgentResult<Vec<ContextStateTransition>> {
        self.context.close_scope(scope_id).await
    }

    pub(crate) async fn inspect_context(
        &self,
        limit: usize,
    ) -> AgentResult<Vec<ContextItemSummary>> {
        self.context.inspect(limit).await
    }

    /// Switch the runtime's focus to a task's goal. The task id comes from
    /// the runtime's `TaskManager` — re-focusing an existing task resumes
    /// its scopes in the context engine (suspension/resume is keyed on the
    /// task id), while a fresh task id opens a fresh task scope.
    pub(crate) async fn set_focus(
        &self,
        task_id: TaskId,
        goal: String,
    ) -> AgentResult<ContextMaintenanceReport> {
        self.validate_task_workspace()?;
        if self
            .isolated_task_id()
            .is_some_and(|expected| expected != task_id)
        {
            return Err(AgentError::InvalidRequest(
                "focus belongs to a different isolated task".into(),
            ));
        }
        let checkpoint = self.context.checkpoint().await?;
        let focus = FocusState::for_task(task_id, goal.clone());
        let transition = async {
            self.context
                .ingest(ContextIngress::FocusChanged { focus })
                .await?;
            self.context
                .maintain(ContextMaintenanceTrigger::FocusChanged)
                .await
        }
        .await;
        self.finish_context_transaction("set focus", checkpoint, transition)
            .await
    }

    /// Suspend the current focus without completing the task: the engine
    /// clears its focus and suspends the active task's scopes, so a later
    /// `set_focus` with the same task id resumes them.
    pub(crate) async fn clear_focus(&self) -> AgentResult<ContextMaintenanceReport> {
        let checkpoint = self.context.checkpoint().await?;
        let transition = async {
            self.context.ingest(ContextIngress::FocusCleared).await?;
            self.context
                .maintain(ContextMaintenanceTrigger::FocusChanged)
                .await
        }
        .await;
        self.finish_context_transaction("clear focus", checkpoint, transition)
            .await
    }

    pub(crate) async fn pin(&self, content: String) -> AgentResult<ContextMaintenanceReport> {
        let checkpoint = self.context.checkpoint().await?;
        let transition = async {
            self.context
                .ingest(ContextIngress::Pin {
                    content,
                    kind: agent_contracts::ContextKind::Constraint,
                })
                .await?;
            self.context
                .maintain(ContextMaintenanceTrigger::FocusChanged)
                .await
        }
        .await;
        self.finish_context_transaction("pin context", checkpoint, transition)
            .await
    }

    pub(crate) async fn prepare_complete_current_task(
        &self,
        task_id: TaskId,
        summary: String,
    ) -> AgentResult<PreparedTaskCompletion> {
        let checkpoint = self.context.checkpoint().await?;
        let transition = async {
            self.context
                .ingest(ContextIngress::TaskCompleted {
                    task_id: Some(task_id),
                    summary,
                })
                .await?;
            self.context
                .maintain(ContextMaintenanceTrigger::TaskCompleted)
                .await
        }
        .await;
        match transition {
            Ok(report) => Ok(PreparedTaskCompletion {
                before: checkpoint,
                report,
            }),
            Err(error) => {
                self.finish_context_transaction("complete task", checkpoint, Err(error))
                    .await
            }
        }
    }

    /// Roll back a prepared terminal context plane when checkpoint assembly
    /// or persistence fails. Only rollback failure makes the planes
    /// unknowable and therefore requires the runtime recovery fence.
    pub(crate) async fn rollback_task_completion(
        &self,
        prepared: PreparedTaskCompletion,
    ) -> AgentResult<()> {
        self.context
            .restore(prepared.before)
            .await
            .map_err(|error| {
                AgentError::RecoveryRequired(format!(
                    "terminal task context rollback failed ({error})"
                ))
            })
    }

    /// Complete a context-only transaction. Context engines are replaceable
    /// and their mutation methods are fallible, so the runtime takes a
    /// portable checkpoint before a multi-step transition and restores it
    /// if either ingest or maintenance fails. Task state is committed by
    /// the runtime actor only after this method returns `Ok`.
    async fn finish_context_transaction<T>(
        &self,
        operation: &'static str,
        checkpoint: serde_json::Value,
        result: AgentResult<T>,
    ) -> AgentResult<T> {
        match result {
            Ok(value) => Ok(value),
            Err(error) => match self.context.restore(checkpoint).await {
                Ok(()) => Err(error),
                Err(rollback_error) => Err(AgentError::RecoveryRequired(format!(
                    "{operation} failed ({error}); rollback failed ({rollback_error})"
                ))),
            },
        }
    }

    // --- tool lifecycle and surface scheduling (moved out of the kernel) ---

    pub(crate) fn tool_specs(&self) -> Vec<ToolSpec> {
        self.tools.specs()
    }

    pub(crate) fn tool_snapshot(&self) -> ToolSurfaceSnapshot {
        self.tools.snapshot()
    }

    pub(crate) fn tool_may_omit_from_round(&self, name: &str) -> bool {
        self.tools.may_omit_from_round(name)
    }

    /// Run the tool lifecycle safe point for one model round. `roots`
    /// names the active task's tool-demand set: those tools are never aged
    /// out by idle GC (TaskAnchor-driven tool roots), so a task that
    /// requires a tool keeps it available across rounds.
    pub(crate) fn tool_gc(&self, roots: &[String]) {
        self.tools.gc(roots);
    }

    /// Project runtime-owned leases onto the mutable schema surface at an
    /// actor safe point. This is separate from idle/pressure GC: it advances
    /// no clock and releases only optional schemas without a current source.
    pub(crate) fn tool_reconcile_leases(&self, roots: &[String]) -> ToolLeaseReconcileReport {
        self.tools.reconcile_leases(roots)
    }

    pub(crate) fn tool_catalog(&self) -> Vec<ToolCatalogEntry> {
        self.tools.catalog()
    }

    pub(crate) fn tool_execution_attribution(&self, call: &ToolCall) -> ToolExecutionAttribution {
        self.tools.execution_attribution(call)
    }

    pub(crate) fn tool_load_for_lease(&self, name: &str) -> AgentResult<()> {
        self.tools.load_tool_for_lease(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::OperationJournal;
    use agent_contracts::{
        ContextDiagnostics, ContextQuery, MaterializedContext, ModelCapabilities, ModelOutput,
        ModelRequest, ToolExecutionRequest, ToolOutcome,
    };
    use agent_core::PolicyApprovalGate;

    #[derive(Debug)]
    struct StubContext;

    #[async_trait::async_trait]
    impl ContextEngine for StubContext {
        async fn ingest(&self, _ingress: ContextIngress) -> AgentResult<()> {
            Ok(())
        }
        async fn maintain(
            &self,
            _trigger: ContextMaintenanceTrigger,
        ) -> AgentResult<ContextMaintenanceReport> {
            Ok(ContextMaintenanceReport::default())
        }
        async fn materialize(&self, _query: ContextQuery) -> AgentResult<MaterializedContext> {
            Ok(MaterializedContext {
                materialization_id: 0,
                focus: None,
                task: None,
                items: Vec::new(),
                external: agent_contracts::ContextMapView::default(),
                selected: Vec::new(),
                approx_tokens: 0,
                foreground: Vec::new(),
                required_item_ids: Vec::new(),
                required_misses: Default::default(),
                optional_misses: Default::default(),
                diagnostics: ContextDiagnostics::default(),
            })
        }
        async fn open_scope(
            &self,
            _kind: ScopeKind,
            _parent: Option<ScopeId>,
        ) -> AgentResult<ScopeId> {
            Ok(ScopeId::new())
        }
        async fn close_scope(
            &self,
            _scope_id: ScopeId,
        ) -> AgentResult<Vec<ContextStateTransition>> {
            Ok(Vec::new())
        }
        async fn diagnostics(&self) -> AgentResult<ContextDiagnostics> {
            Ok(ContextDiagnostics::default())
        }
        async fn inspect(
            &self,
            _limit: usize,
        ) -> AgentResult<Vec<agent_contracts::ContextItemSummary>> {
            Ok(Vec::new())
        }
        async fn checkpoint(&self) -> AgentResult<serde_json::Value> {
            Ok(serde_json::Value::Null)
        }
        async fn restore(&self, _data: serde_json::Value) -> AgentResult<()> {
            Ok(())
        }
    }

    #[derive(Debug)]
    struct StubModel;

    #[async_trait::async_trait]
    impl ModelTransport for StubModel {
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }
        async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
            Ok(ModelOutput {
                content: "ok".into(),
                tool_calls: Vec::new(),
                usage: Default::default(),
                response_state: None,
            })
        }
    }

    #[derive(Debug)]
    struct StubTools;

    #[async_trait::async_trait]
    impl ToolDispatcher for StubTools {
        fn specs(&self) -> Vec<ToolSpec> {
            Vec::new()
        }
        async fn execute(&self, _request: ToolExecutionRequest) -> AgentResult<ToolOutcome> {
            Err(AgentError::Tool("stub".into()))
        }
    }

    #[test]
    fn services_share_one_kernel_and_round_trip_the_registry() {
        let config = CoreAuthorityConfig::default();
        let expected_system_prompt = config.system_prompt.clone();
        let expected_context_budget_tokens = config.context_budget_tokens;
        let context: Arc<dyn ContextEngine> = Arc::new(StubContext);
        let model: Arc<dyn ModelTransport> = Arc::new(StubModel);
        let tools: Arc<dyn ToolDispatcher> = Arc::new(StubTools);
        let approval: Arc<dyn ApprovalGate> = Arc::new(PolicyApprovalGate::read_only());
        let services = RuntimeServices::new(
            config,
            context.clone(),
            model.clone(),
            tools.clone(),
            approval.clone(),
            None,
        );
        // The Core port is derived once: two clones share one
        // authority instance (same run id), so a subscriber on one sees
        // the other's events.
        let core = services.core_port();
        assert_eq!(core.run_id(), services.core_port().run_id());
        assert_eq!(services.system_prompt(), expected_system_prompt);
        assert_eq!(
            services.context_budget_tokens(),
            expected_context_budget_tokens
        );

        // A registry that publishes the same services resolves them back.
        let mut registry = ServiceRegistry::new();
        registry
            .register(crate::host::CONTEXT_SERVICE, "test", context)
            .unwrap();
        registry
            .register(crate::host::MODEL_PROVIDER, "test", model)
            .unwrap();
        registry
            .register(crate::host::TOOL_PROVIDER, "test", tools)
            .unwrap();
        registry
            .register(crate::host::APPROVAL_POLICY, "test", approval)
            .unwrap();
        let resolved = RuntimeServices::from_registry(&registry, CoreAuthorityConfig::default())
            .expect("every required service is present");
        assert_eq!(
            resolved.system_prompt(),
            services.system_prompt(),
            "from_registry preserves the root's configuration"
        );
    }

    /// Minimal in-memory authority journal so `try_new` is exercisable in
    /// this module without a filesystem.
    #[derive(Default)]
    struct BaselineOperationJournal {
        sequence: std::sync::atomic::AtomicU64,
    }

    impl OperationJournal for BaselineOperationJournal {
        fn append_and_sync(
            &self,
            transition: &agent_contracts::OperationJournalTransition,
        ) -> AgentResult<agent_contracts::OperationJournalRecord> {
            Ok(agent_contracts::OperationJournalRecord {
                version: agent_contracts::OPERATION_JOURNAL_VERSION,
                seq: self
                    .sequence
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    + 1,
                transition: transition.clone(),
            })
        }

        fn recover(&self) -> AgentResult<agent_contracts::OperationJournalRecovery> {
            Ok(agent_contracts::OperationJournalRecovery::default())
        }
    }

    /// T5 characterization: `new` and `try_new` converge on one
    /// initialization path and both produce the same frozen
    /// product/experiment baseline. If the grouped constructors ever drift
    /// a default, this test names the observable that moved.
    #[test]
    fn new_and_try_new_share_the_frozen_product_baseline() {
        let config = CoreAuthorityConfig::default();
        let context: Arc<dyn ContextEngine> = Arc::new(StubContext);
        let model: Arc<dyn ModelTransport> = Arc::new(StubModel);
        let tools: Arc<dyn ToolDispatcher> = Arc::new(StubTools);
        let approval: Arc<dyn ApprovalGate> = Arc::new(PolicyApprovalGate::read_only());
        let plain = RuntimeServices::new(
            config.clone(),
            context.clone(),
            model.clone(),
            tools.clone(),
            approval.clone(),
            None,
        );
        let recovered = RuntimeServices::try_new(
            config,
            context.clone(),
            model.clone(),
            tools.clone(),
            approval.clone(),
            None,
            AuthorityRecoveryServices::new(Arc::new(BaselineOperationJournal::default()), None),
        )
        .expect("the recoverable authority builds against an empty journal");
        for services in [&plain, &recovered] {
            // Product configuration defaults.
            assert!(services.artifact_workspace().is_none());
            assert!(services.provider_profile_digest().is_none());
            assert!(services.cache_routing().is_none());
            assert!(!services.defer_proof_refresh());
            assert!(!services.shadow_context_frame());
            assert_eq!(services.prompt_layout(), PromptLayout::CurrentStateLast);
            assert!(!services.project_proof_refresh());
            assert!(services.capability_registry().is_none());
            assert!(services.event_journal().is_none());
            // Frozen experiment projection baseline: TaskProgress on,
            // every projection/ablation switch off.
            assert!(services.project_task_progress());
            assert!(!services.project_settlement());
            assert!(!services.settlement_projection_diagnostics());
            assert!(!services.project_completion_opportunity());
            assert!(!services.recovery_surface());
            // A no-op tool surface snapshots to an empty coverage table.
            assert!(services.verification_coverage_declarations().is_empty());
        }
        // The grouped bundles themselves pin the frozen baseline.
        assert_eq!(
            ExperimentProjection::default(),
            ExperimentProjection::baseline()
        );
        assert!(ExperimentProjection::baseline().project_task_progress);
        assert!(!ExperimentProjection::baseline().project_settlement);
        assert!(!ExperimentProjection::baseline().settlement_projection_diagnostics);
        assert!(!ExperimentProjection::baseline().project_completion_opportunity);
        assert!(!ExperimentProjection::baseline().recovery_surface);
        assert_eq!(
            ProductServicesConfig::default().prompt_layout,
            PromptLayout::CurrentStateLast
        );
        assert!(!ProductServicesConfig::default().defer_proof_refresh);
        assert!(!ProductServicesConfig::default().shadow_context_frame);
        assert!(!ProductServicesConfig::default().project_proof_refresh);
    }
}
