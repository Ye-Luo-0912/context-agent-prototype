//! Unified multi-session backend daemon core.
//!
//! Owns a bounded registry of active named sessions while preserving every
//! architectural boundary in AGENTS.md:
//! - Each active session owns exactly one `RuntimeActor` (`ComposedRuntime`),
//!   one exclusive `NamedSession` OS file lock, and one `HostPlane`.
//! - All live task/turn/approval/verification/checkpoint mutations go strictly
//!   through `WorkControlRouter` and `agent-platform-protocol` DTOs — never
//!   exporting `CorePort`, half-transactions, or raw `RuntimeCommand`.
//! - Offline/live inspection (`review`, `failures`, `delivery`) delegates
//!   directly to the unified `agent-compose` service layer.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use agent_compose::delivery;
use agent_compose::operator_session::{
    OperatorRuntime, compose_operator_session, configure_operator_autonomy,
};
use agent_compose::operator_settings::Settings;
use agent_compose::sessions::NamedSession;
use agent_compose::{
    ComposeConfig, ComposedRuntime, ContextPolicy, HostToolPolicyRegistry, ModelSelection,
    SystemPolicy, build_context_engine, compose_with_system_policy, maintenance_budget_from_env,
    try_maintenance_transport_from_env, try_model_from_env,
};
use agent_contracts::{ModelTransport, TaskId, TurnId};
use agent_core::{ApprovalBroker, InteractiveApprovalGate, PolicyApprovalGate, TaskApprovalGate};
use agent_runtime::{HostRunConfig, WorkControlSessionRegistry};
use agent_storage::FileEventJournal;
use agent_workspace::{ExclusiveFileLock, TaskWorkspaceScope, WorkspaceOutputBroker};
use anyhow::bail;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tool_runtime::{BuiltinToolDispatcher, CargoIntegrationTarget, VerificationRecipes};

use crate::{HostPlane, negotiated_profile};

/// Hard upper bound on simultaneously open sessions inside one local daemon.
pub const MAX_ACTIVE_SESSIONS: usize = 16;

/// Static daemon-wide defaults chosen by the operator at startup.
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    pub default_workspace: PathBuf,
    pub sessions_root: PathBuf,
    pub default_settings: Option<PathBuf>,
    pub context_policy: ContextPolicy,
    pub system_policy_file: Option<PathBuf>,
    pub max_rounds: Option<usize>,
    pub read_only: bool,
    pub cargo_test_targets: Vec<CargoIntegrationTarget>,
    pub ipc_endpoint: Option<String>,
    pub http_bind: Option<String>,
}

/// Request body for `POST /v1/sessions` (open or resume a managed session).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenSessionRequest {
    pub name: String,
    #[serde(default)]
    pub workspace: Option<PathBuf>,
    #[serde(default)]
    pub isolated: bool,
    #[serde(default)]
    pub settings: Option<PathBuf>,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub resume_with_unknown_usage: Option<TaskId>,
}

/// Live summary of one managed session in the daemon registry.
#[derive(Debug, Clone, Serialize)]
pub struct ManagedSessionInfo {
    pub name: String,
    pub workspace: PathBuf,
    pub state_dir: PathBuf,
    pub isolated: bool,
    pub read_only: bool,
    pub resumed_from_checkpoint: bool,
    pub opened_at_ms: u64,
    pub model_banner: String,
}

