//! The `agent-host` binary: one workspace, one local Platform host.
//!
//! Composition mirrors the TUI's (same kernel, tools, approval and context
//! choices) but replaces the terminal UI with the local IPC server. The
//! process stays in the foreground owning its workspace; clients attach and
//! detach freely. `--read-only` serves snapshot/subscribe-only sessions.
//! `--restore-latest` resumes the newest verifiable checkpoint store
//! artifact before the server accepts any client.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use agent_compose::operator_session::{
    OperatorRuntime, compose_operator_session, configure_operator_autonomy,
    configure_operator_work_task_defaults,
};
use agent_compose::operator_settings::Settings;
use agent_compose::{
    ComposeConfig, ComposedRuntime, ContextPolicy, HostToolPolicyRegistry, ModelSelection,
    SystemPolicy, build_context_engine, compose_with_system_policy, maintenance_budget_from_env,
    try_maintenance_transport_from_env, try_model_from_env,
};
use agent_core::{ApprovalBroker, InteractiveApprovalGate, PolicyApprovalGate, TaskApprovalGate};
use agent_host::daemon::{BackendDaemon, DaemonConfig};
use agent_host::http::{
    BoundHttpGateway, HttpGatewayConfig, generate_bearer_token, write_private_token_file,
};
use agent_host::{
    HostPlane, HostServer, LocalEndpoint, SingleInstance, negotiated_profile,
    session_schema_digest_hex,
};
use agent_runtime::WorkControlSessionRegistry;
use agent_storage::FileEventJournal;
use agent_workspace::{Workspace, WorkspaceOutputBroker};
use anyhow::Context as _;
use tool_runtime::{BuiltinToolDispatcher, CargoIntegrationTarget, VerificationRecipes};

struct Args {
    workdir: Option<std::path::PathBuf>,
    pipe: Option<String>,
    socket: Option<std::path::PathBuf>,
    read_only: bool,
    /// Resume from the newest *verifiable* checkpoint in the workspace
    /// store (envelope checksum, bounds and compatibility verified through
    /// the runtime's own store — never a file-name guess; a refused store
    /// fails startup closed).
    restore_latest: bool,
    session: Option<String>,
    isolated: bool,
    sessions_root: Option<std::path::PathBuf>,
    settings: Option<std::path::PathBuf>,
    list_sessions: bool,
    review_session: Option<String>,
    search_sessions: Option<String>,
    sessions_after: Option<String>,
    cargo_test_targets: Vec<CargoIntegrationTarget>,
    context_policy: Option<String>,
    system_policy_file: Option<std::path::PathBuf>,
    /// F5: the finite per-turn MODEL-round budget for this host's runs. Parsed
    /// through the shared strict validator; unset inherits the kernel default,
    /// and the effective value is reported on every snapshot either way.
    max_rounds: Option<usize>,
    /// B4/N8: path to a bounded JSON file of MCP server declarations.
    mcp_config: Option<std::path::PathBuf>,
    /// B4/N8: a directory whose subdirectories each may carry a plugin.json
    /// package manifest; discovered packages are installed, enabled and
    /// offered (their skills activated) — the operator's explicit root IS
    /// the enabling act.
    plugins_root: Option<std::path::PathBuf>,
    /// Unified multi-session agent backend daemon mode (HTTP+SSE API).
    daemon: bool,
    /// Loopback HTTP+SSE bind address (e.g. `127.0.0.1:8787` or `127.0.0.1:0`).
    http_bind: Option<String>,
    /// Environment variable carrying the HTTP bearer token.
    http_token_env: Option<String>,
    /// Private file where the HTTP bearer token is written on startup.
    http_token_file: Option<std::path::PathBuf>,
}

