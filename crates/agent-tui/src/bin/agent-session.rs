//! Persistent command entry for one explicitly configured project/session.
//! RuntimeActor remains the sole orchestrator; this is a local stdin client.
#[path = "../delivery_acceptance.rs"]
mod delivery_acceptance;
#[path = "../operator_settings.rs"]
mod operator_settings;

use agent_compose::sessions::{NamedSession, SessionPlan};
use agent_compose::{
    ComposeConfig, ComposedRuntime, ContextPolicy, HostToolPolicyRegistry, ModelSelection,
    SystemPolicy, build_context_engine, compose_with_system_policy, maintenance_budget_from_env,
    try_maintenance_transport_from_env, try_model_from_env,
};
use agent_contracts::{RuntimeEvent, TaskId, ToolSurfaceDemand, ToolSurfaceRequirement, TurnId};
use agent_core::{
    ApprovalBroker, ApprovalRequest, InteractiveApprovalGate, PolicyApprovalGate, TaskApprovalGate,
};
use agent_runtime::{
    AcceptanceCriterion, AnchorPatch, AutonomousExecutionPolicy, CancelOutcome, CheckpointStore,
    ContinueOutcome, ContinueReason, RuntimeStatusSnapshot, SteeringOutcome, TaskCompletionPolicy,
    TurnIdentityExpectation, decode_checkpoint_bytes,
};
use agent_storage::FileEventJournal;
use agent_workspace::{TaskWorkspaceScope, Workspace, WorkspaceOutputBroker};
use anyhow::{Context, bail};
use operator_settings::Settings;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::{BufRead, Read, Write},
    sync::{Arc, mpsc as std_mpsc},
    time::Duration,
};
use tool_runtime::{BuiltinToolDispatcher, ToolLifecycleConfig, VerificationRecipes};

const MAX_COMMAND_BYTES: usize = 256 * 1024;
const MAX_QUEUED_COMMANDS_PER_LANE: usize = 16;

enum DeliveryCommand {
    Export(std::path::PathBuf),
    Verify(std::path::PathBuf),
    Validate(std::path::PathBuf),
    CheckAcceptance(std::path::PathBuf),
}

struct SessionOptions {
    settings: std::path::PathBuf,
    goal: Option<String>,
    check_only: bool,
    session: Option<String>,
    isolated: bool,
    list_sessions: bool,
    search_sessions: Option<String>,
    sessions_after: Option<String>,
    interactive_approvals: bool,
    resume_with_unknown_usage: Option<TaskId>,
    delivery: Option<DeliveryCommand>,
    recipe: Option<String>,
}
impl SessionOptions {
    fn parse(args: &[String]) -> anyhow::Result<Self> {
        let mut settings = None;
        let mut goal = None;
        let mut goal_file = None;
        let mut check_only = false;
        let mut session = None;
        let mut isolated = false;
        let mut list_sessions = false;
        let mut search_sessions = None;
        let mut sessions_after = None;
        let mut interactive_approvals = false;
        let mut resume_with_unknown_usage = None;
        let mut delivery = None;
        let mut recipe = None;
        for arg in args {
            if let Some(value) = arg.strip_prefix("--settings=") {
                if settings.replace(std::path::PathBuf::from(value)).is_some() {
                    bail!("pass one operator settings file");
                }
            } else if let Some(value) = arg.strip_prefix("--goal=") {
                if goal.replace(value.to_owned()).is_some() {
                    bail!("pass one goal");
                }
            } else if let Some(value) = arg.strip_prefix("--goal-file=") {
                if goal_file.replace(std::path::PathBuf::from(value)).is_some() {
                    bail!("pass one goal file");
                }
            } else if arg == "--check-settings" && !check_only {
                check_only = true;
            } else if let Some(value) = arg.strip_prefix("--session=") {
                if session.replace(value.to_owned()).is_some() {
                    bail!("pass one session name");
                }
            } else if arg == "--isolated" && !isolated {
                isolated = true;
            } else if arg == "--list-sessions" && !list_sessions {
                list_sessions = true;
            } else if let Some(value) = arg.strip_prefix("--search-sessions=") {
                if search_sessions.replace(value.to_owned()).is_some() {
                    bail!("pass one session search query");
                }
            } else if let Some(value) = arg.strip_prefix("--sessions-after=") {
                if sessions_after.replace(value.to_owned()).is_some() {
                    bail!("pass one session search cursor");
                }
            } else if arg == "--interactive-approvals" && !interactive_approvals {
                interactive_approvals = true;
            } else if let Some(value) = arg.strip_prefix("--resume-with-unknown-usage=") {
                let task_id = value
                    .parse()
                    .context("pass the exact Task ID for usage-gap recovery")?;
                if resume_with_unknown_usage.replace(task_id).is_some() {
                    bail!("pass one Task ID for usage-gap recovery");
                }
            } else if let Some(path) = arg.strip_prefix("--export-delivery=") {
                if delivery
                    .replace(DeliveryCommand::Export(path.into()))
                    .is_some()
                {
                    bail!("choose one delivery command");
                }
            } else if let Some(path) = arg.strip_prefix("--verify-delivery=") {
                if delivery
                    .replace(DeliveryCommand::Verify(path.into()))
                    .is_some()
                {
                    bail!("choose one delivery command");
                }
            } else if let Some(path) = arg.strip_prefix("--validate-delivery=") {
                if delivery
                    .replace(DeliveryCommand::Validate(path.into()))
                    .is_some()
                {
                    bail!("choose one delivery command");
                }
            } else if let Some(path) = arg.strip_prefix("--check-delivery-acceptance=") {
                if delivery
                    .replace(DeliveryCommand::CheckAcceptance(path.into()))
                    .is_some()
                {
                    bail!("choose one delivery command");
                }
            } else if let Some(id) = arg.strip_prefix("--recipe=") {
                if id.is_empty() || recipe.replace(id.to_owned()).is_some() {
                    bail!("pass one non-empty acceptance recipe ID");
                }
            } else {
                bail!("unknown or repeated session argument; use --help");
            }
        }
        if goal.is_some() && goal_file.is_some() {
            bail!("choose --goal or --goal-file");
        }
        if (list_sessions || search_sessions.is_some())
            && (session.is_some()
                || goal.is_some()
                || goal_file.is_some()
                || check_only
                || interactive_approvals)
        {
            bail!("session discovery cannot be combined with opening a Runtime");
        }
        if list_sessions && search_sessions.is_some()
            || sessions_after.is_some() && search_sessions.is_none()
        {
            bail!("choose --list-sessions or --search-sessions=QUERY [--sessions-after=CURSOR]");
        }
        if interactive_approvals && (goal.is_some() || goal_file.is_some() || check_only) {
            bail!(
                "interactive approvals require the persistent JSONL command lane; use start on stdin"
            );
        }
        if isolated && session.is_none() {
            bail!("--isolated requires --session");
        }
        if resume_with_unknown_usage.is_some()
            && (session.is_none()
                || goal.is_some()
                || goal_file.is_some()
                || check_only
                || delivery.is_some())
        {
            bail!(
                "--resume-with-unknown-usage requires reopening one named session without a new goal"
            );
        }
        if delivery.is_some()
            && (session.is_none()
                || isolated
                || check_only
                || list_sessions
                || search_sessions.is_some()
                || goal.is_some()
                || goal_file.is_some()
                || interactive_approvals)
        {
            bail!(
                "delivery commands require only --settings and the name of an existing isolated session"
            );
        }
        if recipe.is_some()
            != matches!(
                delivery,
                Some(DeliveryCommand::Validate(_) | DeliveryCommand::CheckAcceptance(_))
            )
        {
            bail!("--recipe is required for delivery validation and acceptance checks");
        }
        if let Some(path) = goal_file {
            let mut bytes = Vec::new();
            std::fs::File::open(path)?
                .take((MAX_COMMAND_BYTES + 1) as u64)
                .read_to_end(&mut bytes)?;
            if bytes.len() > MAX_COMMAND_BYTES {
                bail!("goal exceeds input limit; it was not dispatched");
            }
            goal = Some(String::from_utf8(bytes).context("goal file must be UTF-8")?);
        }
        if goal
            .as_ref()
            .is_some_and(|text| text.trim().is_empty() || text.len() > MAX_COMMAND_BYTES)
        {
            bail!("goal must be non-empty and within the input limit");
        }
        Ok(Self {
            settings: settings.context("pass --settings=<operator JSON>")?,
            goal,
            check_only,
            session,
            isolated,
            list_sessions,
            search_sessions,
            sessions_after,
            interactive_approvals,
            resume_with_unknown_usage,
            delivery,
            recipe,
        })
    }
}

