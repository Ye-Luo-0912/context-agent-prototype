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
use agent_runtime::{CheckpointStore, RuntimeCheckpointPlane, RuntimeHandle};
use tokio::sync::broadcast;
use tokio::time::Instant;

use crate::work::start_long_task;

#[cfg(test)]
#[path = "long_task_surface_tests.rs"]
mod long_task_surface_tests;

#[cfg(test)]
#[path = "delegated_input_tests.rs"]
mod delegated_input_tests;

pub const EXIT_OK: i32 = 0;
pub const EXIT_ERROR: i32 = 1;
pub const EXIT_ROUND_BUDGET: i32 = 2;
pub const EXIT_APPROVAL_DENIED: i32 = 3;

// Control replies must not extend an expired run indefinitely. A timeout
// drops only the reply waiter: it is never a cancellation acknowledgement.
const CONTROL_REPLY_TIMEOUT: Duration = Duration::from_secs(5);
const CANCEL_REPLY_TIMEOUT: Duration = Duration::from_secs(10);
// The event sender can outlive Actor. Drain only its currently buffered tail
// after command-lane closure; other retained publishers cannot extend exit.
const ACTOR_STOP_DRAIN_LIMIT: usize = 4096;

async fn bounded_control<T>(
    stage: &'static str,
    timeout: Duration,
    request: impl std::future::Future<Output = agent_contracts::AgentResult<T>>,
) -> Result<T, &'static str> {
    match tokio::time::timeout(timeout, request).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => {
            eprintln!("headless {stage} failed: {error}");
            Err(
                if matches!(error, agent_contracts::AgentError::RecoveryRequired(_)) {
                    "recovery_required"
                } else {
                    "runtime_error"
                },
            )
        }
        Err(_) => {
            eprintln!("headless {stage} reply timed out; completion is unconfirmed");
            Err("timeout")
        }
    }
}

/// Initialize an explicit headless task's tool demand through the existing CAS.
/// Operator-declared tools remain mandatory; task management receives the same
/// bounded preference as /work. Schema exposure never supplies a Core grant.
pub async fn attach_required_task_tools(
    handle: &RuntimeHandle,
    names: &[String],
) -> anyhow::Result<()> {
    let mut requirements = names
        .iter()
        .map(|name| agent_contracts::ToolSurfaceRequirement {
            tool_name: name.clone(),
            demand: agent_contracts::ToolSurfaceDemand::MustSurface,
            reason: "operator-declared tool for this task".into(),
        })
        .collect::<Vec<_>>();
    match agent_runtime::work::with_task_management_requirement(&requirements) {
        Ok(Some(with_management)) => requirements = with_management,
        Ok(None) => {}
        Err(error) => eprintln!("task.manage not attached: {error}"),
    }
    let task = handle
        .status_snapshot()
        .await?
        .focus_task_id
        .ok_or_else(|| anyhow::anyhow!("required tools need an active task"))?;
    handle
        .replace_task_tool_requirements(task, 0, requirements)
        .await?;
    Ok(())
}
/// U7: the run ended without a positive terminal event we can trust. The
/// drain observed a gap (lagged/dropped events) or the event stream closed
/// with no completion proof, so "no failure seen" is NOT reported as
/// success. Exit 4 keeps the existing meanings of 0..3; this is a new,
/// explicitly versioned outcome distinct from both success and denial.
pub const EXIT_INCOMPLETE: i32 = 4;

#[derive(Debug, Clone)]
pub enum HeadlessAction {
    Prompt {
        text: String,
        work: bool,
    },
    Continue,
    WithUserReplies {
        action: Box<HeadlessAction>,
        replies: Vec<String>,
    },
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

/// Setup/control failure has no trustworthy event drain. Still leave a
/// bounded typed receipt instead of losing the failure before the sink starts.
async fn finish_control_failure<W: Write + Send + 'static>(
    handle: &RuntimeHandle,
    jsonl: W,
    stage: &'static str,
    error: &'static str,
    cancellation_requested: bool,
) -> anyhow::Result<(HeadlessOutcome, W)> {
    let cancellation = if cancellation_requested {
        Some(bounded_control("cancel_turn", CANCEL_REPLY_TIMEOUT, handle.cancel_turn()).await)
    } else {
        None
    };
    let snapshot = bounded_control(
        "final_status_snapshot",
        CONTROL_REPLY_TIMEOUT,
        handle.status_snapshot(),
    )
    .await;
    let outcome = HeadlessOutcome {
        exit: EXIT_ERROR,
        status: if error == "timeout" {
            "timeout"
        } else {
            "failed"
        },
        stop: format!("{stage}_{error}"),
        task_completed: false,
        round_budget: false,
        approval_denied: false,
    };
    let task_id = snapshot.as_ref().ok().and_then(|s| s.focus_task_id);
    let task_state = match &snapshot {
        Ok(_) if task_id.is_some() => "awaiting_operator_review",
        Ok(_) => "none",
        Err(_) => "unknown",
    };
    let session = serde_json::json!({
        "schema": "agent.headless.v1", "kind": "session_end",
        "status": outcome.status, "exit": outcome.exit, "stop": outcome.stop,
        "task_state": task_state, "task_completed": false,
        "round_budget": false, "approval_denied": false,
        "task_id_at_start": null, "task_id": task_id,
        "task_id_observed": snapshot.is_ok(),
        "task_snapshot_error": snapshot.as_ref().err(),
        "cancellation_requested": cancellation_requested,
        "cancellation_ack": cancellation.as_ref().and_then(|r| r.as_ref().ok()),
        "cancellation_error": cancellation.as_ref().and_then(|r| r.as_ref().err()),
        "checkpoint_saved": false, "checkpoint_artifact": null,
        "checkpoint_retention_error": null, "event_drain_complete": false,
    });
    let mut sink = BoundedJsonlSink::spawn(jsonl);
    sink.write_line(&serde_json::to_vec(&session)?)?;
    let (jsonl, flush) = sink.finish()?;
    flush?;
    Ok((outcome, jsonl))
}

#[cfg(test)]
pub async fn run_headless<W: Write + Send + 'static>(
    handle: RuntimeHandle,
    events: &mut broadcast::Receiver<RuntimeEventEnvelope>,
    action: HeadlessAction,
    timeout: Duration,
    jsonl: W,
) -> anyhow::Result<(HeadlessOutcome, W)> {
    run_headless_inner(handle, events, action, timeout, jsonl, None).await
}

/// Retain an open task even when this segment only read files or discovered
/// tools. Capture through the Runtime's complete plane, then use the same
/// bounded atomic store as the interactive /checkpoint path.
pub async fn run_headless_retained<W: Write + Send + 'static>(
    handle: RuntimeHandle,
    events: &mut broadcast::Receiver<RuntimeEventEnvelope>,
    action: HeadlessAction,
    timeout: Duration,
    jsonl: W,
    plane: Arc<RuntimeCheckpointPlane>,
    store: CheckpointStore,
) -> anyhow::Result<(HeadlessOutcome, W)> {
    let started = Instant::now();
    if let Err(error) = bounded_control(
        "enable_durable_turn_admission",
        timeout.min(CONTROL_REPLY_TIMEOUT),
        handle.enable_durable_turn_admission(),
    )
    .await
    {
        return finish_control_failure(&handle, jsonl, "durable_admission_setup", error, false)
            .await;
    }
    run_headless_inner(
        handle,
        events,
        action,
        timeout.saturating_sub(started.elapsed()),
        jsonl,
        Some((plane, store)),
    )
    .await
}

async fn headless_interrupt() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let (Ok(mut interrupt), Ok(mut terminate)) = (
            signal(SignalKind::interrupt()),
            signal(SignalKind::terminate()),
        ) {
            tokio::select! { _ = interrupt.recv() => {}, _ = terminate.recv() => {} }
            return;
        }
    }
    #[cfg(not(unix))]
    {
        if tokio::signal::ctrl_c().await.is_ok() {
            return;
        }
    }
    // Failed signal registration must never fabricate a stop request.
    std::future::pending::<()>().await;
}