fn parse_args() -> anyhow::Result<Args> {
    let mut args = Args {
        workdir: None,
        pipe: None,
        socket: None,
        read_only: false,
        restore_latest: false,
        session: None,
        isolated: false,
        sessions_root: None,
        settings: None,
        list_sessions: false,
        review_session: None,
        search_sessions: None,
        sessions_after: None,
        cargo_test_targets: Vec::new(),
        context_policy: None,
        system_policy_file: None,
        max_rounds: None,
        mcp_config: None,
        plugins_root: None,
        daemon: false,
        http_bind: None,
        http_token_env: None,
        http_token_file: None,
    };
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--workdir" => {
                args.workdir = Some(iter.next().context("--workdir needs a path")?.into())
            }
            "--pipe" => args.pipe = Some(iter.next().context("--pipe needs a name")?),
            "--socket" => args.socket = Some(iter.next().context("--socket needs a path")?.into()),
            "--read-only" => args.read_only = true,
            "--restore-latest" => args.restore_latest = true,
            "--session" if args.session.is_none() => {
                args.session = Some(iter.next().context("--session needs a name")?)
            }
            "--isolated" if !args.isolated => args.isolated = true,
            "--sessions-root" if args.sessions_root.is_none() => {
                args.sessions_root =
                    Some(iter.next().context("--sessions-root needs a path")?.into());
            }
            "--settings" if args.settings.is_none() => {
                args.settings = Some(
                    iter.next()
                        .context("--settings needs an operator profile")?
                        .into(),
                );
            }
            "--list-sessions" if !args.list_sessions => args.list_sessions = true,
            "--review-session" if args.review_session.is_none() => {
                args.review_session = Some(iter.next().context("--review-session needs a name")?);
            }
            "--search-sessions" if args.search_sessions.is_none() => {
                args.search_sessions =
                    Some(iter.next().context("--search-sessions needs a query")?);
            }
            "--sessions-after" if args.sessions_after.is_none() => {
                args.sessions_after = Some(iter.next().context("--sessions-after needs a cursor")?);
            }
            "--cargo-test" => {
                let target = iter.next().context("--cargo-test needs PACKAGE:TARGET")?;
                let (package, target) = target
                    .split_once(':')
                    .context("--cargo-test needs PACKAGE:TARGET")?;
                if args.cargo_test_targets.len() == tool_runtime::MAX_VERIFICATION_RECIPES {
                    anyhow::bail!("too many Cargo integration targets");
                }
                args.cargo_test_targets.push(CargoIntegrationTarget {
                    base_recipe: "rust.workspace".into(),
                    package: package.into(),
                    target: target.into(),
                });
            }
            "--context-policy" => {
                args.context_policy = Some(iter.next().context("--context-policy needs a value")?)
            }
            "--system-policy-file" if args.system_policy_file.is_none() => {
                args.system_policy_file = Some(
                    iter.next()
                        .context("--system-policy-file needs a path")?
                        .into(),
                );
            }
            // F5: the same strict rule the TUI applies, so the two entry
            // points cannot disagree about what a legal budget is. An invalid
            // value fails startup before any workspace mutation.
            "--max-rounds" => {
                let raw = iter.next().context("--max-rounds needs a value")?;
                args.max_rounds = Some(agent_compose::parse_max_model_rounds(&raw)?);
            }
            other if other.starts_with("--max-rounds=") => {
                let raw = other.trim_start_matches("--max-rounds=");
                args.max_rounds = Some(agent_compose::parse_max_model_rounds(raw)?);
            }
            "--mcp-config" => {
                args.mcp_config = Some(iter.next().context("--mcp-config needs a path")?.into())
            }
            "--plugins-root" => {
                args.plugins_root = Some(iter.next().context("--plugins-root needs a path")?.into())
            }
            "--daemon" if !args.daemon => args.daemon = true,
            "--http-bind" if args.http_bind.is_none() => {
                args.http_bind = Some(iter.next().context("--http-bind needs a host:port")?)
            }
            other if other.starts_with("--http-bind=") && args.http_bind.is_none() => {
                args.http_bind = Some(other.trim_start_matches("--http-bind=").to_owned());
            }
            "--http-token-env" if args.http_token_env.is_none() => {
                args.http_token_env = Some(
                    iter.next()
                        .context("--http-token-env needs a variable name")?,
                )
            }
            other if other.starts_with("--http-token-env=") && args.http_token_env.is_none() => {
                args.http_token_env =
                    Some(other.trim_start_matches("--http-token-env=").to_owned());
            }
            "--http-token-file" if args.http_token_file.is_none() => {
                args.http_token_file = Some(
                    iter.next()
                        .context("--http-token-file needs a path")?
                        .into(),
                )
            }
            other if other.starts_with("--http-token-file=") && args.http_token_file.is_none() => {
                args.http_token_file = Some(other.trim_start_matches("--http-token-file=").into());
            }
            other => anyhow::bail!("unknown argument {other:?}; use agent-host --help"),
        }
    }
    if args.pipe.is_some() && args.socket.is_some() {
        anyhow::bail!("choose one endpoint: --pipe (Windows) or --socket (Unix)");
    }
    let discovery =
        args.list_sessions || args.search_sessions.is_some() || args.review_session.is_some();
    if args.daemon {
        anyhow::ensure!(
            !discovery
                && args.session.is_none()
                && !args.isolated
                && !args.restore_latest
                && args.pipe.is_none()
                && args.socket.is_none(),
            "--daemon runs multi-session HTTP+SSE mode and cannot be combined with single-session IPC or discovery flags"
        );
    }
    if discovery
        && (args.http_bind.is_some()
            || args.http_token_env.is_some()
            || args.http_token_file.is_some())
    {
        anyhow::bail!("HTTP gateway flags cannot be combined with session discovery commands");
    }
    if !args.daemon
        && args.http_bind.is_none()
        && (args.http_token_env.is_some() || args.http_token_file.is_some())
    {
        anyhow::bail!("--http-token-env and --http-token-file require --daemon or --http-bind");
    }
    if discovery && args.review_session.is_none() && !args.cargo_test_targets.is_empty() {
        anyhow::bail!("--cargo-test is a runtime option");
    }
    if discovery
        && (args.session.is_some()
            || args.restore_latest
            || args.pipe.is_some()
            || args.socket.is_some())
    {
        anyhow::bail!("session discovery cannot be combined with opening a Runtime");
    }
    if (args.list_sessions as u8
        + args.search_sessions.is_some() as u8
        + args.review_session.is_some() as u8)
        > 1
        || args.sessions_after.is_some() && args.search_sessions.is_none()
    {
        anyhow::bail!(
            "choose --list-sessions, --search-sessions [--sessions-after CURSOR], or --review-session"
        );
    }
    if args.sessions_root.is_some() && args.session.is_none() && !discovery && !args.daemon {
        anyhow::bail!("--sessions-root requires --session, --daemon, or a discovery command");
    }
    if args.isolated && args.session.is_none() && args.review_session.is_none() {
        anyhow::bail!("--isolated requires --session or --review-session");
    }
    if args.settings.is_some() {
        let settings_review =
            args.review_session.is_some() && !args.list_sessions && args.search_sessions.is_none();
        anyhow::ensure!(
            ((args.session.is_some() && !discovery) || settings_review || args.daemon)
                && !args.restore_latest,
            "--settings requires --session, --daemon, or --review-session"
        );
        anyhow::ensure!(
            args.sessions_root.is_none()
                && args.context_policy.is_none()
                && args.system_policy_file.is_none()
                && args.max_rounds.is_none()
                && args.cargo_test_targets.is_empty()
                && args.mcp_config.is_none()
                && args.plugins_root.is_none(),
            "session storage, model bounds and tools come from the selected operator profile"
        );
    }
    Ok(args)
}