fn goal_purpose(instruction: &str) -> String {
    // The full instruction is retained as the user directive. Only the
    // task's display purpose is bounded here, never its requirements.
    instruction
        .trim()
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(256)
        .collect()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: String,
    command: Command,
}
#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Inputs {
        task_id: TaskId,
    },
    Input {
        request: agent_platform_protocol::WorkInputRequest,
    },
    Start {
        goal: String,
        instruction: String,
    },
    Steer {
        task_id: TaskId,
        instruction: String,
    },
    Continue {
        task_id: TaskId,
    },
    Cancel {
        task_id: TaskId,
        #[serde(default)]
        turn_id: Option<TurnId>,
    },
    Status {},
    Approvals {},
    ApprovalRespond {
        request_id: String,
        decision: agent_contracts::ApprovalDecision,
    },
    Artifact {
        reference: String,
        #[serde(default)]
        max_bytes: Option<u32>,
        #[serde(default)]
        offset: Option<u64>,
    },
    Checkpoint {},
    Restore {
        artifact: String,
    },
    Shutdown {},
}

fn read_request(reader: &mut impl BufRead) -> anyhow::Result<Option<Request>> {
    let mut bytes = Vec::new();
    Read::by_ref(reader)
        .take((MAX_COMMAND_BYTES + 1) as u64)
        .read_until(b'\n', &mut bytes)?;
    if bytes.is_empty() {
        return Ok(None);
    }
    if bytes.len() > MAX_COMMAND_BYTES {
        bail!("command exceeds input limit; it was not dispatched");
    }
    let request: Request =
        serde_json::from_slice(&bytes).context("invalid session command; it was not dispatched")?;
    if request.id.is_empty() || request.id.len() > 128 || request.id.chars().any(char::is_control) {
        bail!("command id must contain 1..128 non-control bytes; it was not dispatched");
    }
    Ok(Some(request))
}

fn reason_code(reason: ContinueReason) -> &'static str {
    match reason {
        ContinueReason::Ready => "ready",
        ContinueReason::NoActiveTask => "no_active_task",
        ContinueReason::TurnRunning => "turn_running",
        ContinueReason::RecoveryRequired => "recovery_required",
        ContinueReason::CleanupInFlight => "cleanup_in_flight",
        ContinueReason::NoRetainedDirective => "no_retained_directive",
        ContinueReason::DirectiveMayBeTruncated => "directive_may_be_truncated",
    }
}
fn status_value(status: &RuntimeStatusSnapshot) -> Value {
    json!({"run_id":status.run_id,"watermark":status.watermark,"focus_task_id":status.focus_task_id,
        "focus_anchor_revision":status.focus_anchor_revision,"max_model_rounds":status.max_model_rounds,
        "continue_readiness":{"can_continue":status.continue_readiness.can_continue,"reason":reason_code(status.continue_readiness.reason)},
        "authority_recovery":status.authority_recovery,"authority_recovery_operations":status.authority_recovery_operations,
        "autonomous_recovery":status.autonomous_recovery,"active_turn_id":status.active_turn_id,
        "pending_tool_cleanup_operation_id":status.pending_tool_cleanup_operation_id,
        "usage_audit_pending":status.usage_audit_pending,"cache_diagnostics":status.cache_diagnostics,
        "tasks":status.tasks.iter().map(|task|json!({"id":task.id,"goal":task.goal,"status":task.status,
            "anchor_revision":task.anchor_revision,"tool_requirement_revision":task.tool_requirement_revision})).collect::<Vec<_>>()})
}