/// Combined disk + live session listing returned by `GET /v1/sessions`.
#[derive(Debug, Clone, Serialize)]
pub struct SessionListingItem {
    pub session: String,
    pub active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_info: Option<ManagedSessionInfo>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DaemonHealth {
    pub status: &'static str,
    pub version: &'static str,
    pub pid: u32,
    pub default_workspace: PathBuf,
    pub sessions_root: PathBuf,
    pub active_sessions: Vec<ManagedSessionInfo>,
    pub max_active_sessions: usize,
    pub read_only: bool,
    pub ipc_endpoint: Option<String>,
    pub http_bind: Option<String>,
}

struct ActiveSession {
    info: ManagedSessionInfo,
    plane: HostPlane,
    settings_path: Option<PathBuf>,
    isolation_scope: TaskWorkspaceScope,
    /// Keeps the `ComposedRuntime` actor alive for the full managed lifetime;
    /// cleanly shut down on `close_session` / `shutdown_all`.
    runtime: Option<ComposedRuntime>,
    /// Keeps the exclusive named-session OS lock held while open.
    _lock: Option<ExclusiveFileLock>,
}

/// Unified multi-session agent backend service.
pub struct BackendDaemon {
    config: DaemonConfig,
    sessions: RwLock<BTreeMap<String, ActiveSession>>,
    model_override: Option<Arc<dyn ModelTransport>>,
}

impl BackendDaemon {
    pub fn new(config: DaemonConfig) -> Self {
        Self {
            config,
            sessions: RwLock::new(BTreeMap::new()),
            model_override: None,
        }
    }

    /// Override the model transport for non-settings sessions (used by tests
    /// and deterministic embedders; production defaults to `try_model_from_env`).
    pub fn with_model_override(mut self, model: Arc<dyn ModelTransport>) -> Self {
        self.model_override = Some(model);
        self
    }

    /// Attach a pre-composed primary session (used when `agent-host` serves
    /// BOTH a legacy single-session IPC pipe/socket AND the unified HTTP+SSE
    /// gateway on the same live `RuntimeActor` without opening a second lock).
    #[allow(clippy::too_many_arguments)]
    pub async fn register_attached_session(
        &self,
        name: String,
        workspace: PathBuf,
        state_dir: PathBuf,
        isolated: bool,
        read_only: bool,
        resumed_from_checkpoint: bool,
        model_banner: String,
        settings_path: Option<PathBuf>,
        isolation_scope: TaskWorkspaceScope,
        plane: HostPlane,
    ) -> anyhow::Result<()> {
        let mut sessions = self.sessions.write().await;
        if sessions.len() >= MAX_ACTIVE_SESSIONS && !sessions.contains_key(&name) {
            bail!("daemon active session cap ({MAX_ACTIVE_SESSIONS}) reached");
        }
        let info = ManagedSessionInfo {
            name: name.clone(),
            workspace,
            state_dir,
            isolated,
            read_only: self.config.read_only || read_only,
            resumed_from_checkpoint,
            opened_at_ms: now_ms(),
            model_banner,
        };
        sessions.insert(
            name,
            ActiveSession {
                info,
                plane,
                settings_path,
                isolation_scope,
                runtime: None,
                _lock: None,
            },
        );
        Ok(())
    }

    pub fn config(&self) -> &DaemonConfig {
        &self.config
    }

    pub async fn health(&self) -> DaemonHealth {
        let sessions = self.sessions.read().await;
        let active_sessions = sessions.values().map(|entry| entry.info.clone()).collect();
        DaemonHealth {
            status: "ok",
            version: env!("CARGO_PKG_VERSION"),
            pid: std::process::id(),
            default_workspace: self.config.default_workspace.clone(),
            sessions_root: self.config.sessions_root.clone(),
            active_sessions,
            max_active_sessions: MAX_ACTIVE_SESSIONS,
            read_only: self.config.read_only,
            ipc_endpoint: self.config.ipc_endpoint.clone(),
            http_bind: self.config.http_bind.clone(),
        }
    }

    pub async fn list_sessions(
        &self,
        workspace: Option<&Path>,
    ) -> anyhow::Result<Vec<SessionListingItem>> {
        let root = workspace.unwrap_or(&self.config.default_workspace);
        let disk = NamedSession::list(root, &self.config.sessions_root).await?;
        let active = self.sessions.read().await;
        Ok(disk
            .into_iter()
            .map(|session| {
                let active_info = active.get(&session).map(|entry| entry.info.clone());
                SessionListingItem {
                    session,
                    active: active_info.is_some(),
                    active_info,
                }
            })
            .collect())
    }

