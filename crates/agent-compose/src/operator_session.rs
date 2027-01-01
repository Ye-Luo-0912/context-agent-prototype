//! Composition of an explicitly selected, persistent operator session.
use std::sync::Arc;

use agent_contracts::TaskId;
use agent_core::TaskApprovalGate;
use agent_runtime::AutonomousExecutionPolicy;
use agent_storage::FileEventJournal;
use agent_workspace::{Workspace, WorkspaceOutputBroker};
use anyhow::{Context, bail};
use serde_json::{Value, json};
use tool_runtime::{BuiltinToolDispatcher, ToolLifecycleConfig, VerificationRecipes};

use crate::operator_settings::{RecipeCatalog, RecipeDiscovery, Settings};
use crate::sessions::SessionPlan;
use crate::{
    ComposeConfig, ComposedRuntime, ContextPolicy, HostToolPolicyRegistry, MaintenanceBudget,
    ModelSelection, SessionEnvironment, SystemPolicy, build_context_engine, maintenance_budget,
    maintenance_timeout_secs, maintenance_transport, model_for_environment,
};

pub struct OperatorRuntime {
    pub runtime: ComposedRuntime,
    pub recipes: Arc<VerificationRecipes>,
    pub recipe_discovery: RecipeDiscovery,
    pub banner: String,
    pub grant_recovery: GrantRecovery,
    pub provider_profile_digest: Option<String>,
    pub prompt_cache_mode: Option<String>,
    /// 模型身份与窗口上限：Mock 组合为 None（不猜）。
    pub model_id: Option<String>,
    pub model_context_window: Option<u64>,
    pub maintenance_budget: MaintenanceBudget,
    pub maintenance_timeout_secs: Option<u64>,
}

pub async fn compose_operator_session(
    settings: &Settings,
    base_approval: Arc<dyn agent_contracts::ApprovalGate>,
    session_plan: Option<&SessionPlan<'_>>,
    system_policy: SystemPolicy,
) -> anyhow::Result<OperatorRuntime> {
    let environment = settings.environment_plan()?;
    compose_operator_session_with_environment(
        settings,
        base_approval,
        session_plan,
        system_policy,
        &environment,
    )
    .await
}