fn resolve_endpoint(args: &Args, workspace_root: &std::path::Path) -> LocalEndpoint {
    match (&args.pipe, &args.socket) {
        (Some(name), _) => LocalEndpoint::NamedPipe(name.clone()),
        (None, Some(path)) => LocalEndpoint::UnixSocket(path.clone()),
        (None, None) => default_endpoint(workspace_root),
    }
}

fn named_session_home(args: &Args) -> anyhow::Result<std::path::PathBuf> {
    if let Some(home) = &args.sessions_root {
        return Ok(home.clone());
    }
    agent_compose::sessions::default_session_home()
        .context("set --sessions-root to an absolute operator-owned directory")
}

fn named_session_endpoint(
    args: &Args,
    session: &agent_compose::sessions::NamedSession,
) -> LocalEndpoint {
    #[cfg(windows)]
    if args.pipe.is_none() && args.socket.is_none() {
        let key = agent_contracts::ContentDigest::sha256_bytes(
            session.state_dir().as_os_str().as_encoded_bytes(),
        )
        .to_string();
        return LocalEndpoint::NamedPipe(format!("focus-agent.session-{}", &key[..24]));
    }
    resolve_endpoint(args, session.state_dir())
}

#[cfg(windows)]
fn default_endpoint(_workspace_root: &std::path::Path) -> LocalEndpoint {
    // Matches the .NET client's AgentTransports.DefaultPipeName; the pipe
    // name space is additionally guarded by the current-user DACL and the
    // per-connection token check, and FILE_FLAG_FIRST_PIPE_INSTANCE
    // refuses takeover of a live pipe.
    LocalEndpoint::NamedPipe("focus-agent.platform.v1".to_string())
}

#[cfg(unix)]
fn default_endpoint(workspace_root: &std::path::Path) -> LocalEndpoint {
    // Never a fixed global /tmp name: the endpoint is user-private and
    // workspace-scoped. Clients that rely on the old fixed default must
    // pass --socket (or derive the same workspace-scoped path) explicitly.
    LocalEndpoint::UnixSocket(agent_host::default_socket_path_for(workspace_root))
}

fn main() -> anyhow::Result<()> {
    // The re-entered host-death watchdog (PROCESS-01) must not run normal
    // startup; because this binary dispatches on the marker, arming the
    // Unix containment for the tool dispatcher below is legitimate.
    if agent_process::watchdog::run_if_armed_and_exit() {
        return Ok(());
    }
    if std::env::args().skip(1).eq(["--help"]) {
        println!(
            "Usage: agent-host [--workdir PATH] [--pipe NAME | --socket PATH]\n\
             Daemon (multi-session HTTP+SSE): --daemon [--http-bind 127.0.0.1:8787] [--http-token-env VAR | --http-token-file PATH]\n\
             Dual-transport: [--session NAME] [--pipe NAME | --socket PATH] --http-bind 127.0.0.1:PORT\n\
             Session: --session NAME [--isolated] [--sessions-root PATH | --settings PATH]\n\
             Discovery: --list-sessions | --search-sessions QUERY [--sessions-after CURSOR] | --review-session NAME [--settings PATH]\n\
             Verification: --cargo-test PACKAGE:TARGET (repeatable)\n\
             Runtime: --read-only --restore-latest --context-policy append|rolling|dynamic|service --system-policy-file PATH\n\
             Limits and capabilities: --max-rounds COUNT --mcp-config PATH --plugins-root PATH"
        );
        return Ok(());
    }
    let args = parse_args()?;
    let settings = args.settings.as_deref().map(Settings::load).transpose()?;
    if let Some(settings) = &settings {
        if let Some(requested) = &args.workdir {
            anyhow::ensure!(
                requested.canonicalize()? == settings.workspace,
                "the operator profile is for a different workspace"
            );
        }
        // Offline `--review-session` never invokes a provider and must not
        // require provider credentials to be present in the environment.
        // Validate the explicit provider environment plan eagerly without
        // writing secrets into process-global `std::env` (each session binds
        // its own `SessionEnvironment` explicitly at composition time).
        if args.review_session.is_none() && !args.daemon {
            let _ = settings.environment_plan()?;
        }
    }
    let mut builder = tokio::runtime::Builder::new_multi_thread();
    if cfg!(all(windows, debug_assertions)) {
        builder.thread_stack_size(8 * 1024 * 1024);
    }
    builder
        .enable_all()
        .build()?
        .block_on(real_main(args, settings))
}