    pub async fn search_sessions(
        &self,
        workspace: Option<&Path>,
        query: &str,
        after: Option<&str>,
    ) -> anyhow::Result<agent_compose::sessions::SessionSearchPage> {
        let root = workspace.unwrap_or(&self.config.default_workspace);
        NamedSession::search(root, &self.config.sessions_root, query, after).await
    }

    /// Open (or idempotently return) a live managed session owned by this daemon.
    pub async fn open_session(
        &self,
        request: OpenSessionRequest,
    ) -> anyhow::Result<ManagedSessionInfo> {
        if request.name.trim().is_empty() {
            bail!("session name must not be empty");
        }
        {
            let sessions = self.sessions.read().await;
            if let Some(existing) = sessions.get(&request.name) {
                return Ok(existing.info.clone());
            }
            if sessions.len() >= MAX_ACTIVE_SESSIONS {
                bail!("daemon active session cap ({MAX_ACTIVE_SESSIONS}) reached");
            }
        }

        let effective_settings_path = request
            .settings
            .clone()
            .or_else(|| self.config.default_settings.clone());
        let read_only = self.config.read_only || request.read_only;

        let active = if let Some(settings_path) = effective_settings_path {
            self.compose_settings_session(&request, settings_path, read_only)
                .await?
        } else {
            self.compose_workspace_session(&request, read_only).await?
        };

        let info = active.info.clone();
        let mut sessions = self.sessions.write().await;
        if let Some(existing) = sessions.get(&request.name) {
            let info = existing.info.clone();
            drop(sessions);
            if let Some(runtime) = active.runtime {
                let _ = runtime.shutdown().await;
            }
            return Ok(info);
        }
        if sessions.len() >= MAX_ACTIVE_SESSIONS {
            drop(sessions);
            if let Some(runtime) = active.runtime {
                let _ = runtime.shutdown().await;
            }
            bail!("daemon active session cap ({MAX_ACTIVE_SESSIONS}) reached");
        }
        sessions.insert(request.name, active);
        Ok(info)
    }

    async fn compose_settings_session(
        &self,
        request: &OpenSessionRequest,
        settings_path: PathBuf,
        read_only: bool,
    ) -> anyhow::Result<ActiveSession> {
        let settings = Settings::load(&settings_path)?;
        let scope = TaskWorkspaceScope::new(settings.isolation_sources.clone())?;
        let named =
            NamedSession::open(&settings.workspace, &settings.state_dir, &request.name).await?;
        let lock = named.acquire()?;
        let plan = named
            .plan_with_scope(request.isolated, scope.clone())
            .await?;
        let resumed = plan.checkpoint.is_some();
        let isolated = request.isolated || plan.binding().is_some();
        let system_policy = settings.system_policy(plan.checkpoint.as_ref())?;
        let broker = ApprovalBroker::new();
        let interactive_gate = Arc::new(InteractiveApprovalGate::new(Arc::clone(&broker)));
        let base_approval: Arc<dyn agent_contracts::ApprovalGate> = if read_only {
            Arc::new(PolicyApprovalGate::read_only())
        } else {
            interactive_gate.clone()
        };
        let OperatorRuntime {
            runtime,
            banner,
            provider_profile_digest,
            prompt_cache_mode,
            model_id,
            model_context_window,
            ..
        } = compose_operator_session(&settings, base_approval, Some(&plan), system_policy).await?;
        let _events = runtime.subscribe();
        runtime.instance.start().await?;
        configure_operator_autonomy(&runtime, &settings, true, request.resume_with_unknown_usage)
            .await?;
        named
            .boot(&runtime.instance, &runtime.workspace, plan.checkpoint)
            .await?;
        let maintenance_budget = maintenance_budget_from_env()?;
        let maintenance_timeout_secs = agent_compose::maintenance_timeout_secs_from_env()?;
        let run_config = HostRunConfig {
            context_policy: settings.context.clone(),
            max_model_rounds_from_cli: true,
            maintenance_max_calls_per_maintain: u32::try_from(
                maintenance_budget.max_calls_per_maintain,
            )
            .unwrap_or(u32::MAX),
            maintenance_max_tokens_per_maintain: (maintenance_budget.max_tokens_per_maintain
                != u64::MAX)
                .then_some(maintenance_budget.max_tokens_per_maintain),
            maintenance_timeout_secs,
            provider_profile_digest,
            prompt_cache_mode,
            model_id,
            model_context_window,
            read_only,
        };
        let handle = runtime.handle().clone();
        let registry = WorkControlSessionRegistry::new(handle.run_id());
        let checkpoints = runtime.instance.checkpoint_plane();
        let plane = HostPlane {
            profile: negotiated_profile()?,
            handle,
            broker,
            gate: interactive_gate,
            registry,
            workspace: Arc::new(runtime.workspace.clone()),
            checkpoints: Some(checkpoints),
            run_config: Some(run_config),
        };
        let info = ManagedSessionInfo {
            name: request.name.clone(),
            workspace: runtime.workspace.root().to_path_buf(),
            state_dir: named.state_dir().to_path_buf(),
            isolated,
            read_only,
            resumed_from_checkpoint: resumed,
            opened_at_ms: now_ms(),
            model_banner: banner,
        };
        Ok(ActiveSession {
            info,
            plane,
            settings_path: Some(settings_path),
            isolation_scope: scope,
            runtime: Some(runtime),
            _lock: Some(lock),
        })
    }

