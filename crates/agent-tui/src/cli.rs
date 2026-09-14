//! Headless product entry: one prompt or `--continue`, JSONL events, honest
//! exit codes. Approval never waits for a human. Ungranted writes refuse.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use agent_compose::HostToolPolicyRegistry;
use agent_contracts::{
    ApprovalGate, RuntimeEvent, RuntimeEventEnvelope, RuntimeFailureClass, StandingGrant,
    ToolFailureClass, ToolOutput,
};
use agent_core::{PolicyApprovalGate, TaskApprovalGate};
use agent_runtime::RuntimeHandle;
use tokio::sync::broadcast;
use tokio::time::Instant;

use crate::work::start_long_task;

pub const EXIT_OK: i32 = 0;
pub const EXIT_ERROR: i32 = 1;
pub const EXIT_ROUND_BUDGET: i32 = 2;
pub const EXIT_APPROVAL_DENIED: i32 = 3;

#[derive(Debug, Clone)]
pub enum HeadlessAction {
    Prompt { text: String, work: bool },
    Continue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadlessOutcome {
    pub exit: i32,
    pub status: &'static str,
    pub stop: String,
    pub task_completed: bool,
    pub round_budget: bool,
    pub approval_denied: bool,
}

/// Headless approval: standing grants auto-allow matching effects; everything
/// else falls through to a read-only policy so a missing human cannot stall
/// or silently allow a write.
pub async fn headless_approval(
    read_only: bool,
    grant_args: &[String],
    host_policies: Arc<HostToolPolicyRegistry>,
) -> anyhow::Result<Arc<dyn ApprovalGate>> {
    if read_only {
        return Ok(Arc::new(PolicyApprovalGate::read_only()) as Arc<dyn ApprovalGate>);
    }
    let gate = Arc::new(
        TaskApprovalGate::new(Arc::new(PolicyApprovalGate::read_only()))
            .with_host_policies(host_policies),
    );
    for json in grant_args {
        let grant: StandingGrant = serde_json::from_str(json)
            .map_err(|error| anyhow::anyhow!("invalid --grant JSON: {json}: {error}"))?;
        gate.grant(grant).await?;
    }
    Ok(gate as Arc<dyn ApprovalGate>)
}

/// M17-B3/F09: stdin is charged AT READ TIME — the same cap the Runtime
/// applies to user input bounds the read itself, so an oversized or
/// never-ending stream is refused without ever holding the full payload.
const MAX_STDIN_PROMPT_BYTES: usize = agent_contracts::input::USER_INPUT_REPLAY_MAX_BYTES;

pub fn resolve_prompt(raw: &str) -> anyhow::Result<String> {
    if raw == "-" {
        resolve_prompt_from_reader(io::stdin().lock())
    } else {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            anyhow::bail!("--prompt is empty");
        }
        Ok(trimmed.to_string())
    }
}

/// The stdin path is charged AT READ TIME (`take`), so an oversized or
/// never-ending stream is refused without ever holding the full payload;
/// the buffer never grows past the cap the Runtime itself applies.
fn resolve_prompt_from_reader<R: io::Read>(reader: R) -> anyhow::Result<String> {
    use std::io::Read;
    let mut buf = Vec::new();
    reader
        .take(MAX_STDIN_PROMPT_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|error| anyhow::anyhow!("failed to read --prompt=- from stdin: {error}"))?;
    if buf.len() > MAX_STDIN_PROMPT_BYTES {
        anyhow::bail!("--prompt=- exceeds the {MAX_STDIN_PROMPT_BYTES} byte input cap");
    }
    let text = String::from_utf8(buf)
        .map_err(|error| anyhow::anyhow!("--prompt=- is not valid UTF-8: {error}"))?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        anyhow::bail!("--prompt is empty");
    }
    Ok(trimmed.to_string())
}

const MAX_GRANT_FILE_BYTES: u64 = 64 * 1024;
const MAX_STANDING_GRANTS: usize = 16;

/// Load standing grants from a JSON object or array. Bounded and fail-closed
/// so an editor task cannot smuggle an unbounded policy blob.
pub fn load_grant_file(path: &Path) -> anyhow::Result<Vec<String>> {
    let metadata = std::fs::metadata(path)
        .map_err(|error| anyhow::anyhow!("unreadable --grant-file {}: {error}", path.display()))?;
    if !metadata.is_file() {
        anyhow::bail!("--grant-file {} is not a regular file", path.display());
    }
    if metadata.len() > MAX_GRANT_FILE_BYTES {
        anyhow::bail!(
            "--grant-file {} is {} bytes; the cap is {MAX_GRANT_FILE_BYTES}",
            path.display(),
            metadata.len()
        );
    }
    let bytes = {
        // M17-B3/F09: the read is capped itself (`take`), not just checked
        // against a size observed before it — a file that grows between the
        // stat and the read can no longer grow the allocation.
        use std::io::Read;
        let file = std::fs::File::open(path).map_err(|error| {
            anyhow::anyhow!("unreadable --grant-file {}: {error}", path.display())
        })?;
        let mut buf = Vec::new();
        file.take(MAX_GRANT_FILE_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|error| {
                anyhow::anyhow!("unreadable --grant-file {}: {error}", path.display())
            })?;
        buf
    };
    if bytes.len() as u64 > MAX_GRANT_FILE_BYTES {
        anyhow::bail!(
            "--grant-file {} exceeds the {MAX_GRANT_FILE_BYTES} byte cap",
            path.display()
        );
    }
    let value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|error| anyhow::anyhow!("invalid --grant-file {}: {error}", path.display()))?;
    let items = match value {
        serde_json::Value::Array(items) => items,
        serde_json::Value::Object(_) => vec![value],
        _ => anyhow::bail!(
            "--grant-file {} must be a JSON object or an array of standing grants",
            path.display()
        ),
    };
    if items.is_empty() {
        anyhow::bail!("--grant-file {} contains no grants", path.display());
    }
    if items.len() > MAX_STANDING_GRANTS {
        anyhow::bail!(
            "--grant-file {} has {} grants; the cap is {MAX_STANDING_GRANTS}",
            path.display(),
            items.len()
        );
    }
    let mut grants = Vec::with_capacity(items.len());
    for (index, item) in items.into_iter().enumerate() {
        serde_json::from_value::<StandingGrant>(item.clone()).map_err(|error| {
            anyhow::anyhow!(
                "invalid standing grant at {index} in --grant-file {}: {error}",
                path.display()
            )
        })?;
        grants.push(serde_json::to_string(&item)?);
    }
    Ok(grants)
}