fn resolve_http_gateway_config(args: &Args) -> anyhow::Result<Option<HttpGatewayConfig>> {
    let raw_bind = match (&args.http_bind, args.daemon) {
        (Some(bind), _) => bind.as_str(),
        (None, true) => "127.0.0.1:8787",
        (None, false) => return Ok(None),
    };
    let bind_addr: std::net::SocketAddr = raw_bind
        .parse()
        .with_context(|| format!("invalid --http-bind address {raw_bind:?}; expected IP:PORT"))?;
    let bearer_token = if let Some(var) = &args.http_token_env {
        let token = std::env::var(var)
            .with_context(|| format!("--http-token-env variable {var} is not set"))?;
        anyhow::ensure!(
            !token.trim().is_empty(),
            "--http-token-env variable {var} is empty"
        );
        token
    } else if let Ok(token) = std::env::var("AGENT_BACKEND_TOKEN")
        && !token.trim().is_empty()
    {
        token
    } else if args.http_token_file.is_some() {
        generate_bearer_token()
    } else {
        anyhow::bail!(
            "HTTP gateway requires authentication: set AGENT_BACKEND_TOKEN, --http-token-env VAR, or --http-token-file PATH"
        );
    };
    let config = HttpGatewayConfig {
        bind_addr,
        bearer_token,
    };
    config.validate()?;
    if let Some(path) = &args.http_token_file {
        write_private_token_file(path, &config.bearer_token)?;
    }
    Ok(Some(config))
}

async fn serve_daemon(args: &Args, settings: Option<Settings>) -> anyhow::Result<()> {
    let http_config = resolve_http_gateway_config(args)?
        .context("--daemon requires a loopback HTTP gateway configuration")?;
    let (default_workspace, sessions_root, context_policy) = match &settings {
        Some(s) => (
            s.workspace.clone(),
            s.state_dir.clone(),
            ContextPolicy::from_str_checked(&s.context)?,
        ),
        None => {
            let root = args
                .workdir
                .clone()
                .unwrap_or(std::env::current_dir().context("current directory")?);
            let policy = match &args.context_policy {
                Some(raw) => ContextPolicy::from_str_checked(raw)?,
                None => ContextPolicy::Rolling,
            };
            (root, named_session_home(args)?, policy)
        }
    };
    let daemon = Arc::new(BackendDaemon::new(DaemonConfig {
        default_workspace: default_workspace.clone(),
        sessions_root: sessions_root.clone(),
        default_settings: args.settings.clone(),
        context_policy,
        system_policy_file: args.system_policy_file.clone(),
        max_rounds: args.max_rounds,
        read_only: args.read_only,
        cargo_test_targets: args.cargo_test_targets.clone(),
        ipc_endpoint: None,
        http_bind: Some(http_config.bind_addr.to_string()),
    }));
    let stop = Arc::new(AtomicBool::new(false));
    let gateway =
        BoundHttpGateway::bind(http_config, Arc::clone(&daemon), Arc::clone(&stop)).await?;
    let http_url = gateway.base_url();
    println!(
        "{}",
        serde_json::json!({
            "status": "ready",
            "mode": "daemon",
            "http_url": http_url,
            "pid": std::process::id(),
            "workspace": default_workspace,
            "sessions_root": sessions_root,
            "token_file": args.http_token_file,
        })
    );
    let (done_tx, mut done_rx) = tokio::sync::oneshot::channel::<anyhow::Result<()>>();
    tokio::spawn(async move {
        let _ = done_tx.send(gateway.serve().await);
    });
    let server_result = tokio::select! {
        _ = tokio::signal::ctrl_c() => {
            stop.store(true, Ordering::SeqCst);
            done_rx.await.unwrap_or(Ok(()))
        }
        result = &mut done_rx => result.unwrap_or(Ok(())),
    };
    eprintln!("host: daemon shutting down");
    let shutdown_result = daemon.shutdown_all().await;
    server_result?;
    shutdown_result?;
    Ok(())
}