    async fn compose_workspace_session(
        &self,
        request: &OpenSessionRequest,
        read_only: bool,
    ) -> anyhow::Result<ActiveSession> {
        let workspace_root = request
            .workspace
            .clone()
            .unwrap_or_else(|| self.config.default_workspace.clone());
        let named =
            NamedSession::open(&workspace_root, &self.config.sessions_root, &request.name).await?;
        let lock = named.acquire()?;
        let plan = named.plan(request.isolated).await?;
        if plan.has_autonomous_budget() {
            bail!(
                "the session carries an autonomous budget; reopen with its original operator settings"
            );
        }
        let resumed = plan.checkpoint.is_some();
        let isolated = request.isolated || plan.binding().is_some();
        let agent_roots = [
            workspace_root.as_path(),
            self.config.sessions_root.as_path(),
        ];
        let loaded_policy =
            SystemPolicy::load(self.config.system_policy_file.as_deref(), &agent_roots)?;
        let system_policy = if let Some(pin) = plan
            .checkpoint
            .as_ref()
            .and_then(|saved| saved.run_metadata.system_policy_pin)
        {
            anyhow::ensure!(
                loaded_policy.digest() == pin,
                "load the system policy version bound to this session"
            );
            loaded_policy.pin_to_checkpoints()
        } else {
            loaded_policy
        };
        let workspace = plan.open_workspace().await?;
        let (model, profile) = if let Some(override_model) = &self.model_override {
            (Arc::clone(override_model), None)
        } else {
            match try_model_from_env()? {
                ModelSelection::Provider(model, profile) => (model, Some(profile)),
                ModelSelection::Mock(model) => (model, None),
            }
        };
        let banner = profile
            .as_ref()
            .map(|p| p.banner())
            .unwrap_or_else(|| "explicit demo transport".into());
        let provider_profile_digest = profile.as_ref().map(|p| p.digest());
        let prompt_cache_mode = profile
            .as_ref()
            .map(|p| p.prompt_cache_mode.as_str().to_owned());
        let model_id = profile.as_ref().map(|p| p.model.clone());
        let model_context_window = profile
            .as_ref()
            .map(|p| u64::try_from(p.context_window).unwrap_or(u64::MAX));
        let cache_routing =
            agent_compose::runtime_cache_routing("host", true, &workspace, profile.as_ref())?;
        let maintenance_cache_key = cache_routing
            .as_ref()
            .map(|routing| routing.key_for("compaction", "maintenance"));
        let maintenance_budget = maintenance_budget_from_env()?;
        let maintenance_timeout_secs = agent_compose::maintenance_timeout_secs_from_env()?;
        let context = build_context_engine(
            self.config.context_policy,
            workspace.state_dir(),
            Some(model.clone()),
            try_maintenance_transport_from_env()?,
            &maintenance_budget,
            maintenance_cache_key,
        )
        .await?;
        let recipes = Arc::new(
            VerificationRecipes::discover_for_profile(workspace.root(), None)?
                .0
                .with_cargo_integration_targets(&self.config.cargo_test_targets)
                .map_err(anyhow::Error::msg)?,
        );
        let policies = Arc::new(
            HostToolPolicyRegistry::with_builtins_and_verification(&recipes)
                .map_err(anyhow::Error::msg)?
                .bind_project_memory(&workspace),
        );
        let broker = ApprovalBroker::new();
        let interactive_gate = Arc::new(InteractiveApprovalGate::new(Arc::clone(&broker)));
        let base_approval: Arc<dyn agent_contracts::ApprovalGate> = if read_only {
            Arc::new(PolicyApprovalGate::read_only())
        } else {
            interactive_gate.clone()
        };
        let gate = Arc::new(
            TaskApprovalGate::new(base_approval)
                .with_host_policies(policies.clone())
                .with_durable_grant_uses(
                    workspace.state_dir().to_owned(),
                    resumed,
                    agent_storage::publish_synced_file,
                ),
        );
        let tools = agent_compose::native_services::install_from_env(
            BuiltinToolDispatcher::with_config_recipes_and_host_death_watchdog(
                workspace.clone(),
                Default::default(),
                (*recipes).clone(),
                true,
            ),
        )?;
        let mut compose_config = ComposeConfig::product_baseline(
            workspace.clone(),
            context,
            model,
            gate,
            Arc::new(tools),
        );
        compose_config.max_tool_rounds = self.config.max_rounds;
        compose_config.provider_profile_digest = provider_profile_digest.clone();
        compose_config.cache_routing = cache_routing;
        compose_config.journal = Some(Arc::new(
            FileEventJournal::open(workspace.state_dir().join("traces")).await?,
        ));
        compose_config.host_policies = Some(policies);
        compose_config.artifact_store = Some(Arc::new(workspace.clone()));
        compose_config.output_broker = Some(Arc::new(WorkspaceOutputBroker::new(Arc::new(
            workspace.clone(),
        ))));
        compose_config.effect_reservation_journal = Some(
            workspace
                .state_dir()
                .join("authority/broker-reservations.jsonl"),
        );
        compose_config.verification_recipes = Some(recipes.clone());
        compose_config.project_proof_refresh = !recipes.is_empty();
        let runtime = compose_with_system_policy(compose_config, system_policy).await?;
        let _events = runtime.subscribe();
        runtime.instance.start().await?;
        named
            .boot(&runtime.instance, &runtime.workspace, plan.checkpoint)
            .await?;
        let run_config = HostRunConfig {
            context_policy: self.config.context_policy.as_str().to_owned(),
            max_model_rounds_from_cli: self.config.max_rounds.is_some(),
            maintenance_max_calls_per_maintain: u32::try_from(
                maintenance_budget.max_calls_per_maintain,
            )
            .unwrap_or(u32::MAX),
            maintenance_max_tokens_per_maintain: (maintenance_budget.max_tokens_per_maintain
                != u64::MAX)
                .then_some(maintenance_budget.max_tokens_per_maintain),
            maintenance_timeout_secs,
            provider_profile_digest,
            prompt_cache_mode,
            model_id,
            model_context_window,
            read_only,
        };
        let handle = runtime.handle().clone();
        let registry = WorkControlSessionRegistry::new(handle.run_id());
        let checkpoints = runtime.instance.checkpoint_plane();
        let plane = HostPlane {
            profile: negotiated_profile()?,
            handle,
            broker,
            gate: interactive_gate,
            registry,
            workspace: Arc::new(runtime.workspace.clone()),
            checkpoints: Some(checkpoints),
            run_config: Some(run_config),
        };
        let info = ManagedSessionInfo {
            name: request.name.clone(),
            workspace: runtime.workspace.root().to_path_buf(),
            state_dir: named.state_dir().to_path_buf(),
            isolated,
            read_only,
            resumed_from_checkpoint: resumed,
            opened_at_ms: now_ms(),
            model_banner: banner,
        };
        Ok(ActiveSession {
            info,
            plane,
            settings_path: None,
            isolation_scope: TaskWorkspaceScope::default(),
            runtime: Some(runtime),
            _lock: Some(lock),
        })
    }