/// Files first, then `--grant=` so a one-off CLI grant can replace a file
/// entry with the same id. The combined set stays bounded.
pub fn collect_grants(files: &[PathBuf], cli_json: &[String]) -> anyhow::Result<Vec<String>> {
    let mut grants = Vec::new();
    for path in files {
        grants.extend(load_grant_file(path)?);
    }
    grants.extend(cli_json.iter().cloned());
    if grants.len() > MAX_STANDING_GRANTS {
        anyhow::bail!(
            "at most {MAX_STANDING_GRANTS} standing grants (--grant-file and --grant combined)"
        );
    }
    Ok(grants)
}

/// Headless JSONL sink: stdout by default, or a file for editor/task capture.
#[derive(Debug)]
pub enum JsonlWriter {
    Stdout(io::Stdout),
    File(std::fs::File),
}

impl JsonlWriter {
    pub fn open(path: Option<&Path>) -> anyhow::Result<Self> {
        match path {
            None => Ok(Self::Stdout(io::stdout())),
            Some(path) => {
                let file = std::fs::File::create(path).map_err(|error| {
                    anyhow::anyhow!("cannot create --jsonl-out {}: {error}", path.display())
                })?;
                Ok(Self::File(file))
            }
        }
    }
}

impl Write for JsonlWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Stdout(stdout) => stdout.write(buf),
            Self::File(file) => file.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Stdout(stdout) => stdout.flush(),
            Self::File(file) => file.flush(),
        }
    }
}

/// M17-B3/F09: bounded headless output sink. A dedicated writer thread
/// owns the JSONL IO, so a slow or wedged consumer can never stall the
/// event loop's timeout/cancel path (the old inline writes ran outside
/// every deadline). Backpressure is explicit: a full bounded queue (slow
/// consumer) or a dead writer (disconnected pipe) ends the run with a
/// typed failure that is reported through the outcome and stderr — events
/// are never silently dropped or buffered without bound.
struct BoundedJsonlSink<W: Write> {
    tx: Option<std::sync::mpsc::SyncSender<Vec<u8>>>,
    done: std::sync::mpsc::Receiver<(W, io::Result<()>)>,
}

impl<W: Write + Send + 'static> BoundedJsonlSink<W> {
    /// Bounded queue capacity: the most a slow consumer can fall behind
    /// before the run ends.
    const QUEUE_CAPACITY: usize = 64;
    /// Bounded wait for the writer to drain its queue at close.
    const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);

    fn spawn(writer: W) -> Self {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(Self::QUEUE_CAPACITY);
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut writer = writer;
            let mut result = Ok(());
            for line in rx.iter() {
                if let Err(error) = writer.write_all(&line).and_then(|_| writer.flush()) {
                    result = Err(error);
                    break;
                }
            }
            if result.is_ok() {
                result = writer.flush();
            }
            let _ = done_tx.send((writer, result));
        });
        Self {
            tx: Some(tx),
            done: done_rx,
        }
    }

    /// Queue one complete line. Errors explicitly when the consumer fell
    /// behind the bounded queue or the writer disconnected.
    fn write_line(&mut self, line: &[u8]) -> anyhow::Result<()> {
        let Some(tx) = self.tx.as_ref() else {
            anyhow::bail!("jsonl output already ended with a failure");
        };
        let mut payload = Vec::with_capacity(line.len() + 1);
        payload.extend_from_slice(line);
        payload.push(b'\n');
        match tx.try_send(payload) {
            Ok(()) => Ok(()),
            Err(std::sync::mpsc::TrySendError::Full(_)) => {
                self.tx.take();
                anyhow::bail!(
                    "jsonl output stalled: the consumer fell behind the {}-event bounded queue; \
                     ending the run instead of blocking the event loop or buffering without bound",
                    Self::QUEUE_CAPACITY
                );
            }
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                self.tx.take();
                anyhow::bail!(
                    "jsonl output failed: the output consumer disconnected (broken pipe or closed sink)"
                );
            }
        }
    }

    /// Close the queue and wait a bounded time for the writer to drain.
    /// Returns the writer and its final flush result. A wedged consumer
    /// past the close timeout is an explicit error — the run never waits
    /// forever on its own output.
    fn finish(mut self) -> anyhow::Result<(W, io::Result<()>)> {
        drop(self.tx.take());
        let deadline = Instant::now() + Self::CLOSE_TIMEOUT;
        loop {
            match self.done.try_recv() {
                Ok(pair) => return Ok(pair),
                Err(std::sync::mpsc::TryRecvError::Empty) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    anyhow::bail!(
                        "jsonl output sink did not close within {:?}; the consumer is wedged and \
                         up to {} buffered events may be unwritten",
                        Self::CLOSE_TIMEOUT,
                        Self::QUEUE_CAPACITY
                    );
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    anyhow::bail!("jsonl output writer thread ended unexpectedly");
                }
            }
        }
    }
}