async fn real_main(args: Args, settings: Option<Settings>) -> anyhow::Result<()> {
    if args.daemon {
        return serve_daemon(&args, settings).await;
    }
    if let Some(name) = &args.review_session {
        let report = if let Some(settings) = settings {
            let scope =
                agent_workspace::TaskWorkspaceScope::new(settings.isolation_sources.clone())?;
            let session = agent_compose::sessions::NamedSession::inspect(
                &settings.workspace,
                &settings.state_dir,
                name,
            )
            .await?;
            let binding = session.isolation_binding(&scope).await?;
            let workspace = binding
                .as_ref()
                .map_or(settings.workspace.as_path(), |binding| {
                    binding.workspace_root.as_path()
                });
            let recipes = settings.recipe_catalog_for_review(workspace)?;
            let mut report =
                agent_compose::sessions::review::read(&session, scope, recipes).await?;
            if let Some(settings_path) = &args.settings {
                report.include_settings_path(settings_path);
            }
            report
        } else {
            let root = args
                .workdir
                .clone()
                .unwrap_or(std::env::current_dir().context("current directory")?);
            let session = agent_compose::sessions::NamedSession::inspect(
                &root,
                &named_session_home(&args)?,
                name,
            )
            .await?;
            let scope = agent_workspace::TaskWorkspaceScope::default();
            let binding = session.isolation_binding(&scope).await?;
            let workspace = binding
                .as_ref()
                .map_or(root.as_path(), |binding| binding.workspace_root.as_path());
            let recipes = VerificationRecipes::discover_without_processes(workspace)?
                .with_cargo_integration_targets(&args.cargo_test_targets)
                .map_err(anyhow::Error::msg)?;
            agent_compose::sessions::review::read(&session, scope, recipes).await?
        };
        println!("{}", serde_json::to_string(&report)?);
        return Ok(());
    }
    if let Some(settings) = settings {
        return serve_operator_session(&args, settings).await;
    }
    let root = args
        .workdir
        .clone()
        .unwrap_or(std::env::current_dir().context("current directory")?);
    if args.list_sessions {
        let sessions =
            agent_compose::sessions::NamedSession::list(&root, &named_session_home(&args)?).await?;
        println!(
            "{}",
            serde_json::json!({"workspace": root, "sessions": sessions})
        );
        return Ok(());
    }
    if let Some(query) = &args.search_sessions {
        let page = agent_compose::sessions::NamedSession::search(
            &root,
            &named_session_home(&args)?,
            query,
            args.sessions_after.as_deref(),
        )
        .await?;
        println!("{}", serde_json::json!({"workspace":root,"search":page}));
        return Ok(());
    }
    let policy = match &args.context_policy {
        Some(raw) => ContextPolicy::from_str_checked(raw)?,
        None => ContextPolicy::Rolling,
    };
    let named_location = args
        .session
        .as_deref()
        .map(|name| named_session_home(&args).map(|home| (name, home)))
        .transpose()?;
    let mut agent_roots = vec![root.as_path()];
    agent_roots.extend(named_location.iter().map(|(_, home)| home.as_path()));
    let system_policy = SystemPolicy::load(args.system_policy_file.as_deref(), &agent_roots)?;
    eprintln!("host: system_policy_sha256={}", system_policy.digest());

    let (model, provider_profile) = match try_model_from_env()? {
        ModelSelection::Mock(mock) => {
            eprintln!("host: demo mode (AGENT_DEMO=1) selected the mock transport");
            (mock, None)
        }
        ModelSelection::Provider(provider, profile) => {
            eprintln!("host: {}", profile.banner());
            (provider, Some(profile))
        }
    };
    let provider_profile_digest = provider_profile.as_ref().map(|profile| profile.digest());
    let prompt_cache_mode = provider_profile
        .as_ref()
        .map(|profile| profile.prompt_cache_mode.as_str().to_owned());

    // COST-4 (D02): an optional independent maintenance transport (its own
    // time bound) owns compaction calls; absent, the main model serves.
    let maintenance_timeout_secs = agent_compose::maintenance_timeout_secs_from_env()?;
    let maintenance_transport = try_maintenance_transport_from_env()?;
    if maintenance_transport.is_some() {
        eprintln!("host: maintenance transport active (MAINTENANCE_TIMEOUT_SECS)");
    }

    let named = match named_location {
        Some((name, home)) => {
            Some(agent_compose::sessions::NamedSession::open(&root, &home, name).await?)
        }
        None => None,
    };
    let _named_lock = named
        .as_ref()
        .map(|session| session.acquire())
        .transpose()?;
    let plan = match &named {
        Some(session) => Some(session.plan(args.isolated).await?),
        None => None,
    };
    if plan
        .as_ref()
        .is_some_and(|plan| plan.has_autonomous_budget())
    {
        anyhow::bail!(
            "the session carries an autonomous budget; reopen with its original operator --settings"
        );
    }
    let system_policy = if let Some(pin) = plan
        .as_ref()
        .and_then(|plan| plan.checkpoint.as_ref())
        .and_then(|saved| saved.run_metadata.system_policy_pin)
    {
        anyhow::ensure!(
            system_policy.digest() == pin,
            "load the system policy version bound to this session"
        );
        system_policy.pin_to_checkpoints()
    } else {
        system_policy
    };
    let workspace = match &plan {
        Some(plan) => plan.open_workspace().await?,
        None => Workspace::open(&root).await?,
    };
    let resume = plan.and_then(|plan| plan.checkpoint);
    let _single = named
        .is_none()
        .then(|| SingleInstance::acquire(workspace.state_dir()))
        .transpose()?;
    eprintln!("host: workspace {}", workspace.root().display());
    let cache_routing = agent_compose::runtime_cache_routing(
        "host",
        named.is_some(),
        &workspace,
        provider_profile.as_ref(),
    )?;
    let maintenance_cache_key = cache_routing
        .as_ref()
        .map(|routing| routing.key_for("compaction", "maintenance"));

    let journal = Arc::new(FileEventJournal::open(workspace.state_dir().join("traces")).await?);
    let maintenance_budget = maintenance_budget_from_env()?;
    eprintln!("host: {}", maintenance_budget.describe());
    let context_engine = build_context_engine(
        policy,
        workspace.state_dir(),
        Some(model.clone()),
        maintenance_transport,
        &maintenance_budget,
        maintenance_cache_key,
    )
    .await?;
    let (discovered_recipes, recipe_issues) =
        VerificationRecipes::discover_for_profile(workspace.root(), None)?;
    for issue in recipe_issues {
        eprintln!("host: verification discovery {issue}");
    }
    let verification_recipes = Arc::new(
        discovered_recipes
            .with_cargo_integration_targets(&args.cargo_test_targets)
            .map_err(anyhow::Error::msg)?,
    );
    let host_policies = Arc::new(
        HostToolPolicyRegistry::with_builtins_and_verification(&verification_recipes)
            .map_err(anyhow::Error::msg)?,
    );

    // The approval plane is shared: compose wires the task gate into Core,
    // the work-control router answers pending requests through the same
    // interactive gate. In read-only mode Core stays policy-gated and the
    // router's grant denies approval responses entirely.
    let (approval, broker, gate) = if args.read_only {
        let broker = ApprovalBroker::new();
        let gate = Arc::new(InteractiveApprovalGate::new(broker.clone()));
        (
            Arc::new(PolicyApprovalGate::read_only()) as Arc<dyn agent_contracts::ApprovalGate>,
            broker,
            gate,
        )
    } else {
        let broker = ApprovalBroker::new();
        let gate = Arc::new(InteractiveApprovalGate::new(broker.clone()));
        let task_gate =
            Arc::new(TaskApprovalGate::new(gate.clone()).with_host_policies(host_policies.clone()));
        (
            task_gate.clone() as Arc<dyn agent_contracts::ApprovalGate>,
            broker,
            gate,
        )
    };

    let base_tools = Arc::new(agent_compose::native_services::install_from_env(
        BuiltinToolDispatcher::with_config_recipes_and_host_death_watchdog(
            workspace.clone(),
            Default::default(),
            (*verification_recipes).clone(),
            true,
        ),
    )?);
    let artifact_store = Arc::new(workspace.clone());
    let output_broker = Arc::new(WorkspaceOutputBroker::new(workspace.clone().into()));

    // B4/N8 capability configuration: bounded and fail-closed. A configured
    // MCP file that cannot be parsed, a declared server that cannot be
    // discovered, or a plugin package whose manifest fails admission all
    // refuse startup — operator intent is never silently dropped.
    let mcp_servers = match &args.mcp_config {
        Some(path) => {
            let servers = agent_host::config::parse_mcp_config(path)?;
            eprintln!(
                "host: {} MCP server(s) configured from {}",
                servers.len(),
                path.display()
            );
            servers
        }
        None => Vec::new(),
    };
    let plugins = match &args.plugins_root {
        Some(root) => {
            let discovered = agent_host::config::discover_plugin_packages(root)?;
            let registry = agent_runtime::PluginRegistry::new();
            for (manifest, package_root) in &discovered {
                registry
                    .install_from_root(manifest.clone(), package_root.clone())
                    .map_err(anyhow::Error::msg)?;
                // The explicit root IS the enabling act: every discovered
                // package is enabled and its declared skills offered, exactly
                // like a configured MCP server.
                registry.enable(&manifest.id).map_err(anyhow::Error::msg)?;
                for skill in &manifest.skills {
                    registry
                        .activate_skill(&manifest.id, &skill.id)
                        .map_err(anyhow::Error::msg)?;
                }
            }
            eprintln!(
                "host: {} plugin package(s) installed and enabled from {}",
                discovered.len(),
                root.display()
            );
            Some(Arc::new(registry))
        }
        None => None,
    };
    eprintln!(
        "host: supported capability config — mcp_servers (stdio, declared-permission risk), \
         plugins (install_from_root + skill_read); unsupported — remote adapters, hook execution"
    );

    // T5: the product composition baseline is shared with the headless CLI;
    // this entry states only its own differences (journals, round budget,
    // provider identity, capability config) on top of it.
    let mut config = ComposeConfig::product_baseline(
        workspace.clone(),
        context_engine,
        model,
        approval,
        base_tools,
    );
    config.provider_profile_digest = provider_profile_digest.clone();
    config.cache_routing = cache_routing.clone();
    config.journal = Some(journal);
    config.artifact_store = Some(artifact_store);
    config.output_broker = Some(output_broker);
    config.max_tool_rounds = args.max_rounds;
    config.host_policies = Some(host_policies);
    config.effect_reservation_journal = Some(
        workspace
            .state_dir()
            .join("authority")
            .join("broker-reservations.jsonl"),
    );
    config.verification_recipes = Some(verification_recipes);
    config.mcp_servers = mcp_servers;
    config.plugins = plugins;
    let composed = compose_with_system_policy(config, system_policy).await?;

    let boot_result: anyhow::Result<()> = async {
        // Subscribe before start, exactly like every other composition root.
        let _run_events = composed.subscribe();
        composed.instance.start().await?;

        if let Some(session) = &named {
            let resumed = resume.is_some();
            session.boot(&composed.instance, &workspace, resume).await?;
            let mode = if workspace.task_binding().is_some() {
                "isolated workspace"
            } else {
                "shared workspace"
            };
            let startup = if resumed { "restored" } else { "initialized" };
            eprintln!("host: named session {} ({mode}, {startup})", session.name());
        } else if args.restore_latest {
            // The same resolution the TUI's `--restore=latest` performs: the
            // newest store artifact that fully verifies (envelope checksum,
            // bounds, version/compat), skipping invalid candidates visibly and
            // failing closed when none verifies.
            let (checkpoint, resolved) = agent_host::resolve_latest_verified_checkpoint(
                &workspace.state_dir().join("checkpoints"),
            )
            .await?;
            // The full cross-plane restore transaction — the same semantics the
            // TUI and every other composition root use. This runs before the
            // IPC server accepts its first connection, so a refused checkpoint
            // exits the host before any work submission or model request can
            // happen; nothing is half-restored into a serving host.
            composed
                .instance
                .restore(checkpoint)
                .await
                .map_err(|error| {
                    anyhow::Error::new(error).context(format!(
                        "startup restore from {} failed; the runtime refused the checkpoint before any mutation",
                        resolved.display()
                    ))
                })?;
            eprintln!("host: restored {}", resolved.display());
        }
        Ok(())
    }
    .await;
    if let Err(error) = boot_result {
        let _ = composed.shutdown().await;
        return Err(error);
    }

    // F5: the effective run configuration this host applied. Every value is
    // the one in force — the round budget is reported from the kernel's own
    // live authority in the snapshot, and an unset maintenance token ceiling
    // is reported as unbounded rather than as a large number.
    let run_config = agent_runtime::HostRunConfig {
        context_policy: policy.as_str().to_owned(),
        max_model_rounds_from_cli: args.max_rounds.is_some(),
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
        // 模型身份与窗口上限：只从 provider profile 取，Mock 模式留空（不猜）。
        model_id: provider_profile
            .as_ref()
            .map(|profile| profile.model.clone()),
        model_context_window: provider_profile
            .as_ref()
            .map(|profile| u64::try_from(profile.context_window).unwrap_or(u64::MAX)),
        read_only: args.read_only,
    };

    let endpoint = named.as_ref().map_or_else(
        || resolve_endpoint(&args, &root),
        |session| named_session_endpoint(&args, session),
    );
    let attached_http = if let Some(http_config) = resolve_http_gateway_config(&args)? {
        let sessions_root =
            named_session_home(&args).unwrap_or_else(|_| workspace.state_dir().to_path_buf());
        let session_name = named
            .as_ref()
            .map(|s| s.name().to_owned())
            .unwrap_or_else(|| "default".into());
        let banner = provider_profile
            .as_ref()
            .map(|p| p.banner())
            .unwrap_or_else(|| "explicit demo transport".into());
        Some(AttachedHttpContext {
            session_name,
            daemon_config: DaemonConfig {
                default_workspace: root.clone(),
                sessions_root,
                default_settings: None,
                context_policy: policy,
                system_policy_file: args.system_policy_file.clone(),
                max_rounds: args.max_rounds,
                read_only: args.read_only,
                cargo_test_targets: args.cargo_test_targets.clone(),
                ipc_endpoint: Some(format!("{endpoint:?}")),
                http_bind: Some(http_config.bind_addr.to_string()),
            },
            settings_path: None,
            isolation_scope: agent_workspace::TaskWorkspaceScope::default(),
            isolated: workspace.task_binding().is_some(),
            resumed: args.restore_latest,
            banner,
            http_config,
        })
    } else {
        None
    };
    serve_composed(composed, endpoint, broker, gate, run_config, attached_http).await
}