    pub async fn close_session(&self, name: &str) -> anyhow::Result<bool> {
        let removed = self.sessions.write().await.remove(name);
        let Some(mut session) = removed else {
            return Ok(false);
        };
        if let Some(runtime) = session.runtime.take() {
            runtime.shutdown().await?;
        }
        drop(session._lock);
        Ok(true)
    }

    /// Gracefully shut down every daemon-owned session actor and release locks.
    pub async fn shutdown_all(&self) -> anyhow::Result<()> {
        let drained: Vec<ActiveSession> = {
            let mut sessions = self.sessions.write().await;
            std::mem::take(&mut *sessions).into_values().collect()
        };
        let mut first_error = None;
        for mut session in drained {
            if let Some(runtime) = session.runtime.take()
                && let Err(error) = runtime.shutdown().await
                && first_error.is_none()
            {
                first_error = Some(error);
            }
            drop(session._lock);
        }
        if let Some(error) = first_error {
            return Err(error.into());
        }
        Ok(())
    }

    pub async fn session_plane(&self, name: &str) -> Option<(HostPlane, bool)> {
        let sessions = self.sessions.read().await;
        sessions
            .get(name)
            .map(|entry| (entry.plane.clone(), entry.info.read_only))
    }

    /// Resolve inspection context (named session + workspace + scope + settings)
    /// for either an active or closed session.
    async fn inspect_context(
        &self,
        name: &str,
        workspace_override: Option<&Path>,
        settings_override: Option<&Path>,
    ) -> anyhow::Result<(
        NamedSession,
        PathBuf,
        TaskWorkspaceScope,
        Option<Settings>,
        Option<PathBuf>,
    )> {
        let active_meta = {
            let sessions = self.sessions.read().await;
            sessions
                .get(name)
                .map(|entry| (entry.settings_path.clone(), entry.isolation_scope.clone()))
        };
        let effective_settings_path = settings_override
            .map(Path::to_path_buf)
            .or_else(|| active_meta.as_ref().and_then(|(path, _)| path.clone()))
            .or_else(|| self.config.default_settings.clone());

        if let Some(settings_path) = effective_settings_path {
            let settings = Settings::load(&settings_path)?;
            let scope = TaskWorkspaceScope::new(settings.isolation_sources.clone())?;
            let named =
                NamedSession::inspect(&settings.workspace, &settings.state_dir, name).await?;
            let binding = named.isolation_binding(&scope).await?;
            let workspace = binding
                .as_ref()
                .map_or(settings.workspace.clone(), |b| b.workspace_root.clone());
            Ok((named, workspace, scope, Some(settings), Some(settings_path)))
        } else {
            let root = workspace_override.unwrap_or(&self.config.default_workspace);
            let named = NamedSession::inspect(root, &self.config.sessions_root, name).await?;
            let scope = active_meta.map(|(_, scope)| scope).unwrap_or_default();
            let binding = named.isolation_binding(&scope).await?;
            let workspace = binding
                .as_ref()
                .map_or(root.to_path_buf(), |b| b.workspace_root.clone());
            Ok((named, workspace, scope, None, None))
        }
    }

