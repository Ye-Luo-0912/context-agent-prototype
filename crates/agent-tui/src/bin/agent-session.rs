//! Persistent command entry for one explicitly configured project/session.
//! RuntimeActor remains the sole orchestrator; this is a local stdin client.
use agent_compose::delivery as delivery_acceptance;
#[path = "../backend_client.rs"]
mod backend_client;
#[path = "../project_profile.rs"]
mod project_profile;
#[path = "../session_terminal.rs"]
mod session_terminal;

use agent_compose::ComposedRuntime;
use agent_compose::operator_session::{
    OperatorRuntime, compose_operator_session, configure_operator_autonomy,
};
use agent_compose::operator_settings;
use agent_compose::sessions::NamedSession;
use agent_contracts::{RuntimeEvent, TaskId, ToolSurfaceDemand, ToolSurfaceRequirement, TurnId};
use agent_core::{ApprovalBroker, ApprovalRequest, InteractiveApprovalGate, PolicyApprovalGate};
use agent_runtime::{
    AcceptanceCriterion, AnchorPatch, CancelOutcome, CheckpointStore, ContinueOutcome,
    ContinueReason, RuntimeStatusSnapshot, SteeringOutcome, TaskCompletionPolicy,
    TurnIdentityExpectation, decode_checkpoint_bytes,
};
use agent_storage::FileEventJournal;
use agent_workspace::{TaskWorkspaceScope, Workspace};
use anyhow::{Context, bail};
use operator_settings::{RecipeDiscovery, Settings};
use project_profile::{ProjectProfile, catalog_report, print_catalog_changes};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::{BufRead, IsTerminal, Read, Write},
    sync::{Arc, mpsc as std_mpsc},
    time::Duration,
};
use tool_runtime::VerificationRecipes;

const MAX_COMMAND_BYTES: usize = 256 * 1024;
const MAX_QUEUED_COMMANDS_PER_LANE: usize = 16;

enum DeliveryCommand {
    Export(std::path::PathBuf),
    Verify(std::path::PathBuf),
    Validate(std::path::PathBuf),
    CheckAcceptance(std::path::PathBuf),
}

enum FailureReview {
    Page(Option<String>),
    Turn(TurnId, Option<std::path::PathBuf>),
}

