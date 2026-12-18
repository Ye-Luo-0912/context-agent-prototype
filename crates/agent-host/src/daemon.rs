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
    OperatorRuntime, compose_operator_session_with_environment, configure_operator_autonomy,
    configure_operator_work_task_defaults,
};
use agent_compose::operator_settings::Settings;
use agent_compose::sessions::NamedSession;
use agent_compose::{
    ComposeConfig, ComposedRuntime, ContextPolicy, HostToolPolicyRegistry, ModelSelection,
    SystemPolicy, build_context_engine, compose_with_system_policy, maintenance_budget_from_env,
    try_maintenance_transport_from_env, try_model_from_env,
};
use agent_contracts::{CancellationToken, ContentDigest, ModelTransport, TaskId, TurnId};
use agent_core::{ApprovalBroker, InteractiveApprovalGate, PolicyApprovalGate, TaskApprovalGate};
use agent_runtime::{HostRunConfig, WorkControlSessionRegistry};
use agent_storage::FileEventJournal;
use agent_workspace::{ExclusiveFileLock, TaskWorkspaceScope, WorkspaceOutputBroker};
use anyhow::bail;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock};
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
    #[serde(default)]
    pub resume_with_model_change: Option<TaskId>,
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
    pub require_verified_completion: bool,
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

#[derive(Clone)]
struct SessionBinding {
    project: PathBuf,
    state_home: PathBuf,
    settings_path: Option<PathBuf>,
    settings: Option<Arc<Settings>>,
    scope: TaskWorkspaceScope,
}

impl SessionBinding {
    fn check_workspace(&self, requested: Option<&Path>) -> anyhow::Result<()> {
        if let Some(requested) = requested
            && requested.canonicalize()? != self.project
        {
            bail!("session workspace conflicts with its bound operator profile");
        }
        Ok(())
    }

    fn environment(&self) -> anyhow::Result<BTreeMap<String, String>> {
        self.settings
            .as_deref()
            .map(Settings::environment_plan)
            .transpose()
            .map(Option::unwrap_or_default)
    }

    fn profile_digest(
        &self,
        environment: &BTreeMap<String, String>,
    ) -> anyhow::Result<Option<ContentDigest>> {
        let Some(settings) = &self.settings else {
            return Ok(None);
        };
        Ok(Some(ContentDigest::sha256_bytes(&serde_json::to_vec(&(
            settings.source_digest(),
            environment,
        ))?)))
    }
}

/// Outcome of looking up an active session plane with an optional workspace check.
#[derive(Debug)]
pub enum SessionLookupError {
    NotOpen,
    WorkspaceConflict(String),
}

/// Outcome of closing a session over the daemon control API.
#[derive(Debug)]
pub enum CloseSessionError {
    WorkspaceConflict(String),
    AttachedPrimary,
    ShutdownFailed(anyhow::Error),
}

struct ActiveSession {
    info: ManagedSessionInfo,
    plane: HostPlane,
    binding: SessionBinding,
    profile_digest: Option<ContentDigest>,
    /// True when the session belongs to a dual-transport primary host runtime
    /// owned outside the daemon (`register_attached_session`). HTTP `DELETE`
    /// refuses to detach/orphan it while the IPC host is serving.
    attached: bool,
    /// Cancelled immediately when the session closes or the daemon shuts down,
    /// waking and terminating any live SSE streams without waiting for keepalive
    /// or leaking `WorkControlSessionRegistry` / semaphore permits.
    cancel: CancellationToken,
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
    // Serialize registry transitions while leaving live Runtime actors and
    // their read APIs independent of another session opening or closing.
    lifecycle: Mutex<()>,
    model_override: Option<Arc<dyn ModelTransport>>,
}