impl Command {
    fn is_control(&self) -> bool {
        matches!(
            self,
            Self::Status {}
                | Self::Cancel { .. }
                | Self::Approvals {}
                | Self::ApprovalRespond { .. }
        )
    }
}

async fn make_runtime(
    settings: &Settings,
    base_approval: Arc<dyn agent_contracts::ApprovalGate>,
    session_plan: Option<&SessionPlan<'_>>,
    system_policy: SystemPolicy,
) -> anyhow::Result<(
    ComposedRuntime,
    Arc<VerificationRecipes>,
    String,
    GrantRecovery,
)> {
    // All provider/recipe parsing precedes workspace creation.
    let recipes = Arc::new(settings.recipe_table()?);
    let (model, profile) = match try_model_from_env()? {
        ModelSelection::Provider(model, profile) => (model, Some(profile)),
        ModelSelection::Mock(model) => (model, None),
    };
    let policy = ContextPolicy::from_str_checked(&settings.context)?;
    let workspace = match session_plan {
        Some(plan) => plan.open_workspace().await?,
        None => Workspace::open_with_state_dir(&settings.workspace, &settings.state_dir).await?,
    };
    let profile_digest = profile.as_ref().map(|p| p.digest());
    let cache_routing = agent_compose::runtime_cache_routing(
        "session",
        session_plan.is_some(),
        &workspace,
        profile.as_ref(),
    )?;
    let maintenance_cache_key = cache_routing
        .as_ref()
        .map(|routing| routing.key_for("compaction", "maintenance"));
    let context = build_context_engine(
        policy,
        workspace.state_dir(),
        Some(model.clone()),
        try_maintenance_transport_from_env()?,
        &maintenance_budget_from_env()?,
        maintenance_cache_key,
    )
    .await?;
    let policies = Arc::new(
        HostToolPolicyRegistry::with_builtins_and_verification(&recipes)
            .map_err(anyhow::Error::msg)?
            .bind_project_memory(&workspace),
    );
    let mut gate = TaskApprovalGate::new(base_approval).with_host_policies(policies.clone());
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
    let mut tools = agent_compose::native_services::install_from_env(
        BuiltinToolDispatcher::with_config_recipes_and_host_death_watchdog(
            workspace.clone(),
            lifecycle,
            (*recipes).clone(),
            true,
        ),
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
    config.provider_profile_digest = profile_digest;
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
    let runtime = compose_with_system_policy(config, system_policy).await?;
    let banner = profile
        .map(|p| p.banner())
        .unwrap_or_else(|| "explicit demo transport".into());
    Ok((runtime, recipes, banner, grant_recovery))
}

#[derive(Default)]
struct GrantRecovery {
    withheld: usize,
    finite: Vec<Value>,
}

async fn start_task(
    runtime: &ComposedRuntime,
    settings: &Settings,
    recipes: &VerificationRecipes,
    goal: String,
    instruction: String,
) -> anyhow::Result<Value> {
    if goal.trim().is_empty() || instruction.trim().is_empty() {
        bail!("goal and instruction must be non-empty");
    }
    if runtime
        .handle()
        .status_snapshot()
        .await?
        .focus_task_id
        .is_some()
    {
        bail!("an active task already exists; use steer/continue with its exact task id");
    }
    // This entry owns one ordered local command lane. It configures the new
    // idle task before applying any instruction; a failure starts no model.
    runtime.handle().set_focus(goal).await?;
    let task_id = runtime
        .handle()
        .status_snapshot()
        .await?
        .focus_task_id
        .context("task focus was not created")?;
    if settings.require_verified_completion {
        let criteria = settings
            .criteria
            .iter()
            .map(|criterion| {
                AcceptanceCriterion::declared(
                    &criterion.description,
                    recipes
                        .coverage_declaration(&criterion.domain)
                        .expect("validated operator criterion"),
                )
            })
            .collect();
        runtime
            .handle()
            .patch_task_anchor(
                task_id,
                0,
                AnchorPatch {
                    completion_policy: Some(TaskCompletionPolicy::EvidenceRequired),
                    acceptance_criteria: Some(criteria),
                    ..Default::default()
                },
            )
            .await?;
    }
    let mut requirements = settings
        .required_tools
        .iter()
        .map(|name| ToolSurfaceRequirement {
            tool_name: name.clone(),
            demand: ToolSurfaceDemand::MustSurface,
            reason: "operator session requirement".into(),
        })
        .collect::<Vec<_>>();
    if let Ok(Some(with_management)) =
        agent_runtime::work::with_task_management_requirement(&requirements)
    {
        requirements = with_management;
    }
    runtime
        .handle()
        .replace_task_tool_requirements(task_id, 0, requirements)
        .await?;
    runtime.handle().user_message(instruction).await?;
    Ok(json!({"task_id":task_id,"instruction_accepted":true,"task_completed":false}))
}

async fn save_checkpoint(
    runtime: &ComposedRuntime,
    store: &CheckpointStore,
) -> anyhow::Result<Value> {
    let checkpoint = runtime.instance.checkpoint_for_persistence().await?;
    let observations = checkpoint
        .tasks
        .tasks
        .iter()
        .map(|task| {
            json!({"task_id":task.id,"status":task.status,
        "autonomous_budget":task.resume.autonomous_budget})
        })
        .collect::<Vec<_>>();
    let completed = checkpoint.tasks.completed.clone();
    let stored = store.write_runtime_checkpoint(&checkpoint).await?;
    Ok(
        json!({"artifact":stored.artifact,"checksum":stored.checksum,"bytes":stored.bytes,
        "snapshot_sequence":checkpoint.snapshot_sequence,
        "budget_observations":observations,"completion_records":completed,"observations_grant_no_admission":true}),
    )
}

async fn dispatch(
    runtime: &ComposedRuntime,
    settings: &Settings,
    recipes: &VerificationRecipes,
    store: &CheckpointStore,
    approvals: Option<(&ApprovalBroker, &InteractiveApprovalGate)>,
    command: Command,
) -> anyhow::Result<Value> {
    match command {
        Command::Inputs { task_id } => Ok(serde_json::to_value(
            runtime.handle().input_receipts(task_id).await?,
        )?),
        Command::Input { request } => Ok(serde_json::to_value(
            runtime.handle().work_input(request).await?,
        )?),
        Command::Start { goal, instruction } => {
            start_task(runtime, settings, recipes, goal, instruction).await
        }
        Command::Steer {
            task_id,
            instruction,
        } => match runtime
            .handle()
            .steer_active_task(instruction, Some(task_id))
            .await?
        {
            SteeringOutcome::Accepted {
                disposition,
                task_id,
            } => Ok(json!({"status":match disposition {
                agent_runtime::SteeringDisposition::Applied=>"applied",agent_runtime::SteeringDisposition::Queued=>"queued"},"task_id":task_id})),
            SteeringOutcome::Rejected {
                rejection,
                active_task_id,
            } => Ok(json!({"status":"rejected","active_task_id":active_task_id,
                "reason":match rejection {agent_runtime::SteeringRejection::ExpectedTaskMismatch=>"expected_task_mismatch",
                    agent_runtime::SteeringRejection::NoActiveTask=>"no_active_task",agent_runtime::SteeringRejection::QueueFull=>"queue_full"}})),
        },
        Command::Continue { task_id } => match runtime
            .handle()
            .continue_active_task_expecting(Some(task_id))
            .await?
        {
            ContinueOutcome::Continued { task_id } => {
                Ok(json!({"status":"continued","task_id":task_id}))
            }
            ContinueOutcome::ExpectedTaskMismatch { active_task_id } => {
                Ok(json!({"status":"expected_task_mismatch","active_task_id":active_task_id}))
            }
        },
        Command::Cancel { task_id, turn_id } => match runtime
            .handle()
            .cancel_turn_expecting(Some(TurnIdentityExpectation {
                task_id: Some(task_id),
                turn_id,
            }))
            .await?
        {
            CancelOutcome::Acknowledged(ack) => Ok(serde_json::to_value(ack)?),
            CancelOutcome::ExpectedIdentityMismatch {
                active_task_id,
                active_turn_id,
            } => Ok(
                json!({"status":"expected_identity_mismatch","active_task_id":active_task_id,"active_turn_id":active_turn_id}),
            ),
            CancelOutcome::CommitInProgress { task_id, turn_id } => {
                Ok(json!({"status":"commit_in_progress","task_id":task_id,"turn_id":turn_id}))
            }
        },
        Command::Status {} => Ok(status_value(&runtime.handle().status_snapshot().await?)),
        Command::Approvals {} => {
            let (broker, _) =
                approvals.context("session was not started with --interactive-approvals")?;
            let requests = broker
                .pending()
                .await
                .iter()
                .map(approval_value)
                .collect::<Vec<_>>();
            Ok(json!({"requests":requests}))
        }
        Command::ApprovalRespond {
            request_id,
            decision,
        } => {
            let (_, gate) =
                approvals.context("session was not started with --interactive-approvals")?;
            let accepted = gate.respond(&request_id, decision).await;
            Ok(json!({"accepted":accepted}))
        }
        Command::Artifact {
            reference,
            max_bytes,
            offset,
        } => {
            let page = agent_runtime::read_work_artifact_page(
                &runtime.workspace,
                runtime.handle().run_id(),
                &agent_platform_protocol::WorkArtifactRequest {
                    reference,
                    max_bytes,
                    offset,
                },
            )
            .await?;
            Ok(serde_json::to_value(page)?)
        }
        Command::Checkpoint {} => save_checkpoint(runtime, store).await,
        Command::Restore { artifact } => {
            let checkpoint = decode_checkpoint_bytes(&store.load_verified(&artifact).await?)?;
            // A successful capture is separate from a prior background
            // checkpoint commit settling. Wait on the typed readiness fact
            // before the one restore attempt; never retry an unknown effect.
            while runtime
                .handle()
                .status_snapshot()
                .await?
                .continue_readiness
                .reason
                == ContinueReason::CleanupInFlight
            {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            runtime.instance.restore(checkpoint).await?;
            Ok(
                json!({"status":"restored","snapshot":status_value(&runtime.handle().status_snapshot().await?)}),
            )
        }
        Command::Shutdown {} => bail!("shutdown is owned by the session loop"),
    }
}

async fn command_reply(
    runtime: &ComposedRuntime,
    settings: &Settings,
    recipes: &VerificationRecipes,
    store: &CheckpointStore,
    approvals: Option<(&ApprovalBroker, &InteractiveApprovalGate)>,
    request: Request,
) -> Value {
    let result = tokio::time::timeout(
        Duration::from_secs(30),
        dispatch(
            runtime,
            settings,
            recipes,
            store,
            approvals,
            request.command,
        ),
    )
    .await;
    match result {
        Ok(Ok(value)) => json!({"kind":"reply","id":request.id,"ok":true,"value":value}),
        Ok(Err(error)) => {
            json!({"kind":"reply","id":request.id,"ok":false,"error":error.to_string()})
        }
        Err(_) => {
            json!({"kind":"reply","id":request.id,"ok":false,"error":"command reply timed out; result unknown, query status before another action","result_unknown":true})
        }
    }
}

// A blocked consumer cannot hold the Actor's cancellation lane. An output
// failure ends this client, then bounded Runtime shutdown owns cleanup.
type Output = std_mpsc::SyncSender<Vec<u8>>;
fn emit(output: &Output, value: Value) -> anyhow::Result<()> {
    let mut bytes = serde_json::to_vec(&value)?;
    if bytes.len() > 2 * 1024 * 1024 {
        bail!("session output record exceeds bound; Core journal remains authoritative");
    }
    bytes.push(b'\n');
    output
        .try_send(bytes)
        .map_err(|_| anyhow::anyhow!("session output blocked or closed"))
}
fn output_worker() -> (Output, std_mpsc::Receiver<std::io::Result<()>>) {
    let (tx, rx) = std_mpsc::sync_channel::<Vec<u8>>(64);
    let (done_tx, done_rx) = std_mpsc::channel();
    std::thread::spawn(move || {
        let result = (|| {
            let mut stdout = std::io::BufWriter::new(std::io::stdout().lock());
            while let Ok(bytes) = rx.recv() {
                stdout.write_all(&bytes)?;
                stdout.flush()?;
            }
            Ok(())
        })();
        let _ = done_tx.send(result);
    });
    (tx, done_rx)
}
fn input_worker() -> tokio::sync::mpsc::Receiver<anyhow::Result<Request>> {
    let (tx, rx) = tokio::sync::mpsc::channel(MAX_QUEUED_COMMANDS_PER_LANE);
    std::thread::spawn(move || {
        let mut stdin = std::io::BufReader::new(std::io::stdin().lock());
        loop {
            match read_request(&mut stdin) {
                Ok(Some(request)) => {
                    if tx.blocking_send(Ok(request)).is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    let _ = tx.blocking_send(Err(error));
                    break;
                }
            }
        }
    });
    rx
}

fn approval_value(request: &ApprovalRequest) -> Value {
    json!({"request_id":request.request_id,"tool":request.call.name,
        "risk":request.spec.risk.as_str(),"arguments":request.call.arguments})
}

async fn run(
    settings: Settings,
    options: SessionOptions,
    scope: TaskWorkspaceScope,
    system_policy: SystemPolicy,
) -> anyhow::Result<Option<bool>> {
    let SessionOptions {
        goal: initial_goal,
        session: name,
        isolated,
        interactive_approvals,
        resume_with_unknown_usage,
        ..
    } = options;
    let system_policy_sha256 = system_policy.digest();
    let named = match name.as_deref() {
        Some(name) => {
            Some(NamedSession::open(&settings.workspace, &settings.state_dir, name).await?)
        }
        None => None,
    };
    let _lock = named
        .as_ref()
        .map(|session| session.acquire())
        .transpose()?;
    if let Some(session) = &named {
        tool_runtime::supervision::reconcile_delivery_resources(session.state_dir())?;
    }
    let plan = match &named {
        Some(session) => Some(session.plan_with_scope(isolated, scope).await?),
        None => None,
    };
    if let Some(task_id) = resume_with_unknown_usage
        && plan
            .as_ref()
            .and_then(|plan| plan.checkpoint.as_ref())
            .and_then(|checkpoint| checkpoint.current_task_id)
            != Some(task_id)
    {
        bail!("usage-gap authorization does not match the active Task in this checkpoint");
    }
    let resumed = plan.as_ref().is_some_and(|plan| plan.checkpoint.is_some());
    if resumed && initial_goal.is_some() {
        bail!(
            "this named session already exists; reopen it without --goal and use continue/steer (or start an explicit new task)"
        );
    }
    let broker = ApprovalBroker::new();
    let mut approval_requests = broker.subscribe();
    let approval =
        interactive_approvals.then(|| Arc::new(InteractiveApprovalGate::new(broker.clone())));
    let base_approval: Arc<dyn agent_contracts::ApprovalGate> = match &approval {
        Some(gate) => gate.clone(),
        None => Arc::new(PolicyApprovalGate::read_only()),
    };
    let (runtime, recipes, banner, grant_recovery) =
        make_runtime(&settings, base_approval, plan.as_ref(), system_policy).await?;
    let mut events = runtime.subscribe();
    runtime.instance.start().await?;
    let startup_status = runtime.handle().status_snapshot().await?;
    if startup_status.continue_readiness.reason == ContinueReason::RecoveryRequired {
        let mut stdout = std::io::stdout().lock();
        serde_json::to_writer(
            &mut stdout,
            &json!({"kind":"session_recovery_required",
            "schema":"agent.session.protocol.v1", "session":name,
            "state_dir":runtime.workspace.state_dir(), "snapshot":status_value(&startup_status),
            "checkpoint_task_id":plan.as_ref().and_then(|plan|plan.checkpoint.as_ref()).and_then(|checkpoint|checkpoint.current_task_id),
            "finite_grants":grant_recovery.finite}),
        )?;
        writeln!(stdout)?;
        stdout.flush()?;
        drop(stdout);
        tokio::time::timeout(Duration::from_secs(30), runtime.shutdown())
            .await
            .context("recovery-fenced session shutdown timed out")??;
        bail!("runtime recovery is required before normal mutation may continue");
    }
    let policy = AutonomousExecutionPolicy {
        max_final_reviews: settings.final_reviews,
        max_duration_ms: settings.timeout_secs * 1000,
    };
    if settings.require_verified_completion {
        runtime
            .handle()
            .enable_autonomous_execution_until_verified_completion(policy)
            .await?;
    } else {
        runtime.handle().enable_autonomous_execution(policy).await?;
    }
    let store = CheckpointStore::new(runtime.workspace.state_dir().join("checkpoints"));
    runtime
        .handle()
        .configure_autonomous_transport_recovery(settings.transport_recoveries)
        .await?;
    runtime
        .handle()
        .configure_settled_probe_completion(settings.retain_settled_probe_failures)
        .await?;
    // Install operator policy before the actor reconciles the checkpoint
    // against the durable decision budget under the named session lock.
    if let Some(session) = &named {
        let handle = runtime.handle();
        if let Some(task_id) = resume_with_unknown_usage {
            handle
                .enable_durable_autonomous_budget_with_unknown_usage(task_id)
                .await?;
        } else {
            handle.enable_durable_autonomous_budget().await?;
        }
        session
            .boot(
                &runtime.instance,
                &runtime.workspace,
                plan.and_then(|plan| plan.checkpoint),
            )
            .await?;
    }
    let (output, output_done) = output_worker();
    let mut input = input_worker();
    let mut input_closed = false;
    let mut goal_task = None;
    let mut goal_completed = initial_goal.as_ref().map(|_| false);
    let mut goal_turn_ended = false;
    let mut idle_probe = tokio::time::interval(Duration::from_millis(20));
    idle_probe.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let ready = emit(
        &output,
        json!({"kind":"session_ready","schema":"agent.session.protocol.v1","serving":banner,
        "workspace":runtime.workspace.root(),"state_dir":runtime.workspace.state_dir(),"session":name,
        "task_workspace":runtime.workspace.task_binding(),"resumed_from_checkpoint":resumed,
        "system_policy_sha256":system_policy_sha256,
        "interactive_approvals":interactive_approvals,
        "withheld_finite_grants":grant_recovery.withheld,"finite_grants":grant_recovery.finite,
        "transport_recoveries":settings.transport_recoveries,"max_decisions":settings.max_decisions,
        "verified_completion_required":settings.require_verified_completion,
        "snapshot":status_value(&runtime.handle().status_snapshot().await?)}),
    );
    let outcome = if let Err(error) = ready {
        Err(error)
    } else {
        let mut initial = initial_goal.map(|instruction| {
            Box::pin(tokio::time::timeout(
                Duration::from_secs(30),
                start_task(
                    &runtime,
                    &settings,
                    &recipes,
                    goal_purpose(&instruction),
                    instruction,
                ),
            ))
        });
        // Keep FIFO order within each lane while a slow normal reply is
        // parked. The RuntimeActor still decides which actions may commit.
        let approvals = approval.as_deref().map(|gate| (broker.as_ref(), gate));
        let reply = |request| {
            Box::pin(command_reply(
                &runtime, &settings, &recipes, &store, approvals, request,
            ))
        };
        let mut normal_queue = VecDeque::<Request>::new();
        let mut control_queue = VecDeque::<Request>::new();
        let mut active = None;
        let mut control = None;
        loop {
            if initial.is_none()
                && active.is_none()
                && let Some(request) = normal_queue.pop_front()
            {
                if matches!(request.command, Command::Shutdown {}) {
                    break emit(
                        &output,
                        json!({"kind":"reply","id":request.id,"ok":true,"value":{"status":"shutdown_requested"}}),
                    );
                }
                active = Some(reply(request));
            }
            if control.is_none()
                && let Some(request) = control_queue.pop_front()
            {
                control = Some(reply(request));
            }
            if input_closed && goal_completed.is_none() && active.is_none() && control.is_none() {
                break Ok(());
            }
            tokio::select! {
                request=input.recv(), if !input_closed=> {
                    let Some(request)=request else {
                        input_closed = true;
                        continue;
                    };
                    let request=match request {Ok(request)=>request,Err(error)=>{break Err(error);}};
                    let queue = if request.command.is_control() { &mut control_queue } else { &mut normal_queue };
                    if queue.len() == MAX_QUEUED_COMMANDS_PER_LANE {
                        if let Err(error) = emit(&output, json!({"kind":"reply","id":request.id,"ok":false,"code":"command_queue_full","error":"command queue is full; request was not dispatched"})) { break Err(error); }
                    } else {
                        queue.push_back(request);
                    }
                },
                value = async { active.as_mut().expect("active command").await }, if active.is_some() => {
                    active = None;
                    if let Err(error)=emit(&output,value) {break Err(error);}
                },
                result = async { initial.as_mut().expect("pending goal").await }, if initial.is_some() => {
                    initial = None;
                    let value = match result.context("initial goal acknowledgement timed out; result unknown, do not resubmit blindly").and_then(|value| value) {
                        Ok(value) => value,
                        Err(error) => break Err(error),
                    };
                    goal_task = match serde_json::from_value::<TaskId>(value["task_id"].clone()) {
                        Ok(task_id) => Some(task_id),
                        Err(error) => break Err(error.into()),
                    };
                    if let Err(error) = emit(&output, json!({"kind":"goal_started","value":value})) {break Err(error);}
                },
                value = async { control.as_mut().expect("active control").await }, if control.is_some() => {
                    control = None;
                    if let Err(error)=emit(&output,value) {break Err(error);}
                },
                notice=approval_requests.recv(), if interactive_approvals => {
                    let value = match notice {
                        Ok(request) => json!({"kind":"approval_requested","request":approval_value(&request)}),
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => json!({"kind":"approval_gap","resync_with":"approvals"}),
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break Err(anyhow::anyhow!("approval channel closed")),
                    };
                    if let Err(error)=emit(&output,value) {break Err(error);}
                },
                event=events.recv()=>match event {
                    Ok(event) if !event.event.is_live_only()=> {
                        if goal_completed.is_some() && matches!(&event.event, RuntimeEvent::TurnCompleted|RuntimeEvent::TurnFailed {..}|RuntimeEvent::TurnCancelled {..}|RuntimeEvent::TaskCompleted {..}) {
                            goal_turn_ended=true;
                        }
                        if let Err(error)=emit(&output,json!({"kind":"event","event":event})) {break Err(error);}
                    },
                    Ok(_)=>{},
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(count))=> {
                        if goal_completed.is_some() {goal_turn_ended=true;}
                        if let Err(error)=emit(&output,json!({"kind":"event_gap","dropped":count,"resync_required":true,"authoritative_source":"Core journal and status"})) {break Err(error);}
                    },
                    Err(_)=>break Err(anyhow::anyhow!("Runtime event channel closed")),
                },
                _=idle_probe.tick(), if goal_turn_ended && goal_task.is_some()=> {
                    let status=match runtime.handle().status_snapshot().await {Ok(status)=>status,Err(error)=>break Err(error.into())};
                    if matches!(status.continue_readiness.reason,ContinueReason::TurnRunning|ContinueReason::CleanupInFlight) {continue;}
                    goal_completed=Some(status.tasks.iter().any(|task|Some(task.id)==goal_task && task.status==agent_runtime::TaskStatus::Completed));
                    break Ok(());
                },
            }
        }
    };
    let cleanup = async {
        runtime.handle().cancel_turn().await?;
        let started = tokio::time::Instant::now();
        while matches!(
            runtime
                .handle()
                .status_snapshot()
                .await?
                .continue_readiness
                .reason,
            ContinueReason::TurnRunning | ContinueReason::CleanupInFlight
        ) {
            if started.elapsed() > Duration::from_secs(30) {
                bail!("session cleanup remains unconfirmed");
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        save_checkpoint(&runtime, &store).await
    }
    .await;
    let final_snapshot = runtime.handle().status_snapshot().await.ok();
    if let Some(task_id) = goal_task
        && let Some(status) = &final_snapshot
    {
        goal_completed =
            Some(status.tasks.iter().any(|task| {
                task.id == task_id && task.status == agent_runtime::TaskStatus::Completed
            }));
    }
    let final_status = final_snapshot.map(|s| status_value(&s));
    let shutdown = tokio::time::timeout(Duration::from_secs(30), runtime.shutdown()).await;
    let shutdown_ok = matches!(shutdown, Ok(Ok(())));
    let cleanup_ok = cleanup.is_ok();
    let _ = emit(
        &output,
        json!({"kind":"session_end","shutdown_ok":shutdown_ok,"checkpoint_ok":cleanup_ok,
        "checkpoint":cleanup.as_ref().ok(),"checkpoint_error":cleanup.as_ref().err().map(ToString::to_string),"snapshot":final_status}),
    );
    let goal_output = if let Some(completed) = goal_completed {
        emit(
            &output,
            json!({"kind":"goal_result","task_id":goal_task,"completed":completed,
            "checkpoint_ok":cleanup_ok,"shutdown_ok":shutdown_ok,"verified_completion_required":settings.require_verified_completion}),
        )
    } else {
        Ok(())
    };
    drop(output);
    let output_result =
        tokio::task::spawn_blocking(move || output_done.recv_timeout(Duration::from_secs(2)))
            .await?;
    if !matches!(output_result, Ok(Ok(()))) {
        bail!("session output delivery is incomplete");
    }
    goal_output?;
    outcome?;
    if !cleanup_ok || !shutdown_ok {
        bail!("session cleanup/checkpoint shutdown failed; inspect preserved Core state");
    }
    Ok(goal_completed)
}

fn main() -> anyhow::Result<()> {
    if agent_process::watchdog::run_if_armed_and_exit() {
        return Ok(());
    }
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args == ["--help"] {
        println!(
            "agent-session --settings=<absolute operator JSON> [--session=<name> [--isolated]] [--goal=<instruction> | --goal-file=<UTF-8 file> | --interactive-approvals] [--check-settings]\nUse --list-sessions or --search-sessions=<query> [--sessions-after=<cursor>] for offline discovery.\nA goal starts once and Runtime owns its tool loop; stdin EOF does not cancel it. Exit 0 requires persistent completion; an incomplete goal exits 2 and retains its checkpoint.\nWithout a goal, JSONL commands are start, steer, cancel, checkpoint, restore, continue, status, artifact, shutdown. --interactive-approvals adds approvals and approval_respond with decision Allow or Deny.\n--isolated allocates a separate project snapshot for a new named session. Reopening a name verifies and uses its stored workspace before accepting commands. An existing named session refuses --goal to avoid resubmitting work."
        );
        println!(
            "Set isolation_sources in operator settings to select relative source files and subtrees. Use --export-delivery=<new absolute directory> or --verify-delivery=<absolute directory> with --session=<name> for offline delivery."
        );
        println!(
            "Use --resume-with-unknown-usage=<Task ID> with an existing named session to retain unknown usage while continuing. The latest dispatch must match the checkpoint and have known usage or a verified failed terminal without accepted output."
        );
        println!(
            "Use --validate-delivery=<absolute directory> --recipe=<id> to run a declared acceptance recipe, or --check-delivery-acceptance=<absolute directory> --recipe=<id> to check its latest local receipt."
        );
        return Ok(());
    }
    let options = SessionOptions::parse(&args)?;
    let settings = Settings::load(&options.settings)?;
    let scope = TaskWorkspaceScope::new(settings.isolation_sources.clone())?;
    if options.list_sessions || options.search_sessions.is_some() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let result = if let Some(query) = &options.search_sessions {
            let page = runtime.block_on(agent_compose::sessions::NamedSession::search(
                &settings.workspace,
                &settings.state_dir,
                query,
                options.sessions_after.as_deref(),
            ))?;
            json!({"workspace":settings.workspace,"search":page})
        } else {
            let sessions = runtime.block_on(agent_compose::sessions::NamedSession::list(
                &settings.workspace,
                &settings.state_dir,
            ))?;
            json!({"workspace":settings.workspace,"sessions":sessions})
        };
        println!("{result}");
        return Ok(());
    }
    if !scope.paths().is_empty() && options.session.is_none() {
        bail!("isolation_sources requires a named isolated session");
    }
    if let Some(delivery) = options.delivery {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (result, passed) = runtime.block_on(async {
            let name = options
                .session
                .as_deref()
                .context("delivery needs a session name")?;
            let named =
                NamedSession::inspect(&settings.workspace, &settings.state_dir, name).await?;
            let _owner = if !matches!(delivery, DeliveryCommand::Verify(_)) {
                Some(named.acquire()?)
            } else {
                None
            };
            let binding = named
                .isolation_binding(&scope)
                .await?
                .context("delivery requires an existing isolated session")?;
            let validate = matches!(delivery, DeliveryCommand::Validate(_));
            if validate {
                tool_runtime::supervision::reconcile_delivery_resources(named.state_dir())?;
                tool_runtime::supervision::reconcile_verification_resources(&binding.state_root)?;
            }
            Ok::<_, anyhow::Error>(match delivery {
                DeliveryCommand::Export(path) => (
                    serde_json::to_value(Workspace::export_task_delivery(binding, &path).await?)?,
                    true,
                ),
                DeliveryCommand::Verify(path) => (
                    serde_json::to_value(Workspace::verify_task_delivery(binding, &path).await?)?,
                    true,
                ),
                DeliveryCommand::Validate(path) | DeliveryCommand::CheckAcceptance(path) => {
                    let table = settings.recipe_table()?;
                    let recipe = table
                        .get(
                            options
                                .recipe
                                .as_deref()
                                .context("acceptance requires a recipe ID")?,
                        )
                        .context("acceptance recipe is not declared in operator settings")?;
                    let report = if validate {
                        delivery_acceptance::validate(binding, &path, named.state_dir(), recipe)
                            .await?
                    } else {
                        delivery_acceptance::check(binding, &path, named.state_dir(), recipe)
                            .await?
                    };
                    let passed = report.passed();
                    (serde_json::to_value(report)?, passed)
                }
            })
        })?;
        println!("{}", serde_json::to_string(&result)?);
        if !passed {
            std::process::exit(2);
        }
        return Ok(());
    }
    let system_policy = settings.system_policy()?;
    let environment = settings.environment_plan()?;
    if options.check_only {
        let session_plan = if let Some(name) = &options.session {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            Some(runtime.block_on(async {
                let named =
                    NamedSession::inspect(&settings.workspace, &settings.state_dir, name).await?;
                let plan = named.plan_with_scope(options.isolated, scope).await?;
                Ok::<_, anyhow::Error>(json!({
                    "name":name,
                    "mode":if plan.isolated() {"isolated"} else {"shared"},
                    "task_workspace":plan.binding(),
                    "source_paths":plan.source_paths(),
                    "has_autonomous_budget":plan.has_autonomous_budget(),
                    "checkpoint_sequence":plan.checkpoint.as_ref().map(|c| c.snapshot_sequence),
                    "checkpoint_task_id":plan.checkpoint.as_ref().and_then(|c| c.current_task_id)
                }))
            })?)
        } else {
            None
        };
        println!(
            "{}",
            json!({"settings_parsed":true,"verification_table_valid":true,
            "workspace":settings.workspace,"state_dir":settings.state_dir,"max_decisions":settings.max_decisions,
            "timeout_secs":settings.timeout_secs,"declared_grants":settings.grants.len(),
            "transport_recoveries":settings.transport_recoveries,"initial_goal":options.goal.is_some(),
            "verification_recipes":settings.recipe_table()?.inventory(),
            "instruction_bytes":options.goal.as_ref().map(String::len),
            "system_policy_sha256":system_policy.digest(),
            "session_plan":session_plan,
            "runtime_started":false,"supplier_calls":0,"secret_values_omitted":true})
        );
        return Ok(());
    }
    // This binary is single-threaded until the Tokio builder below. The
    // watchdog path above has returned; no library work reads env in parallel.
    for (key, value) in environment {
        unsafe { std::env::set_var(key, value) };
    }
    let mut runtime_builder = tokio::runtime::Builder::new_multi_thread();
    if cfg!(all(windows, debug_assertions)) {
        // Unoptimized native verification and model preparation require more
        // worker stack than the Windows default.
        runtime_builder.thread_stack_size(8 * 1024 * 1024);
    }
    let runtime = runtime_builder.enable_all().build()?;
    let result = runtime.block_on(run(settings, options, scope, system_policy));
    runtime.shutdown_timeout(Duration::from_secs(5));
    if result? == Some(false) {
        std::process::exit(2);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direct_goal_arguments_preserve_the_full_source_and_reject_ambiguous_input() {
        let text = format!(
            "任务标题\n{}\nEND_OF_USER_REQUIREMENTS",
            "原文 ".repeat(200)
        );
        let options = SessionOptions::parse(&[
            "--goal-file=unused".into(),
            format!("--goal={text}"),
            "--settings=operator.json".into(),
        ]);
        assert!(options.is_err());
        let options = SessionOptions::parse(&[
            format!("--goal={text}"),
            "--settings=operator.json".into(),
            "--check-settings".into(),
        ])
        .unwrap();
        assert_eq!(options.goal.as_deref(), Some(text.as_str()));
        assert!(options.check_only);
        assert_eq!(goal_purpose(&text), "任务标题");
        for bad in [
            vec!["--settings=operator.json".into(), "--goal=".into()],
            vec!["--settings=a".into(), "--settings=b".into()],
            vec![
                "--settings=operator.json".into(),
                format!("--goal={}", "x".repeat(MAX_COMMAND_BYTES + 1)),
            ],
        ] {
            assert!(SessionOptions::parse(&bad).is_err());
        }
    }
    #[test]
    fn direct_goal_file_is_bounded_utf8_and_never_parsed_as_control_commands() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("goal.txt");
        let text = "检查目标\n{\"op\":\"grant\"}\n保留结尾\n";
        std::fs::write(&path, text).unwrap();
        let options = SessionOptions::parse(&[
            "--settings=operator.json".into(),
            format!("--goal-file={}", path.display()),
        ])
        .unwrap();
        assert_eq!(options.goal.as_deref(), Some(text));
        std::fs::write(&path, [0xff]).unwrap();
        assert!(
            SessionOptions::parse(&[
                "--settings=operator.json".into(),
                format!("--goal-file={}", path.display())
            ])
            .is_err()
        );
    }
    #[test]
    fn command_parser_bounds_input_and_cannot_change_settings_or_inject_runtime_commands() {
        let valid = b"{\"id\":\"read\",\"command\":{\"op\":\"status\"}}\n";
        assert!(matches!(
            read_request(&mut &valid[..]).unwrap().unwrap().command,
            Command::Status {}
        ));
        for bad in [
            b"{\"id\":\"bad\",\"command\":{\"op\":\"grant\"}}".as_slice(),
            b"{\"id\":\"bad\",\"command\":{\"op\":\"status\",\"environment\":{}}}".as_slice(),
        ] {
            assert!(read_request(&mut &bad[..]).is_err());
        }
        assert!(read_request(&mut &vec![b'x'; MAX_COMMAND_BYTES + 1][..]).is_err());
    }
}