    pub async fn review_session(
        &self,
        name: &str,
        workspace: Option<&Path>,
        settings_path: Option<&Path>,
    ) -> anyhow::Result<agent_compose::sessions::review::SessionReview> {
        let (named, effective_workspace, scope, settings, settings_file) =
            self.inspect_context(name, workspace, settings_path).await?;
        let recipes = match settings {
            Some(settings) => settings.recipe_catalog_for_review(&effective_workspace)?,
            None => VerificationRecipes::discover_without_processes(&effective_workspace)?
                .with_cargo_integration_targets(&self.config.cargo_test_targets)
                .map_err(anyhow::Error::msg)?,
        };
        let mut report = agent_compose::sessions::review::read(&named, scope, recipes).await?;
        if let Some(path) = settings_file {
            report.include_settings_path(&path);
        }
        Ok(report)
    }

    pub async fn failure_history(
        &self,
        name: &str,
        workspace: Option<&Path>,
        settings_path: Option<&Path>,
        after: Option<&str>,
        turn: Option<TurnId>,
    ) -> anyhow::Result<agent_compose::sessions::review::FailureHistoryPage> {
        let (named, _, scope, _, _) = self.inspect_context(name, workspace, settings_path).await?;
        agent_compose::sessions::review::read_failure_history(&named, scope, after, turn).await
    }