impl BackendDaemon {
    pub fn new(config: DaemonConfig) -> Self {
        Self {
            config,
            sessions: RwLock::new(BTreeMap::new()),
            lifecycle: Mutex::new(()),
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
        let _transition = self.lifecycle.lock().await;
        let requested_workspace =
            (settings_path.is_none() && !isolated).then_some(workspace.as_path());
        let mut binding = self.resolve_binding(requested_workspace, settings_path.as_deref())?;
        binding.scope = isolation_scope;
        let digest = binding.profile_digest(&binding.environment()?)?;
        let mut sessions = self.sessions.write().await;
        if sessions.contains_key(&name) {
            bail!("session name is already bound");
        }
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
            require_verified_completion: binding
                .settings
                .as_ref()
                .is_some_and(|s| s.require_verified_completion),
        };
        sessions.insert(
            name,
            ActiveSession {
                info,
                plane,
                binding,
                profile_digest: digest,
                attached: true,
                cancel: CancellationToken::new(),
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
        let root = workspace
            .unwrap_or(&self.config.default_workspace)
            .canonicalize()?;
        let active = self.sessions.read().await;
        let mut homes = std::collections::BTreeSet::from([self.config.sessions_root.clone()]);
        let mut entries = BTreeMap::new();
        for session in active.values().filter(|s| s.binding.project == root) {
            homes.insert(session.binding.state_home.clone());
            entries.insert(
                session.info.name.clone(),
                SessionListingItem {
                    session: session.info.name.clone(),
                    active: true,
                    active_info: Some(session.info.clone()),
                },
            );
        }
        drop(active);
        for home in homes {
            for name in NamedSession::list(&root, &home).await? {
                entries.entry(name.clone()).or_insert(SessionListingItem {
                    session: name,
                    active: false,
                    active_info: None,
                });
            }
        }
        Ok(entries.into_values().collect())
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
    fn resolve_binding(
        &self,
        workspace: Option<&Path>,
        settings: Option<&Path>,
    ) -> anyhow::Result<SessionBinding> {
        let settings_path = settings
            .or(self.config.default_settings.as_deref())
            .map(Path::canonicalize)
            .transpose()?;
        let settings = settings_path
            .as_deref()
            .map(Settings::load)
            .transpose()?
            .map(Arc::new);
        let (project, state_home, scope) = if let Some(settings) = &settings {
            (
                settings.workspace.clone(),
                settings.state_dir.clone(),
                TaskWorkspaceScope::new(settings.isolation_sources.clone())?,
            )
        } else {
            (
                workspace
                    .unwrap_or(&self.config.default_workspace)
                    .canonicalize()?,
                self.config.sessions_root.clone(),
                TaskWorkspaceScope::default(),
            )
        };
        let binding = SessionBinding {
            project,
            state_home,
            scope,
            settings_path,
            settings,
        };
        binding.check_workspace(workspace)?;
        Ok(binding)
    }

    pub async fn open_session(
        &self,
        request: OpenSessionRequest,
    ) -> anyhow::Result<ManagedSessionInfo> {
        if !agent_workspace::valid_project_session_name(&request.name) {
            bail!("session name must be 1–64 lowercase ASCII letters, digits or hyphens");
        }
        let _transition = self.lifecycle.lock().await;
        let read_only = self.config.read_only || request.read_only;
        // Always resolve the requested binding up front — including when
        // `request.workspace` or `request.settings` is omitted — so an
        // existing active session bound to another workspace or operator
        // profile can never be silently hijacked by an unqualified open.
        let binding =
            self.resolve_binding(request.workspace.as_deref(), request.settings.as_deref())?;
        let requested_digest = binding.profile_digest(&binding.environment()?)?;
        {
            let sessions = self.sessions.read().await;
            if let Some(existing) = sessions.get(&request.name) {
                if binding.project != existing.binding.project {
                    bail!("session workspace conflicts with the active session");
                }
                if binding.state_home != existing.binding.state_home
                    || binding.settings_path != existing.binding.settings_path
                    || binding.scope != existing.binding.scope
                    || requested_digest != existing.profile_digest
                {
                    bail!("operator profile conflicts with the active session");
                }
                if read_only != existing.info.read_only
                    || request.isolated && !existing.info.isolated
                {
                    bail!("requested access or isolation conflicts with the active session");
                }
                if request.resume_with_unknown_usage.is_some()
                    || request.resume_with_model_change.is_some()
                {
                    bail!("resume options apply when opening a closed session");
                }
                return Ok(existing.info.clone());
            }
            if sessions.len() >= MAX_ACTIVE_SESSIONS {
                bail!("daemon active session cap ({MAX_ACTIVE_SESSIONS}) reached");
            }
        }

        if request.resume_with_model_change.is_some() && binding.settings.is_none() {
            bail!("model change requires the operator profile for the named session");
        }
        let active = if binding.settings.is_some() {
            self.compose_settings_session(&request, binding, read_only)
                .await?
        } else {
            self.compose_workspace_session(&request, binding, read_only)
                .await?
        };
        let info = active.info.clone();
        self.sessions.write().await.insert(request.name, active);
        Ok(info)
    }

    async fn compose_settings_session(
        &self,
        request: &OpenSessionRequest,
        binding: SessionBinding,
        read_only: bool,
    ) -> anyhow::Result<ActiveSession> {
        let settings = binding
            .settings
            .as_deref()
            .expect("resolved operator profile");
        let environment = binding.environment()?;
        let profile_digest = binding.profile_digest(&environment)?;
        let named =
            NamedSession::open(&binding.project, &binding.state_home, &request.name).await?;
        let lock = named.acquire()?;
        let plan = named
            .plan_with_scope(request.isolated, binding.scope.clone())
            .await?;
        if let Some(task_id) = request.resume_with_model_change
            && plan
                .checkpoint
                .as_ref()
                .and_then(|checkpoint| checkpoint.current_task_id)
                != Some(task_id)
        {
            bail!("model change does not match the active Task in this checkpoint");
        }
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
            recipes,
            banner,
            provider_profile_digest,
            prompt_cache_mode,
            model_id,
            model_context_window,
            maintenance_budget,
            maintenance_timeout_secs,
            ..
        } = compose_operator_session_with_environment(
            settings,
            base_approval,
            Some(&plan),
            system_policy,
            &environment,
        )
        .await?;
        let boot_result: anyhow::Result<agent_platform_protocol::NegotiatedContractProfile> =
            async {
                let _events = runtime.subscribe();
                runtime.instance.start().await?;
                configure_operator_autonomy(
                    &runtime,
                    settings,
                    true,
                    request.resume_with_unknown_usage,
                    request.resume_with_model_change,
                )
                .await?;
                configure_operator_work_task_defaults(&runtime, settings, &recipes).await?;
                named
                    .boot(&runtime.instance, &runtime.workspace, plan.checkpoint)
                    .await?;
                negotiated_profile()
            }
            .await;
        let profile = match boot_result {
            Ok(profile) => profile,
            Err(error) => {
                // Explicitly shut down the spawned actor before releasing the
                // OS session lock so no orphan actor can race with a retry.
                let _ = runtime.shutdown().await;
                drop(lock);
                return Err(error);
            }
        };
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
            profile,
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
            require_verified_completion: settings.require_verified_completion,
        };
        Ok(ActiveSession {
            info,
            plane,
            binding,
            profile_digest,
            attached: false,
            cancel: CancellationToken::new(),
            runtime: Some(runtime),
            _lock: Some(lock),
        })
    }

    async fn compose_workspace_session(
        &self,
        request: &OpenSessionRequest,
        binding: SessionBinding,
        read_only: bool,
    ) -> anyhow::Result<ActiveSession> {
        let named =
            NamedSession::open(&binding.project, &binding.state_home, &request.name).await?;
        let lock = named.acquire()?;
        let plan = named.plan(request.isolated).await?;
        if plan.has_autonomous_budget() {
            bail!(
                "the session carries an autonomous budget; reopen with its original operator settings"
            );
        }
        let resumed = plan.checkpoint.is_some();
        let isolated = request.isolated || plan.binding().is_some();
        let agent_roots = [binding.project.as_path(), binding.state_home.as_path()];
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
        let boot_result: anyhow::Result<agent_platform_protocol::NegotiatedContractProfile> =
            async {
                let _events = runtime.subscribe();
                runtime.instance.start().await?;
                named
                    .boot(&runtime.instance, &runtime.workspace, plan.checkpoint)
                    .await?;
                negotiated_profile()
            }
            .await;
        let profile = match boot_result {
            Ok(profile) => profile,
            Err(error) => {
                // Explicitly shut down the spawned actor before releasing the
                // OS session lock so no orphan actor can race with a retry.
                let _ = runtime.shutdown().await;
                drop(lock);
                return Err(error);
            }
        };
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
            profile,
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
            require_verified_completion: false,
        };
        Ok(ActiveSession {
            info,
            plane,
            binding,
            profile_digest: None,
            attached: false,
            cancel: CancellationToken::new(),
            runtime: Some(runtime),
            _lock: Some(lock),
        })
    }