async fn serve_operator_session(args: &Args, settings: Settings) -> anyhow::Result<()> {
    use agent_compose::sessions::NamedSession;

    let name = args.session.as_deref().expect("validated session name");
    let session = NamedSession::inspect(&settings.workspace, &settings.state_dir, name).await?;
    anyhow::ensure!(
        session.state_dir().is_dir(),
        "the named session has no saved task"
    );
    let _lock = session.acquire()?;
    let plan = session.plan(args.isolated).await?;
    anyhow::ensure!(
        plan.checkpoint.is_some(),
        "the named session has no verified checkpoint"
    );
    let isolated = args.isolated || plan.binding().is_some();
    let system_policy = settings.system_policy(plan.checkpoint.as_ref())?;
    let broker = ApprovalBroker::new();
    let gate = Arc::new(InteractiveApprovalGate::new(broker.clone()));
    let approval: Arc<dyn agent_contracts::ApprovalGate> = if args.read_only {
        Arc::new(PolicyApprovalGate::read_only())
    } else {
        gate.clone()
    };
    let OperatorRuntime {
        runtime: composed,
        recipes,
        banner,
        provider_profile_digest,
        prompt_cache_mode,
        model_id,
        model_context_window,
        maintenance_budget,
        maintenance_timeout_secs,
        ..
    } = compose_operator_session(&settings, approval, Some(&plan), system_policy).await?;
    let boot_result: anyhow::Result<()> = async {
        let _events = composed.subscribe();
        composed.instance.start().await?;
        configure_operator_autonomy(&composed, &settings, true, None, None).await?;
        configure_operator_work_task_defaults(&composed, &settings, &recipes).await?;
        session
            .boot(&composed.instance, &composed.workspace, plan.checkpoint)
            .await?;
        Ok(())
    }
    .await;
    if let Err(error) = boot_result {
        let _ = composed.shutdown().await;
        return Err(error);
    }

    let context_policy = ContextPolicy::from_str_checked(&settings.context)?;
    let run_config = agent_runtime::HostRunConfig {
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
        // 模型身份与窗口上限来自组合根（Mock 为 None，不猜）。
        model_id,
        model_context_window,
        read_only: args.read_only,
    };
    let endpoint = named_session_endpoint(args, &session);
    let attached_http = if let Some(http_config) = resolve_http_gateway_config(args)? {
        let scope = agent_workspace::TaskWorkspaceScope::new(settings.isolation_sources.clone())?;
        Some(AttachedHttpContext {
            session_name: name.to_owned(),
            daemon_config: DaemonConfig {
                default_workspace: settings.workspace.clone(),
                sessions_root: settings.state_dir.clone(),
                default_settings: args.settings.clone(),
                context_policy,
                system_policy_file: None,
                max_rounds: Some(settings.max_decisions),
                read_only: args.read_only,
                cargo_test_targets: Vec::new(),
                ipc_endpoint: Some(format!("{endpoint:?}")),
                http_bind: Some(http_config.bind_addr.to_string()),
            },
            settings_path: args.settings.clone(),
            isolation_scope: scope,
            isolated,
            resumed: true,
            banner,
            http_config,
        })
    } else {
        None
    };
    serve_composed(composed, endpoint, broker, gate, run_config, attached_http).await
}