struct SessionOptions {
    settings: Option<std::path::PathBuf>,
    goal: Option<String>,
    instruction_entry: bool,
    continue_goal: bool,
    jsonl: bool,
    check_only: bool,
    review: bool,
    gc_checkpoint_bodies: bool,
    failure_review: Option<FailureReview>,
    session: Option<String>,
    isolated: bool,
    list_sessions: bool,
    search_sessions: Option<String>,
    sessions_after: Option<String>,
    interactive_approvals: bool,
    resume_with_unknown_usage: Option<TaskId>,
    resume_with_model_change: Option<TaskId>,
    delivery: Option<DeliveryCommand>,
    recipe: Option<String>,
    backend_url: Option<String>,
    backend_token_file: Option<std::path::PathBuf>,
}
impl SessionOptions {
    fn parse(args: &[String]) -> anyhow::Result<Self> {
        let mut settings = None;
        let mut goal = None;
        let mut goal_file = None;
        let mut instruction_entry = false;
        let mut continue_goal = false;
        let mut jsonl = false;
        let mut check_only = false;
        let mut review = false;
        let mut gc_checkpoint_bodies = false;
        let mut export_failure = None;
        let mut selected_turn = None;
        let mut list_failures = false;
        let mut failures_after = None;
        let mut session = None;
        let mut isolated = false;
        let mut list_sessions = false;
        let mut search_sessions = None;
        let mut sessions_after = None;
        let mut interactive_approvals = false;
        let mut resume_with_unknown_usage = None;
        let mut resume_with_model_change = None;
        let mut delivery = None;
        let mut recipe = None;
        let mut backend_url = None;
        let mut backend_token_file = None;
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
            } else if arg == "--continue" && !continue_goal {
                continue_goal = true;
            } else if arg == "--jsonl" && !jsonl {
                jsonl = true;
            } else if arg == "--check-settings" && !check_only {
                check_only = true;
            } else if arg == "--review" && !review {
                review = true;
            } else if arg == "--gc-checkpoint-bodies" && !gc_checkpoint_bodies {
                gc_checkpoint_bodies = true;
            } else if arg == "--failures" && !list_failures {
                list_failures = true;
            } else if let Some(after) = arg.strip_prefix("--failures-after=") {
                if after.is_empty()
                    || after.len() > 160
                    || failures_after.replace(after.to_owned()).is_some()
                {
                    bail!("pass one failed-turn history cursor");
                }
            } else if let Some(path) = arg.strip_prefix("--export-failure=") {
                if path.is_empty()
                    || export_failure
                        .replace(std::path::PathBuf::from(path))
                        .is_some()
                {
                    bail!("pass one failure export directory");
                }
            } else if let Some(turn) = arg.strip_prefix("--turn=") {
                let turn = turn
                    .parse::<TurnId>()
                    .context("pass the exact failed Turn ID")?;
                if selected_turn.replace(turn).is_some() {
                    bail!("pass one failed Turn ID");
                }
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
            } else if let Some(value) = arg.strip_prefix("--resume-with-model-change=") {
                let task_id = value
                    .parse()
                    .context("pass the exact Task ID for a model change")?;
                if resume_with_model_change.replace(task_id).is_some() {
                    bail!("pass one Task ID for a model change");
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
            } else if let Some(url) = arg.strip_prefix("--backend-url=") {
                if url.is_empty() || backend_url.replace(url.to_owned()).is_some() {
                    bail!("pass one --backend-url=http://127.0.0.1:PORT");
                }
            } else if let Some(path) = arg.strip_prefix("--backend-token-file=") {
                if path.is_empty()
                    || backend_token_file
                        .replace(std::path::PathBuf::from(path))
                        .is_some()
                {
                    bail!("pass one --backend-token-file path");
                }
            } else if !arg.starts_with('-') && goal.is_none() {
                goal = Some(arg.to_owned());
                instruction_entry = true;
            } else {
                bail!("unknown or repeated session argument; use --help");
            }
        }
        if goal.is_some() && goal_file.is_some() {
            bail!("pass one instruction as text, --goal or --goal-file");
        }
        if continue_goal
            && (session.is_none()
                || goal.is_some()
                || goal_file.is_some()
                || check_only
                || isolated
                || delivery.is_some()
                || list_sessions
                || search_sessions.is_some())
        {
            bail!("--continue requires an existing named session and no new instruction");
        }
        // Offline store maintenance must never run alongside a session action
        // or be forwarded as an unrelated thin-client command.
        if gc_checkpoint_bodies
            && (session.is_none()
                || args.iter().any(|arg| {
                    !matches!(arg.as_str(), "--gc-checkpoint-bodies" | "--jsonl")
                        && !arg.starts_with("--session=")
                        && !arg.starts_with("--settings=")
                }))
        {
            bail!("--gc-checkpoint-bodies requires one named session and no other action");
        }
        if instruction_entry && check_only {
            bail!("--check-settings does not take an instruction");
        }
        let failure_review = match (list_failures, selected_turn, export_failure) {
            (false, None, None) if failures_after.is_none() => None,
            (true, None, None) if review => Some(FailureReview::Page(failures_after)),
            (false, Some(turn), path) if review && failures_after.is_none() => {
                Some(FailureReview::Turn(turn, path))
            }
            _ => bail!(
                "use --review with --failures [--failures-after=<cursor>] or --turn=<ID> [--export-failure=<new directory>]"
            ),
        };
        if review
            && (session.is_none()
                || goal.is_some()
                || goal_file.is_some()
                || continue_goal
                || check_only
                || isolated
                || list_sessions
                || search_sessions.is_some()
                || interactive_approvals
                || resume_with_unknown_usage.is_some()
                || resume_with_model_change.is_some()
                || delivery.is_some())
        {
            bail!(
                "--review requires an existing named session and accepts settings, JSONL or failed-turn options"
            );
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
        if interactive_approvals
            && ((!instruction_entry && goal.is_some()) || goal_file.is_some() || check_only)
        {
            bail!("use a positional instruction or a JSONL start command for per-call approvals");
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
        if resume_with_model_change.is_some()
            && (session.is_none()
                || goal.is_some()
                || goal_file.is_some()
                || check_only
                || delivery.is_some()
                || list_sessions
                || search_sessions.is_some()
                || isolated
                || resume_with_unknown_usage.is_some())
        {
            bail!(
                "--resume-with-model-change requires an existing named session without a new goal or usage-gap recovery"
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
        if backend_token_file.is_some() && backend_url.is_none() {
            bail!("--backend-token-file requires --backend-url");
        }
        if backend_url.is_some() && check_only {
            bail!(
                "--check-settings is a local profile check and cannot be combined with --backend-url"
            );
        }
        Ok(Self {
            settings: settings
                .or_else(|| std::env::var_os("AGENT_SESSION_SETTINGS").map(Into::into)),
            goal,
            instruction_entry,
            continue_goal,
            jsonl,
            check_only,
            review,
            gc_checkpoint_bodies,
            failure_review,
            session: session.or_else(|| instruction_entry.then(new_session_name)),
            isolated,
            list_sessions,
            search_sessions,
            sessions_after,
            interactive_approvals,
            resume_with_unknown_usage,
            resume_with_model_change,
            delivery,
            recipe,
            backend_url,
            backend_token_file,
        })
    }
}

fn new_session_name() -> String {
    // The session label is part of the Windows verifier's working directory.
    let id = agent_contracts::RunId::new().0.simple().to_string();
    format!("task-{}", &id[..20])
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
    GuideResults {
        task_id: TaskId,
    },
    ReportGuideResult {
        task_id: TaskId,
        turn_id: TurnId,
        expected_revision: u64,
        result: agent_contracts::ReplyResult,
        #[serde(default)]
        reason: Option<agent_contracts::GuideFeedbackReason>,
    },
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
    let comparison_baseline = if recipes
        .as_slice()
        .iter()
        .any(|recipe| recipe.uses_project_baseline())
    {
        Some(
            match runtime.workspace.capture_project_baseline(task_id).await {
                Ok(()) => json!({"status":"captured"}),
                Err(error) => json!({"status":"unavailable","reason":error.to_string()}),
            },
        )
    } else {
        None
    };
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
    Ok(
        json!({"task_id":task_id,"instruction_accepted":true,"task_completed":false,
        "comparison_baseline":comparison_baseline}),
    )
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
            ContinueOutcome::Continued { task_id, .. } => {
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
        Command::GuideResults { task_id } => {
            let replies = runtime.handle().guide_results(task_id).await?;
            Ok(json!({"task_id":task_id,"replies":replies}))
        }
        Command::ReportGuideResult {
            task_id,
            turn_id,
            expected_revision,
            result,
            reason,
        } => {
            let revision = runtime
                .handle()
                .report_guide_result_with_reason(
                    task_id,
                    turn_id,
                    expected_revision,
                    result,
                    reason,
                )
                .await?;
            let mut receipt = json!({"task_id":task_id,"turn_id":turn_id,"feedback_revision":revision,"result":result,
                "persistence":"checkpoint","publication_changed":false,"task_completed":false});
            if let Some(reason) = reason {
                receipt["reason"] = json!(reason)
            }
            Ok(receipt)
        }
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
type Output = Option<std_mpsc::SyncSender<Vec<u8>>>;
fn emit(output: &Output, value: Value) -> anyhow::Result<()> {
    let Some(output) = output else {
        return Ok(());
    };
    let mut bytes = serde_json::to_vec(&value)?;
    if bytes.len() > 2 * 1024 * 1024 {
        bail!("session output record exceeds bound; Core journal remains authoritative");
    }
    bytes.push(b'\n');
    output
        .try_send(bytes)
        .map_err(|_| anyhow::anyhow!("session output blocked or closed"))
}
// The idle probe can win immediately after TurnCompleted, while the
// corresponding commit barrier is still queued. Once shutdown succeeds
// forward the remaining durable events in receiver order before session_end.
// This is observation only. The Core journal still determines delivery.
fn emit_goal_tail(
    events: &mut tokio::sync::broadcast::Receiver<agent_contracts::RuntimeEventEnvelope>,
    output: &Output,
) -> anyhow::Result<()> {
    use tokio::sync::broadcast::error::TryRecvError;
    if output.is_none() {
        return Ok(());
    }
    for _ in 0..events.len() {
        match events.try_recv() {
            Ok(event) if !event.event.is_live_only() => {
                emit(output, json!({"kind":"event","event":event}))?
            }
            Ok(_) => {}
            Err(TryRecvError::Lagged(count)) => emit(
                output,
                json!({"kind":"event_gap","dropped":count,"resync_required":true,"authoritative_source":"Core journal and status"}),
            )?,
            Err(TryRecvError::Empty | TryRecvError::Closed) => break,
        }
    }
    Ok(())
}

fn output_worker() -> (
    std_mpsc::SyncSender<Vec<u8>>,
    std_mpsc::Receiver<std::io::Result<()>>,
) {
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

/// Read the answer proved by this run's commit barrier. A streamed or
/// journaled assistant message on its own does not establish delivery.
async fn committed_answer(
    traces: std::path::PathBuf,
    run_id: agent_contracts::RunId,
    task_id: TaskId,
) -> anyhow::Result<Option<String>> {
    let Some((rows, _)) = FileEventJournal::inspect_tail(traces, run_id, 256).await? else {
        return Ok(None);
    };
    if rows.iter().any(|row| row.run_id != run_id)
        || rows
            .windows(2)
            .any(|pair| pair[0].seq.checked_add(1) != Some(pair[1].seq))
    {
        bail!("session journal has an invalid run or sequence");
    }
    let mut turn = None;
    let mut pending = None;
    let mut answer = None;
    let mut turn_ended = false;
    for row in rows {
        use agent_contracts::RuntimeCommitKind;
        let completed = matches!(row.event, RuntimeEvent::TurnCompleted);
        match row.event {
            RuntimeEvent::ModelStarted { turn_id, .. } => {
                if turn != Some(turn_id) {
                    answer = None;
                }
                turn = Some(turn_id);
                pending = None;
            }
            RuntimeEvent::AssistantMessage { content } if !content.trim().is_empty() => {
                pending = Some(content);
            }
            RuntimeEvent::RuntimeCommitBarrier {
                kind: RuntimeCommitKind::Turn,
                turn: Some(identity),
                ..
            } if identity.task_id == task_id && turn == Some(identity.turn_id) && turn_ended => {
                answer = pending.take();
            }
            RuntimeEvent::TurnFailed { task_id: owner, .. }
            | RuntimeEvent::TurnCancelled { task_id: owner, .. }
                if owner.is_none() || owner == Some(task_id) =>
            {
                turn = None;
                pending = None;
                answer = None;
            }
            RuntimeEvent::TurnCommitFailed { .. } | RuntimeEvent::RuntimeRestored { .. } => {
                turn = None;
                pending = None;
                answer = None;
            }
            _ => {}
        }
        turn_ended = completed;
    }
    Ok(answer)
}

fn approval_value(request: &ApprovalRequest) -> Value {
    json!({"request_id":request.request_id,"tool":request.call.name,
        "risk":request.spec.risk.as_str(),"arguments":request.call.arguments})
}

fn recipe_report(
    settings: &Settings,
    profile: Option<&ProjectProfile>,
    workspace: &std::path::Path,
    discovery: &RecipeDiscovery,
) -> Value {
    let previous = profile.and_then(|profile| profile.previous_catalog(workspace));
    let legacy = if workspace == settings.workspace {
        settings.legacy_recipe_probes()
    } else {
        &[]
    };
    let mut report = catalog_report(discovery, previous.as_deref().unwrap_or(legacy));
    report["workspace"] = json!(workspace);
    report
}

fn remember_recipe_catalog(
    profile: Option<&ProjectProfile>,
    workspace: &std::path::Path,
    discovery: &RecipeDiscovery,
) {
    if let Some(profile) = profile
        && let Err(error) = profile.record_catalog(workspace, discovery)
    {
        eprintln!("Could not record verification inventory: {error}");
    }
}

async fn run(
    settings: Settings,
    options: SessionOptions,
    scope: TaskWorkspaceScope,
    interactive_terminal: bool,
    project_profile: Option<ProjectProfile>,
) -> anyhow::Result<Option<bool>> {
    let SessionOptions {
        goal: initial_goal,
        instruction_entry,
        continue_goal,
        jsonl,
        session: name,
        isolated,
        interactive_approvals,
        resume_with_unknown_usage,
        resume_with_model_change,
        ..
    } = options;
    let plain = (instruction_entry || continue_goal) && !jsonl;
    let terminal_approvals =
        plain && interactive_terminal && (settings.terminal_approvals || interactive_approvals);
    let json_approvals = interactive_approvals && !plain;
    let named = match name.as_deref() {
        Some(name) if continue_goal => {
            let session =
                NamedSession::inspect(&settings.workspace, &settings.state_dir, name).await?;
            if !session.state_dir().is_dir() {
                bail!("the named session has no checkpoint to continue");
            }
            Some(session)
        }
        Some(name) => {
            Some(NamedSession::open(&settings.workspace, &settings.state_dir, name).await?)
        }
        None => None,
    };
    let _lock = named
        .as_ref()
        .map(|session| session.acquire())
        .transpose()?;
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
    if let Some(task_id) = resume_with_model_change
        && plan
            .as_ref()
            .and_then(|plan| plan.checkpoint.as_ref())
            .and_then(|checkpoint| checkpoint.current_task_id)
            != Some(task_id)
    {
        bail!("model change does not match the active Task in this checkpoint");
    }
    let resumed = plan.as_ref().is_some_and(|plan| plan.checkpoint.is_some());
    if continue_goal && !resumed {
        bail!("the named session has no checkpoint to continue");
    }
    if resumed && initial_goal.is_some() {
        bail!(
            "this named session already exists; reopen it without --goal and use continue/steer (or start an explicit new task)"
        );
    }
    let system_policy =
        settings.system_policy(plan.as_ref().and_then(|p| p.checkpoint.as_ref()))?;
    let system_policy_sha256 = system_policy.digest();
    if let Some(session) = &named {
        tool_runtime::supervision::reconcile_delivery_resources(session.state_dir())?;
    }
    let broker = ApprovalBroker::new();
    let mut approval_requests = broker.subscribe();
    let approval = (terminal_approvals || json_approvals)
        .then(|| Arc::new(InteractiveApprovalGate::new(broker.clone())));
    let base_approval: Arc<dyn agent_contracts::ApprovalGate> = match &approval {
        Some(gate) => gate.clone(),
        None => Arc::new(PolicyApprovalGate::read_only()),
    };
    let OperatorRuntime {
        runtime,
        recipes,
        recipe_discovery,
        banner,
        grant_recovery,
        ..
    } = compose_operator_session(&settings, base_approval, plan.as_ref(), system_policy).await?;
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
    configure_operator_autonomy(
        &runtime,
        &settings,
        named.is_some(),
        resume_with_unknown_usage,
        resume_with_model_change,
    )
    .await?;
    let store = CheckpointStore::new(runtime.workspace.state_dir().join("checkpoints"));
    if let Some(session) = &named {
        session
            .boot(
                &runtime.instance,
                &runtime.workspace,
                plan.and_then(|plan| plan.checkpoint),
            )
            .await?;
    }
    let discovery_report = recipe_report(
        &settings,
        project_profile.as_ref(),
        runtime.workspace.root(),
        &recipe_discovery,
    );
    remember_recipe_catalog(
        project_profile.as_ref(),
        runtime.workspace.root(),
        &recipe_discovery,
    );
    let (output, output_done) = if plain {
        if let Some(name) = &name {
            eprintln!("Session {name}");
        }
        print_catalog_changes(&discovery_report);
        (None, None)
    } else {
        let (output, done) = output_worker();
        (Some(output), Some(done))
    };
    let mut input = (!plain).then(input_worker);
    let mut goal_task = None;
    let mut goal_completed = (initial_goal.is_some() || continue_goal).then_some(false);
    let mut goal_turn_ended = false;
    let mut idle_probe = tokio::time::interval(Duration::from_millis(20));
    idle_probe.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let ready = emit(
        &output,
        json!({"kind":"session_ready","schema":"agent.session.protocol.v1","serving":banner,
        "workspace":runtime.workspace.root(),"state_dir":runtime.workspace.state_dir(),"session":name,
        "task_workspace":runtime.workspace.task_binding(),"resumed_from_checkpoint":resumed,
        "system_policy_sha256":system_policy_sha256,
        "interactive_approvals":approval.is_some(),
        "withheld_finite_grants":grant_recovery.withheld,"finite_grants":grant_recovery.finite,
        "transport_recoveries":settings.transport_recoveries,"max_decisions":settings.max_decisions,
        "recipe_discovery":discovery_report,
        "verified_completion_required":settings.require_verified_completion,
        "snapshot":status_value(&runtime.handle().status_snapshot().await?)}),
    );
    let outcome = if let Err(error) = ready {
        Err(error)
    } else {
        let mut initial = goal_completed.is_some().then(|| {
            Box::pin(tokio::time::timeout(Duration::from_secs(30), async {
                if let Some(instruction) = initial_goal {
                    start_task(
                        &runtime,
                        &settings,
                        &recipes,
                        goal_purpose(&instruction),
                        instruction,
                    )
                    .await
                } else {
                    let task_id = runtime.handle().continue_active_task().await?;
                    Ok(json!({"task_id":task_id,"continued":true}))
                }
            }))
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
        let mut terminal_ui = std::pin::pin!(async {
            session_terminal::serve(
                &broker,
                approval.as_deref().expect("terminal approval gate"),
                &recipes,
                runtime.workspace.root(),
            )
            .await
        });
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
            if input.is_none() && goal_completed.is_none() && active.is_none() && control.is_none()
            {
                break Ok(());
            }
            tokio::select! {
                request=async {input.as_mut().expect("command input").recv().await}, if input.is_some()=> {
                    let Some(request)=request else {
                        input = None;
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
                terminal_result=&mut terminal_ui, if terminal_approvals => break terminal_result,
                notice=approval_requests.recv(), if json_approvals => {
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
                        if output.is_some() && let Err(error)=emit(&output,json!({"kind":"event","event":event})) {break Err(error);}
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
    let answer_run = final_snapshot.as_ref().map(|status| status.run_id);
    let final_status = final_snapshot.as_ref().map(status_value);
    let traces = runtime.workspace.state_dir().join("traces");
    let shutdown = tokio::time::timeout(Duration::from_secs(30), runtime.shutdown()).await;
    let shutdown_ok = matches!(shutdown, Ok(Ok(())));
    let cleanup_ok = cleanup.is_ok();
    let tail_output = if shutdown_ok && outcome.is_ok() && goal_task.is_some() {
        emit_goal_tail(&mut events, &output)
    } else {
        Ok(())
    };
    let answer = match goal_task.zip(answer_run) {
        Some((task, run)) if shutdown_ok => committed_answer(traces, run, task).await,
        _ => Ok(None),
    };
    let delivered = matches!(&answer, Ok(Some(_)));
    let _ = emit(
        &output,
        json!({"kind":"session_end","shutdown_ok":shutdown_ok,"checkpoint_ok":cleanup_ok,
        "checkpoint":cleanup.as_ref().ok(),"checkpoint_error":cleanup.as_ref().err().map(ToString::to_string),"snapshot":final_status}),
    );
    let goal_output = if let Some(completed) = goal_completed {
        emit(
            &output,
            json!({"kind":"goal_result","task_id":goal_task,"completed":completed,
            "delivered":delivered,"checkpoint_ok":cleanup_ok,"shutdown_ok":shutdown_ok,
            "verified_completion_required":settings.require_verified_completion}),
        )
    } else {
        Ok(())
    };
    drop(output);
    if let Some(output_done) = output_done {
        let result =
            tokio::task::spawn_blocking(move || output_done.recv_timeout(Duration::from_secs(2)))
                .await?;
        if !matches!(result, Ok(Ok(()))) {
            bail!("session output delivery is incomplete");
        }
    }
    goal_output?;
    tail_output?;
    outcome?;
    if !cleanup_ok || !shutdown_ok {
        bail!("session cleanup/checkpoint shutdown failed; inspect preserved Core state");
    }
    let answer = answer?;
    if plain {
        if let Some(answer) = answer {
            writeln!(std::io::stdout().lock(), "{answer}")?;
        } else if goal_completed != Some(true) {
            eprintln!("No final answer was committed. The session checkpoint was retained.");
        }
    }
    Ok(goal_completed.map(|completed| {
        completed
            || ((instruction_entry || continue_goal)
                && !settings.require_verified_completion
                && delivered)
    }))
}

fn main() -> anyhow::Result<()> {
    if agent_process::watchdog::run_if_armed_and_exit() {
        return Ok(());
    }
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args == ["--help"] {
        println!(
            "agent-session \"<instruction>\"\nA new instruction can initialize the current project automatically. Use --init to prepare its profile offline.\nProfile selection uses --settings, AGENT_SESSION_SETTINGS, then the current project directory.\nInstruction mode prints the committed answer. Use --session=<name> --continue to resume the stored instruction. Add --jsonl for structured events and receipts.\nUse --goal=<instruction> or --goal-file=<UTF-8 file> for callers that require persistent completion as the exit condition.\nUse --list-sessions or --search-sessions=<query> [--sessions-after=<cursor>] for offline discovery.\nInitialized projects prompt for per-call approval in a foreground terminal. JSONL clients can use --interactive-approvals and answer the request ID.\n--isolated allocates a separate project snapshot for a new named session."
        );
        println!(
            "Set isolation_sources in operator settings to select relative source files and subtrees. Use --export-delivery=<new absolute directory> or --verify-delivery=<absolute directory> with --session=<name> for offline delivery."
        );
        println!(
            "Use --resume-with-unknown-usage=<Task ID> with an existing named session to retain unknown usage while continuing. The latest dispatch must match the checkpoint and have known usage or a verified failed terminal without accepted output."
        );
        println!(
            "Use --resume-with-model-change=<Task ID> with the new operator profile and an existing named session. The settled decision limit, used decisions and deadline are retained."
        );
        println!(
            "Use --validate-delivery=<absolute directory> --recipe=<id> to run a declared acceptance recipe, or --check-delivery-acceptance=<absolute directory> --recipe=<id> to check its latest local receipt."
        );
        println!(
            "Use --session=<name> --review [--jsonl] to inspect the latest task and read its committed answer offline."
        );
        println!(
            "Use --session=<name> --gc-checkpoint-bodies [--jsonl] to reclaim unreferenced Rolling bodies while the session is closed."
        );
        println!(
            "Add --failures [--failures-after=<cursor>] to page through earlier failures or --turn=<failed ID> to find one. Add --export-failure=<new absolute directory> to a selected turn to export a learning input."
        );
        println!(
            "Thin-client mode: pass --backend-url=http://127.0.0.1:PORT [--backend-token-file=<path>] (or AGENT_BACKEND_TOKEN) to delegate sessions, streaming turns, review, failures, and delivery to a running `agent-host --daemon`."
        );
        return Ok(());
    }
    if args == ["--init"] {
        let profile = ProjectProfile::current()?;
        let (settings, created) = profile.initialize()?;
        let catalog = settings.recipe_catalog(&settings.workspace, None)?;
        print_catalog_changes(&recipe_report(
            &settings,
            Some(&profile),
            &settings.workspace,
            &catalog.discovery,
        ));
        remember_recipe_catalog(Some(&profile), &settings.workspace, &catalog.discovery);
        let action = if created { "Created" } else { "Found" };
        println!("{}", profile.path().display());
        eprintln!("{action} the profile for {}.", settings.workspace.display());
        if std::env::var_os("AGENT_SESSION_SETTINGS").is_some() {
            eprintln!("AGENT_SESSION_SETTINGS selects the profile for subsequent commands.");
        }
        return Ok(());
    }
    let mut options = SessionOptions::parse(&args)?;
    if let Some(backend_url) = options.backend_url.as_deref() {
        return run_via_backend(&options, backend_url);
    }
    let interactive_terminal = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    if options.interactive_approvals
        && (options.instruction_entry || options.continue_goal)
        && !options.jsonl
        && !interactive_terminal
    {
        bail!(
            "foreground approvals need an interactive terminal; JSONL clients can use --jsonl --interactive-approvals"
        );
    }
    let (settings, settings_path, project_profile) = match &options.settings {
        Some(path) => (Settings::load(path)?, path.clone(), None),
        None => {
            let project = ProjectProfile::current()?;
            let settings = if options.instruction_entry {
                project.initialize()?.0
            } else {
                project.load()?
            };
            (settings, project.path(), Some(project))
        }
    };
    if (settings.auto_name_sessions || settings.policy_rollout.is_some())
        && options.session.is_none()
        && !options.check_only
        && !options.list_sessions
        && options.search_sessions.is_none()
    {
        options.session = Some(new_session_name());
    }
    let scope = TaskWorkspaceScope::new(settings.isolation_sources.clone())?;
    if options.gc_checkpoint_bodies {
        let name = options
            .session
            .as_deref()
            .context("body collection needs a named session")?;
        let (checkpoints, report) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                let named =
                    NamedSession::inspect(&settings.workspace, &settings.state_dir, name).await?;
                named.reclaim_rolling_checkpoint_bodies(&scope).await
            })?;
        if options.jsonl {
            println!("{}", json!({"checkpoints": checkpoints, "bodies": report}));
        } else {
            println!(
                "Verified {checkpoints} retained checkpoints. Reclaimed {} bodies ({} bytes).",
                report.deleted, report.deleted_bytes
            );
        }
        return Ok(());
    }
    if options.review {
        let name = options
            .session
            .as_deref()
            .context("review needs a session name")?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        if let Some(query) = options.failure_review {
            runtime.block_on(async {
                let named =
                    NamedSession::inspect(&settings.workspace, &settings.state_dir, name).await?;
                let (after, turn) = match query {
                    FailureReview::Page(after) => (after, None),
                    FailureReview::Turn(turn, None) => (None, Some(turn)),
                    FailureReview::Turn(turn, Some(destination)) => {
                        let receipt = agent_compose::sessions::review::export_failure(
                            &named,
                            scope,
                            turn,
                            &destination,
                        )
                        .await?;
                        println!("{}", serde_json::to_string(&receipt)?);
                        return Ok::<_, anyhow::Error>(());
                    }
                };
                let page = agent_compose::sessions::review::read_failure_history(
                    &named,
                    scope,
                    after.as_deref(),
                    turn,
                )
                .await?;
                if options.jsonl {
                    println!("{}", serde_json::to_string(&page)?);
                } else {
                    print!("{}", page.text());
                }
                Ok(())
            })?;
            return Ok(());
        }
        let mut report = runtime.block_on(async {
            let named =
                NamedSession::inspect(&settings.workspace, &settings.state_dir, name).await?;
            let binding = named.isolation_binding(&scope).await?;
            let workspace = binding
                .as_ref()
                .map_or(settings.workspace.as_path(), |binding| {
                    binding.workspace_root.as_path()
                });
            let recipes = settings.recipe_catalog_for_review(workspace)?;
            agent_compose::sessions::review::read(&named, scope, recipes).await
        })?;
        if options.settings.is_some() {
            report.include_settings_path(&settings_path);
        }
        if options.jsonl {
            println!("{}", serde_json::to_string(&report)?);
        } else {
            print!("{}", report.text());
        }
        return Ok(());
    }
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
                    let table = settings
                        .recipe_catalog(&binding.workspace_root, None)?
                        .recipes;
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
    let environment = settings.environment_plan()?;
    if options.check_only {
        let (session_plan, system_policy, workspace) = if let Some(name) = &options.session {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            runtime.block_on(async {
                let named =
                    NamedSession::inspect(&settings.workspace, &settings.state_dir, name).await?;
                let plan = named.plan_with_scope(options.isolated, scope).await?;
                let system_policy = settings.system_policy(plan.checkpoint.as_ref())?;
                let workspace = plan.binding().map_or_else(|| settings.workspace.clone(), |binding| binding.workspace_root.clone());
                Ok::<_, anyhow::Error>((Some(json!({
                    "name":name,
                    "mode":if plan.isolated() {"isolated"} else {"shared"},
                    "task_workspace":plan.binding(),
                    "source_paths":plan.source_paths(),
                    "has_autonomous_budget":plan.has_autonomous_budget(),
                    "checkpoint_sequence":plan.checkpoint.as_ref().map(|c| c.snapshot_sequence),
                    "checkpoint_task_id":plan.checkpoint.as_ref().and_then(|c| c.current_task_id)
                })), system_policy, workspace))
            })?
        } else {
            (
                None,
                settings.system_policy(None)?,
                settings.workspace.clone(),
            )
        };
        let catalog = settings.recipe_catalog(
            &workspace,
            environment
                .get(tool_runtime::PYTHON_EXECUTABLE_ENV)
                .map(String::as_str),
        )?;
        println!(
            "{}",
            json!({"settings_parsed":true,"settings_path":settings_path,"verification_table_valid":true,
            "workspace":settings.workspace,"state_dir":settings.state_dir,"max_decisions":settings.max_decisions,
            "timeout_secs":settings.timeout_secs,"declared_grants":settings.grants.len(),
            "auto_name_sessions":settings.auto_name_sessions,"terminal_approvals":settings.terminal_approvals,
            "transport_recoveries":settings.transport_recoveries,"initial_goal":options.goal.is_some(),
            "verification_recipes":catalog.recipes.inventory(),
            "recipe_discovery":recipe_report(&settings, project_profile.as_ref(), &workspace, &catalog.discovery),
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
    if cfg!(debug_assertions) {
        // Unoptimized review of a stale answer can re-enter turn preparation
        // on the same worker, including on Linux during cold handoff.
        runtime_builder.thread_stack_size(8 * 1024 * 1024);
    }
    let runtime = runtime_builder.enable_all().build()?;
    let result = runtime.block_on(run(
        settings,
        options,
        scope,
        interactive_terminal,
        project_profile,
    ));
    runtime.shutdown_timeout(Duration::from_secs(5));
    if result? == Some(false) {
        std::process::exit(2);
    }
    Ok(())
}

fn run_via_backend(options: &SessionOptions, backend_url: &str) -> anyhow::Result<()> {
    let token =
        backend_client::BackendClient::resolve_token(options.backend_token_file.as_deref())?;
    let client = backend_client::BackendClient::new(backend_url, token)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let settings = options.settings.as_deref();

    if options.list_sessions {
        let result = runtime.block_on(client.list_sessions(None))?;
        println!("{result}");
        return Ok(());
    }
    if let Some(query) = &options.search_sessions {
        let result = runtime.block_on(client.search_sessions(
            None,
            query,
            options.sessions_after.as_deref(),
        ))?;
        println!("{result}");
        return Ok(());
    }
    if options.review {
        let name = options
            .session
            .as_deref()
            .context("--review requires --session=<name>")?;
        let result = match &options.failure_review {
            Some(FailureReview::Page(after)) => {
                runtime.block_on(client.failure_history(name, settings, after.as_deref(), None))?
            }
            Some(FailureReview::Turn(turn, None)) => {
                runtime.block_on(client.failure_history(name, settings, None, Some(*turn)))?
            }
            Some(FailureReview::Turn(turn, Some(dest))) => {
                runtime.block_on(client.export_failure(name, settings, *turn, dest))?
            }
            None => runtime.block_on(client.review_session(name, settings))?,
        };
        println!("{result}");
        return Ok(());
    }
    if let Some(delivery) = &options.delivery {
        let name = options
            .session
            .as_deref()
            .context("delivery command requires --session=<name>")?;
        let (result, passed) = match delivery {
            DeliveryCommand::Export(dest) => (
                runtime.block_on(client.delivery_path_action(name, "export", settings, dest))?,
                true,
            ),
            DeliveryCommand::Verify(bundle) => (
                runtime.block_on(client.delivery_path_action(name, "verify", settings, bundle))?,
                true,
            ),
            DeliveryCommand::Validate(bundle) => {
                let recipe = options
                    .recipe
                    .as_deref()
                    .context("--validate-delivery requires --recipe=<id>")?;
                let res =
                    runtime
                        .block_on(client.delivery_acceptance_action(
                            name, "validate", settings, bundle, recipe,
                        ))?;
                let ok = res.get("passed").and_then(Value::as_bool).unwrap_or(false);
                (res, ok)
            }
            DeliveryCommand::CheckAcceptance(bundle) => {
                let recipe = options
                    .recipe
                    .as_deref()
                    .context("--check-delivery-acceptance requires --recipe=<id>")?;
                let res = runtime.block_on(client.delivery_acceptance_action(
                    name,
                    "acceptance",
                    settings,
                    bundle,
                    recipe,
                ))?;
                let ok = res.get("passed").and_then(Value::as_bool).unwrap_or(false);
                (res, ok)
            }
        };
        println!("{result}");
        if !passed {
            std::process::exit(2);
        }
        return Ok(());
    }
    let session_name = options.session.clone().unwrap_or_else(new_session_name);
    let succeeded = runtime.block_on(client.run_turn(
        &session_name,
        settings,
        options.isolated,
        options.resume_with_unknown_usage,
        options.resume_with_model_change,
        options.goal.as_deref(),
        options.continue_goal,
        options.instruction_entry || options.continue_goal,
        options.jsonl,
        options.interactive_approvals,
    ))?;
    if !succeeded {
        std::process::exit(2);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goal_tail_forwards_only_pending_events_and_preserves_gaps() {
        use agent_contracts::{RuntimeCommitKind, RuntimeEventEnvelope};
        let run_id = agent_contracts::RunId::new();
        let row = |seq, event| RuntimeEventEnvelope {
            run_id,
            seq,
            timestamp_ms: 0,
            event,
        };
        let (tx, mut events) = tokio::sync::broadcast::channel(2);
        let (output, rx) = std_mpsc::sync_channel(8);
        let output = Some(output);
        tx.send(row(1, RuntimeEvent::TurnCompleted)).unwrap();
        events.try_recv().unwrap();
        tx.send(row(
            2,
            RuntimeEvent::RuntimeCommitBarrier {
                kind: RuntimeCommitKind::Turn,
                checkpoint_sequence: None,
                turn: None,
            },
        ))
        .unwrap();
        emit_goal_tail(&mut events, &output).unwrap();
        emit_goal_tail(&mut events, &output).unwrap();
        let next = || serde_json::from_slice::<Value>(&rx.try_recv().unwrap()).unwrap();
        let barrier = next();
        assert_eq!(barrier["event"]["seq"], 2);
        assert_eq!(barrier["event"]["event"]["type"], "runtime_commit_barrier");
        assert!(rx.try_recv().is_err());
        for seq in 3..=5 {
            tx.send(row(seq, RuntimeEvent::TurnCompleted)).unwrap();
        }
        drop(tx);
        emit_goal_tail(&mut events, &output).unwrap();
        assert_eq!(next()["kind"], "event_gap");
        assert_eq!(next()["event"]["seq"], 4);
        assert_eq!(next()["event"]["seq"], 5);
    }

    #[test]
    fn checkpoint_collection_is_offline_and_exclusive() {
        let gc = "--gc-checkpoint-bodies".to_owned();
        let session = "--session=review".to_owned();
        assert!(SessionOptions::parse(std::slice::from_ref(&gc)).is_err());
        for arg in [
            "--gc-checkpoint-bodies",
            "--check",
            "--review",
            "--continue",
            "--list-sessions",
            "--backend-url=http://127.0.0.1:12345",
            "work",
        ] {
            assert!(
                SessionOptions::parse(&[session.clone(), gc.clone(), arg.into()]).is_err(),
                "{arg}"
            );
        }
        let parsed = SessionOptions::parse(&[session, gc, "--jsonl".into()]).unwrap();
        assert!(parsed.jsonl && parsed.gc_checkpoint_bodies);
    }
    #[test]
    fn failure_export_requires_explicit_review_and_selection() {
        let turn = TurnId::new();
        let selector = format!("--turn={turn}");
        let export = "--export-failure=out".to_owned();
        let session = "--session=review".to_owned();
        let review = "--review".to_owned();
        let options = SessionOptions::parse(&[
            session.clone(),
            review.clone(),
            selector.clone(),
            export.clone(),
        ])
        .unwrap();
        assert!(
            matches!(options.failure_review, Some(FailureReview::Turn(id, Some(path)))
            if id == turn && path == std::path::Path::new("out"))
        );
        assert!(
            SessionOptions::parse(&[session.clone(), selector.clone(), export.clone()]).is_err()
        );
        let options = SessionOptions::parse(&[session.clone(), review.clone(), selector]).unwrap();
        assert!(
            matches!(options.failure_review, Some(FailureReview::Turn(id, None)) if id == turn)
        );
        assert!(SessionOptions::parse(&[session, review, export]).is_err());
    }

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