/// Compose from the same validated environment that the caller bound to the session.
pub async fn compose_operator_session_with_environment(
    settings: &Settings,
    base_approval: Arc<dyn agent_contracts::ApprovalGate>,
    session_plan: Option<&SessionPlan<'_>>,
    system_policy: SystemPolicy,
    values: &std::collections::BTreeMap<String, String>,
) -> anyhow::Result<OperatorRuntime> {
    let env = SessionEnvironment::new(values);
    // Validate pinned settings first. Auto-discovery uses the actual opened
    // workspace, including a new or resumed isolated snapshot.
    settings.recipe_table()?;
    let (model, profile) = match model_for_environment(env)? {
        ModelSelection::Provider(model, profile) => (model, Some(profile)),
        ModelSelection::Mock(model) => (model, None),
    };
    let policy = ContextPolicy::from_str_checked(&settings.context)?;
    let evolve = env.var("FOCUS_AGENT_PROJECT_EVOLUTION").as_deref() == Ok("1");
    let workspace = match session_plan {
        Some(plan) => plan.open_workspace().await?,
        None => Workspace::open_with_state_dir(&settings.workspace, &settings.state_dir).await?,
    };
    let revise = env.var("FOCUS_AGENT_PROJECT_REVISION").as_deref() == Ok("1");
    if revise && (!evolve || !workspace.has_project_memory()) {
        anyhow::bail!(
            "FOCUS_AGENT_PROJECT_REVISION requires a named project with FOCUS_AGENT_PROJECT_EVOLUTION enabled"
        );
    }
    let archive = env.var("FOCUS_AGENT_PROJECT_ARCHIVE").as_deref() == Ok("1");
    if archive && (!evolve || !workspace.has_project_memory()) {
        anyhow::bail!(
            "FOCUS_AGENT_PROJECT_ARCHIVE requires a named project with FOCUS_AGENT_PROJECT_EVOLUTION enabled"
        );
    }
    let workspace = workspace
        .with_project_revision_history(evolve)
        .with_project_archive(archive)
        .with_project_revision(revise);
    let python = env.var(tool_runtime::PYTHON_EXECUTABLE_ENV).ok();
    let RecipeCatalog {
        recipes,
        discovery: recipe_discovery,
    } = settings.recipe_catalog(workspace.root(), python.as_deref())?;
    let recipes = Arc::new(recipes);
    let provider_profile_digest = profile.as_ref().map(|p| p.digest());
    let prompt_cache_mode = profile
        .as_ref()
        .map(|p| p.prompt_cache_mode.as_str().to_owned());
    let model_id = profile.as_ref().map(|p| p.model.clone());
    let model_context_window = profile
        .as_ref()
        .map(|p| u64::try_from(p.context_window).unwrap_or(u64::MAX));
    let cache_routing = crate::cache_routing::runtime_cache_routing_for_environment(
        "session",
        session_plan.is_some(),
        &workspace,
        profile.as_ref(),
        env,
    )?;
    let maintenance_cache_key = cache_routing
        .as_ref()
        .map(|routing| routing.key_for("compaction", "maintenance"));
    let maintenance_budget = maintenance_budget(env)?;
    let maintenance_timeout_secs = maintenance_timeout_secs(env)?;
    let context = build_context_engine(
        policy,
        workspace.state_dir(),
        Some(model.clone()),
        maintenance_transport(env)?,
        &maintenance_budget,
        maintenance_cache_key,
    )
    .await?;
    let policies = Arc::new(
        HostToolPolicyRegistry::with_builtins_and_verification(&recipes)
            .map_err(anyhow::Error::msg)?
            .bind_project_memory(&workspace),
    );
    let mut gate = TaskApprovalGate::new(base_approval)
        .with_host_policies(policies.clone())
        .with_separate_project_withdrawal(evolve);
    let resumed = session_plan.is_some_and(|plan| plan.checkpoint.is_some());
    if session_plan.is_some() {
        gate = gate.with_durable_grant_uses(
            workspace.state_dir().to_owned(),
            resumed,
            agent_storage::publish_synced_file,
        );
    }
    let mut grant_recovery = GrantRecovery::default();
    if settings.project_memory_write {
        let project = workspace
            .project_memory_project()
            .context("project_memory_write requires a named shared session")?;
        gate.grant(agent_contracts::StandingGrant {
            id: "operator-project-memory".into(),
            risk: agent_contracts::ToolRisk::WorkspaceWrite,
            target: agent_contracts::GrantTarget {
                project_memory: Some(project),
                ..Default::default()
            },
            constraint: Default::default(),
            expires_at_ms: u64::MAX,
        })
        .await?;
    }
    for grant in &settings.grants {
        let installed = match gate.install_grant(grant.clone()).await {
            Ok(installed) => installed,
            Err(
                agent_contracts::AgentError::Storage(_)
                | agent_contracts::AgentError::RecoveryRequired(_),
            ) if resumed && grant.constraint.max_runs.is_some() => false,
            Err(error) => return Err(error.into()),
        };
        if !installed {
            grant_recovery.withheld += 1;
            grant_recovery
                .finite
                .push(json!({"grant_id":grant.id,"status":"unproven"}));
        } else if let Some(remaining) = gate.remaining_grant_uses(&grant.id).await {
            grant_recovery
                .finite
                .push(json!({"grant_id":grant.id,"status":"active","remaining_uses":remaining}));
        }
    }
    let gate = Arc::new(gate);
    let lifecycle = if settings.always_loaded_tools.is_empty() {
        ToolLifecycleConfig::default()
    } else {
        ToolLifecycleConfig {
            always_loaded: settings.always_loaded_tools.clone(),
            ..Default::default()
        }
    };
    let mut tools = crate::native_services::install_from_environment(
        BuiltinToolDispatcher::with_config_recipes_and_host_death_watchdog(
            workspace.clone(),
            lifecycle,
            (*recipes).clone(),
            true,
        ),
        env,
    )?;
    let mut disabled: std::collections::BTreeSet<_> =
        settings.disabled_tools.iter().map(String::as_str).collect();
    if !settings.shell_enabled {
        disabled.insert("shell.exec");
    }
    for name in disabled {
        tools = tools.without_optional_tool(name)?;
    }
    let catalog = tools.catalog();
    let surface = tools.surface();
    for name in settings
        .required_tools
        .iter()
        .chain(&settings.always_loaded_tools)
    {
        if !catalog.iter().any(|entry| entry.name == *name)
            && !surface.specs.iter().any(|spec| spec.name == *name)
        {
            bail!("configured tool is not in the current catalog: {name}");
        }
    }
    let mut config =
        ComposeConfig::product_baseline(workspace.clone(), context, model, gate, Arc::new(tools));
    config.max_tool_rounds = Some(settings.max_decisions);
    config.provider_profile_digest = provider_profile_digest.clone();
    config.cache_routing = cache_routing;
    config.journal = Some(Arc::new(
        FileEventJournal::open(workspace.state_dir().join("traces")).await?,
    ));
    config.host_policies = Some(policies);
    config.artifact_store = Some(Arc::new(workspace.clone()));
    config.output_broker = Some(Arc::new(WorkspaceOutputBroker::new(Arc::new(
        workspace.clone(),
    ))));
    config.effect_reservation_journal = Some(
        workspace
            .state_dir()
            .join("authority/broker-reservations.jsonl"),
    );
    config.verification_recipes = Some(recipes.clone());
    config.project_proof_refresh = !recipes.is_empty();
    let runtime = crate::compose_runtime(
        config,
        crate::prompt_layout(env)?,
        system_policy,
        settings.compact_live_verification_receipts
            || (resumed && settings.compact_restored_verification_receipts),
        env,
    )
    .await?;
    let banner = profile
        .map(|p| p.banner())
        .unwrap_or_else(|| "explicit demo transport".into());
    Ok(OperatorRuntime {
        runtime,
        recipes,
        recipe_discovery,
        banner,
        grant_recovery,
        provider_profile_digest,
        prompt_cache_mode,
        model_id,
        model_context_window,
        maintenance_budget,
        maintenance_timeout_secs,
    })
}