async fn run_headless_inner<W: Write + Send + 'static>(
    handle: RuntimeHandle,
    events: &mut broadcast::Receiver<RuntimeEventEnvelope>,
    action: HeadlessAction,
    timeout: Duration,
    jsonl: W,
    retention: Option<(Arc<RuntimeCheckpointPlane>, CheckpointStore)>,
) -> anyhow::Result<(HeadlessOutcome, W)> {
    let deadline = Instant::now() + timeout;
    let (action, replies) = match action {
        HeadlessAction::WithUserReplies { action, replies } => {
            crate::user_replies::validate(&replies)?;
            if !matches!(*action, HeadlessAction::Prompt { .. }) {
                anyhow::bail!("delegated replies require a fresh prompt action");
            }
            (*action, replies)
        }
        action => (action, Vec::new()),
    };
    let replies_configured = replies.len();
    let mut replies = std::collections::VecDeque::from(replies);
    let mut replies_applied = 0usize;
    let interrupt = headless_interrupt();
    tokio::pin!(interrupt);
    let admission = async {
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
            HeadlessAction::WithUserReplies { .. } => {
                anyhow::bail!("nested delegated input action refused")
            }
        }
        anyhow::Ok(())
    };
    let admitted = tokio::select! {
        biased;
        _ = &mut interrupt => {
            return finish_control_failure(&handle, jsonl, "turn_admission", "host_signal", true).await;
        }
        result = tokio::time::timeout_at(deadline, admission) => result,
    };
    match admitted {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            eprintln!("headless turn admission failed: {error}");
            return finish_control_failure(&handle, jsonl, "turn_admission", "runtime_error", true)
                .await;
        }
        Err(_) => {
            // Acceptance/maintenance/checkpoint work shares this deadline;
            // dropping its reply future alone would leave a live turn.
            return finish_control_failure(&handle, jsonl, "turn_admission", "timeout", true).await;
        }
    }

    // The typed status snapshot initializes task_active: a restored
    // session's active task never appears in this process's live events,
    // so live-events-only observation under-reported restored sessions as
    // `none` (backlog; reproduced by the 2026-09-11 Flash cold resumes).
    let initial_snapshot = bounded_control(
        "initial_status_snapshot",
        deadline
            .saturating_duration_since(Instant::now())
            .min(CONTROL_REPLY_TIMEOUT),
        handle.status_snapshot(),
    )
    .await;
    let task_id_at_start = match initial_snapshot {
        Ok(snapshot) => snapshot.focus_task_id,
        Err(error) => {
            return finish_control_failure(&handle, jsonl, "initial_status_snapshot", error, true)
                .await;
        }
    };
    let task_active_at_start = task_id_at_start.is_some();
    let mut outcome = Drain {
        turn_completed: false,
        turn_cancelled: false,
        interrupted: false,
        turn_failed: None,
        commit_failed: false,
        recovery_required: false,
        task_completed: false,
        task_active: task_active_at_start,
        round_budget: false,
        approval_denied: false,
        other_failure: None,
        timed_out: false,
        // U7: the run must not claim success when it cannot prove a
        // positive terminal event. A lagged receiver dropped events we
        // never observed; a closed stream ended without any completion
        // proof. Both are gaps, not evidence of success.
        events_dropped: false,
        dropped_count: 0,
        closed_without_completion: false,
        actor_stopped: false,
    };
    let mut sink = BoundedJsonlSink::spawn(jsonl);
    let mut sink_failure: Option<String> = None;
    let mut autonomous_stop_reason = None;
    let mut input_task_id = None;
    let mut cache_usage = agent_contracts::CacheUsageSummary::default();
    loop {
        if outcome.is_terminal() {
            let may_reply = outcome.turn_completed
                && outcome.settled_for_retention()
                && outcome.task_active
                && !outcome.task_completed
                && !outcome.approval_denied
                && !outcome.round_budget
                && outcome.other_failure.is_none()
                && sink_failure.is_none()
                && Instant::now() < deadline
                && autonomous_stop_reason
                    == Some(agent_contracts::AutonomousStopReason::ModelNeedsUserInput)
                && input_task_id.is_some()
                && input_task_id == task_id_at_start;
            if may_reply && let Some(text) = replies.pop_front() {
                let target = input_task_id.expect("eligible reply has a task identity");
                let notice = serde_json::json!({"schema":"agent.headless.v1","kind":"simulated_user_input",
                    "origin":"user_delegated_simulation","admission":"pending","task_id":target,"ordinal":replies_applied+1,
                    "content_sha256":agent_contracts::ContentDigest::sha256_bytes(text.as_bytes()),
                    "grants_authority":false});
                if let Err(error) = sink.write_line(&serde_json::to_vec(&notice)?) {
                    sink_failure = Some(error.to_string());
                    break;
                }
                let admitted = tokio::select! {
                    biased;
                    _ = &mut interrupt => { outcome.interrupted = true; None }
                    result = bounded_control("delegated_user_input", deadline.saturating_duration_since(Instant::now()).min(CONTROL_REPLY_TIMEOUT),
                        handle.steer_active_task(text, Some(target))) => Some(result),
                };
                match admitted {
                    Some(Ok(agent_runtime::SteeringOutcome::Accepted {
                        disposition: agent_runtime::SteeringDisposition::Applied,
                        task_id,
                    })) if task_id == target => {
                        replies_applied += 1;
                        outcome.turn_completed = false;
                        autonomous_stop_reason = None;
                        input_task_id = None;
                        continue;
                    }
                    Some(Ok(agent_runtime::SteeringOutcome::Rejected { .. })) => {
                        // The Actor proves no input was admitted. In
                        // particular, a focus mismatch must not cancel a
                        // different task that another client activated.
                        outcome.other_failure = Some("delegated_user_input_target_refused".into());
                    }
                    _ => {
                        // Admission may have started work before a lost reply.
                        // Existing cancellation/retention owns that uncertainty.
                        outcome.turn_completed = false;
                        outcome.other_failure = Some("delegated_user_input_not_confirmed".into());
                    }
                }
            }
            break;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            outcome.timed_out = true;
            break;
        }
        let envelope = tokio::select! {
            biased;
            _ = &mut interrupt => {
                outcome.interrupted = true;
                break;
            }
            _ = handle.actor_closed() => {
                outcome.actor_stopped = true;
                if let Err(error) = drain_buffered_after_actor_stop(events, &mut outcome, &mut sink) {
                    sink_failure = Some(error.to_string());
                }
                break;
            }
            received = events.recv() => match received {
                Ok(envelope) => envelope,
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    eprintln!(
                        "warning: headless consumer lagged and dropped {skipped} runtime events"
                    );
                    // U7: record the gap. The dropped span may have carried a
                    // denial, failure or settlement the tail `TurnCompleted`
                    // would otherwise mask. We never invent what we missed:
                    // this forces an explicit `incomplete` outcome below.
                    outcome.events_dropped = true;
                    outcome.dropped_count += skipped;
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => {
                    // A separately supplied event receiver may be closed.
                    // The live RuntimeHandle owns a Sender, so real Actor
                    // shutdown is observed through actor_closed above.
                    outcome.closed_without_completion = true;
                    break;
                }
            },
            _ = tokio::time::sleep(remaining) => {
                outcome.timed_out = true;
                break;
            }
        };
        if let RuntimeEvent::AutonomousExecutionStopped {
            reason, task_id, ..
        } = &envelope.event
        {
            autonomous_stop_reason = Some(*reason);
            input_task_id = Some(*task_id);
        }
        if let RuntimeEvent::ModelUsed {
            role: agent_contracts::ModelCallRole::Main,
            usage,
            usage_identity,
            ..
        } = &envelope.event
        {
            cache_usage.observe(*usage_identity, usage.as_ref());
        }
        outcome.observe(&envelope.event);
        if emit_jsonl_event(&envelope) {
            let line = serde_json::to_vec(&envelope)?;
            // U7: `BoundedJsonlSink::write_line` already appends a single
            // newline. Pushing one here produced a duplicate blank line per
            // event; the sink owns the line boundary.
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
    let runtime_actor_closed = outcome.actor_stopped;
    let event_drain_complete =
        !outcome.events_dropped && !outcome.closed_without_completion && !runtime_actor_closed;
    // Capture the clean-completion signal before `finish()` consumes the
    // drain: we use it to decide whether to prompt the Core to cancel the
    // in-flight turn (U7 stop/output overlap).
    let turn_completed = outcome.turn_completed;
    let interruption_requested = outcome.interrupted;
    // Retention follows Runtime settlement, independently of the CLI verdict.
    // A denied operation can be followed by accepted progress in the same
    // turn. Preserve that latest state while keeping the denial and exit 3.
    let settled_turn = outcome.settled_for_retention();
    let cache_recovery_required = outcome.recovery_required;
    let typed_autonomous_stop = outcome.turn_failed == Some(RuntimeFailureClass::RunBudget)
        && !outcome.commit_failed
        && !outcome.recovery_required
        && !outcome.interrupted
        && !outcome.turn_cancelled
        && !outcome.timed_out;
    let mut result = outcome.finish();
    if result.exit == EXIT_OK || typed_autonomous_stop {
        use agent_contracts::AutonomousStopReason;
        match autonomous_stop_reason {
            Some(AutonomousStopReason::FinalReviewLimit) => {
                result.exit = EXIT_INCOMPLETE;
                result.status = "incomplete";
                result.stop = "autonomous_final_review_limit".into();
            }
            Some(AutonomousStopReason::BudgetRecoveryRequired) => {
                result.exit = EXIT_INCOMPLETE;
                result.status = "incomplete";
                result.stop = "autonomous_budget_recovery_required".into();
            }
            Some(AutonomousStopReason::DecisionBudget) => {
                result.exit = EXIT_ROUND_BUDGET;
                result.status = "stopped";
                result.stop = "autonomous_decision_budget".into();
                result.round_budget = true;
            }
            Some(AutonomousStopReason::CumulativeBudget) => {
                result.exit = EXIT_ROUND_BUDGET;
                result.status = "stopped";
                result.stop = "autonomous_cumulative_budget".into();
            }
            Some(AutonomousStopReason::Deadline) => {
                result.exit = EXIT_ERROR;
                result.status = "timeout";
                result.stop = "autonomous_deadline".into();
            }
            _ => {}
        }
    }
    let mut checkpoint_artifact = None;
    let mut checkpoint_error = None;
    if sink_failure.is_none()
        && task_was_active
        && !result.task_completed
        && settled_turn
        && let Some((plane, store)) = retention
    {
        match retain_checkpoint(
            &plane,
            &store,
            deadline.saturating_duration_since(Instant::now()),
        )
        .await
        {
            Ok(artifact) => checkpoint_artifact = Some(artifact),
            failure => {
                eprintln!("headless checkpoint could not be retained: {failure:?}");
                checkpoint_error = Some("capture_or_store_failed");
                if matches!(result.exit, EXIT_OK | EXIT_ROUND_BUDGET) {
                    result.exit = EXIT_ERROR;
                    result.status = "failed";
                    result.stop = "checkpoint_save_failed".into();
                }
            }
        }
    }
    // A non-terminal run requests cancellation before its terminal receipt.
    // Record the Actor acknowledgement separately from the request; an
    // unresponsive Actor is not evidence that cleanup or rollback completed.
    let cancellation_requested = !turn_completed;
    let cancellation = if cancellation_requested {
        Some(bounded_control("cancel_turn", CANCEL_REPLY_TIMEOUT, handle.cancel_turn()).await)
    } else {
        None
    };
    let cancellation_ack = cancellation
        .as_ref()
        .and_then(|result| result.as_ref().ok());
    let cancellation_error = cancellation
        .as_ref()
        .and_then(|result| result.as_ref().err())
        .copied();
    if sink_failure.is_none() {
        // A supervisor needs typed task identity to deliver verifier feedback
        // to this task. A missing snapshot is unknown, not a new/empty task.
        let final_snapshot = bounded_control(
            "final_status_snapshot",
            CONTROL_REPLY_TIMEOUT,
            handle.status_snapshot(),
        )
        .await;
        let final_snapshot_error = final_snapshot.as_ref().err().copied();
        let final_snapshot = final_snapshot.ok();
        // A prior active task is not a successful final observation. Keep
        // durable TaskCompleted evidence, but otherwise label a lost Actor
        // snapshot unknown rather than inventing operator-review readiness.
        let task_state = if result.task_completed {
            "operator_accepted"
        } else {
            match &final_snapshot {
                Some(snapshot) if snapshot.focus_task_id.is_some() => "awaiting_operator_review",
                Some(_) => "none",
                None => "unknown",
            }
        };
        let mut session = serde_json::json!({
            "schema": "agent.headless.v1",
            "kind": "session_end",
            "status": result.status,
            "exit": result.exit,
            "stop": result.stop,
            "task_state": task_state,
            "task_completed": result.task_completed,
            "round_budget": result.round_budget,
            "approval_denied": result.approval_denied,
            "task_id_at_start": task_id_at_start,
            "task_id": final_snapshot.as_ref().and_then(|snapshot| snapshot.focus_task_id),
            "task_id_observed": final_snapshot.is_some(),
            "task_snapshot_error": final_snapshot_error,
            "runtime_actor_closed": runtime_actor_closed,
            "event_drain_complete": event_drain_complete,
            "cancellation_requested": cancellation_requested,
            "interruption_requested": interruption_requested,
            "cancellation_ack": cancellation_ack,
            "cancellation_error": cancellation_error,
            "checkpoint_saved": checkpoint_artifact.is_some(),
            "checkpoint_artifact": checkpoint_artifact,
            "checkpoint_retention_error": checkpoint_error,
            "cache_observation": {
                "scope":"main_model_usage_observations",
                "declared_capabilities":final_snapshot.as_ref().and_then(|snapshot| snapshot.model_cache_capabilities),
                "event_drain_complete":event_drain_complete,
                "recovery_required":cache_recovery_required,
                "usage_audit_pending":final_snapshot.as_ref().map(|snapshot| snapshot.usage_audit_pending),
                "hit_ratio_on_covered_input":cache_usage.hit_ratio_on_covered_input(),
                "reporting_coverage_on_known_input":cache_usage.reporting_coverage_on_known_input(),
                "reported":cache_usage,
                "final_request_diagnostics": {
                    "scope":"live_runtime_main_model_transport_attempts",
                    "snapshot":final_snapshot.as_ref().map(|snapshot| &snapshot.cache_diagnostics),
                },
            },
        });
        if let Some(reason) = autonomous_stop_reason {
            session["autonomous_stop_reason"] = serde_json::to_value(reason)?;
        }
        if replies_configured > 0 {
            session["simulated_user_inputs"] = serde_json::json!({"origin":"user_delegated_simulation",
                "configured":replies_configured,"applied":replies_applied});
        }
        let line = serde_json::to_vec(&session)?;
        // U7: `write_line` appends the terminating newline (see event path).
        if let Err(error) = sink.write_line(&line) {
            sink_failure = Some(error.to_string());
        }
    }
    // The cancellation request above precedes this separately bounded flush.
    let (jsonl, flush_result) = sink.finish()?;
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
    // U7: do NOT re-flush the returned writer here. `sink.finish()` above
    // already flushed the writer inside the bounded writer thread; a second
    // synchronous flush would escape that bound and could block on a wedged
    // consumer the drain already gave up on. The caller (main.rs) discards
    // the writer after `std::process::exit`, so no further flush is needed.
    Ok((result, jsonl))
}

/// A checkpoint exists only if the complete Runtime plane was captured and
/// the existing atomic store confirms its write. Receiver closure is no
/// substitute for either step, and cannot promote an older checkpoint.
async fn retain_checkpoint(
    plane: &RuntimeCheckpointPlane,
    store: &CheckpointStore,
    remaining: Duration,
) -> anyhow::Result<String> {
    tokio::time::timeout(remaining, async {
        let checkpoint = plane.capture().await?;
        let bytes = serde_json::to_vec(&checkpoint)?;
        let stored = store.write_atomic(&bytes).await?;
        anyhow::Ok(stored.artifact)
    })
    .await
    .map_err(|error| anyhow::anyhow!("headless checkpoint retention timed out: {error}"))?
}

/// Actor command receiver closure is liveness evidence, not a replacement
/// for terminal events or usage. Preserve its queued event tail first. The
/// bound also prevents retained background publishers from delaying exit.
fn drain_buffered_after_actor_stop<W: Write + Send + 'static>(
    events: &mut broadcast::Receiver<RuntimeEventEnvelope>,
    outcome: &mut Drain,
    sink: &mut BoundedJsonlSink<W>,
) -> anyhow::Result<()> {
    for _ in 0..ACTOR_STOP_DRAIN_LIMIT {
        match events.try_recv() {
            Ok(envelope) => {
                outcome.observe(&envelope.event);
                if emit_jsonl_event(&envelope) {
                    sink.write_line(&serde_json::to_vec(&envelope)?)?;
                }
            }
            Err(broadcast::error::TryRecvError::Lagged(skipped)) => {
                outcome.events_dropped = true;
                outcome.dropped_count += skipped;
                eprintln!("warning: Actor stopped with {skipped} dropped runtime events");
            }
            Err(broadcast::error::TryRecvError::Empty | broadcast::error::TryRecvError::Closed) => {
                return Ok(());
            }
        }
    }
    if !events.is_empty() {
        outcome.events_dropped = true;
        eprintln!("warning: Actor-stopped event drain reached its bounded limit");
    }
    Ok(())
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
    interrupted: bool,
    /// A failed turn has finished its usage settlement and actor
    /// cleanup. This lifecycle fact is separate from the diagnostic Failure
    /// and from ModelUsed, both of which may arrive before it.
    /// A failed turn has completed the Runtime cleanup barrier. Keep its
    /// typed class so a round-budget terminal remains the resumable exit-2
    /// path while other failures use the error exit.
    turn_failed: Option<RuntimeFailureClass>,
    commit_failed: bool,
    recovery_required: bool,
    task_completed: bool,
    task_active: bool,
    round_budget: bool,
    approval_denied: bool,
    other_failure: Option<String>,
    timed_out: bool,
    /// U7: a broadcast `Lagged` dropped events we never observed. The
    /// dropped span may have carried a denial, failure or settlement the
    /// tail `TurnCompleted` would otherwise mask. We never invent what we
    /// missed: this forces an explicit `incomplete` outcome.
    events_dropped: bool,
    dropped_count: u64,
    /// U7: the receiver closed with no terminal event observed. In normal
    /// production the `RuntimeHandle` owns the broadcast Sender, so a live
    /// run ends via a terminal event or timeout — never via `Closed`. A
    /// `Closed` with no completion proof is therefore a defensive interface
    /// boundary case (e.g. a caller handed in an already-closed receiver),
    /// and must not be read as success.
    closed_without_completion: bool,
    /// The existing Actor command receiver is gone. It says nothing about
    /// effect cleanup, checkpoint durability or Task completion.
    actor_stopped: bool,
}