    pub async fn close_session(&self, name: &str) -> anyhow::Result<bool> {
        match self.close_session_checked(name, None).await {
            Ok(closed) => Ok(closed),
            Err(CloseSessionError::AttachedPrimary) => {
                bail!("cannot close host-attached primary session over HTTP")
            }
            Err(CloseSessionError::WorkspaceConflict(message)) => bail!("{message}"),
            Err(CloseSessionError::ShutdownFailed(error)) => Err(error),
        }
    }

    pub async fn close_session_checked(
        &self,
        name: &str,
        workspace: Option<&Path>,
    ) -> Result<bool, CloseSessionError> {
        let _transition = self.lifecycle.lock().await;
        let removed = {
            let mut sessions = self.sessions.write().await;
            let Some(existing) = sessions.get(name) else {
                return Ok(false);
            };
            if let Err(error) = existing.binding.check_workspace(workspace) {
                return Err(CloseSessionError::WorkspaceConflict(error.to_string()));
            }
            if existing.attached {
                return Err(CloseSessionError::AttachedPrimary);
            }
            sessions.remove(name)
        };
        let Some(mut session) = removed else {
            return Ok(false);
        };
        // Immediately signal any active SSE streams on this session to close
        // and drop their `SessionGrantGuard` / `HostPlane` / SSE permits.
        session.cancel.cancel();
        let shutdown_result = if let Some(runtime) = session.runtime.take() {
            runtime.shutdown().await.map_err(anyhow::Error::from)
        } else {
            Ok(())
        };
        drop(session._lock);
        shutdown_result.map_err(CloseSessionError::ShutdownFailed)?;
        Ok(true)
    }