#[derive(Default)]
pub struct GrantRecovery {
    pub withheld: usize,
    pub finite: Vec<Value>,
}

/// Install the same finite operator policy before restoring the durable budget.
pub async fn configure_operator_autonomy(
    runtime: &ComposedRuntime,
    settings: &Settings,
    named: bool,
    resume_with_unknown_usage: Option<TaskId>,
    resume_with_model_change: Option<TaskId>,
) -> anyhow::Result<()> {
    let handle = runtime.handle();
    let policy = AutonomousExecutionPolicy {
        max_final_reviews: settings.final_reviews,
        max_duration_ms: settings.timeout_secs * 1000,
    };
    if settings.require_verified_completion {
        handle
            .enable_autonomous_execution_until_verified_completion(policy)
            .await?;
    } else {
        handle.enable_autonomous_execution(policy).await?;
    }
    handle
        .configure_autonomous_transport_recovery(settings.transport_recoveries)
        .await?;
    handle
        .configure_settled_probe_completion(settings.retain_settled_probe_failures)
        .await?;
    anyhow::ensure!(
        resume_with_unknown_usage.is_none() || resume_with_model_change.is_none(),
        "choose either usage-gap recovery or a model change"
    );
    if named {
        if let Some(task_id) = resume_with_model_change {
            handle
                .enable_durable_autonomous_budget_with_model_change(task_id)
                .await?;
        } else if let Some(task_id) = resume_with_unknown_usage {
            handle
                .enable_durable_autonomous_budget_with_unknown_usage(task_id)
                .await?;
        } else {
            handle.enable_durable_autonomous_budget().await?;
        }
    }
    Ok(())
}

/// Install host-owned defaults for newly created `StartWork` tasks (used by
/// `BackendDaemon` and dual-transport `agent-host` so `require_verified_completion`,
/// `criteria`, `required_tools`, and project baseline capture match the CLI
/// operator session instead of leaving `TaskAnchor` on `OperatorClosureOnly`).
pub async fn configure_operator_work_task_defaults(
    runtime: &ComposedRuntime,
    settings: &Settings,
    recipes: &VerificationRecipes,
) -> anyhow::Result<()> {
    let capture_project_baseline = recipes
        .as_slice()
        .iter()
        .any(|recipe| recipe.uses_project_baseline());
    let (completion_policy, acceptance_criteria) = if settings.require_verified_completion {
        let mut criteria = Vec::with_capacity(settings.criteria.len());
        for criterion in &settings.criteria {
            let coverage = recipes
                .coverage_declaration(&criterion.domain)
                .with_context(|| {
                    format!(
                        "operator criterion domain {:?} is not covered by the session's verification recipes",
                        criterion.domain
                    )
                })?;
            criteria.push(agent_runtime::AcceptanceCriterion::declared(
                &criterion.description,
                coverage,
            ));
        }
        (
            Some(agent_runtime::TaskCompletionPolicy::EvidenceRequired),
            criteria,
        )
    } else {
        (None, Vec::new())
    };
    let required_tools = settings
        .required_tools
        .iter()
        .map(|name| agent_contracts::ToolSurfaceRequirement {
            tool_name: name.clone(),
            demand: agent_contracts::ToolSurfaceDemand::MustSurface,
            reason: "operator session requirement".into(),
        })
        .collect::<Vec<_>>();
    if completion_policy.is_none()
        && acceptance_criteria.is_empty()
        && required_tools.is_empty()
        && !capture_project_baseline
    {
        return Ok(());
    }
    runtime
        .handle()
        .configure_work_task_defaults(agent_runtime::WorkTaskDefaults {
            completion_policy,
            acceptance_criteria,
            required_tools,
            capture_project_baseline,
        })
        .await?;
    Ok(())
}