impl Drain {
    fn settled_for_retention(&self) -> bool {
        (self.turn_completed || self.turn_failed.is_some())
            && !self.commit_failed
            && !self.recovery_required
            && !self.turn_cancelled
            && !self.interrupted
            && !self.timed_out
            && !self.events_dropped
            && !self.closed_without_completion
            && !self.actor_stopped
    }

    fn is_terminal(&self) -> bool {
        self.turn_completed
            || self.turn_cancelled
            || self.interrupted
            || self.commit_failed
            || self.recovery_required
            || self.turn_failed.is_some()
            || self.timed_out
            || self.actor_stopped
    }

    fn observe(&mut self, event: &RuntimeEvent) {
        match event {
            RuntimeEvent::TurnCompleted => self.turn_completed = true,
            RuntimeEvent::TurnCancelled { .. } => self.turn_cancelled = true,
            RuntimeEvent::TurnFailed { class, .. } => self.turn_failed = Some(*class),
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
        if self.interrupted {
            return HeadlessOutcome {
                exit: EXIT_ERROR,
                status: "cancelled",
                stop: "host_signal".into(),
                task_completed: self.task_completed,
                round_budget: self.round_budget,
                approval_denied: self.approval_denied,
            };
        }
        if self.round_budget
            && self.turn_failed == Some(RuntimeFailureClass::RoundBudget)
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
                approval_denied: self.approval_denied,
            };
        }
        if self.turn_failed.is_some()
            || self.turn_cancelled
            || self.commit_failed
            || self.recovery_required
        {
            return HeadlessOutcome {
                exit: EXIT_ERROR,
                status: "failed",
                stop: if self.recovery_required {
                    "recovery_required"
                } else if self.turn_cancelled {
                    "cancelled"
                } else if self.commit_failed {
                    "commit_failed"
                } else if self.turn_failed == Some(RuntimeFailureClass::ModelOutputLimit) {
                    "model_output_limit"
                } else if self
                    .turn_failed
                    .is_some_and(RuntimeFailureClass::is_provider_transport)
                {
                    "provider_transport"
                } else if self.turn_failed == Some(RuntimeFailureClass::InputBudget) {
                    "input_budget"
                } else {
                    "failure"
                }
                .into(),
                task_completed: self.task_completed,
                round_budget: false,
                approval_denied: self.approval_denied,
            };
        }
        if self.actor_stopped && !self.turn_completed {
            return HeadlessOutcome {
                exit: EXIT_ERROR,
                status: "failed",
                stop: "runtime_stopped".into(),
                task_completed: self.task_completed,
                round_budget: self.round_budget,
                approval_denied: self.approval_denied,
            };
        }
        if self.timed_out {
            return HeadlessOutcome {
                exit: EXIT_ERROR,
                status: "timeout",
                stop: "timeout".into(),
                task_completed: self.task_completed,
                round_budget: false,
                approval_denied: self.approval_denied,
            };
        }
        if self.other_failure.is_some() {
            return HeadlessOutcome {
                exit: EXIT_ERROR,
                status: "failed",
                stop: "failure".into(),
                task_completed: self.task_completed,
                round_budget: false,
                approval_denied: self.approval_denied,
            };
        }
        // U7: an observed event gap (Lagged) or a receiver that closed before
        // any terminal event proves we cannot vouch for the run. We never
        // synthesize a clean completion from a tail `TurnCompleted` that may
        // sit on top of a dropped denial/failure, and we never reinterpret the
        // gap as an approval denial. Surface it as an explicit, non-success
        // exit so callers stop equating "no failure seen" with "succeeded".
        if self.events_dropped || self.closed_without_completion {
            return HeadlessOutcome {
                exit: EXIT_INCOMPLETE,
                status: "incomplete",
                stop: if self.events_dropped {
                    "events_dropped"
                } else {
                    "stream_closed"
                }
                .into(),
                task_completed: self.task_completed,
                round_budget: self.round_budget,
                approval_denied: self.approval_denied,
            };
        }
        // A historical tool refusal remains evidence, but cannot mask a
        // later terminal failure, interruption, deadline or incomplete stream.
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
            approval_denied: self.approval_denied,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[test]
    fn historical_denial_does_not_mask_terminal_failure() {
        for (drain, stop) in [
            (
                Drain {
                    turn_failed: Some(RuntimeFailureClass::ProviderTransport),
                    ..Default::default()
                },
                "provider_transport",
            ),
            (
                Drain {
                    recovery_required: true,
                    ..Default::default()
                },
                "recovery_required",
            ),
            (
                Drain {
                    commit_failed: true,
                    ..Default::default()
                },
                "commit_failed",
            ),
            (
                Drain {
                    timed_out: true,
                    ..Default::default()
                },
                "timeout",
            ),
            (
                Drain {
                    events_dropped: true,
                    ..Default::default()
                },
                "events_dropped",
            ),
            (
                Drain {
                    interrupted: true,
                    ..Default::default()
                },
                "host_signal",
            ),
            (
                Drain {
                    round_budget: true,
                    turn_failed: Some(RuntimeFailureClass::RoundBudget),
                    ..Default::default()
                },
                "round_budget",
            ),
        ] {
            let outcome = Drain {
                approval_denied: true,
                ..drain
            }
            .finish();
            assert_eq!(outcome.stop, stop);
            assert!(
                outcome.approval_denied,
                "retain historical refusal evidence"
            );
            assert_ne!(outcome.exit, EXIT_OK);
            assert!(!outcome.task_completed);
        }
    }