    /// Gracefully shut down every daemon-owned session actor and release locks.
    pub async fn shutdown_all(&self) -> anyhow::Result<()> {
        let _transition = self.lifecycle.lock().await;
        let drained: Vec<ActiveSession> = {
            let mut sessions = self.sessions.write().await;
            std::mem::take(&mut *sessions).into_values().collect()
        };
        let mut first_error = None;
        for mut session in drained {
            session.cancel.cancel();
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
        self.session_plane_checked(name, None)
            .await
            .ok()
            .map(|(plane, read_only, _)| (plane, read_only))
    }

    pub async fn session_plane_checked(
        &self,
        name: &str,
        workspace: Option<&Path>,
    ) -> Result<(HostPlane, bool, CancellationToken), SessionLookupError> {
        let sessions = self.sessions.read().await;
        let Some(entry) = sessions.get(name) else {
            return Err(SessionLookupError::NotOpen);
        };
        if let Err(error) = entry.binding.check_workspace(workspace) {
            return Err(SessionLookupError::WorkspaceConflict(error.to_string()));
        }
        Ok((
            entry.plane.clone(),
            entry.info.read_only,
            entry.cancel.clone(),
        ))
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
        Option<Arc<Settings>>,
        Option<PathBuf>,
    )> {
        let active_binding = self
            .sessions
            .read()
            .await
            .get(name)
            .map(|entry| entry.binding.clone());
        let binding = if let Some(binding) = active_binding {
            binding.check_workspace(workspace_override)?;
            if let Some(path) = settings_override
                && binding.settings_path.as_ref() != Some(&path.canonicalize()?)
            {
                bail!("operator profile conflicts with the active session");
            }
            binding
        } else {
            self.resolve_binding(workspace_override, settings_override)?
        };
        let named = NamedSession::inspect(&binding.project, &binding.state_home, name).await?;
        let isolated = named.isolation_binding(&binding.scope).await?;
        let workspace = isolated.map_or(binding.project, |isolated| isolated.workspace_root);
        Ok((
            named,
            workspace,
            binding.scope,
            binding.settings,
            binding.settings_path,
        ))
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