struct AttachedHttpContext {
    session_name: String,
    daemon_config: DaemonConfig,
    settings_path: Option<std::path::PathBuf>,
    isolation_scope: agent_workspace::TaskWorkspaceScope,
    isolated: bool,
    resumed: bool,
    banner: String,
    http_config: HttpGatewayConfig,
}

async fn serve_composed(
    composed: ComposedRuntime,
    endpoint: LocalEndpoint,
    broker: Arc<ApprovalBroker>,
    gate: Arc<InteractiveApprovalGate>,
    run_config: agent_runtime::HostRunConfig,
    attached_http: Option<AttachedHttpContext>,
) -> anyhow::Result<()> {
    let read_only = run_config.read_only;
    let handle = composed.handle().clone();
    let registry = WorkControlSessionRegistry::new(handle.run_id());
    let profile = negotiated_profile()?;
    eprintln!(
        "host: negotiated profile schema digest {}",
        session_schema_digest_hex()
    );

    let plane = HostPlane {
        profile,
        handle,
        broker,
        gate,
        registry,
        workspace: Arc::new(composed.workspace.clone()),
        // F5: save/restore over the wire runs the same cross-plane transaction
        // as `--restore-latest` and the TUI's `/checkpoint`.
        checkpoints: Some(composed.instance.checkpoint_plane()),
        run_config: Some(run_config),
    };
    let stop = Arc::new(AtomicBool::new(false));
    let mut http_handle: Option<(
        Arc<BackendDaemon>,
        tokio::task::JoinHandle<anyhow::Result<()>>,
    )> = None;
    if let Some(ctx) = attached_http {
        let daemon = Arc::new(BackendDaemon::new(ctx.daemon_config));
        daemon
            .register_attached_session(
                ctx.session_name,
                composed.workspace.root().to_path_buf(),
                composed.workspace.state_dir().to_path_buf(),
                ctx.isolated,
                read_only,
                ctx.resumed,
                ctx.banner,
                ctx.settings_path,
                ctx.isolation_scope,
                plane.clone(),
            )
            .await?;
        let gateway =
            BoundHttpGateway::bind(ctx.http_config, Arc::clone(&daemon), Arc::clone(&stop)).await?;
        eprintln!("host: serving HTTP+SSE gateway {}", gateway.base_url());
        let task = tokio::spawn(async move { gateway.serve().await });
        http_handle = Some((daemon, task));
    }
    let server = HostServer {
        endpoint: endpoint.clone(),
        read_only,
        stop: Arc::clone(&stop),
    };

    // The accept loop blocks this thread; ctrl-c stops it through the
    // server's cooperative stop switch and releases the single-instance lock.
    let runtime_handle = tokio::runtime::Handle::current();
    // The serve thread announces its own exit through this channel, so an
    // early failure (refused endpoint bind, takeover check, accept-loop
    // error) is observed below instead of leaving the process parked on
    // ctrl-c while it already stopped serving.
    let (serve_done_tx, serve_done_rx) = tokio::sync::oneshot::channel::<()>();
    let serve_thread = std::thread::spawn(move || {
        let result = server.serve(plane, runtime_handle);
        let _ = serve_done_tx.send(());
        result
    });

    // Either ctrl-c or the serve thread ending first ends this wait (B2
    // CANCEL-ALL): a host whose serve loop already failed must converge
    // through the same bounded shutdown, not wait for a signal that may
    // never come. Both arms are unit, so there is nothing to bind.
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {},
        _ = serve_done_rx => {},
    };
    eprintln!("host: shutting down");
    // The runtime shutdown result is captured, not propagated inline: a
    // failed shutdown must not skip the transport stop below — the accept
    // loop and every live connection still get their bounded wind-down, and
    // the failure is surfaced only after the transport has actually stopped.
    let composed_shutdown = composed.shutdown().await;
    // Set the stop flag, then poke the endpoint once so the parked accept
    // loop wakes, observes the flag, and exits `Ok` on its own.
    stop.store(true, Ordering::SeqCst);
    wake_endpoint(&endpoint);
    let serve_result = serve_thread
        .join()
        .map_err(|_| anyhow::anyhow!("host serve thread panicked"))?;
    if let Some((daemon, task)) = http_handle {
        let http_res = task
            .await
            .map_err(|error| anyhow::anyhow!("http gateway task failed: {error}"))?;
        let daemon_shutdown = daemon.shutdown_all().await;
        http_res?;
        daemon_shutdown?;
    }
    serve_result?;
    composed_shutdown?;
    Ok(())
}

/// Opens one throwaway local connection so a parked accept loop can wake up
/// and observe the stop flag. Best effort: if the endpoint is already gone,
/// the serve thread has exited and the join above reports its result.
#[cfg(windows)]
fn wake_endpoint(endpoint: &LocalEndpoint) {
    if let LocalEndpoint::NamedPipe(name) = endpoint {
        let _ = std::fs::File::open(format!(r"\\.\pipe\{name}"));
    }
}

#[cfg(unix)]
fn wake_endpoint(endpoint: &LocalEndpoint) {
    if let LocalEndpoint::UnixSocket(path) = endpoint {
        let _ = std::os::unix::net::UnixStream::connect(path);
    }
}