    use agent_compose::{
        ComposeConfig, ContextPolicy, HostToolPolicyRegistry, MockModelTransport,
        build_context_engine, compose, maintenance_budget_from_env,
        try_maintenance_transport_from_env,
    };
    use agent_contracts::{
        AgentError, AgentResult, ModelCapabilities, ModelOutput, ModelRequest, ModelTransport,
        ModelUsage, ToolCall, ToolSurfaceDemand, ToolSurfaceRequirement,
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

    pub(super) async fn product_compose(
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
        // T5: the shared product composition baseline (same as the platform
        // host); this headless entry states only its own differences below.
        let mut config = ComposeConfig::product_baseline(
            workspace.clone(),
            context_engine,
            model,
            approval,
            base_tools,
        );
        config.journal = Some(journal);
        config.artifact_store = Some(Arc::new(workspace.clone()));
        config.output_broker = Some(Arc::new(WorkspaceOutputBroker::new(
            workspace.clone().into(),
        )));
        config.max_tool_rounds = max_tool_rounds;
        config.host_policies = Some(host_policies);
        config.effect_reservation_journal = Some(reservation);
        config.verification_recipes = Some(recipes.clone());
        // Difference from the platform host: the headless CLI runs the
        // product proof-refresh transaction whenever the workspace carries
        // a recipe table.
        config.project_proof_refresh = !recipes.is_empty();
        compose(config).await
    }

    fn session_end(jsonl: &str) -> serde_json::Value {
        jsonl
            .lines()
            .rev()
            .find_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|value| value.get("kind") == Some(&json!("session_end")))
            .expect("session_end JSONL row")
    }

    struct RefusalThenProgress {
        step: AtomicUsize,
    }

    #[test]
    fn checkpoint_retention_requires_settlement_even_after_a_denial() {
        assert!(
            !Drain {
                approval_denied: true,
                ..Default::default()
            }
            .settled_for_retention()
        );
        assert!(
            Drain {
                turn_failed: Some(RuntimeFailureClass::ProviderTransport),
                approval_denied: true,
                ..Default::default()
            }
            .settled_for_retention()
        );
        let unsafe_boundaries: [fn(&mut Drain); 9] = [
            |d| d.commit_failed = true,
            |d| d.recovery_required = true,
            |d| d.turn_cancelled = true,
            |d| d.interrupted = true,
            |d| d.timed_out = true,
            |d| d.events_dropped = true,
            |d| d.closed_without_completion = true,
            |d| d.actor_stopped = true,
            |d| {
                d.turn_completed = false;
                d.turn_failed = None;
            },
        ];
        for make_unsafe in unsafe_boundaries {
            let mut drain = Drain {
                turn_completed: true,
                approval_denied: true,
                ..Default::default()
            };
            assert!(drain.settled_for_retention());
            make_unsafe(&mut drain);
            assert!(!drain.settled_for_retention());
        }
    }