    pub async fn export_failure(
        &self,
        name: &str,
        workspace: Option<&Path>,
        settings_path: Option<&Path>,
        turn: TurnId,
        destination: &Path,
    ) -> anyhow::Result<agent_compose::sessions::review::FailureExport> {
        let (named, _, scope, _, _) = self.inspect_context(name, workspace, settings_path).await?;
        agent_compose::sessions::review::export_failure(&named, scope, turn, destination).await
    }

    pub async fn export_delivery(
        &self,
        name: &str,
        workspace: Option<&Path>,
        settings_path: Option<&Path>,
        destination: &Path,
    ) -> anyhow::Result<agent_workspace::TaskDeliveryVerification> {
        let (named, _, scope, _, _) = self.inspect_context(name, workspace, settings_path).await?;
        delivery::export_session_delivery(&named, &scope, destination).await
    }

    pub async fn verify_delivery(
        &self,
        name: &str,
        workspace: Option<&Path>,
        settings_path: Option<&Path>,
        bundle: &Path,
    ) -> anyhow::Result<agent_workspace::TaskDeliveryVerification> {
        let (named, _, scope, _, _) = self.inspect_context(name, workspace, settings_path).await?;
        delivery::verify_session_delivery(&named, &scope, bundle).await
    }

    pub async fn validate_delivery(
        &self,
        name: &str,
        workspace: Option<&Path>,
        settings_path: Option<&Path>,
        bundle: &Path,
        recipe_id: &str,
    ) -> anyhow::Result<delivery::Report> {
        let (named, effective_workspace, scope, settings, _) =
            self.inspect_context(name, workspace, settings_path).await?;
        let recipes = match settings {
            Some(settings) => settings.recipe_catalog(&effective_workspace, None)?.recipes,
            None => VerificationRecipes::discover_for_profile(&effective_workspace, None)?
                .0
                .with_cargo_integration_targets(&self.config.cargo_test_targets)
                .map_err(anyhow::Error::msg)?,
        };
        delivery::validate_session_delivery(&named, &scope, bundle, &recipes, recipe_id).await
    }

    pub async fn check_delivery_acceptance(
        &self,
        name: &str,
        workspace: Option<&Path>,
        settings_path: Option<&Path>,
        bundle: &Path,
        recipe_id: &str,
    ) -> anyhow::Result<delivery::Report> {
        let (named, effective_workspace, scope, settings, _) =
            self.inspect_context(name, workspace, settings_path).await?;
        let recipes = match settings {
            Some(settings) => settings.recipe_catalog(&effective_workspace, None)?.recipes,
            None => VerificationRecipes::discover_for_profile(&effective_workspace, None)?
                .0
                .with_cargo_integration_targets(&self.config.cargo_test_targets)
                .map_err(anyhow::Error::msg)?,
        };
        delivery::check_session_delivery_acceptance(&named, &scope, bundle, &recipes, recipe_id)
            .await
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}