pub async fn run_headless<W: Write + Send + 'static>(
    handle: RuntimeHandle,
    events: &mut broadcast::Receiver<RuntimeEventEnvelope>,
    action: HeadlessAction,
    timeout: Duration,
    jsonl: W,
) -> anyhow::Result<(HeadlessOutcome, W)> {
    match action {
        HeadlessAction::Prompt { text, work: true } => {
            if let Some(warning) = start_long_task(&handle, text).await?.task_manage_notice {
                eprintln!("{warning}");
            }
        }
        HeadlessAction::Prompt { text, work: false } => {
            handle.user_message(text).await?;
        }
        HeadlessAction::Continue => {
            handle.continue_active_task().await?;
        }
    }

    // The typed status snapshot initializes task_active: a restored
    // session's active task never appears in this process's live events,
    // so live-events-only observation under-reported restored sessions as
    // `none` (backlog; reproduced by the 2026-09-11 Flash cold resumes).
    let task_active_at_start = handle.status_snapshot().await?.focus_task_id.is_some();
    let mut outcome = Drain {
        turn_completed: false,
        turn_cancelled: false,
        commit_failed: false,
        recovery_required: false,
        task_completed: false,
        task_active: task_active_at_start,
        round_budget: false,
        approval_denied: false,
        other_failure: None,
        failed_terminal: None,
        timed_out: false,
    };
    let mut sink = BoundedJsonlSink::spawn(jsonl);
    let mut sink_failure: Option<String> = None;
    let deadline = Instant::now() + timeout;
    loop {
        if outcome.is_terminal() {
            break;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            outcome.timed_out = true;
            break;
        }
        let envelope = tokio::select! {
            received = events.recv() => match received {
                Ok(envelope) => envelope,
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    eprintln!(
                        "warning: headless consumer lagged and dropped {skipped} runtime events"
                    );
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            _ = tokio::time::sleep(remaining) => {
                outcome.timed_out = true;
                break;
            }
        };
        outcome.observe(&envelope.event);
        if emit_jsonl_event(&envelope) {
            let mut line = serde_json::to_vec(&envelope)?;
            line.push(b'\n');
            if let Err(error) = sink.write_line(&line) {
                // Slow consumer or disconnect: stop the drain with an
                // explicit typed failure. The failure surfaces through the
                // outcome (exit code) and stderr — the stream is never
                // silently truncated and the loop never blocks on IO.
                sink_failure = Some(error.to_string());
                break;
            }
        }
    }

    let task_was_active = outcome.task_active;
    let mut result = outcome.finish();
    // Closure semantics for scripts: `operator_accepted` = durable
    // TaskCompleted; `awaiting_operator_review` = work produced but the
    // task stays active (/done closes it); `none` = no active task.
    let task_state = if result.task_completed {
        "operator_accepted"
    } else if task_was_active {
        "awaiting_operator_review"
    } else {
        "none"
    };
    if sink_failure.is_none() {
        let session = serde_json::json!({
            "schema": "agent.headless.v1",
            "kind": "session_end",
            "status": result.status,
            "exit": result.exit,
            "stop": result.stop,
            "task_state": task_state,
            "task_completed": result.task_completed,
            "round_budget": result.round_budget,
            "approval_denied": result.approval_denied,
        });
        let mut line = serde_json::to_vec(&session)?;
        line.push(b'\n');
        if let Err(error) = sink.write_line(&line) {
            sink_failure = Some(error.to_string());
        }
    }
    let (mut jsonl, flush_result) = sink.finish()?;
    if let Err(error) = flush_result {
        // The writer's own IO error is usually the disconnect cause the
        // sink already reported; surface it without discarding the typed
        // outcome.
        eprintln!("jsonl flush: {error}");
        if sink_failure.is_none() {
            sink_failure = Some(format!("jsonl output flush failed: {error}"));
        }
    }
    if let Some(message) = sink_failure {
        eprintln!("jsonl: {message}");
        // The JSONL stream ended early: a truncated stream is never
        // reported as success.
        if result.exit == EXIT_OK {
            result = HeadlessOutcome {
                exit: EXIT_ERROR,
                status: "failed",
                stop: "output_failure".into(),
                task_completed: result.task_completed,
                round_budget: result.round_budget,
                approval_denied: result.approval_denied,
            };
        }
    }
    jsonl.flush()?;
    Ok((result, jsonl))
}

fn emit_jsonl_event(envelope: &RuntimeEventEnvelope) -> bool {
    // Live-only deltas would drown a script; the durable AssistantMessage
    // and ToolFinished rows remain.
    !matches!(
        envelope.event,
        RuntimeEvent::ModelDelta { .. } | RuntimeEvent::ModelRetrying { .. }
    )
}

/// P2: the approval truth is the kernel's typed failure class on the
/// refusal output, never a phrase match over arbitrary tool prose.
fn approval_denied(output: &ToolOutput) -> bool {
    output.failure_class() == Some(ToolFailureClass::ApprovalDenied)
}

#[derive(Default)]
struct Drain {
    turn_completed: bool,
    turn_cancelled: bool,
    commit_failed: bool,
    recovery_required: bool,
    task_completed: bool,
    task_active: bool,
    round_budget: bool,
    approval_denied: bool,
    other_failure: Option<String>,
    failed_terminal: Option<RuntimeFailureClass>,
    timed_out: bool,
}

impl Drain {
    fn is_terminal(&self) -> bool {
        self.turn_completed
            || self.turn_cancelled
            || self.commit_failed
            || self.recovery_required
            || self.timed_out
            || self.failed_terminal.is_some()
    }

    fn observe(&mut self, event: &RuntimeEvent) {
        match event {
            RuntimeEvent::TurnCompleted => self.turn_completed = true,
            RuntimeEvent::TurnFailed { class, .. } => self.failed_terminal = Some(*class),
            RuntimeEvent::TurnCancelled { .. } => self.turn_cancelled = true,
            RuntimeEvent::TurnCommitFailed { .. } => self.commit_failed = true,
            RuntimeEvent::RecoveryRequired => self.recovery_required = true,
            RuntimeEvent::TaskCompleted { .. } => {
                self.task_completed = true;
                self.task_active = false;
            }
            RuntimeEvent::FocusChanged { .. } | RuntimeEvent::TaskAnchorChanged { .. } => {
                self.task_active = true;
            }
            RuntimeEvent::FocusCleared => self.task_active = false,
            RuntimeEvent::Failure {
                class,
                retryable,
                message,
            } => {
                if *class == RuntimeFailureClass::RoundBudget {
                    self.round_budget = true;
                } else if !*retryable {
                    self.other_failure = Some(message.clone());
                }
            }
            RuntimeEvent::ToolFinished { output, .. } if approval_denied(output) => {
                self.approval_denied = true;
            }
            _ => {}
        }
    }

    fn finish(self) -> HeadlessOutcome {
        if self.approval_denied {
            return HeadlessOutcome {
                exit: EXIT_APPROVAL_DENIED,
                status: "approval_denied",
                stop: "approval_denied".into(),
                task_completed: self.task_completed,
                round_budget: self.round_budget,
                approval_denied: true,
            };
        }
        if self.round_budget
            && self.failed_terminal == Some(RuntimeFailureClass::RoundBudget)
            && !self.recovery_required
            && !self.commit_failed
            && !self.turn_cancelled
            && !self.timed_out
        {
            return HeadlessOutcome {
                exit: EXIT_ROUND_BUDGET,
                status: "round_budget",
                stop: "round_budget".into(),
                task_completed: self.task_completed,
                round_budget: true,
                approval_denied: false,
            };
        }
        if self.timed_out {
            return HeadlessOutcome {
                exit: EXIT_ERROR,
                status: "timeout",
                stop: "timeout".into(),
                task_completed: self.task_completed,
                round_budget: false,
                approval_denied: false,
            };
        }
        if self.turn_cancelled || self.commit_failed || self.recovery_required {
            return HeadlessOutcome {
                exit: EXIT_ERROR,
                status: "failed",
                stop: if self.turn_cancelled {
                    "cancelled"
                } else if self.recovery_required {
                    "recovery_required"
                } else {
                    "commit_failed"
                }
                .into(),
                task_completed: self.task_completed,
                round_budget: false,
                approval_denied: false,
            };
        }
        if self.failed_terminal.is_some() || self.other_failure.is_some() {
            return HeadlessOutcome {
                exit: EXIT_ERROR,
                status: "failed",
                stop: match self.failed_terminal {
                    Some(RuntimeFailureClass::ModelOutputLimit) => "model_output_limit",
                    Some(RuntimeFailureClass::ProviderTransport) => "provider_transport",
                    Some(RuntimeFailureClass::InputBudget) => "input_budget",
                    _ => "failure",
                }
                .into(),
                task_completed: self.task_completed,
                round_budget: false,
                approval_denied: false,
            };
        }
        HeadlessOutcome {
            exit: EXIT_OK,
            status: "completed",
            stop: if self.task_completed {
                "task_completed"
            } else {
                "turn_completed"
            }
            .into(),
            task_completed: self.task_completed,
            round_budget: false,
            approval_denied: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use agent_compose::{
        ComposeConfig, ContextPolicy, HostToolPolicyRegistry, MockModelTransport,
        build_context_engine, compose, maintenance_budget_from_env,
        try_maintenance_transport_from_env,
    };
    use agent_contracts::{
        AgentResult, ModelCapabilities, ModelOutput, ModelRequest, ModelTransport, ToolCall,
    };
    use agent_storage::FileEventJournal;
    use agent_workspace::{Workspace, WorkspaceOutputBroker};
    use serde_json::json;
    use tool_runtime::{BuiltinToolDispatcher, VerificationRecipes};

    fn hello_grant() -> String {
        serde_json::json!({
            "id": "hello",
            "risk": "WorkspaceWrite",
            "target": { "workspace_path_prefix": "hello.txt" },
            "constraint": {},
            "expires_at_ms": u64::MAX
        })
        .to_string()
    }

    async fn product_compose(
        root: &std::path::Path,
        grants: &[String],
        model: Arc<dyn ModelTransport>,
        max_tool_rounds: Option<usize>,
    ) -> anyhow::Result<agent_compose::ComposedRuntime> {
        let workspace = Workspace::open(root).await?;
        let journal = Arc::new(FileEventJournal::open(workspace.state_dir().join("traces")).await?);
        let recipes = Arc::new(VerificationRecipes::discover(&workspace)?);
        let host_policies = Arc::new(
            HostToolPolicyRegistry::with_builtins_and_verification(&recipes)
                .map_err(anyhow::Error::msg)?,
        );
        let approval = headless_approval(false, grants, host_policies.clone()).await?;
        let context_engine = build_context_engine(
            ContextPolicy::Dynamic,
            workspace.state_dir(),
            Some(model.clone()),
            try_maintenance_transport_from_env()?,
            &maintenance_budget_from_env()?,
            None,
        )
        .await?;
        let base_tools = Arc::new(BuiltinToolDispatcher::with_config_and_verification_recipes(
            workspace.clone(),
            Default::default(),
            (*recipes).clone(),
        ));
        let reservation = workspace
            .state_dir()
            .join("authority")
            .join("broker-reservations.jsonl");
        compose(ComposeConfig {
            provider_profile_digest: None,
            cache_routing: None,
            defer_proof_refresh: false,
            shadow_context_frame: false,
            workspace: workspace.clone(),
            context_engine,
            model,
            approval,
            base_tools,
            capability_aware: true,
            journal: Some(journal),
            artifact_store: Some(Arc::new(workspace.clone())),
            output_broker: Some(Arc::new(WorkspaceOutputBroker::new(
                workspace.clone().into(),
            ))),
            max_tool_rounds,
            project_task_progress: true,
            project_settlement: false,
            settlement_projection_diagnostics: false,
            project_completion_opportunity: false,
            recovery_surface: false,
            host_policies: Some(host_policies),
            effect_reservation_journal: Some(reservation),
            verification_recipes: Some(recipes.clone()),
            project_proof_refresh: !recipes.is_empty(),
            // Headless CLI shares the product binary's watchdog dispatch.
            host_death_watchdog: true,
            // Harness/eval compositions register no external capabilities by default.
            mcp_servers: Vec::new(),
            plugins: None,
        })
        .await
    }

    fn session_end(jsonl: &str) -> serde_json::Value {
        jsonl
            .lines()
            .rev()
            .find_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|value| value.get("kind") == Some(&json!("session_end")))
            .expect("session_end JSONL row")
    }

    struct TerminalFailureModel {
        reported_usage: bool,
        retryable: bool,
    }

    #[async_trait::async_trait]
    impl ModelTransport for TerminalFailureModel {
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }

        async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
            let error = if self.retryable {
                agent_contracts::AgentError::Transport {
                    message: "transport exhausted its retry budget".into(),
                    retryable: true,
                }
            } else {
                agent_contracts::AgentError::ModelOutputLimit {
                    reason: "fixed truncated response".into(),
                }
            };
            Err(if self.reported_usage {
                agent_contracts::AgentError::failed_with_usage(
                    agent_contracts::ModelUsage {
                        input_tokens: Some(321),
                        output_tokens: Some(78),
                        attempts: 1,
                        ..Default::default()
                    },
                    error,
                )
            } else {
                error
            })
        }
    }

    #[tokio::test]
    async fn headless_model_failure_settles_promptly_and_keeps_usage() {
        for (reported_usage, retryable) in [(true, false), (false, false), (true, true)] {
            let temp = tempfile::tempdir().unwrap();
            let composed = product_compose(
                temp.path(),
                &[],
                Arc::new(TerminalFailureModel {
                    reported_usage,
                    retryable,
                }),
                Some(4),
            )
            .await
            .unwrap();
            let mut events = composed.subscribe();
            composed.instance.start().await.unwrap();
            let run = tokio::time::timeout(
                Duration::from_secs(3),
                run_headless(
                    composed.handle().clone(),
                    &mut events,
                    HeadlessAction::Prompt {
                        text: "report a bounded model failure".into(),
                        work: true,
                    },
                    Duration::from_secs(30),
                    Vec::new(),
                ),
            )
            .await;
            // Always release the runtime, including on the original timeout.
            composed.shutdown().await.unwrap();
            let (outcome, bytes) = run
                .expect("model failure must not wait for the headless deadline")
                .unwrap();
            assert_eq!(outcome.exit, EXIT_ERROR);
            assert_eq!(outcome.status, "failed");
            assert!(!outcome.task_completed);
            let text = String::from_utf8(bytes).unwrap();
            let rows: Vec<serde_json::Value> = text
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            let usage: Vec<_> = rows
                .iter()
                .enumerate()
                .filter(|(_, row)| row["event"]["type"] == "model_used")
                .collect();
            assert_eq!(
                usage.len(),
                1,
                "failed attempts retain exactly one usage record"
            );
            if reported_usage {
                assert_eq!(usage[0].1["event"]["input_tokens"], 321);
                assert_eq!(usage[0].1["event"]["output_tokens"], 78);
            } else {
                assert_eq!(usage[0].1["event"]["usage_identity"], "unknown");
            }
            let terminal = rows
                .iter()
                .position(|row| row["event"]["type"] == "turn_failed")
                .expect("runtime emits the settled failure terminal");
            assert!(
                usage[0].0 < terminal,
                "usage must precede the failure terminal"
            );
            assert!(
                !rows
                    .iter()
                    .any(|row| row["event"]["type"] == "turn_completed")
            );
            assert_eq!(session_end(&text)["status"], "failed");
            assert_eq!(session_end(&text)["task_state"], "awaiting_operator_review");
        }
    }

    #[test]
    fn approval_denied_reads_the_typed_kernel_class_not_prose() {
        // The kernel's real refusal shape: failure_class stamped into the
        // metadata by the trusted tool-error builder.
        let denied = ToolOutput {
            call_id: "1".into(),
            tool_name: "fs.write".into(),
            ok: false,
            summary: "tool denied by approval policy: fs.write".into(),
            model_content: "tool error: tool denied by approval policy: fs.write".into(),
            artifact_ref: None,
            metadata: json!({"failure_class": "approval_denied"}),
        };
        assert!(approval_denied(&denied));

        // A tool whose unrelated output merely contains the refusal phrase
        // must never be read as an approval denial.
        let phrase_in_prose = ToolOutput {
            call_id: "3".into(),
            tool_name: "verify.run".into(),
            ok: true,
            summary: "suite passed".into(),
            model_content: "log line: tool denied by approval policy: fs.write".into(),
            artifact_ref: None,
            metadata: json!({}),
        };
        assert!(!approval_denied(&phrase_in_prose));

        // A legacy/foreign refusal-shaped output without the typed class is
        // not an approval denial either; the class is the only authority.
        let untyped = ToolOutput {
            call_id: "2".into(),
            tool_name: "fs.write".into(),
            ok: false,
            summary: "path not found".into(),
            model_content: "missing".into(),
            artifact_ref: None,
            metadata: json!({}),
        };
        assert!(!approval_denied(&untyped));
    }

    fn hello_grant_value() -> serde_json::Value {
        json!({
            "id": "hello",
            "risk": "WorkspaceWrite",
            "target": { "workspace_path_prefix": "hello.txt" },
            "constraint": {},
            "expires_at_ms": u64::MAX
        })
    }

    /// M17-B3/F09: the stdin prompt is charged at read time — a payload
    /// over the cap is refused by the bounded read itself, never after a
    /// full unbounded allocation.
    #[test]
    fn stdin_prompt_is_charged_at_read_time() {
        let oversized = vec![b'x'; MAX_STDIN_PROMPT_BYTES + 1];
        let error = resolve_prompt_from_reader(&oversized[..]).unwrap_err();
        assert!(error.to_string().contains("byte input cap"), "{error}");
        let at_cap = vec![b'x'; MAX_STDIN_PROMPT_BYTES];
        assert_eq!(
            resolve_prompt_from_reader(&at_cap[..]).unwrap().len(),
            MAX_STDIN_PROMPT_BYTES
        );
    }

    /// M17-B3/F09: a grant file over the cap is refused by the bounded
    /// read, not only by the pre-read stat.
    #[test]
    fn grant_file_over_the_cap_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("huge.json");
        std::fs::write(&path, vec![b' '; (MAX_GRANT_FILE_BYTES + 4096) as usize]).unwrap();
        let error = load_grant_file(&path).unwrap_err().to_string();
        // Either bound may fire — the pre-read stat or the capped read.
        assert!(error.contains("cap"), "{error}");
    }

    #[test]
    fn grant_file_loads_an_object_or_array_and_rejects_garbage() {
        let dir = tempfile::tempdir().unwrap();
        let object = dir.path().join("one.json");
        std::fs::write(&object, hello_grant_value().to_string()).unwrap();
        let loaded = load_grant_file(&object).unwrap();
        assert_eq!(loaded.len(), 1);
        let grant: StandingGrant = serde_json::from_str(&loaded[0]).unwrap();
        assert_eq!(grant.id, "hello");

        let array = dir.path().join("many.json");
        std::fs::write(
            &array,
            serde_json::Value::Array(vec![hello_grant_value()]).to_string(),
        )
        .unwrap();
        assert_eq!(load_grant_file(&array).unwrap().len(), 1);

        let missing = load_grant_file(&dir.path().join("nope.json"))
            .unwrap_err()
            .to_string();
        assert!(missing.contains("unreadable"), "{missing}");

        let garbage = dir.path().join("bad.json");
        std::fs::write(&garbage, "not json").unwrap();
        let invalid = load_grant_file(&garbage).unwrap_err().to_string();
        assert!(invalid.contains("invalid --grant-file"), "{invalid}");

        let empty = dir.path().join("empty.json");
        std::fs::write(&empty, "[]").unwrap();
        let none = load_grant_file(&empty).unwrap_err().to_string();
        assert!(none.contains("no grants"), "{none}");
    }

    #[test]
    fn grant_file_then_cli_grants_stay_bounded_and_cli_appends() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("g.json");
        std::fs::write(&file, hello_grant_value().to_string()).unwrap();
        let combined = collect_grants(&[file], &[hello_grant().replace("hello", "other")]).unwrap();
        assert_eq!(combined.len(), 2);
    }

    #[test]
    fn jsonl_writer_creates_the_editor_capture_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("last.jsonl");
        let mut writer = JsonlWriter::open(Some(&path)).unwrap();
        writer.write_all(b"{\"ok\":true}\n").unwrap();
        writer.flush().unwrap();
        drop(writer);
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(body.contains("ok"), "{body}");

        let missing_parent = dir.path().join("no-such-dir").join("out.jsonl");
        let error = JsonlWriter::open(Some(&missing_parent))
            .unwrap_err()
            .to_string();
        assert!(error.contains("cannot create --jsonl-out"), "{error}");
    }

    #[test]
    fn collect_grants_rejects_more_than_the_combined_cap() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("many.json");
        let items: Vec<serde_json::Value> = (0..16)
            .map(|index| {
                json!({
                    "id": format!("g{index}"),
                    "risk": "WorkspaceWrite",
                    "target": { "workspace_path_prefix": format!("f{index}.txt") },
                    "constraint": {},
                    "expires_at_ms": u64::MAX
                })
            })
            .collect();
        std::fs::write(&file, serde_json::Value::Array(items).to_string()).unwrap();
        let extra = hello_grant();
        let error = collect_grants(&[file], &[extra]).unwrap_err().to_string();
        assert!(error.contains("at most 16"), "{error}");
    }

    /// A writer whose IO always fails (a disconnected pipe): the headless
    /// run must end with an explicit typed failure — never a hang, silent
    /// truncation reported as success, or unbounded buffering (M17-B3/F09).
    struct BrokenPipeWriter;

    impl Write for BrokenPipeWriter {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "consumer gone"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn headless_output_disconnect_ends_the_run_with_a_typed_failure() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let composed = product_compose(root, &[], Arc::new(MockModelTransport), Some(4))
            .await
            .unwrap();
        let mut events = composed.subscribe();
        composed.instance.start().await.unwrap();
        let (outcome, _jsonl) = run_headless(
            composed.handle().clone(),
            &mut events,
            HeadlessAction::Prompt {
                text: "demo: idle".into(),
                work: false,
            },
            Duration::from_secs(30),
            BrokenPipeWriter,
        )
        .await
        .unwrap();
        composed.shutdown().await.unwrap();
        assert_eq!(outcome.exit, EXIT_ERROR, "{outcome:?}");
        assert_eq!(outcome.status, "failed", "{outcome:?}");
    }

    #[tokio::test]
    async fn headless_write_without_a_grant_refuses_and_does_not_imply_allow_all() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let composed = product_compose(root, &[], Arc::new(MockModelTransport), Some(4))
            .await
            .unwrap();
        let mut events = composed.subscribe();
        composed.instance.start().await.unwrap();
        let jsonl = Vec::new();
        let (outcome, jsonl) = run_headless(
            composed.handle().clone(),
            &mut events,
            HeadlessAction::Prompt {
                text: "demo: write hello".into(),
                work: false,
            },
            Duration::from_secs(30),
            jsonl,
        )
        .await
        .unwrap();
        composed.shutdown().await.unwrap();

        assert_eq!(outcome.exit, EXIT_APPROVAL_DENIED, "{outcome:?}");
        assert!(!root.join("hello.txt").exists());
        let text = String::from_utf8(jsonl).unwrap();
        assert!(text.contains("denied by approval policy"), "{text}");
        let end = session_end(&text);
        assert_eq!(end["exit"], 3);
        assert_eq!(end["status"], "approval_denied");
    }

    #[tokio::test]
    async fn headless_write_with_a_matching_grant_lands() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let composed = product_compose(
            root,
            &[hello_grant()],
            Arc::new(MockModelTransport),
            Some(4),
        )
        .await
        .unwrap();
        let mut events = composed.subscribe();
        composed.instance.start().await.unwrap();
        let jsonl = Vec::new();
        let (outcome, jsonl) = run_headless(
            composed.handle().clone(),
            &mut events,
            HeadlessAction::Prompt {
                text: "demo: write hello".into(),
                work: false,
            },
            Duration::from_secs(30),
            jsonl,
        )
        .await
        .unwrap();
        composed.shutdown().await.unwrap();

        assert_eq!(outcome.exit, EXIT_OK, "{outcome:?}");
        let written = std::fs::read_to_string(root.join("hello.txt")).unwrap();
        assert!(written.contains("hello from the demo agent"), "{written}");
        let end = session_end(&String::from_utf8(jsonl).unwrap());
        assert_eq!(end["exit"], 0);
        assert_eq!(end["approval_denied"], false);
        // MockModelTransport ends the turn without a durable completion:
        // the produced result is explicitly awaiting operator review.
        assert_eq!(end["task_state"], "awaiting_operator_review");
    }

    /// F6 walkthrough E2E (bug fix): a workspace with the user's own file
    /// and a planted bug; the scripted agent reads the bug, writes the fix.
    /// Asserts the fix landed, the user's own file is untouched, and the
    /// JSONL carries the read/write boundary rows.
    #[tokio::test]
    async fn e2e_bug_fix_preserves_user_modifications() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();
        std::fs::write(root.join("config.txt"), "user_setting=keep\n").unwrap();
        std::fs::write(root.join("service.txt"), "mode=broken\n").unwrap();

        #[derive(Debug)]
        struct FixModel;
        #[async_trait::async_trait]
        impl ModelTransport for FixModel {
            fn capabilities(&self) -> ModelCapabilities {
                ModelCapabilities {
                    streaming: true,
                    tool_calls: true,
                    max_output_tokens: 4096,
                    context_window: None,
                }
            }
            async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
                let has_tool_result = request
                    .messages
                    .iter()
                    .any(|message| message.role == agent_contracts::ModelRole::Tool);
                if !has_tool_result {
                    return Ok(ModelOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCall {
                            id: "fix-read".into(),
                            name: "fs.read".into(),
                            arguments: json!({"path": "service.txt"}),
                        }],
                        usage: Default::default(),
                    });
                }
                let read_the_file = request.messages.iter().any(|message| {
                    message.role == agent_contracts::ModelRole::Tool
                        && message.content.contains("mode=broken")
                });
                if read_the_file {
                    return Ok(ModelOutput {
                        content: String::new(),
                        tool_calls: vec![ToolCall {
                            id: "fix-write".into(),
                            name: "fs.write".into(),
                            arguments: json!({
                                "path": "service.txt",
                                "content": "mode=fixed\n",
                            }),
                        }],
                        usage: Default::default(),
                    });
                }
                Ok(ModelOutput {
                    content: "[scripted] fix delivered".into(),
                    tool_calls: Vec::new(),
                    usage: Default::default(),
                })
            }
        }

        let grants = vec![
            serde_json::json!({
                "id": "fix-service",
                "risk": "WorkspaceWrite",
                "target": { "workspace_path_prefix": "service.txt" },
                "constraint": {},
                "expires_at_ms": u64::MAX
            })
            .to_string(),
        ];
        let composed = product_compose(&root, &grants, Arc::new(FixModel), None)
            .await
            .unwrap();
        let mut events = composed.subscribe();
        composed.instance.start().await.unwrap();
        let jsonl = Vec::new();
        let (outcome, jsonl) = run_headless(
            composed.handle().clone(),
            &mut events,
            HeadlessAction::Prompt {
                text: "fix the mode bug in service.txt".into(),
                work: false,
            },
            Duration::from_secs(30),
            jsonl,
        )
        .await
        .unwrap();
        composed.shutdown().await.unwrap();

        assert_eq!(outcome.exit, EXIT_OK, "{outcome:?}");
        assert_eq!(
            std::fs::read_to_string(root.join("service.txt")).unwrap(),
            "mode=fixed\n",
            "the fix must land"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("config.txt")).unwrap(),
            "user_setting=keep\n",
            "the user's own file must not be touched"
        );
        // No durable completion without operator acceptance: the fix is
        // explicitly awaiting operator review.
        assert!(!outcome.task_completed);
        let text = String::from_utf8(jsonl).unwrap();
        let end = session_end(&text);
        assert_eq!(end["task_state"], "awaiting_operator_review");
        assert!(text.contains("\"name\":\"fs.read\""), "read row missing");
        assert!(text.contains("\"name\":\"fs.write\""), "write row missing");
    }

    /// F6 walkthrough E2E (small feature with /work): the long-task entry
    /// attaches task.manage, the model records the plan through the real
    /// tool, and the session ends awaiting operator review.
    #[tokio::test]
    async fn e2e_work_records_plan_and_session_ends_awaiting_review() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();

        #[derive(Debug)]
        struct PlanModel;
        #[async_trait::async_trait]
        impl ModelTransport for PlanModel {
            fn capabilities(&self) -> ModelCapabilities {
                ModelCapabilities {
                    streaming: true,
                    tool_calls: true,
                    max_output_tokens: 4096,
                    context_window: None,
                }
            }
            async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
                let has_tool_result = request
                    .messages
                    .iter()
                    .any(|message| message.role == agent_contracts::ModelRole::Tool);
                if has_tool_result {
                    return Ok(ModelOutput {
                        content: "[scripted] plan recorded".into(),
                        tool_calls: Vec::new(),
                        usage: Default::default(),
                    });
                }
                Ok(ModelOutput {
                    content: String::new(),
                    tool_calls: vec![ToolCall {
                        id: "plan-1".into(),
                        name: "task.manage".into(),
                        arguments: json!({
                            "base_anchor_revision": 0,
                            "plan_progress": [
                                "[x] read the module",
                                "[ ] add the feature"
                            ],
                            "next_action": "add the feature",
                        }),
                    }],
                    usage: Default::default(),
                })
            }
        }

        let composed = product_compose(&root, &[], Arc::new(PlanModel), None)
            .await
            .unwrap();
        let mut events = composed.subscribe();
        composed.instance.start().await.unwrap();
        let jsonl = Vec::new();
        let (outcome, jsonl) = run_headless(
            composed.handle().clone(),
            &mut events,
            HeadlessAction::Prompt {
                text: "add the feature".into(),
                work: true,
            },
            Duration::from_secs(30),
            jsonl,
        )
        .await
        .unwrap();
        composed.shutdown().await.unwrap();

        assert_eq!(outcome.exit, EXIT_OK, "{outcome:?}");
        assert!(!outcome.task_completed);
        let text = String::from_utf8(jsonl).unwrap();
        let end = session_end(&text);
        assert_eq!(end["task_state"], "awaiting_operator_review");
        assert!(
            text.contains("task_progress_updated"),
            "the task.manage proposal must be accepted: {text}"
        );
    }

    /// F6 walkthrough E2E (cross-file work with interrupt + continue): the
    /// first segment writes file A and stops at the round budget; /continue
    /// runs the second segment which writes file B.
    #[tokio::test]
    async fn e2e_budget_stop_then_continue_writes_across_segments() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();

        #[derive(Debug)]
        struct TwoFileModel {
            step: AtomicUsize,
        }
        #[async_trait::async_trait]
        impl ModelTransport for TwoFileModel {
            fn capabilities(&self) -> ModelCapabilities {
                ModelCapabilities {
                    streaming: true,
                    tool_calls: true,
                    max_output_tokens: 4096,
                    context_window: None,
                }
            }
            async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
                let step = self.step.fetch_add(1, Ordering::SeqCst);
                let path = if step == 0 {
                    "file_a.txt"
                } else {
                    "file_b.txt"
                };
                let content = format!("segment {} content", step + 1);
                Ok(ModelOutput {
                    content: String::new(),
                    tool_calls: vec![ToolCall {
                        id: format!("write-{step}"),
                        name: "fs.write".into(),
                        arguments: json!({"path": path, "content": content}),
                    }],
                    usage: Default::default(),
                })
            }
        }

        let model = Arc::new(TwoFileModel {
            step: AtomicUsize::new(0),
        });
        let grants = vec![
            serde_json::json!({
                "id": "write-a",
                "risk": "WorkspaceWrite",
                "target": { "workspace_path_prefix": "file_a.txt" },
                "constraint": {},
                "expires_at_ms": u64::MAX
            })
            .to_string(),
            serde_json::json!({
                "id": "write-b",
                "risk": "WorkspaceWrite",
                "target": { "workspace_path_prefix": "file_b.txt" },
                "constraint": {},
                "expires_at_ms": u64::MAX
            })
            .to_string(),
        ];
        let composed = product_compose(&root, &grants, model.clone(), Some(1))
            .await
            .unwrap();
        let mut events = composed.subscribe();
        composed.instance.start().await.unwrap();
        let jsonl = Vec::new();
        let (outcome, jsonl) = run_headless(
            composed.handle().clone(),
            &mut events,
            HeadlessAction::Prompt {
                text: "write both files".into(),
                work: false,
            },
            Duration::from_secs(30),
            jsonl,
        )
        .await
        .unwrap();
        assert_eq!(outcome.exit, EXIT_ROUND_BUDGET, "{outcome:?}");
        assert!(root.join("file_a.txt").exists(), "segment 1 must land");

        // /continue: the second segment writes the other file.
        let (outcome, _jsonl) = run_headless(
            composed.handle().clone(),
            &mut events,
            HeadlessAction::Continue,
            Duration::from_secs(30),
            jsonl,
        )
        .await
        .unwrap();
        composed.shutdown().await.unwrap();

        assert_eq!(
            std::fs::read_to_string(root.join("file_b.txt")).unwrap(),
            "segment 2 content",
            "/continue must run the next segment"
        );
        assert_eq!(outcome.exit, EXIT_ROUND_BUDGET);
    }

    #[tokio::test]
    async fn headless_write_with_a_grant_file_lands() {
        let temp = tempfile::tempdir().unwrap();
        let grant_path = temp.path().join("grants.json");
        std::fs::write(&grant_path, hello_grant_value().to_string()).unwrap();
        let grants = load_grant_file(&grant_path).unwrap();
        let root = temp.path();
        let composed = product_compose(root, &grants, Arc::new(MockModelTransport), Some(4))
            .await
            .unwrap();
        let mut events = composed.subscribe();
        composed.instance.start().await.unwrap();
        let jsonl = Vec::new();
        let (outcome, _jsonl) = run_headless(
            composed.handle().clone(),
            &mut events,
            HeadlessAction::Prompt {
                text: "demo: write hello".into(),
                work: false,
            },
            Duration::from_secs(30),
            jsonl,
        )
        .await
        .unwrap();
        composed.shutdown().await.unwrap();
        assert_eq!(outcome.exit, EXIT_OK, "{outcome:?}");
        let written = std::fs::read_to_string(root.join("hello.txt")).unwrap();
        assert!(written.contains("hello from the demo agent"), "{written}");
    }

    struct TwoRoundThenText;

    #[async_trait::async_trait]
    impl ModelTransport for TwoRoundThenText {
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities {
                streaming: true,
                tool_calls: true,
                max_output_tokens: 4096,
                context_window: None,
            }
        }

        async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
            Ok(ModelOutput {
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: "round".into(),
                    name: "fs.list".into(),
                    arguments: json!({"path": "", "limit": 8}),
                }],
                usage: Default::default(),
            })
        }
    }

    #[tokio::test]
    async fn headless_round_budget_uses_exit_two() {
        let temp = tempfile::tempdir().unwrap();
        let composed = product_compose(temp.path(), &[], Arc::new(TwoRoundThenText), Some(1))
            .await
            .unwrap();
        let mut events = composed.subscribe();
        composed.instance.start().await.unwrap();
        let jsonl = Vec::new();
        let (outcome, jsonl) = run_headless(
            composed.handle().clone(),
            &mut events,
            HeadlessAction::Prompt {
                text: "keep listing".into(),
                work: false,
            },
            Duration::from_secs(30),
            jsonl,
        )
        .await
        .unwrap();
        composed.shutdown().await.unwrap();
        assert_eq!(outcome.exit, EXIT_ROUND_BUDGET, "{outcome:?}");
        let end = session_end(&String::from_utf8(jsonl).unwrap());
        assert_eq!(end["exit"], 2);
        assert_eq!(end["status"], "round_budget");
    }

    #[tokio::test]
    async fn round_budget_checkpoint_failure_is_not_a_resumable_exit() {
        let temp = tempfile::tempdir().unwrap();
        let composed = product_compose(temp.path(), &[], Arc::new(TwoRoundThenText), Some(1))
            .await
            .unwrap();
        let mut events = composed.subscribe();
        composed.instance.start().await.unwrap();
        let checkpoints = temp.path().join(".focus-agent/checkpoints");
        if checkpoints.is_dir() {
            std::fs::remove_dir(&checkpoints).unwrap();
        }
        std::fs::write(checkpoints, "block checkpoint directory creation").unwrap();
        let run = tokio::time::timeout(
            Duration::from_secs(5),
            run_headless(
                composed.handle().clone(),
                &mut events,
                HeadlessAction::Prompt {
                    text: "keep listing".into(),
                    work: true,
                },
                Duration::from_secs(30),
                Vec::new(),
            ),
        )
        .await;
        composed.shutdown().await.unwrap();
        let (outcome, bytes) = run.unwrap().unwrap();
        assert_eq!(outcome.exit, EXIT_ERROR);
        assert_eq!(outcome.stop, "recovery_required");
        assert!(!outcome.task_completed);
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("checkpoint_write_failed"));
        assert!(!text.contains("\"type\":\"turn_failed\""));
        assert_eq!(session_end(&text)["status"], "failed");
    }

    struct CountingList {
        step: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl ModelTransport for CountingList {
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities {
                streaming: true,
                tool_calls: true,
                max_output_tokens: 4096,
                context_window: None,
            }
        }

        async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
            let n = self.step.fetch_add(1, Ordering::SeqCst);
            let has_tool = request
                .messages
                .iter()
                .any(|message| message.role == agent_contracts::ModelRole::Tool);
            if n == 0 && !has_tool {
                return Ok(ModelOutput {
                    content: String::new(),
                    tool_calls: vec![ToolCall {
                        id: "list-1".into(),
                        name: "fs.list".into(),
                        arguments: json!({"path": "", "limit": 8}),
                    }],
                    usage: Default::default(),
                });
            }
            Ok(ModelOutput {
                content: "[scripted] listed".into(),
                tool_calls: Vec::new(),
                usage: Default::default(),
            })
        }
    }

    #[tokio::test]
    async fn headless_work_composes_focus_and_one_user_message() {
        let temp = tempfile::tempdir().unwrap();
        let composed = product_compose(
            temp.path(),
            &[],
            Arc::new(CountingList {
                step: AtomicUsize::new(0),
            }),
            Some(4),
        )
        .await
        .unwrap();
        let mut events = composed.subscribe();
        composed.instance.start().await.unwrap();
        let jsonl = Vec::new();
        let (outcome, jsonl) = run_headless(
            composed.handle().clone(),
            &mut events,
            HeadlessAction::Prompt {
                text: "list the workspace".into(),
                work: true,
            },
            Duration::from_secs(30),
            jsonl,
        )
        .await
        .unwrap();
        composed.shutdown().await.unwrap();
        assert_eq!(outcome.exit, EXIT_OK, "{outcome:?}");
        let text = String::from_utf8(jsonl).unwrap();
        assert!(text.contains("focus_changed"), "{text}");
        assert!(text.contains("user_message_accepted"), "{text}");
        assert!(
            text.contains("task.manage") || text.contains("task_tool_requirements_changed"),
            "{text}"
        );
    }

    /// A restored session's active task never appears in this process's
    /// live events, so the drain previously under-reported restored
    /// sessions as `session_end.task_state = none` even though the
    /// continue kept the task active (backlog; reproduced by the
    /// 2026-09-11 Flash cold resumes). The drain initializes `task_active`
    /// from the typed status snapshot instead.
    #[tokio::test]
    async fn e2e_restored_active_task_reports_awaiting_operator_review() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();

        // ---- Session 1: one work turn leaves an active task; save it. ----
        let composed = product_compose(&root, &[], Arc::new(MockModelTransport), None)
            .await
            .unwrap();
        let mut events = composed.subscribe();
        composed.instance.start().await.unwrap();
        let (outcome, _jsonl) = run_headless(
            composed.handle().clone(),
            &mut events,
            HeadlessAction::Prompt {
                text: "demo: first segment".into(),
                work: true,
            },
            Duration::from_secs(30),
            Vec::new(),
        )
        .await
        .unwrap();
        assert_eq!(outcome.exit, EXIT_OK, "{outcome:?}");
        let saved = composed.instance.checkpoint().await.unwrap();
        assert!(
            saved.current_task_id.is_some(),
            "the saved session must hold an active task"
        );
        let checkpoints_dir = composed.workspace.state_dir().join("checkpoints");
        let store = agent_runtime::CheckpointStore::new(&checkpoints_dir);
        store
            .write_atomic(&serde_json::to_vec(&saved).unwrap())
            .await
            .unwrap();
        composed.shutdown().await.unwrap();

        // ---- Session 2: restore, then continue through the headless
        // drain — exactly the `--restore=latest --continue` shape. ----
        let composed = product_compose(&root, &[], Arc::new(MockModelTransport), None)
            .await
            .unwrap();
        let mut events = composed.subscribe();
        composed.instance.start().await.unwrap();
        let resolved = crate::session::resolve_latest_checkpoint(&checkpoints_dir).unwrap();
        let checkpoint = crate::session::load_runtime_checkpoint(&resolved).unwrap();
        composed.instance.restore(checkpoint).await.unwrap();
        assert!(
            composed
                .handle()
                .status_snapshot()
                .await
                .unwrap()
                .focus_task_id
                .is_some(),
            "the restored session must hold the active task"
        );

        let (outcome, jsonl) = run_headless(
            composed.handle().clone(),
            &mut events,
            HeadlessAction::Continue,
            Duration::from_secs(30),
            Vec::new(),
        )
        .await
        .unwrap();
        composed.shutdown().await.unwrap();
        assert_eq!(outcome.exit, EXIT_OK, "{outcome:?}");
        assert!(
            !outcome.task_completed,
            "a plain final stays pending review"
        );
        let text = String::from_utf8(jsonl).unwrap();
        assert!(
            text.contains("turn_completed"),
            "the continue must run a real turn: {text}"
        );
        let end = session_end(&text);
        assert_eq!(
            end["task_state"], "awaiting_operator_review",
            "the restored active task must not be under-reported as none: {end}"
        );
    }
}