    #[async_trait::async_trait]
    impl ModelTransport for RefusalThenProgress {
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }

        async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
            let step = self.step.fetch_add(1, Ordering::SeqCst);
            let call = match step {
                0 | 4 => Some((
                    "fs.write",
                    json!({"path":"denied.txt","content":"must remain denied"}),
                )),
                1 => Some((
                    "fs.write",
                    json!({"path":"allowed.txt","content":"EXACT_ALLOWED_WORK\n"}),
                )),
                2 => Some((
                    "task.manage",
                    json!({"base_anchor_revision":0,"current_interpretation":"LATEST_PROGRESS_AFTER_REFUSAL","next_action":"Review preserved work without widening authority"}),
                )),
                5 => Some(("fs.read", json!({"path":"allowed.txt"}))),
                _ => None,
            };
            Ok(ModelOutput {
                content: if call.is_none() {
                    "Work retained for operator review.".into()
                } else {
                    String::new()
                },
                tool_calls: call
                    .into_iter()
                    .map(|(name, arguments)| ToolCall {
                        id: format!("refusal-{step}"),
                        name: name.into(),
                        arguments,
                    })
                    .collect(),
                usage: Default::default(),
                response_state: None,
            })
        }
    }

    #[tokio::test]
    async fn settled_refusal_retains_latest_task_and_restore_does_not_grant_or_replay() {
        let temp = tempfile::tempdir().unwrap();
        let grant = json!({"id":"only-allowed-file","risk":"WorkspaceWrite","target":{"workspace_path_prefix":"allowed.txt"},"constraint":{"max_content_bytes":1024},"expires_at_ms":u64::MAX}).to_string();
        let grants = vec![grant];
        let model = Arc::new(RefusalThenProgress {
            step: AtomicUsize::new(0),
        });
        let composed = product_compose(temp.path(), &grants, model.clone(), Some(8))
            .await
            .unwrap();
        let mut events = composed.subscribe();
        composed.instance.start().await.unwrap();
        let directory = temp.path().join("retained-checkpoints");
        let (outcome, bytes) = run_headless_retained(
            composed.handle().clone(), &mut events,
            HeadlessAction::Prompt {text:"Try the constrained write, preserve allowed work and progress, then stop for review".into(),work:true},
            Duration::from_secs(30),Vec::new(),composed.instance.checkpoint_plane(),CheckpointStore::new(directory.clone()),
        ).await.unwrap();
        composed.shutdown().await.unwrap();
        let text = String::from_utf8(bytes).unwrap();
        let end = session_end(&text);
        assert_eq!(outcome.exit, EXIT_APPROVAL_DENIED);
        assert!(outcome.approval_denied);
        assert_eq!(end["event_drain_complete"], true);
        assert_eq!(end["task_completed"], false);
        assert_eq!(
            end["checkpoint_saved"], true,
            "settled denial lost latest task: {end}"
        );
        assert!(!temp.path().join("denied.txt").exists());
        assert_eq!(
            std::fs::read_to_string(temp.path().join("allowed.txt")).unwrap(),
            "EXACT_ALLOWED_WORK\n"
        );
        let artifact = directory.join(end["checkpoint_artifact"].as_str().unwrap());
        let checkpoint = crate::session::load_runtime_checkpoint(&artifact).unwrap();
        assert_eq!(
            serde_json::to_value(checkpoint.current_task_id).unwrap(),
            end["task_id"]
        );
        assert!(
            serde_json::to_string(&checkpoint)
                .unwrap()
                .contains("LATEST_PROGRESS_AFTER_REFUSAL")
        );
        assert!(checkpoint.tasks.completed.is_empty());

        let resumed = product_compose(temp.path(), &grants, model.clone(), Some(8))
            .await
            .unwrap();
        let mut events = resumed.subscribe();
        resumed.instance.start().await.unwrap();
        resumed.instance.restore(checkpoint).await.unwrap();
        let (outcome, bytes) = run_headless_retained(
            resumed.handle().clone(),
            &mut events,
            HeadlessAction::Continue,
            Duration::from_secs(30),
            Vec::new(),
            resumed.instance.checkpoint_plane(),
            CheckpointStore::new(directory),
        )
        .await
        .unwrap();
        resumed.shutdown().await.unwrap();
        let text = String::from_utf8(bytes).unwrap();
        let after = session_end(&text);
        assert_eq!(outcome.exit, EXIT_APPROVAL_DENIED);
        assert_eq!(after["task_id"], end["task_id"]);
        assert_eq!(after["checkpoint_saved"], true);
        assert_eq!(after["task_completed"], false);
        let outputs: Vec<serde_json::Value> = text
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|row| row["event"]["type"] == "tool_finished")
            .map(|row| row["event"]["output"].clone())
            .collect();
        assert_eq!(
            outputs.len(),
            2,
            "restore must not replay earlier operations"
        );
        assert_eq!(outputs[0]["ok"], false);
        assert_eq!(outputs[0]["metadata"]["executed"], false);
        assert_eq!(outputs[1]["ok"], true);
        assert!(
            outputs[1]["model_content"]
                .as_str()
                .unwrap()
                .contains("EXACT_ALLOWED_WORK")
        );
        assert!(!temp.path().join("denied.txt").exists());
        assert_eq!(model.step.load(Ordering::SeqCst), 7);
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

    #[derive(Debug)]
    struct TerminalFailureModel {
        retryable: bool,
    }

    #[async_trait::async_trait]
    impl ModelTransport for TerminalFailureModel {
        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }

        async fn complete(&self, _request: ModelRequest) -> AgentResult<ModelOutput> {
            let cause = if self.retryable {
                AgentError::Transport {
                    message: "headless retryable terminal regression".into(),
                    retryable: true,
                }
            } else {
                AgentError::ModelOutputLimit {
                    reason: "headless terminal regression".into(),
                }
            };
            Err(AgentError::failed_with_usage(
                ModelUsage {
                    input_tokens: Some(12),
                    output_tokens: Some(16),
                    attempts: 1,
                    ..ModelUsage::default()
                },
                cause,
            ))
        }
    }

    #[tokio::test]
    async fn headless_stops_on_a_failed_turn_after_usage_and_terminal_events() {
        for (retryable, expected_stop) in
            [(false, "model_output_limit"), (true, "provider_transport")]
        {
            let temp = tempfile::tempdir().unwrap();
            let composed = product_compose(
                temp.path(),
                &[],
                Arc::new(TerminalFailureModel { retryable }),
                Some(4),
            )
            .await
            .unwrap();
            let mut events = composed.subscribe();
            composed.instance.start().await.unwrap();
            let started = Instant::now();
            let (outcome, jsonl) = run_headless(
                composed.handle().clone(),
                &mut events,
                HeadlessAction::Prompt {
                    text: "trigger one terminal model failure".into(),
                    work: false,
                },
                Duration::from_secs(5),
                Vec::new(),
            )
            .await
            .unwrap();
            let elapsed = started.elapsed();
            composed.shutdown().await.unwrap();

            assert!(elapsed < Duration::from_secs(4), "{elapsed:?}: {outcome:?}");
            assert_eq!(outcome.exit, EXIT_ERROR, "{outcome:?}");
            assert_eq!(outcome.status, "failed", "{outcome:?}");
            assert_eq!(outcome.stop, expected_stop, "{outcome:?}");
            let text = String::from_utf8(jsonl).unwrap();
            assert!(text.contains("\"type\":\"model_used\""), "{text}");
            assert!(text.contains("\"type\":\"turn_failed\""), "{text}");
            let end = session_end(&text);
            assert_eq!(end["status"], "failed");
            assert_eq!(end["stop"], expected_stop);
        }
    }

    #[tokio::test]
    async fn required_process_schema_never_grants_execution() {
        struct ProcessModel;
        #[async_trait::async_trait]
        impl ModelTransport for ProcessModel {
            fn capabilities(&self) -> ModelCapabilities {
                ModelCapabilities::default()
            }
            async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
                if request.tools.is_empty() {
                    return Ok(ModelOutput {
                        content: "process was not authorized".into(),
                        tool_calls: Vec::new(),
                        usage: Default::default(),
                        response_state: None,
                    });
                }
                assert!(request.tools.iter().any(|tool| tool.name == "process.run"));
                Ok(ModelOutput {
                    content: String::new(),
                    tool_calls: vec![ToolCall {
                        id: "ungranted-process".into(),
                        name: "process.run".into(),
                        arguments: json!({"argv": ["python3", "-c", "print('must not execute')"]}),
                    }],
                    usage: Default::default(),
                    response_state: None,
                })
            }
        }
        let root = tempfile::tempdir().unwrap();
        let composed = product_compose(root.path(), &[], Arc::new(ProcessModel), Some(3))
            .await
            .unwrap();
        let mut events = composed.subscribe();
        composed.instance.start().await.unwrap();
        composed
            .handle()
            .set_focus("verify without any process grant".into())
            .await
            .unwrap();
        attach_required_task_tools(composed.handle(), &["process.run".into()])
            .await
            .unwrap();
        let (outcome, jsonl) = run_headless(
            composed.handle().clone(),
            &mut events,
            HeadlessAction::Prompt {
                text: "run verification".into(),
                work: false,
            },
            Duration::from_secs(10),
            Vec::new(),
        )
        .await
        .unwrap();
        assert_eq!(outcome.exit, EXIT_APPROVAL_DENIED);
        assert!(
            String::from_utf8(jsonl)
                .unwrap()
                .contains("approval_denied")
        );
        composed.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn headless_stops_on_an_unavailable_required_surface() {
        let temp = tempfile::tempdir().unwrap();
        let composed = product_compose(temp.path(), &[], Arc::new(MockModelTransport), Some(4))
            .await
            .unwrap();
        let mut events = composed.subscribe();
        composed.instance.start().await.unwrap();
        composed
            .handle()
            .set_focus("exercise an unavailable required tool".into())
            .await
            .unwrap();
        let task_id = composed.handle().list_tasks().await.unwrap()[0].id;
        composed
            .handle()
            .replace_task_tool_requirements(
                task_id,
                0,
                vec![ToolSurfaceRequirement {
                    tool_name: "missing.tool".into(),
                    demand: ToolSurfaceDemand::MustSurface,
                    reason: "headless terminal regression".into(),
                }],
            )
            .await
            .unwrap();

        let started = Instant::now();
        let (outcome, jsonl) = run_headless(
            composed.handle().clone(),
            &mut events,
            HeadlessAction::Prompt {
                text: "start the constrained round".into(),
                work: false,
            },
            Duration::from_secs(5),
            Vec::new(),
        )
        .await
        .unwrap();
        let elapsed = started.elapsed();
        composed.shutdown().await.unwrap();

        assert!(elapsed < Duration::from_secs(4), "{elapsed:?}: {outcome:?}");
        assert_eq!(outcome.exit, EXIT_ERROR, "{outcome:?}");
        assert_eq!(outcome.status, "failed", "{outcome:?}");
        assert_eq!(outcome.stop, "failure", "{outcome:?}");
        let text = String::from_utf8(jsonl).unwrap();
        assert!(text.contains("the active task requires a tool that is unavailable"));
        assert!(text.contains("\"type\":\"turn_failed\""), "{text}");
        assert_eq!(session_end(&text)["status"], "failed");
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
                        response_state: None,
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
                        response_state: None,
                    });
                }
                Ok(ModelOutput {
                    content: "[scripted] fix delivered".into(),
                    tool_calls: Vec::new(),
                    usage: Default::default(),
                    response_state: None,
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
                        response_state: None,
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
                    response_state: None,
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
                    response_state: None,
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
        let task_id = composed
            .instance
            .checkpoint()
            .await
            .unwrap()
            .current_task_id
            .unwrap();
        let first_session: serde_json::Value = serde_json::from_slice(
            jsonl
                .split(|byte| *byte == b'\n')
                .rfind(|line| !line.is_empty())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            first_session["task_id"],
            serde_json::to_value(task_id).unwrap()
        );
        assert_eq!(first_session["task_id_observed"], true);

        // /continue: the second segment writes the other file.
        let (outcome, jsonl) = run_headless(
            composed.handle().clone(),
            &mut events,
            HeadlessAction::Continue,
            Duration::from_secs(30),
            jsonl,
        )
        .await
        .unwrap();
        let final_session: serde_json::Value = serde_json::from_slice(
            jsonl
                .split(|byte| *byte == b'\n')
                .rfind(|line| !line.is_empty())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            final_session["task_id_at_start"],
            serde_json::to_value(task_id).unwrap()
        );
        assert_eq!(
            final_session["task_id"],
            serde_json::to_value(task_id).unwrap()
        );
        assert_eq!(final_session["task_completed"], false);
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
                response_state: None,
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
                    response_state: None,
                });
            }
            Ok(ModelOutput {
                content: "[scripted] listed".into(),
                tool_calls: Vec::new(),
                usage: Default::default(),
                response_state: None,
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

    // ===== U7: completeness, not "no failure seen" =====

    /// Build a synthetic `RuntimeEventEnvelope` for a test stream.
    fn envelope(
        run_id: agent_contracts::RunId,
        seq: u64,
        event: RuntimeEvent,
    ) -> RuntimeEventEnvelope {
        RuntimeEventEnvelope {
            run_id,
            seq,
            timestamp_ms: 0,
            event,
        }
    }

    /// The consumer lagged and dropped a span that contains an approval
    /// denial, but the received tail is only `TurnCompleted`. Without gap
    /// detection the old drain would report this as a clean success; it must
    /// instead report an explicit `incomplete` outcome (never success, and
    /// never silently reinterpreted as the denial it could not observe).
    #[tokio::test]
    async fn headless_dropped_denial_followed_by_turn_completed_is_not_complete_success() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let composed = product_compose(root, &[], Arc::new(MockModelTransport), Some(4))
            .await
            .unwrap();
        composed.instance.start().await.unwrap();
        let run_id = composed.handle().run_id();

        // A synthetic stream the drain actually reads: capacity 1 so the
        // first send (the denial) is evicted before the receiver ever reads
        // it, producing a `Lagged` on the first recv.
        let (tx, mut rx) = broadcast::channel::<RuntimeEventEnvelope>(1);
        let dropped_denial = envelope(
            run_id,
            1,
            RuntimeEvent::ToolFinished {
                output: ToolOutput {
                    call_id: "x".into(),
                    tool_name: "fs.write".into(),
                    ok: false,
                    summary: "denied by approval policy".into(),
                    model_content: "denied by approval policy".into(),
                    artifact_ref: None,
                    metadata: json!({ "failure_class": "approval_denied" }),
                },
                facts: None,
            },
        );
        let turn_completed = envelope(run_id, 2, RuntimeEvent::TurnCompleted);
        let _ = tx.send(dropped_denial);
        let _ = tx.send(turn_completed);
        drop(tx);

        let (outcome, _jsonl) = run_headless(
            composed.handle().clone(),
            &mut rx,
            HeadlessAction::Prompt {
                text: "demo".into(),
                work: false,
            },
            Duration::from_secs(30),
            Vec::new(),
        )
        .await
        .unwrap();
        composed.shutdown().await.unwrap();

        assert_eq!(outcome.exit, EXIT_INCOMPLETE, "{outcome:?}");
        assert_eq!(outcome.status, "incomplete", "{outcome:?}");
        assert_eq!(outcome.stop, "events_dropped", "{outcome:?}");
        // The gap is not silently reinterpreted as the denial it dropped.
        assert!(
            !outcome.approval_denied,
            "a dropped denial is not proof of denial: {outcome:?}"
        );
    }

    /// Defensive interface boundary: a receiver that is already closed, with
    /// no terminal event ever observed. In normal production the
    /// `RuntimeHandle` owns the broadcast Sender, so a live run ends via a
    /// terminal event or timeout — never via `Closed`. A `Closed` with no
    /// completion proof must therefore NOT be read as success.
    #[tokio::test]
    async fn headless_closed_receiver_without_terminal_event_is_not_success() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let composed = product_compose(root, &[], Arc::new(MockModelTransport), Some(4))
            .await
            .unwrap();
        composed.instance.start().await.unwrap();

        // Hand in an already-closed receiver (defensive boundary case).
        let (tx, mut rx) = broadcast::channel::<RuntimeEventEnvelope>(8);
        drop(tx);

        let (outcome, _jsonl) = run_headless(
            composed.handle().clone(),
            &mut rx,
            HeadlessAction::Prompt {
                text: "demo".into(),
                work: false,
            },
            Duration::from_secs(30),
            Vec::new(),
        )
        .await
        .unwrap();
        composed.shutdown().await.unwrap();

        assert_eq!(outcome.exit, EXIT_INCOMPLETE, "{outcome:?}");
        assert_eq!(outcome.status, "incomplete", "{outcome:?}");
        assert_eq!(outcome.stop, "stream_closed", "{outcome:?}");
    }

    /// U7: every JSONL event carries exactly one line terminator. The old
    /// code appended a newline at the call site AND `write_line` appended
    /// another, so each record was `...}\n\n` (a blank line between rows).
    #[tokio::test]
    async fn headless_jsonl_emits_each_event_with_a_single_newline() {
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

        let text = String::from_utf8(jsonl).unwrap();
        assert!(
            !text.contains("\n\n"),
            "JSONL must not contain a doubled newline between records: {text}"
        );
        assert!(
            text.ends_with('\n'),
            "JSONL must end with exactly one terminator: {text:?}"
        );
        for line in text.lines() {
            assert!(!line.is_empty(), "blank line in JSONL output: {text}");
            serde_json::from_str::<serde_json::Value>(line).expect("each JSONL line must parse");
        }
    }

    /// `BoundedJsonlSink::write_line` is the single owner of the terminator:
    /// it appends exactly one `\n`. The callers must never append another.
    #[test]
    fn bounded_jsonl_sink_appends_exactly_one_newline() {
        let mut sink = BoundedJsonlSink::spawn(std::io::Cursor::new(Vec::new()));
        sink.write_line(b"{\"a\":1}").unwrap();
        sink.write_line(b"{\"b\":2}").unwrap();
        let (writer, result) = sink.finish().unwrap();
        assert!(result.is_ok());
        let bytes = writer.into_inner();
        assert_eq!(
            bytes, b"{\"a\":1}\n{\"b\":2}\n",
            "each record gets exactly one terminator"
        );
    }

    #[tokio::test]
    async fn headless_timeout_records_actual_cancellation_before_session_end() {
        struct WaitingModel(Arc<std::sync::atomic::AtomicBool>);
        #[async_trait::async_trait]
        impl ModelTransport for WaitingModel {
            fn capabilities(&self) -> ModelCapabilities {
                ModelCapabilities::default()
            }
            async fn complete(&self, request: ModelRequest) -> AgentResult<ModelOutput> {
                request.cancel.cancelled().await;
                self.0.store(true, Ordering::SeqCst);
                Err(AgentError::Cancelled)
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let composed = product_compose(
            temp.path(),
            &[],
            Arc::new(WaitingModel(cancelled.clone())),
            Some(4),
        )
        .await
        .unwrap();
        let mut events = composed.subscribe();
        composed.instance.start().await.unwrap();
        composed
            .handle()
            .set_focus("keep the timed-out task open".into())
            .await
            .unwrap();
        let task = composed
            .handle()
            .status_snapshot()
            .await
            .unwrap()
            .focus_task_id;
        let (outcome, bytes) = tokio::time::timeout(
            Duration::from_secs(20),
            run_headless(
                composed.handle().clone(),
                &mut events,
                HeadlessAction::Prompt {
                    text: "wait in the local model".into(),
                    work: false,
                },
                Duration::from_secs(5),
                Vec::new(),
            ),
        )
        .await
        .expect("headless timeout must also bound its control requests")
        .unwrap();
        let end = session_end(&String::from_utf8(bytes).unwrap());
        composed.shutdown().await.unwrap();
        assert_eq!(outcome.stop, "timeout");
        // Cancelled acknowledges generation fencing and the journal barrier;
        // it does not assert that an arbitrary model future has been joined.
        tokio::time::timeout(Duration::from_secs(1), async {
            while !cancelled.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the local model must observe its cancellation token");
        assert_eq!(end["task_id"], serde_json::to_value(task).unwrap());
        assert_eq!(end["task_completed"], false);
        assert_eq!(end["checkpoint_saved"], false);
        assert_eq!(end["cancellation_requested"], true);
        assert_eq!(end["cancellation_ack"]["status"], "cancelled");
        assert!(end["cancellation_error"].is_null());
    }

    #[tokio::test]
    async fn stalled_control_reply_is_unknown_not_a_cancellation_acknowledgement() {
        let error = bounded_control::<agent_contracts::TurnCancelAck>(
            "cancel_turn",
            Duration::from_millis(25),
            std::future::pending(),
        )
        .await
        .unwrap_err();
        assert_eq!(error, "timeout");
        let failure = bounded_control::<agent_contracts::TurnCancelAck>(
            "cancel_turn",
            Duration::from_secs(1),
            async {
                Err(AgentError::RecoveryRequired(
                    "rollback not confirmed".into(),
                ))
            },
        )
        .await
        .unwrap_err();
        assert_eq!(failure, "recovery_required");
    }

    #[tokio::test]
    async fn rejected_admission_keeps_a_typed_incomplete_receipt() {
        let temp = tempfile::tempdir().unwrap();
        let composed = product_compose(temp.path(), &[], Arc::new(MockModelTransport), Some(4))
            .await
            .unwrap();
        let mut events = composed.subscribe();
        composed.instance.start().await.unwrap();
        let (outcome, bytes) = run_headless(
            composed.handle().clone(),
            &mut events,
            HeadlessAction::Continue,
            Duration::from_secs(5),
            Vec::new(),
        )
        .await
        .unwrap();
        let end = session_end(&String::from_utf8(bytes).unwrap());
        composed.shutdown().await.unwrap();
        assert_eq!(outcome.exit, EXIT_ERROR);
        assert_eq!(outcome.stop, "turn_admission_runtime_error");
        assert_eq!(end["event_drain_complete"], false);
        assert_eq!(end["task_completed"], false);
        assert_eq!(end["task_id_observed"], true);
        assert!(end["task_id"].is_null());
        assert_eq!(end["cancellation_ack"]["status"], "no_active_turn");
        assert_eq!(end["checkpoint_saved"], false);
    }

    /// The real Actor panics in its synchronous preparation lane while
    /// RuntimeHandle still owns the event broadcaster. A stream-only drain
    /// therefore never sees Closed. Gate the first real model operation until
    /// headless has entered its event loop, avoiding an admission-only test.
    async fn actor_panic_exits_headless_without_spending_wall_budget(
        unknown_usage: bool,
        retained: bool,
    ) {
        struct PanicAfterModel {
            armed: std::sync::atomic::AtomicBool,
            release: tokio::sync::Notify,
            panicking: tokio::sync::Notify,
            calls: AtomicUsize,
            unknown_usage: bool,
        }
        #[async_trait::async_trait]
        impl ModelTransport for PanicAfterModel {
            fn capabilities(&self) -> ModelCapabilities {
                if self.armed.load(Ordering::SeqCst) {
                    self.panicking.notify_one();
                    panic!("controlled synchronous model-capability projection panic on Actor");
                }
                ModelCapabilities::default()
            }
            async fn complete(&self, _: ModelRequest) -> AgentResult<ModelOutput> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                self.release.notified().await;
                self.armed.store(true, Ordering::SeqCst);
                Ok(ModelOutput {
                    content: String::new(),
                    tool_calls: vec![ToolCall {
                        id: "read-before-panic".into(),
                        name: "fs.list".into(),
                        arguments: json!({"path":"."}),
                    }],
                    usage: ModelUsage {
                        input_tokens: (!self.unknown_usage).then_some(17),
                        output_tokens: (!self.unknown_usage).then_some(5),
                        attempts: 1,
                        ..Default::default()
                    },
                    response_state: None,
                })
            }
        }
        struct ObservingWriter {
            bytes: Vec<u8>,
            ready: Arc<tokio::sync::Notify>,
        }
        impl Write for ObservingWriter {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.bytes.extend_from_slice(bytes);
                if bytes
                    .windows(b"\"type\":\"model_started\"".len())
                    .any(|part| part == b"\"type\":\"model_started\"")
                {
                    self.ready.notify_one();
                }
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let root = tempfile::tempdir().unwrap();
        let model = Arc::new(PanicAfterModel {
            armed: std::sync::atomic::AtomicBool::new(false),
            release: tokio::sync::Notify::new(),
            panicking: tokio::sync::Notify::new(),
            calls: AtomicUsize::new(0),
            unknown_usage,
        });
        let composed = product_compose(root.path(), &[], model.clone(), Some(4))
            .await
            .unwrap();
        let mut events = composed.subscribe();
        composed.instance.start().await.unwrap();
        composed
            .handle()
            .set_focus("retain actor failure as failure".into())
            .await
            .unwrap();
        let task_id = composed
            .handle()
            .status_snapshot()
            .await
            .unwrap()
            .focus_task_id;
        let keep_sender = composed.handle().clone();
        let headless_handle = keep_sender.clone();
        let ready = Arc::new(tokio::sync::Notify::new());
        let writer = ObservingWriter {
            bytes: Vec::new(),
            ready: ready.clone(),
        };
        let plane = composed.instance.checkpoint_plane();
        let checkpoint_dir = root.path().join("retained-checkpoints");
        let store = CheckpointStore::new(checkpoint_dir.clone());
        let mut run = tokio::spawn(async move {
            let action = HeadlessAction::Prompt {
                text: "inspect then finish".into(),
                work: false,
            };
            if retained {
                run_headless_retained(
                    headless_handle,
                    &mut events,
                    action,
                    Duration::from_secs(300),
                    writer,
                    plane,
                    store,
                )
                .await
            } else {
                run_headless(
                    headless_handle,
                    &mut events,
                    action,
                    Duration::from_secs(300),
                    writer,
                )
                .await
            }
        });
        tokio::time::timeout(Duration::from_secs(10), ready.notified())
            .await
            .expect("headless must enter its real event drain");
        model.release.notify_one();
        tokio::time::timeout(Duration::from_secs(5), model.panicking.notified())
            .await
            .expect("Actor must reach the gated synchronous panic");
        let result = tokio::time::timeout(Duration::from_secs(2), &mut run).await;
        if result.is_err() {
            run.abort();
            let _ = run.await;
            let _ = composed.shutdown().await;
            panic!(
                "headless still waits on wall budget after real Actor panic while event Sender survives"
            );
        }
        let (outcome, writer) = result.unwrap().unwrap().unwrap();
        let text = String::from_utf8(writer.bytes).unwrap();
        let end = session_end(&text);
        assert_eq!(outcome.exit, EXIT_ERROR);
        assert_eq!(outcome.stop, "runtime_stopped");
        assert_eq!(outcome.status, "failed");
        assert_eq!(
            end["task_id_at_start"],
            serde_json::to_value(task_id).unwrap()
        );
        assert_eq!(end["task_completed"], false);
        assert_eq!(end["task_state"], "unknown");
        assert_eq!(end["task_id_observed"], false);
        assert_eq!(end["task_snapshot_error"], "runtime_error");
        assert_eq!(end["checkpoint_saved"], false);
        assert!(
            !checkpoint_dir.exists() || std::fs::read_dir(checkpoint_dir).unwrap().next().is_none()
        );
        assert_eq!(end["runtime_actor_closed"], true);
        assert_eq!(end["event_drain_complete"], false);
        assert!(end["cancellation_ack"].is_null());
        assert_eq!(end["cancellation_error"], "runtime_error");
        let rows: Vec<serde_json::Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        if retained {
            assert!(
                rows.iter()
                    .any(|row| row["event"]["type"] == "checkpoint_durable"),
                "the earlier admission checkpoint is real but cannot stand in for a final capture"
            );
        }
        let used: Vec<_> = rows
            .iter()
            .filter(|row| row["event"]["type"] == "model_used")
            .collect();
        assert_eq!(
            used.len(),
            1,
            "already published usage survives actor failure exactly once"
        );
        if unknown_usage {
            assert_eq!(used[0]["event"]["usage_identity"], "unknown");
            assert!(used[0]["event"]["usage"]["input_tokens"].is_null());
            assert!(used[0]["event"]["usage"]["output_tokens"].is_null());
        } else {
            assert_eq!(used[0]["event"]["usage"]["input_tokens"], 17);
            assert_eq!(used[0]["event"]["usage"]["output_tokens"], 5);
        }
        assert_eq!(model.calls.load(Ordering::SeqCst), 1);
        assert!(keep_sender.status_snapshot().await.is_err());
        assert!(
            composed
                .shutdown()
                .await
                .unwrap_err()
                .to_string()
                .contains("actor task panicked")
        );
    }

    #[tokio::test]
    async fn headless_observes_real_actor_panic_even_while_event_sender_is_retained() {
        actor_panic_exits_headless_without_spending_wall_budget(false, false).await;
    }

    #[tokio::test]
    async fn headless_actor_panic_keeps_published_unknown_usage_without_claiming_cleanup() {
        actor_panic_exits_headless_without_spending_wall_budget(true, false).await;
    }

    async fn queued_real_terminal_precedes_actor_stop(failed: bool) {
        struct TerminalModel(bool);
        #[async_trait::async_trait]
        impl ModelTransport for TerminalModel {
            fn capabilities(&self) -> ModelCapabilities {
                ModelCapabilities::default()
            }
            async fn complete(&self, _: ModelRequest) -> AgentResult<ModelOutput> {
                let usage = ModelUsage {
                    input_tokens: Some(23),
                    output_tokens: Some(7),
                    attempts: 1,
                    ..Default::default()
                };
                if self.0 {
                    Err(AgentError::failed_with_usage(
                        usage,
                        AgentError::Transport {
                            retryable: false,
                            message: "controlled transport terminal".into(),
                        },
                    ))
                } else {
                    Ok(ModelOutput {
                        content: "Ready for operator review.".into(),
                        tool_calls: vec![],
                        usage,
                        response_state: None,
                    })
                }
            }
        }
        let root = tempfile::tempdir().unwrap();
        let composed = product_compose(root.path(), &[], Arc::new(TerminalModel(failed)), Some(4))
            .await
            .unwrap();
        // One real subscription synchronizes completion, while the unread
        // subscription recreates the actual queued-terminal / close race.
        let mut barrier = composed.subscribe();
        let mut events = composed.subscribe();
        composed.instance.start().await.unwrap();
        composed
            .handle()
            .user_message("finish this segment".into())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if matches!(
                    barrier.recv().await.unwrap().event,
                    RuntimeEvent::TurnCompleted | RuntimeEvent::TurnFailed { .. }
                ) {
                    break;
                }
            }
        })
        .await
        .unwrap();
        composed.handle().stop().await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), composed.handle().actor_closed())
            .await
            .unwrap();
        let mut drain = Drain {
            actor_stopped: true,
            ..Default::default()
        };
        let mut sink = BoundedJsonlSink::spawn(Vec::new());
        drain_buffered_after_actor_stop(&mut events, &mut drain, &mut sink).unwrap();
        let outcome = drain.finish();
        let (bytes, flushed) = sink.finish().unwrap();
        flushed.unwrap();
        assert_eq!(outcome.exit, if failed { EXIT_ERROR } else { EXIT_OK });
        assert_eq!(
            outcome.stop,
            if failed {
                "provider_transport"
            } else {
                "turn_completed"
            }
        );
        assert!(
            !outcome.task_completed,
            "ordinary final never completes the durable task"
        );
        let text = String::from_utf8(bytes).unwrap();
        let used: Vec<serde_json::Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .filter(|row: &serde_json::Value| row["event"]["type"] == "model_used")
            .collect();
        assert_eq!(used.len(), 1);
        assert_eq!(used[0]["event"]["usage"]["input_tokens"], 23);
        assert_eq!(used[0]["event"]["usage"]["output_tokens"], 7);
        // The explicit Stop above already closed the receiver; shutdown still
        // owns module cleanup and joining, and cannot infer another Stop ACK.
        let error = composed.shutdown().await.unwrap_err();
        assert!(!error.to_string().contains("actor task panicked"));
    }

    #[tokio::test]
    async fn headless_preserves_real_queued_turn_completed_when_actor_stops_normally() {
        queued_real_terminal_precedes_actor_stop(false).await;
    }

    #[tokio::test]
    async fn headless_preserves_real_queued_failure_and_usage_when_actor_stops_normally() {
        queued_real_terminal_precedes_actor_stop(true).await;
    }

    #[tokio::test]
    async fn headless_retained_actor_panic_does_not_report_the_admission_checkpoint_as_final() {
        actor_panic_exits_headless_without_spending_wall_budget(false, true).await;
    }

    #[tokio::test]
    async fn headless_retention_cannot_save_a_checkpoint_from_a_closed_real_actor() {
        let root = tempfile::tempdir().unwrap();
        let composed = product_compose(root.path(), &[], Arc::new(MockModelTransport), Some(4))
            .await
            .unwrap();
        composed.instance.start().await.unwrap();
        composed
            .handle()
            .set_focus("do not manufacture a final checkpoint".into())
            .await
            .unwrap();
        let plane = composed.instance.checkpoint_plane();
        composed.handle().stop().await.unwrap();
        composed.handle().actor_closed().await;
        let directory = root.path().join("retention-must-stay-empty");
        let store = CheckpointStore::new(directory.clone());
        let failure = retain_checkpoint(&plane, &store, Duration::from_secs(1))
            .await
            .unwrap_err();
        assert!(
            failure.to_string().contains("runtime actor stopped"),
            "{failure}"
        );
        assert!(!directory.exists() || std::fs::read_dir(directory).unwrap().next().is_none());
        let _ = composed.shutdown().await;
    }

    #[tokio::test]
    async fn headless_actor_stop_with_lagged_tail_cannot_promote_turn_completed_to_success() {
        let (sender, mut events) = broadcast::channel(1);
        let run_id = agent_contracts::RunId::new();
        sender
            .send(envelope(run_id, 1, RuntimeEvent::RecoveryRequired))
            .unwrap();
        sender
            .send(envelope(run_id, 2, RuntimeEvent::TurnCompleted))
            .unwrap();
        let mut outcome = Drain {
            actor_stopped: true,
            ..Default::default()
        };
        let mut sink = BoundedJsonlSink::spawn(Vec::new());
        drain_buffered_after_actor_stop(&mut events, &mut outcome, &mut sink).unwrap();
        assert_eq!(outcome.dropped_count, 1);
        let result = outcome.finish();
        assert_eq!(result.exit, EXIT_INCOMPLETE);
        assert_eq!(result.stop, "events_dropped");
        assert!(!result.task_completed);
        sink.finish().unwrap().1.unwrap();
    }
}
