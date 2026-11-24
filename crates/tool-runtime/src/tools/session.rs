//! `process.session` — long-running process sessions (start/poll/stop).
//!
//! The session protocol: `start` launches an argv process and
//! returns a session id; `poll` reports its status and drains its output
//! (bounded tail + artifact, exactly like the one-shot tools); `stop`
//! kills the whole process tree and reaps the session. The child lives in
//! the shared session registry between calls, so a session survives the
//! individual tool calls that drive it.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;

use agent_contracts::{
    AgentError, AgentResult, CancellationToken, ContextItemId, RunId, ToolOutcome, ToolOutput,
    ToolRisk, ToolSemanticRole, ToolSpec,
};
#[cfg(not(windows))]
use agent_process::kill_process_tree;
use agent_workspace::{ArtifactDraft, Workspace};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncWriteExt, BufWriter},
    process::Command,
    sync::mpsc,
};

use super::Tool;
use super::process::{
    bounded_cwd_listing, executable_seal_intact, resolve_program,
    validate_execution_authority_binding,
};
use super::stream::{
    MAX_ARTIFACT_BYTES, StreamCapture, StreamChunk, spawn_stderr_reader, spawn_stdout_reader,
};

const MAX_ARGV: usize = 64;
const MAX_ARG_CHARS: usize = 16_384;
const MAX_ENV_KEYS: usize = 64;
const MAX_ENV_VALUE_CHARS: usize = 16_384;
const MAX_SESSIONS: usize = agent_contracts::MAX_PROCESS_SESSION_OBSERVATIONS;
const MAX_POLL_WAIT_MS: u64 = 120_000;

/// Bounded wait for a child's remaining buffered output after it exits:
/// process exit and pipe EOF are two different events, and a poll must not
/// report "exited" until the readers are at EOF so the model-facing tail
/// is complete. When the bound bites (a reader wedged or heavily delayed,
/// e.g. a grandchild holding the pipe open) the poll reports
/// `output_pending` instead — the output keeps accumulating in the
/// session's tail, so a later poll drains it. A1 (N08): this is ONE
/// absolute deadline for the whole post-exit sweep, not a fresh timeout
/// per received chunk — a continuously writing descendant cannot extend
/// it indefinitely.
const EXIT_DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

/// A1 (N08): hard bounds for ONE poll's initial non-blocking sweep. The
/// sweep must never run unbounded while `capture.record` awaits disk: the
/// chunk/byte caps and the batch deadline stop the loop and leave the rest
/// of the output in the channel for the next poll (`output_pending`).
const POLL_BATCH_DEADLINE: std::time::Duration = std::time::Duration::from_secs(2);
const POLL_MAX_CHUNKS: usize = 8192;
const POLL_MAX_BYTES: usize = 8 * 1024 * 1024;

/// A1 (N07): a process termination is a FACT, remembered once observed —
/// it can never be misread as "running" again. Unix signal kills have
/// `ExitStatus::code() == None`, which the old `Option<i32>` conflated
/// with running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProcessTermination {
    Exited {
        code: i32,
        success: bool,
    },
    /// Unix signal termination: `ExitStatus::code()` is None. Constructed
    /// on unix only (Windows exit codes are always present), hence the
    /// dead-code allowance on the windows build.
    #[cfg_attr(not(unix), allow(dead_code))]
    Signaled {
        signal: i32,
    },
}

impl ProcessTermination {
    fn from_status(status: &std::process::ExitStatus) -> Option<Self> {
        if let Some(code) = status.code() {
            return Some(Self::Exited {
                code,
                success: status.success(),
            });
        }
        #[cfg(unix)]
        if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(status) {
            return Some(Self::Signaled { signal });
        }
        None
    }

    /// The model-facing label: poll API success and process success are
    /// two different facts, and the model only sees `model_content`.
    fn label(&self) -> String {
        match self {
            Self::Exited { code, success } => format!(
                "{} (exit code {code})",
                if *success { "success" } else { "failure" }
            ),
            Self::Signaled { signal } => format!("terminated by signal {signal}"),
        }
    }
}

/// What one poll's drain observed: how much output was collected, the
/// process termination (if any) and whether output remains unread.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DrainOutcome {
    pub(crate) new_lines: usize,
    pub(crate) termination: Option<ProcessTermination>,
    pub(crate) output_pending: bool,
}

/// A running (or finished-but-unreaped) session: the live child plus the
/// drained-output state. The output reader tasks keep pushing lines into
/// the channel; `poll` drains them into the bounded tail and the artifact.
pub(crate) struct ProcessSession {
    child: tokio::process::Child,
    effect_context: agent_contracts::OperationEffectContext,
    #[cfg(unix)]
    host_death_watchdog: Option<agent_process::watchdog::HostDeathWatchdog>,
    #[cfg(target_os = "linux")]
    tree_settled: bool,
    /// A1 (N07): remembered once observed — a terminal state is a fact.
    termination: Option<ProcessTermination>,
    #[cfg(windows)]
    host_death_job: Option<agent_process::ProcessJob>,
    pub(crate) pid: u32,
    /// Immutable start provenance. Caller labels are intent, never proof.
    origin: Value,
    launch_context: agent_contracts::ExecutionLaunchContext,
    invocation: agent_contracts::NativeInvocation,
    observation: agent_contracts::ProcessSessionObservation,
    launch_identity: String,
    started_at: tokio::time::Instant,
    last_output_observed_at: Option<tokio::time::Instant>,
    consecutive_quiet_polls: u64,
    stop_output_pending: bool,
    rx: mpsc::Receiver<StreamChunk>,
    capture: StreamCapture,
    artifact_ref: String,
    /// 同一个 pinned draft 句柄贯穿整个 session；stop 时才封成 digest。
    artifact: Option<BufWriter<ArtifactDraft>>,
}

impl ProcessSession {
    /// Drain the available output and report the session state. The
    /// termination fact is remembered once observed (N07): a signal-killed
    /// child is `Signaled`, never "running".
    ///
    /// R05: pipe EOF is NOT process exit — a process can close its output and
    /// keep running — so "exited" is decided only by the child's actual state
    /// (`try_wait`), never by the channel disconnecting.
    ///
    /// A1 (N08): every phase of this drain is hard-bounded — the initial
    /// sweep by chunk/byte caps and a batch deadline, the post-exit sweep by
    /// ONE absolute deadline (never re-armed per chunk) — and checks
    /// `cancel` throughout. Whatever does not fit stays in the channel and
    /// is reported as `output_pending`; nothing is dropped.
    async fn drain(&mut self, cancel: &CancellationToken) -> AgentResult<DrainOutcome> {
        let mut new_lines = 0usize;
        let mut chunks = 0usize;
        let mut output_pending = false;
        let start_bytes = self.capture.total_bytes();
        let drained_bytes =
            |capture: &StreamCapture| capture.total_bytes().saturating_sub(start_bytes);
        let batch_deadline = tokio::time::Instant::now() + POLL_BATCH_DEADLINE;
        // Initial non-blocking sweep, hard-bounded (A1/N08): chunk count,
        // drained bytes and an absolute batch deadline all stop the loop;
        // `capture.record`'s await can let the producer feed more, but the
        // caps re-check after every chunk. Whatever is left stays in the
        // channel (`output_pending`).
        loop {
            if cancel.is_cancelled()
                || chunks >= POLL_MAX_CHUNKS
                || drained_bytes(&self.capture) >= POLL_MAX_BYTES
                || tokio::time::Instant::now() >= batch_deadline
            {
                output_pending = true;
                break;
            }
            match self.rx.try_recv() {
                Ok(chunk) => {
                    chunks = chunks.saturating_add(1);
                    if self
                        .capture
                        .record(
                            chunk,
                            self.artifact
                                .as_mut()
                                .expect("artifact lives until teardown"),
                        )
                        .await?
                    {
                        new_lines = new_lines.saturating_add(1);
                    }
                }
                Err(mpsc::error::TryRecvError::Empty) => break,
                // EOF on the session's pipes: the child may have exited or may
                // simply have closed its output. Never treat EOF as exit; the
                // child's actual state below decides.
                Err(mpsc::error::TryRecvError::Disconnected) => break,
            }
        }
        let mut observed_termination = self.termination;
        if observed_termination.is_none() {
            let status = observe_session_child(&mut self.child)
                .map_err(|error| AgentError::Io(format!("inspect session child: {error}")))?;
            observed_termination = status.as_ref().and_then(ProcessTermination::from_status);
        }
        if let Some(termination) = observed_termination {
            let deadline = tokio::time::Instant::now() + EXIT_DRAIN_TIMEOUT;
            #[cfg(windows)]
            if self.termination.is_none() {
                confirm_session_job(self.host_death_job.as_ref(), deadline).await?;
            }
            self.termination = Some(termination);
            #[cfg(unix)]
            drop(self.host_death_watchdog.take());
            // The child genuinely exited. Drain the remaining buffered
            // output under ONE absolute deadline (never re-armed per chunk)
            // so "exited" carries a complete model-facing tail; a wedged or
            // still-writing reader degrades to `output_pending` rather than
            // an incomplete tail.
            loop {
                if cancel.is_cancelled()
                    || chunks >= POLL_MAX_CHUNKS
                    || drained_bytes(&self.capture) >= POLL_MAX_BYTES
                {
                    output_pending = true;
                    break;
                }
                let now = tokio::time::Instant::now();
                if now >= deadline {
                    output_pending = true;
                    break;
                }
                match tokio::time::timeout(deadline - now, self.rx.recv()).await {
                    Ok(Some(chunk)) => {
                        chunks = chunks.saturating_add(1);
                        if self
                            .capture
                            .record(
                                chunk,
                                self.artifact
                                    .as_mut()
                                    .expect("artifact lives until teardown"),
                            )
                            .await?
                        {
                            new_lines = new_lines.saturating_add(1);
                        }
                    }
                    Ok(None) => break, // all readers at EOF: the tail is complete
                    Err(_) => {
                        // Bounded: never block a poll forever, but never
                        // claim a complete tail while output may remain.
                        output_pending = true;
                        break;
                    }
                }
            }
            return Ok(DrainOutcome {
                new_lines,
                termination: Some(termination),
                output_pending,
            });
        }
        Ok(DrainOutcome {
            new_lines,
            termination: None,
            output_pending,
        })
    }
}

/// One slot in the per-dispatcher session registry. `Pending` is a
/// capacity reservation while `start` is between spawn and commit; the
/// model can never observe it (a start returns the id only after the
/// slot became `Running`), but it closes the race where concurrent
/// starts exceed [`MAX_SESSIONS`]. Every exit path of `start` removes
/// its own reservation.
pub(crate) enum SessionSlot {
    Pending {
        task_id: Option<agent_contracts::TaskId>,
        launch_identity: String,
    },
    /// A1 (N08): the session state sits behind its OWN lock, so a poll's
    /// bounded drain (artifact I/O included) holds only this session's
    /// lock — the registry table stays free for concurrent stop/drain of
    /// other sessions.
    Running {
        task_id: Option<agent_contracts::TaskId>,
        launch_identity: String,
        live: Arc<tokio::sync::Mutex<ProcessSession>>,
    },
}

/// The per-dispatcher session registry, shared by every
/// `process.session` tool instance.
pub(crate) type SessionRegistry = Arc<tokio::sync::Mutex<HashMap<String, SessionSlot>>>;

fn observation_time_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

fn session_launch_identity(
    cwd: &std::path::Path,
    executable: &std::path::Path,
    args: &SessionArgs,
) -> String {
    use sha2::{Digest, Sha256};
    // Labels, wait policy and allow_parallel are not launch semantics.
    // Inherited environment changes must not be mistaken for equivalent work.
    // Only the digest remains in memory; environment values are never exposed.
    let mut inherited = if args.inherit_env {
        std::env::vars_os().collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    inherited.sort();
    let value = json!({"cwd":cwd,"executable":executable,"argv":&args.argv[1..],"env":args.env,
        "inherit_env":args.inherit_env,"env_remove":args.env_remove,"validation_check_id":args.validation_check_id});
    let mut hash = Sha256::new();
    hash.update(value.to_string());
    hash.update(format!("{inherited:?}"));
    format!("{:x}", hash.finalize())
}

fn session_outcome_key(launch_identity: &str, scope: &Value) -> agent_contracts::ContentDigest {
    // A predecessor reference associates evidence; it does not change the
    // operation's phase/target. Keep the complete declaration on the native
    // origin/facts, while an otherwise identical recheck retains outcome
    // equivalence. Removing only this optional field preserves v1 material
    // byte-for-byte for historical scopes that did not declare a recheck.
    let mut scope = scope.clone();
    if let Some(fields) = scope.as_object_mut() {
        fields.remove("recheck_of");
    }
    let material = agent_contracts::jcs_serialize(&json!({
        "schema": "session-outcome/v1", "launch_identity": launch_identity,
        "validation_scope": scope,
    }))
    .expect("native session scope serializes");
    agent_contracts::ContentDigest::sha256_bytes(material.as_bytes())
}

fn duplicate_session_output(call_id: &str, session_id: &str, condition: &str) -> ToolOutcome {
    ToolOutcome::Value(agent_contracts::tool_failure_output(
        call_id, "process.session", agent_contracts::ToolFailureClass::DuplicateNoProgress,
        "equivalent managed session already exists; no new process started",
        format!("Equivalent launch already has session {session_id} ({condition}). No new process was started. Poll the original session and inspect its side effects before another start. If concurrent equivalent work is intentional, explicitly set allow_parallel=true; Core must still authorize that call. A stopped or silent session is not rollback or successful completion."),
        json!({"executed":false,"action":"start","duplicate_session_refused":true,"existing_session_id":session_id,"condition":condition,"retry_condition":"inspect_existing_session_or_explicit_intended_parallelism"}),
    ).with_native_execution_facts(super::builtin_bound(false)))
}

/// Admission failed under the registry lock, before a slot or child exists.
/// Observations are task-scoped and nonblocking; they do not authorize cleanup.
fn capacity_refusal_output(
    call_id: &str,
    slots: &HashMap<String, SessionSlot>,
    task_id: Option<agent_contracts::TaskId>,
) -> ToolOutcome {
    let mut inventory = agent_contracts::ProcessSessionInventory::default();
    if let Some(owner) = task_id {
        for slot in slots.values() {
            match slot {
                SessionSlot::Pending { task_id: task, .. } if *task == Some(owner) => {
                    inventory.incomplete = true
                }
                SessionSlot::Running {
                    task_id: task,
                    live,
                    ..
                } if *task == Some(owner) => {
                    if let Ok(session) = live.try_lock() {
                        inventory.sessions.push(session.observation.clone());
                    } else {
                        inventory.incomplete = true;
                    }
                }
                _ => {}
            }
        }
    } else {
        inventory.incomplete = true;
    }
    inventory
        .sessions
        .sort_by(|a, b| a.session_id.cmp(&b.session_id));
    if inventory.sessions.len() > MAX_SESSIONS {
        inventory.sessions.truncate(MAX_SESSIONS);
        inventory.incomplete = true;
    }
    let summaries: Vec<_> = inventory
        .sessions
        .iter()
        .map(|row| {
            json!({
                "session_id":row.session_id,"status":row.status,"output_pending":row.output_pending,
                "observed_at_ms":row.observed_at_ms,
            })
        })
        .collect();
    let metadata = json!({
        "executed":false,"action":"start","capacity_refused":true,
        "capacity_limit":MAX_SESSIONS,"occupied_slots":slots.len(),
        "session_inventory":inventory,"observations_may_be_stale":true,
        "recovery_hint":"Inspect owned sessions and release a slot with an authorized stop when appropriate; repeating start cannot free capacity.",
    });
    let content = format!(
        "No new process was started: process.session retains at most {MAX_SESSIONS} session handles, including exited sessions until stop releases them. Use these task-owned observations to choose existing poll/stop calls. A prior exited observation is not descendant cleanup or permission to stop. An incomplete inventory is not empty. Retry start only after a slot is released.\nsession_capacity={}",
        json!({"sessions":summaries,"incomplete":metadata["session_inventory"]["incomplete"],"occupied_slots":slots.len()})
    );
    ToolOutcome::Value(agent_contracts::tool_failure_output(
        call_id,"process.session",agent_contracts::ToolFailureClass::InvalidRequest,
        format!("process.session session capacity reached ({MAX_SESSIONS} retained handles); no process started"),
        content,metadata,
    ).with_native_execution_facts(super::builtin_bound(false)))
}

pub(crate) fn session_inventory(
    registry: &SessionRegistry,
    task_id: agent_contracts::TaskId,
) -> agent_contracts::ProcessSessionInventory {
    let mut view = agent_contracts::ProcessSessionInventory::default();
    let Ok(slots) = registry.try_lock() else {
        view.incomplete = true;
        return view;
    };
    for slot in slots.values() {
        match slot {
            SessionSlot::Pending { task_id: owner, .. } if *owner == Some(task_id) => {
                view.incomplete = true
            }
            SessionSlot::Running {
                task_id: owner,
                live,
                ..
            } if *owner == Some(task_id) => {
                if let Ok(session) = live.try_lock() {
                    let mut observation = session.observation.clone();
                    observation.elapsed_ms = session
                        .started_at
                        .elapsed()
                        .as_millis()
                        .min(u128::from(u64::MAX))
                        as u64;
                    view.sessions.push(observation);
                } else {
                    view.incomplete = true;
                }
            }
            _ => {}
        }
    }
    view.sessions.sort_by_key(|row| {
        (
            row.status == agent_contracts::ProcessSessionStatus::Exited,
            std::cmp::Reverse(row.observed_at_ms),
            row.session_id.clone(),
        )
    });
    view
}

/// Owns a just-spawned child until a `start` settles: every post-spawn
/// exit (persistence, artifact or cancellation failure) funnels through
/// [`SpawnedChildGuard::abandon`], which kills the whole process tree
/// and reaps the direct child within a bounded wait. `keep` hands the
/// live child to the registry.
struct SpawnedChildGuard {
    child: Option<tokio::process::Child>,
    pid: u32,
    #[cfg(unix)]
    host_death_watchdog: Option<agent_process::watchdog::HostDeathWatchdog>,
    #[cfg(windows)]
    host_death_job: Option<agent_process::ProcessJob>,
}

impl SpawnedChildGuard {
    fn child_ref(&self) -> &tokio::process::Child {
        self.child
            .as_ref()
            .expect("a guarded child exists until keep or abandon")
    }

    /// Kill the whole tree and reap the direct child within a bounded
    /// wait, so a failed start cannot leave a child or descendant behind.
    async fn abandon(mut self) -> AgentResult<()> {
        #[cfg(unix)]
        drop(self.host_death_watchdog.take());
        #[cfg(windows)]
        if let Some(child) = self.child.as_mut() {
            reap_windows_session_tree(child, self.pid, self.host_death_job.as_ref()).await?;
        }
        #[cfg(not(windows))]
        {
            kill_session_fallback(self.pid);
            if let Some(child) = self.child.as_mut() {
                let _ = child.start_kill();
                reap_session_child(child, None).await?;
                #[cfg(target_os = "linux")]
                finalize_session_root(child)?;
            }
        }
        Ok(())
    }

    fn keep(mut self) -> tokio::process::Child {
        self.child
            .take()
            .expect("a guarded child exists until keep or abandon")
    }
}

pub struct ProcessSessionTool {
    workspace: Workspace,
    sessions: SessionRegistry,
    host_death_watchdog: bool,
}

impl ProcessSessionTool {
    pub fn new(workspace: Workspace, sessions: SessionRegistry) -> Self {
        Self {
            workspace,
            sessions,
            host_death_watchdog: false,
        }
    }

    pub fn with_host_death_watchdog(mut self, enabled: bool) -> Self {
        self.host_death_watchdog = enabled;
        self
    }
}

#[derive(Deserialize)]
struct SessionArgs {
    #[serde(default)]
    validation_check_id: Option<String>,
    #[serde(default)]
    validation_scope: Option<agent_contracts::ValidationScope>,
    action: String,
    #[serde(default)]
    argv: Vec<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    env: HashMap<String, String>,
    #[serde(default = "crate::child_env::inherit_environment")]
    inherit_env: bool,
    #[serde(default)]
    env_remove: Vec<String>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    wait_ms: u64,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    allow_parallel: bool,
}

#[async_trait]
impl Tool for ProcessSessionTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "process.session".into(),
            description: "Manage process tree by session_id. Linux: no setsid/setpgid.".into(),
            input_schema: json!({
                "type": "object",
                "required": ["action"],
                "description": format!("start: argv, omit session_id/wait_ms. poll/stop: start's session_id, never start_operation_id. Quiet running is not failure; exit0 is not coverage. {}", super::validation_report::REPORT_GUIDANCE),
                "properties": {
                    "action": {"type": "string", "enum": ["start", "poll", "stop"]},
                    "validation_check_id":{"type":["string","null"],"minLength":1,"maxLength":agent_contracts::MAX_VALIDATION_CHECK_ID_CHARS,"pattern":"^[A-Za-z0-9_-]+$","description":"start: actual check only, omit for setup/work; poll/stop inherit"},
                    "validation_scope":super::validation_report::scope_schema(),
                    "inherit_env": {"type":"boolean","description":"start only; true by default, false uses explicit env"},
                    "env_remove": {"type":"array","maxItems":64,"items":{"type":"string","minLength":1,"maxLength":128,"pattern":"^[A-Za-z_][A-Za-z0-9_]*$"},"description":"start only; remove inherited names; credentials stripped"},
                    "argv": {"type": "array", "minItems": 1, "maxItems": 64, "items": {"type": "string", "maxLength": MAX_ARG_CHARS}, "description": "start only: direct argv; use a script for multiline code"},
                    "cwd": {"type": ["string", "null"], "description": "start only: workspace-relative; null/omitted uses root"},
                    "label": {"type": ["string", "null"], "maxLength": 96, "description": "start: intent, not proof; omit secrets"},
                    "allow_parallel": {"type": "boolean", "description": "start only; default false; Core gates peers"},
                    "env": {"type": "object", "description": "start only: explicit overrides"},
                    "session_id": {"type": ["string", "null"], "description": "poll/stop exact id from start; omit/null on start"},
                    "wait_ms": {"type": "integer", "minimum": 0, "maximum": MAX_POLL_WAIT_MS, "description": "poll only: bounded wait for output/exit; omit for immediate observation"}
                }
            }),
            risk: ToolRisk::ProcessExecution,
            output_budget: None,
            roles: vec![ToolSemanticRole::EscapeHatch],
        }
    }

    async fn execute(
        &self,
        run_id: RunId,
        call_id: &str,
        arguments: Value,
        effect_context: Option<agent_contracts::OperationEffectContext>,
        cancel: CancellationToken,
    ) -> AgentResult<ToolOutcome> {
        let observation_started_ms = super::verify::observed_ms();
        let args: SessionArgs = serde_json::from_value(arguments.clone())
            .map_err(|e| AgentError::InvalidRequest(format!("process.session args: {e}")))?;
        if args.allow_parallel && args.action != "start" {
            return Err(AgentError::InvalidRequest(
                "allow_parallel is start-only".into(),
            ));
        }
        if args
            .validation_check_id
            .as_deref()
            .is_some_and(|id| !agent_contracts::valid_validation_check_id(id))
        {
            return Err(AgentError::InvalidRequest(
                "invalid validation_check_id".into(),
            ));
        }
        if args
            .validation_scope
            .as_ref()
            .is_some_and(|scope| !scope.is_bounded())
        {
            return Err(AgentError::InvalidRequest(
                "invalid validation_scope".into(),
            ));
        }
        if args.action != "start"
            && (!args.inherit_env
                || !args.env_remove.is_empty()
                || args.validation_check_id.is_some()
                || args.validation_scope.is_some())
        {
            return Err(AgentError::InvalidRequest(
                "inherit_env, env_remove, validation_check_id and validation_scope configure start only; poll/stop use the original handle".into(),
            ));
        }
        if args.wait_ms > MAX_POLL_WAIT_MS || (args.action != "poll" && args.wait_ms != 0) {
            return Err(AgentError::InvalidRequest(format!(
                "wait_ms is poll-only and must be within 0..={MAX_POLL_WAIT_MS}"
            )));
        }
        let result = match args.action.as_str() {
            "start" => {
                self.start(run_id, call_id, &arguments, args, effect_context, cancel)
                    .await
            }
            "poll" => self.poll(call_id, args, cancel).await,
            "stop" => self.stop(call_id, args).await,
            other => Err(AgentError::InvalidRequest(format!(
                "process.session: unknown action '{other}'"
            ))),
        }?;
        // The invocation interval is measured here, not stamped by labels
        // or model output. Start configuration remains immutable on poll/stop.
        Ok(match result {
            ToolOutcome::Value(output) => {
                let facts = output
                    .native_execution_facts()
                    .unwrap_or_else(|| super::builtin_bound(true))
                    .with_observation_window(observation_started_ms, super::verify::observed_ms());
                ToolOutcome::Value(output.with_native_execution_facts(facts))
            }
            other => other,
        })
    }
}

impl ProcessSessionTool {
    async fn start(
        &self,
        run_id: RunId,
        call_id: &str,
        arguments: &Value,
        args: SessionArgs,
        effect_context: Option<agent_contracts::OperationEffectContext>,
        cancel: CancellationToken,
    ) -> AgentResult<ToolOutcome> {
        if args
            .label
            .as_ref()
            .is_some_and(|label| label.chars().count() > 96)
        {
            return Err(AgentError::InvalidRequest(
                "session label is limited to 96 characters".into(),
            ));
        }
        if args.argv.is_empty() {
            return Err(AgentError::InvalidRequest(
                "process.session start requires a non-empty argv".into(),
            ));
        }
        if args.argv.len() > MAX_ARGV {
            return Err(AgentError::InvalidRequest(format!(
                "process.session argv is limited to {MAX_ARGV} arguments"
            )));
        }
        if args
            .argv
            .iter()
            .any(|arg| arg.chars().count() > MAX_ARG_CHARS)
        {
            return Err(AgentError::InvalidRequest(format!(
                "process.session argv arguments are limited to {MAX_ARG_CHARS} chars"
            )));
        }
        crate::child_env::validate_removed_environment(&args.env_remove)?;
        if args.env.len() > MAX_ENV_KEYS {
            return Err(AgentError::InvalidRequest(format!(
                "process.session env is limited to {MAX_ENV_KEYS} keys"
            )));
        }
        if args
            .env
            .values()
            .any(|value| value.chars().count() > MAX_ENV_VALUE_CHARS)
        {
            return Err(AgentError::InvalidRequest(format!(
                "process.session env values are limited to {MAX_ENV_VALUE_CHARS} chars"
            )));
        }
        let cwd = match &args.cwd {
            Some(relative) => self.workspace.resolve_relative(relative).await?,
            None => self.workspace.root().to_path_buf(),
        };

        super::require_process_effect_context(&effect_context, "process.session")?;
        super::require_covered_process_spawn(
            "process.session",
            arguments,
            &agent_contracts::exec_argv_intent(&args.argv),
        )?;

        // Cancellation is selected through the whole start: a token that
        // fired before spawn refuses without reserving a slot, and the
        // post-spawn section is a select so a mid-flight cancel kills the
        // spawned tree and releases the reservation.
        if cancel.is_cancelled() {
            return Ok(cancelled_start_output(call_id, "before spawn"));
        }

        // R11: the session slot is NOT reserved here. It is reserved only
        // after the synchronous admission checks below pass, so a start that
        // returns early (bad program, shadow, seal mismatch) never consumes a
        // Pending slot — repeated refused starts cannot exhaust capacity.

        // Resolution, authority binding and the pre-spawn identity check
        // share process.run semantics: a failed resolution is a typed
        // PathNotFound carrying the attempted candidates and identity
        // fingerprint; a workspace shadow or an execution-control env
        // override refuses the spawn; the canonicalized seal is rechecked
        // immediately before spawn.
        let resolution = match resolve_program(&args.argv[0], &cwd, &args.env) {
            Ok(resolution) => resolution,
            Err(failure) => {
                let entries = bounded_cwd_listing(&cwd);
                let recovery_hint = "process.session start launches an argv executable directly; shell syntax and built-ins require shell.exec (or an explicit shell executable plus its command flag)";
                return Ok(ToolOutcome::Value(agent_contracts::tool_failure_output(
                    call_id,
                    "process.session",
                    agent_contracts::ToolFailureClass::PathNotFound,
                    format!(
                        "process.session refused: program_not_found ({})",
                        args.argv[0]
                    ),
                    format!(
                        "program `{}` was not found.\ncwd `{}` contains: {}\n{recovery_hint}.",
                        args.argv[0],
                        cwd.display(),
                        if entries.is_empty() {
                            "(empty)".into()
                        } else {
                            entries.join(", ")
                        }
                    ),
                    json!({
                        "argv0": args.argv[0],
                        "cwd": cwd.display().to_string(),
                        "entries": entries,
                        "attempted": failure.candidates_tried(),
                        "resolution_scope_key": failure.scope_key(),
                        "resolution_fingerprint": failure.fingerprint_identity(),
                        "recovery_hint": recovery_hint,
                    }),
                )));
            }
        };

        let sealed_executable = validate_execution_authority_binding(
            &self.workspace,
            &args.argv[0],
            &resolution,
            &args.env,
            "process.session",
        )?;

        let seal_intact = executable_seal_intact(resolution.executable(), &sealed_executable);
        if !seal_intact {
            let entries = bounded_cwd_listing(&cwd);
            return Ok(ToolOutcome::Value(agent_contracts::tool_failure_output(
                call_id,
                "process.session",
                agent_contracts::ToolFailureClass::PathNotFound,
                format!(
                    "process.session refused: program_not_found ({})",
                    args.argv[0]
                ),
                format!(
                    "program `{}` changed identity before spawn.\ncwd `{}` contains: {}",
                    args.argv[0],
                    cwd.display(),
                    if entries.is_empty() {
                        "(empty)".into()
                    } else {
                        entries.join(", ")
                    }
                ),
                json!({
                    "argv0": args.argv[0],
                    "cwd": cwd.display().to_string(),
                    "entries": entries,
                    "resolution_scope_key": resolution.scope_key(),
                    "resolution_fingerprint": resolution.fingerprint_identity(),
                    "recovery_hint": "rebuild or reinstall the binary before running it",
                }),
            )));
        }

        // Reserve a session slot only after the synchronous admission checks
        // passed and immediately before spawn: the capacity check and the
        // insertion are one atomic step, so concurrent starts cannot exceed
        // MAX_SESSIONS (`Pending` marks the reservation; the model only ever
        // sees a `Running` session). Every path AFTER this point — pre-spawn
        // cancellation, spawn failure, missing pid and the post-spawn guard
        // cleanup — releases the reservation, so a failed start never leaks a
        // Pending slot that would permanently consume capacity (R11).
        let session_id = ContextItemId::new().to_string();
        let identity = &effect_context
            .as_ref()
            .expect("start identity validated")
            .identity;
        let launch_identity = session_launch_identity(&cwd, resolution.executable(), &args);
        let outcome_key = session_outcome_key(&launch_identity, &json!(args.validation_scope));
        {
            let mut sessions = self.sessions.lock().await;
            // A full registry cannot admit this launch. Refuse before the
            // duplicate scan can observe/persist an old child's new exit;
            // this keeps the no-effect receipt about a pure admission check.
            if sessions.len() >= MAX_SESSIONS {
                return Ok(capacity_refusal_output(
                    call_id,
                    &sessions,
                    identity.task_id,
                ));
            }
            if !args.allow_parallel && identity.task_id.is_some() {
                for (existing_id, slot) in sessions.iter() {
                    match slot {
                        SessionSlot::Pending {
                            task_id,
                            launch_identity: existing,
                        } if *task_id == identity.task_id && *existing == launch_identity => {
                            return Ok(duplicate_session_output(
                                call_id,
                                existing_id,
                                "start_pending",
                            ));
                        }
                        SessionSlot::Running {
                            task_id,
                            launch_identity: existing,
                            live,
                        } if *task_id == identity.task_id && *existing == launch_identity => {
                            // Never wait on a drain while holding the table lock.
                            // Incomplete knowledge cannot authorize another launch.
                            let Ok(mut session) = live.try_lock() else {
                                return Ok(duplicate_session_output(
                                    call_id,
                                    existing_id,
                                    "observation_busy_unknown",
                                ));
                            };
                            if session.observation.task_id != identity.task_id
                                || session.launch_identity != launch_identity
                                || session.termination.is_some()
                            {
                                continue;
                            }
                            if let Some(status) = observe_session_child(&mut session.child)
                                .map_err(|e| {
                                    AgentError::Io(format!("check existing session: {e}"))
                                })?
                            {
                                #[cfg(windows)]
                                confirm_session_job(
                                    session.host_death_job.as_ref(),
                                    tokio::time::Instant::now() + EXIT_DRAIN_TIMEOUT,
                                )
                                .await?;
                                #[cfg(unix)]
                                drop(session.host_death_watchdog.take());
                                super::persist_process_exit(
                                    &self.workspace,
                                    &session.effect_context,
                                    session.pid,
                                    status.code(),
                                )
                                .await?;
                                session.termination = ProcessTermination::from_status(&status);
                                session.observation.status =
                                    agent_contracts::ProcessSessionStatus::Exited;
                                session.observation.observed_at_ms = observation_time_ms();
                                session.observation.exit_code = status.code();
                                session.observation.output_pending = true;
                            } else {
                                session.observation.status =
                                    agent_contracts::ProcessSessionStatus::Running;
                                session.observation.observed_at_ms = observation_time_ms();
                                return Ok(duplicate_session_output(
                                    call_id,
                                    existing_id,
                                    "running_observed",
                                ));
                            }
                        }
                        _ => {}
                    }
                }
            }
            sessions.insert(
                session_id.clone(),
                SessionSlot::Pending {
                    task_id: identity.task_id,
                    launch_identity: launch_identity.clone(),
                },
            );
        }
        if cancel.is_cancelled() {
            self.sessions.lock().await.remove(&session_id);
            return Ok(cancelled_start_output(call_id, "before spawn"));
        }

        let mut command = Command::new(resolution.executable());
        command
            .args(&args.argv[1..])
            .current_dir(&cwd)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        crate::child_env::configure_environment(
            command.as_std_mut(),
            args.inherit_env,
            &args.env_remove,
            &args.env,
        );
        #[cfg(unix)]
        agent_process::configure_process_group(command.as_std_mut());

        #[cfg(windows)]
        let host_death_job = match agent_process::ProcessJob::for_child_lifetime() {
            Ok(job) => job,
            Err(error) => {
                self.sessions.lock().await.remove(&session_id);
                return Err(error);
            }
        };
        #[cfg(windows)]
        let spawned = host_death_job.spawn_tokio(&mut command);
        #[cfg(not(windows))]
        let spawned = command
            .spawn()
            .map_err(|error| AgentError::Tool(format!("spawn {}: {error}", args.argv[0])));

        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                self.sessions.lock().await.remove(&session_id);
                return Err(error);
            }
        };
        let pid = match child.id() {
            Some(pid) => pid,
            None => {
                self.sessions.lock().await.remove(&session_id);
                return Err(AgentError::Tool("spawned process has no pid".into()));
            }
        };
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        #[cfg(windows)]
        let host_death_job = Some(host_death_job);
        #[allow(unused_mut)]
        let mut guard = SpawnedChildGuard {
            child: Some(child),
            pid,
            #[cfg(unix)]
            host_death_watchdog: None,
            #[cfg(windows)]
            host_death_job,
        };
        #[cfg(unix)]
        if self.host_death_watchdog {
            match agent_process::watchdog::HostDeathWatchdog::arm(pid) {
                Ok(Some(watchdog)) => guard.host_death_watchdog = Some(watchdog),
                result => {
                    let error = match result {
                        Err(error) => error.to_string(),
                        _ => "watchdog executable unavailable".into(),
                    };
                    let cleanup = guard.abandon().await;
                    self.sessions.lock().await.remove(&session_id);
                    cleanup?;
                    return Err(AgentError::Tool(format!(
                        "session host-death containment unavailable: {error}"
                    )));
                }
            }
        }
        if let Err(error) = super::persist_spawned_process(
            &self.workspace,
            &effect_context,
            guard.child_ref(),
            "process.session",
        ) {
            let cleanup = guard.abandon().await;
            self.sessions.lock().await.remove(&session_id);
            cleanup?;
            return Err(error);
        }

        // Everything between spawn and commit is cancellable, and every
        // exit funnels through the guard (kill the whole tree, bounded
        // reap) and releases the reservation.
        let (artifact_ref, line_rx, draft) = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                let cleanup = guard.abandon().await;
                self.sessions.lock().await.remove(&session_id);
                cleanup?;
                return Ok(cancelled_start_output(call_id, "during start"));
            }
            phase = async {
                // 会话存活期间发布 draft 定位符，stop 时再封口。
                let draft = self
                    .workspace
                    .create_artifact(run_id, "process-session", "log")
                    .await?;
                let artifact_ref = draft.locator().to_string();
                let (line_tx, line_rx) = mpsc::channel::<StreamChunk>(512);
                if let Some(stdout) = stdout {
                    spawn_stdout_reader(stdout, line_tx.clone());
                }
                if let Some(stderr) = stderr {
                    spawn_stderr_reader(stderr, line_tx.clone());
                }
                drop(line_tx);
                Ok::<_, AgentError>((artifact_ref, line_rx, draft))
            } => match phase {
                Ok(phase) => phase,
                Err(error) => {
                    let cleanup = guard.abandon().await;
                    self.sessions.lock().await.remove(&session_id);
                    cleanup?;
                    return Err(error);
                }
            },
        };

        let identity = &effect_context
            .as_ref()
            .expect("start identity validated")
            .identity;
        let relative_cwd = cwd
            .strip_prefix(self.workspace.root())
            .unwrap_or(&cwd)
            .to_string_lossy()
            .replace('\\', "/");
        let origin = json!({
            "start_call_id": identity.call_id,
            "start_operation_id": identity.operation_id,
            "start_arguments_digest": identity.argument_digest,
            "task_id": identity.task_id,
            "program_basename": resolution.executable().file_name().unwrap_or_default().to_string_lossy(),
            "cwd": if relative_cwd.is_empty() { ".".to_string() } else { relative_cwd.chars().take(256).collect::<String>() },
            "cwd_truncated": relative_cwd.chars().count() > 256,
            "intent_label": args.label.as_deref().map(str::trim).filter(|label| !label.is_empty()),
            "label_is_verification": false,
        });
        let mut origin = origin;
        let invocation = super::process::native_invocation(
            identity.clone(),
            resolution.executable(),
            &cwd,
            &self.workspace,
        );
        if let Some(id) = &args.validation_check_id {
            origin["validation_check_id"] = json!(id);
        }
        if let Some(scope) = &args.validation_scope {
            origin["validation_scope"] = json!(scope);
        }
        let origin_line = json!({"session_origin": origin}).to_string();
        let launch_context = super::process::observed_launch_context(Some(args.inherit_env));
        let pid = guard.pid;
        #[cfg(windows)]
        let host_death_job = guard.host_death_job.take();
        #[cfg(unix)]
        let host_death_watchdog = guard.host_death_watchdog.take();
        let child = guard.keep();
        self.sessions.lock().await.insert(
            session_id.clone(),
            SessionSlot::Running {
                task_id: identity.task_id,
                launch_identity: launch_identity.clone(),
                live: Arc::new(tokio::sync::Mutex::new(ProcessSession {
                    child,
                    effect_context: effect_context.clone().expect("start identity validated"),
                    #[cfg(unix)]
                    host_death_watchdog,
                    #[cfg(target_os = "linux")]
                    tree_settled: false,
                    #[cfg(windows)]
                    host_death_job,
                    pid,
                    origin: origin.clone(),
                    launch_context: launch_context.clone(),
                    invocation: invocation.clone(),
                    observation: agent_contracts::ProcessSessionObservation {
                        task_id: identity.task_id,
                        session_id: session_id.clone(),
                        start_operation_id: identity.operation_id,
                        start_arguments_digest: identity.argument_digest.to_string(),
                        pid: Some(pid),
                        status: agent_contracts::ProcessSessionStatus::Started,
                        observed_at_ms: observation_time_ms(),
                        elapsed_ms: 0,
                        quiet_polls: 0,
                        last_new_output_bytes: 0,
                        output_pending: false,
                        exit_code: None,
                    },
                    launch_identity,
                    started_at: tokio::time::Instant::now(),
                    last_output_observed_at: None,
                    consecutive_quiet_polls: 0,
                    stop_output_pending: false,
                    termination: None,
                    rx: line_rx,
                    capture: StreamCapture::new(),
                    artifact_ref: artifact_ref.clone(),
                    artifact: Some(BufWriter::new(draft)),
                })),
            },
        );

        Ok(ToolOutcome::Value(
            ToolOutput {
                call_id: call_id.into(),
                tool_name: "process.session".into(),
                ok: true,
                summary: format!("session {session_id} started (pid {pid})"),
                model_content: format!(
                    "session started: {session_id} (pid {pid})\n{origin_line}\nMatch this start identity before polling; a caller label is not verification.",
                ),
                artifact_ref: Some(artifact_ref),
                metadata: json!({
                    "action": "start",
                    "session_id": session_id,
                    "pid": pid,
                    "session_origin": origin,
                    "output_bytes": 0,
                    "artifact_bytes": 0,
                    "artifact_limit_bytes": MAX_ARTIFACT_BYTES,
                    "artifact_truncated": false,
                }),
            }
            .with_native_execution_facts(super::builtin_bound(true)
                .with_process_launch_key(outcome_key)
                .with_process_session_id(&session_id)
                .with_validation_check_id(args.validation_check_id.as_deref())
                .with_invocation(Some(invocation))
                .with_validation_scope(args.validation_scope.clone())
                .with_process_outcome(agent_contracts::ExecutionProcessOutcome {
                    state: agent_contracts::ExecutionProcessState::Running,
                    exit_code: None, success: None, output_pending: false,
                })
                .with_launch_context(launch_context)),
        ))
    }

    async fn poll(
        &self,
        call_id: &str,
        args: SessionArgs,
        cancel: CancellationToken,
    ) -> AgentResult<ToolOutcome> {
        let wait_started = tokio::time::Instant::now();
        let wait_deadline = wait_started + std::time::Duration::from_millis(args.wait_ms);
        let session_id = args.session_id.ok_or_else(|| {
            AgentError::InvalidRequest("process.session poll requires a session_id".into())
        })?;
        // R05(c) + A1 (N08): take a SHORT registry lock to clone the
        // session handle, then drop the TABLE before any I/O — a poll's
        // bounded drain and artifact flush hold only this session's lock,
        // so stop/drain of OTHER sessions never queues behind it.
        let live = {
            let sessions = self.sessions.lock().await;
            match sessions.get(&session_id) {
                Some(SessionSlot::Running { live, .. }) => live.clone(),
                _ => {
                    return Err(AgentError::InvalidRequest(format!(
                        "process.session: no session '{session_id}' (unknown or already stopped)"
                    )));
                }
            }
        };
        let (
            outcome,
            new_lines,
            pid,
            tail,
            total_lines,
            output_bytes,
            artifact_bytes,
            artifact_truncated,
            artifact_ref,
            new_output_bytes,
            origin,
            reported,
            outcome_key,
        ) = loop {
            let snapshot = {
                let mut session = live.lock().await;
                if session.artifact.is_none() {
                    return Err(AgentError::InvalidRequest(
                        "session stopped while poll was waiting".into(),
                    ));
                }
                let before_bytes = session.capture.total_bytes();
                let outcome @ DrainOutcome { new_lines, .. } = session.drain(&cancel).await?;
                if session.capture.total_bytes() > before_bytes {
                    session.last_output_observed_at = Some(tokio::time::Instant::now());
                }
                session
                    .artifact
                    .as_mut()
                    .expect("artifact lives until teardown")
                    .flush()
                    .await
                    .map_err(|e| AgentError::Io(format!("flush session artifact: {e}")))?;
                (
                    outcome,
                    new_lines,
                    session.pid,
                    session.capture.model_tail(),
                    session.capture.total_lines(),
                    session.capture.total_bytes(),
                    session.capture.artifact_bytes(),
                    session.capture.artifact_truncated(),
                    session.artifact_ref.clone(),
                    session.capture.total_bytes().saturating_sub(before_bytes),
                    session.origin.clone(),
                    session.capture.reported_validation(),
                    session_outcome_key(
                        &session.launch_identity,
                        &session.origin["validation_scope"],
                    ),
                )
            };
            if args.wait_ms == 0
                || cancel.is_cancelled()
                || snapshot.0.termination.is_some()
                || snapshot.0.output_pending
                || snapshot.1 > 0
                || snapshot.9 > 0
                || tokio::time::Instant::now() >= wait_deadline
            {
                break snapshot;
            }
            // Neither the registry nor the session lock is held while
            // waiting. Another stop/drain can still settle the child.
            tokio::select! {
                _ = cancel.cancelled() => {},
                _ = tokio::time::sleep_until(std::cmp::min(wait_deadline,
                    tokio::time::Instant::now() + std::time::Duration::from_millis(50))) => {},
            }
        };

        // A1 (N07): the termination is a remembered fact (a signal kill is
        // `Signaled`, never "running"), and the model-facing content says
        // whether the process succeeded — poll API success and process
        // success are two different facts.
        let (status, termination, signal, success) = match outcome.termination {
            Some(termination) => {
                let signal = match termination {
                    ProcessTermination::Signaled { signal } => Some(signal),
                    _ => None,
                };
                let success = match termination {
                    ProcessTermination::Exited { success, .. } => Some(success),
                    _ => None,
                };
                if let ProcessTermination::Exited { code, .. } = termination {
                    let session = live.lock().await;
                    super::persist_process_exit(
                        &self.workspace,
                        &session.effect_context,
                        pid,
                        Some(code),
                    )
                    .await?;
                } else {
                    let session = live.lock().await;
                    super::persist_process_exit(
                        &self.workspace,
                        &session.effect_context,
                        pid,
                        None,
                    )
                    .await?;
                }
                ("exited", Some(termination), signal, success)
            }
            None => ("running", None, None, None),
        };
        let exit_code = match termination {
            Some(ProcessTermination::Exited { code, .. }) => Some(code),
            _ => None,
        };
        let output_pending = outcome.output_pending;
        let termination_note = match termination {
            Some(termination) if status == "exited" => {
                format!("; process {}", termination.label())
            }
            _ => String::new(),
        };
        let pending_note = if output_pending && status == "exited" {
            "; output still pending (readers not at EOF)"
        } else if output_pending {
            "; output batch bounded, more output pending"
        } else {
            ""
        };
        let truncation_note = if artifact_truncated {
            format!(
                "\n\nArtifact capture truncated at {MAX_ARTIFACT_BYTES} bytes; remaining output is still drained but not stored. Captured prefix: {}",
                artifact_ref
            )
        } else {
            String::new()
        };
        let truncation_summary = if artifact_truncated {
            ", artifact truncated"
        } else {
            ""
        };
        let origin_line = json!({"session_origin": origin}).to_string();
        let launch_context = live.lock().await.launch_context.clone();
        let invocation = live.lock().await.invocation.clone();
        let (elapsed_ms, quiet_ms, quiet_polls) = {
            let mut session = live.lock().await;
            if session.artifact.is_none() {
                return Err(AgentError::InvalidRequest(
                    "session stopped before poll observation completed".into(),
                ));
            }
            session.consecutive_quiet_polls = if new_output_bytes == 0 {
                session.consecutive_quiet_polls.saturating_add(1)
            } else {
                0
            };
            session.observation.status = if status == "exited" {
                agent_contracts::ProcessSessionStatus::Exited
            } else {
                agent_contracts::ProcessSessionStatus::Running
            };
            session.observation.observed_at_ms = observation_time_ms();
            session.observation.quiet_polls = session.consecutive_quiet_polls;
            session.observation.last_new_output_bytes =
                u64::try_from(new_output_bytes).unwrap_or(u64::MAX);
            session.observation.output_pending = output_pending;
            session.observation.exit_code = exit_code;
            let now = tokio::time::Instant::now();
            let millis = |instant| {
                now.duration_since(instant)
                    .as_millis()
                    .min(u128::from(u64::MAX)) as u64
            };
            (
                millis(session.started_at),
                millis(
                    session
                        .last_output_observed_at
                        .unwrap_or(session.started_at),
                ),
                session.consecutive_quiet_polls,
            )
        };
        let retained_note = if new_output_bytes == 0 {
            format!(
                "\nNo new output captured; elapsed={elapsed_ms}ms, quiet={quiet_ms}ms, consecutive quiet polls={quiet_polls}. The tail below is retained evidence. Silence does not diagnose a stall: stdout may be buffered or the process may be waiting on a lock/network. If finite work is expected, inspect its task-specific progress or logs with a bounded check before deciding to wait, stop or restart. A persistent service may stay running. Stop/restart does not roll back or resume prior side effects."
            )
        } else {
            String::new()
        };

        Ok(ToolOutcome::Value(
            ToolOutput {
                call_id: call_id.into(),
                tool_name: "process.session".into(),
                ok: true,
                summary: format!(
                    "session {session_id} {status} ({new_lines} new line(s), {total_lines} total{truncation_summary}{termination_note})",
                ),
                model_content: if new_lines == 0 && tail.is_empty() {
                    format!(
                        "session {session_id} {status}{termination_note}{pending_note}; no output observed\n{origin_line}{retained_note}{truncation_note}"
                    )
                } else {
                    format!(
                        "[session {session_id} {status}{termination_note}{pending_note}; {new_lines} new line(s); {total_lines} total]\n{origin_line}{retained_note}\n{tail}{truncation_note}",
                    )
                },
                artifact_ref: Some(artifact_ref),
                metadata: json!({
                    "action": "poll",
                    "session_origin": origin,
                    "session_id": session_id,
                    "status": status,
                    "exit_code": exit_code,
                    "signal": signal,
                    "success": success,
                    "output_pending": output_pending,
                    "new_lines": new_lines,
                    "new_output_bytes": new_output_bytes,
                    "session_elapsed_ms": elapsed_ms,
                    "no_output_observed_ms": quiet_ms,
                    "consecutive_quiet_polls": quiet_polls,
                    "progress_verified": false,
                    "wait_ms": args.wait_ms,
                    "waited_ms": wait_started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
                    "wait_cancelled": cancel.is_cancelled(),
                    "total_lines": total_lines,
                    "output_bytes": output_bytes,
                    "artifact_bytes": artifact_bytes,
                    "artifact_limit_bytes": MAX_ARTIFACT_BYTES,
                    "artifact_truncated": artifact_truncated,
                }),
            }
            .with_native_execution_facts(super::builtin_bound(true)
                .with_process_launch_key(outcome_key)
                .with_process_session_id(&session_id)
                .with_reported_validation(reported)
                .with_invocation(Some(invocation))
                .with_validation_check_id(origin["validation_check_id"].as_str())
                .with_validation_scope(serde_json::from_value(origin["validation_scope"].clone()).ok())
                .with_process_outcome(agent_contracts::ExecutionProcessOutcome {
                    state: if status == "running" {agent_contracts::ExecutionProcessState::Running} else {agent_contracts::ExecutionProcessState::Exited},
                    exit_code, success, output_pending,
                })
                .with_launch_context(launch_context)),
        ))
    }

    async fn stop(&self, call_id: &str, args: SessionArgs) -> AgentResult<ToolOutcome> {
        let session_id = args.session_id.ok_or_else(|| {
            AgentError::InvalidRequest("process.session stop requires a session_id".into())
        })?;
        // A1 (N08): the table lock only guards the lookup; teardown locks
        // the session itself, so a concurrent poll of ANOTHER session is
        // never blocked behind this session's kill/reap I/O.
        let live = {
            let sessions = self.sessions.lock().await;
            match sessions.get(&session_id) {
                Some(SessionSlot::Running { live, .. }) => live.clone(),
                _ => {
                    return Err(AgentError::InvalidRequest(format!(
                        "process.session: no session '{session_id}' (unknown or already stopped)"
                    )));
                }
            }
        };
        let (
            total_lines,
            output_bytes,
            artifact_bytes,
            artifact_truncated,
            artifact_ref,
            origin,
            tail,
            output_pending,
            launch_context,
            reported,
            invocation,
            outcome_key,
        ) = {
            let mut session = live.lock().await;
            // Teardown captures the buffered final output before sealing.
            // Counts taken before it lose precisely the diagnostics emitted
            // between the last poll and an intentional stop.
            let artifact_ref = teardown_session(&self.workspace, &mut session).await?;
            let facts = (
                session.capture.total_lines(),
                session.capture.total_bytes(),
                session.capture.artifact_bytes(),
                session.capture.artifact_truncated(),
            );
            (
                facts.0,
                facts.1,
                facts.2,
                facts.3,
                artifact_ref,
                session.origin.clone(),
                session.capture.model_tail(),
                session.stop_output_pending,
                session.launch_context.clone(),
                session.capture.reported_validation(),
                session.invocation.clone(),
                session_outcome_key(
                    &session.launch_identity,
                    &session.origin["validation_scope"],
                ),
            )
        };

        // A failed teardown retains the same live child/Job owner and slot.
        self.sessions.lock().await.remove(&session_id);
        let truncation_summary = if artifact_truncated {
            ", artifact truncated"
        } else {
            ""
        };
        let stop_note = "Stopped by request, not verified natural completion. Prior application changes may remain; inspect current conditions before restarting rather than assuming rollback or resume.";

        Ok(ToolOutcome::Value(
            ToolOutput {
                call_id: call_id.into(),
                tool_name: "process.session".into(),
                ok: true,
                summary: format!(
                    "session {session_id} stopped ({total_lines} total lines{truncation_summary})",
                ),
                model_content: if artifact_truncated {
                    format!(
                        "session {session_id} stopped; artifact capture was truncated at {MAX_ARTIFACT_BYTES} bytes\n{}\n{stop_note}\nFinal captured tail (output_pending={output_pending}):\n{tail}", json!({"session_origin": origin})
                    )
                } else {
                    format!("session {session_id} stopped\n{}\n{stop_note}\nFinal captured tail (output_pending={output_pending}):\n{tail}", json!({"session_origin": origin}))
                },
                artifact_ref: Some(artifact_ref),
                metadata: json!({
                    "action": "stop",
                    "session_origin": origin,
                    "session_id": session_id,
                    "status": "stopped",
                    "stop_requested": true,
                    "natural_completion_verified": false,
                    "output_pending": output_pending,
                    "total_lines": total_lines,
                    "output_bytes": output_bytes,
                    "artifact_bytes": artifact_bytes,
                    "artifact_limit_bytes": MAX_ARTIFACT_BYTES,
                    "artifact_truncated": artifact_truncated,
                }),
            }
            .with_native_execution_facts(super::builtin_bound(true)
                .with_process_launch_key(outcome_key)
                .with_reported_validation(reported)
                .with_invocation(Some(invocation))
                .with_validation_check_id(origin["validation_check_id"].as_str())
                .with_validation_scope(serde_json::from_value(origin["validation_scope"].clone()).ok())
                .with_process_outcome(agent_contracts::ExecutionProcessOutcome {
                    state: agent_contracts::ExecutionProcessState::Stopped,
                    exit_code: None, success: None, output_pending,
                })
                .with_process_session_id(&session_id)
                .with_launch_context(launch_context)),
        ))
    }
}

/// A typed failure for a `start` that never created a session: pre-spawn
/// cancellation and the post-spawn select both land here, so the model
/// sees one shape and cannot poll or stop an id that was never issued.
fn cancelled_start_output(call_id: &str, phase: &str) -> ToolOutcome {
    let mut metadata = json!({
        "action": "start",
        "outcome": "cancelled",
        "phase": phase,
    });
    agent_contracts::attach_failure_class(
        &mut metadata,
        agent_contracts::ToolFailureClass::Cancellation,
    );
    ToolOutcome::Value(ToolOutput {
        call_id: call_id.into(),
        tool_name: "process.session".into(),
        ok: false,
        summary: format!("process.session start cancelled ({phase})"),
        model_content: format!(
            "process.session start was cancelled {phase}; no session was created and its process tree was terminated."
        ),
        artifact_ref: None,
        metadata,
    })
}

/// The single teardown path for a running session, shared by `stop` and
/// module shutdown: kill the whole process tree, reap the direct child
/// within a bounded wait, persist the exit and seal the buffered
/// artifact. Bounded per session so teardown itself cannot hang.
async fn teardown_session(
    workspace: &Workspace,
    session: &mut ProcessSession,
) -> AgentResult<String> {
    #[cfg(unix)]
    drop(session.host_death_watchdog.take());
    #[cfg(target_os = "linux")]
    let settlement_deadline =
        tokio::time::Instant::now() + EXIT_DRAIN_TIMEOUT + std::time::Duration::from_secs(5);
    #[cfg(windows)]
    let exit_status = reap_windows_session_tree(
        &mut session.child,
        session.pid,
        session.host_death_job.as_ref(),
    )
    .await?;
    #[cfg(target_os = "linux")]
    let exit_status = if session.tree_settled {
        session
            .child
            .try_wait()
            .map_err(|e| AgentError::RecoveryRequired(e.to_string()))?
            .ok_or_else(|| {
                AgentError::RecoveryRequired("settled session root status unavailable".into())
            })?
    } else {
        kill_session_fallback(session.pid);
        reap_session_child(&mut session.child, Some(settlement_deadline)).await?
    };
    #[cfg(not(any(windows, target_os = "linux")))]
    let exit_status = {
        kill_session_fallback(session.pid);
        let _ = session.child.start_kill();
        reap_session_child(&mut session.child, None).await?
    };
    #[cfg(target_os = "linux")]
    // The helper already observed this reserved root's complete group.
    // The existing journal authority validates the same operation/effect;
    // do not restart another group wait before writing the observed fact.
    workspace.record_process_exit(&session.effect_context, session.pid, exit_status.code())?;
    #[cfg(not(target_os = "linux"))]
    super::persist_process_exit(
        workspace,
        &session.effect_context,
        session.pid,
        exit_status.code(),
    )
    .await?;
    #[cfg(target_os = "linux")]
    {
        // Keep the root/group anchor until the original WAL identity has
        // accepted the exit fact, then permanently disarm numeric signalling.
        session.tree_settled = true;
        finalize_session_root(&mut session.child)?;
    }
    session.termination = ProcessTermination::from_status(&exit_status);
    // A stopped child can still have unread bytes in the reader channel.
    // Reuse the existing chunk/byte/deadline bounds, never wait indefinitely
    // for an inherited pipe, and expose incomplete capture to the caller.
    session.stop_output_pending = session
        .drain(&CancellationToken::new())
        .await?
        .output_pending;
    let artifact = session
        .artifact
        .take()
        .ok_or_else(|| AgentError::Internal("session artifact already sealed".into()))?;
    workspace.seal_buffered_artifact(artifact).await
}

/// Keep the queryable Job owner through observation; closing it is a signal,
/// never an exit receipt. The same deadline covers root and whole-Job waits.
#[cfg(windows)]
async fn reap_windows_session_tree(
    child: &mut tokio::process::Child,
    pid: u32,
    job: Option<&agent_process::ProcessJob>,
) -> AgentResult<std::process::ExitStatus> {
    let mut deadline = tokio::time::Instant::now() + EXIT_DRAIN_TIMEOUT;
    if let Some(job) = job {
        job.request_termination(deadline)?;
    } else {
        // Compatibility only: current Windows starts always own a Job.
        // Never turn an already-exited root into whole-tree confirmation.
        #[cfg(test)]
        SESSION_FALLBACK_KILLS.with(|count| count.set(count.get() + 1));
        if child.id() != Some(pid) {
            return Err(AgentError::RecoveryRequired(
                "no owned live session root for tree cleanup".into(),
            ));
        }
        let identity =
            agent_process::capture_process_identity(pid).map_err(AgentError::RecoveryRequired)?;
        let outcome = agent_process::terminate_matching_process_tree(pid, &identity.identity_token)
            .map_err(AgentError::RecoveryRequired)?;
        if !matches!(outcome, agent_process::ProcessCleanupOutcome::ExitConfirmed) {
            return Err(AgentError::RecoveryRequired(format!(
                "session tree cleanup unconfirmed: {outcome:?}"
            )));
        }
        deadline = tokio::time::Instant::now() + EXIT_DRAIN_TIMEOUT;
    }
    let status = tokio::time::timeout_at(deadline, reap_session_child(child, None))
        .await
        .map_err(|_| AgentError::RecoveryRequired("session cleanup deadline elapsed".into()))??;
    if job.is_some() {
        confirm_session_job(job, deadline).await?;
    }
    Ok(status)
}

#[cfg(windows)]
async fn confirm_session_job(
    job: Option<&agent_process::ProcessJob>,
    deadline: tokio::time::Instant,
) -> AgentResult<()> {
    let job = job.ok_or_else(|| {
        AgentError::RecoveryRequired(
            "session root exited without a complete owned Job receipt".into(),
        )
    })?;
    job.terminate_and_confirm(deadline).await
}

#[cfg(not(windows))]
fn kill_session_fallback(pid: u32) {
    kill_process_tree(pid);
}

#[cfg(all(test, windows))]
thread_local! {
    static SESSION_FALLBACK_KILLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
thread_local! {
    static SIMULATE_UNCONFIRMED_REAP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

async fn reap_session_child(
    child: &mut tokio::process::Child,
    group_deadline: Option<tokio::time::Instant>,
) -> AgentResult<std::process::ExitStatus> {
    #[cfg(test)]
    if SIMULATE_UNCONFIRMED_REAP.with(|flag| flag.replace(false)) {
        return Err(AgentError::RecoveryRequired(
            "injected missing session exit observation".into(),
        ));
    }
    #[cfg(target_os = "linux")]
    if let Some(pid) = child.id() {
        let deadline = tokio::time::Instant::now() + EXIT_DRAIN_TIMEOUT;
        let status = loop {
            if let Some(status) = agent_process::observe_child_exit(pid).map_err(|e| {
                AgentError::RecoveryRequired(format!("observe session root {pid}: {e}"))
            })? {
                break status;
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(AgentError::RecoveryRequired(
                    "session root exit deadline elapsed".into(),
                ));
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        };
        // Failed-start cleanup shares its original one-second wait. Stop
        // passes the existing combined root/journal deadline, never rearming
        // a new group wait at the WAL boundary.
        let deadline = group_deadline.map_or(deadline, |cap| {
            std::cmp::min(
                cap,
                tokio::time::Instant::now() + std::time::Duration::from_secs(5),
            )
        });
        loop {
            match agent_process::process_group_is_empty_until(pid, deadline.into_std()) {
                Ok(true) => break,
                Ok(false) if tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await
                }
                other => {
                    return Err(AgentError::RecoveryRequired(format!(
                        "session group {pid} cleanup unconfirmed: {other:?}"
                    )));
                }
            }
        }
        return Ok(status);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = group_deadline;
    tokio::time::timeout(EXIT_DRAIN_TIMEOUT, child.wait())
        .await
        .map_err(|_| {
            AgentError::RecoveryRequired(
                "session exit was not confirmed before the cleanup deadline".into(),
            )
        })?
        .map_err(|error| {
            AgentError::RecoveryRequired(format!("session exit could not be observed: {error}"))
        })
}

#[cfg(target_os = "linux")]
fn finalize_session_root(child: &mut tokio::process::Child) -> AgentResult<()> {
    child
        .try_wait()
        .map_err(|e| AgentError::RecoveryRequired(e.to_string()))?
        .ok_or_else(|| {
            AgentError::RecoveryRequired("final session root reap not observed".into())
        })?;
    Ok(())
}

fn observe_session_child(
    child: &mut tokio::process::Child,
) -> std::io::Result<Option<std::process::ExitStatus>> {
    #[cfg(target_os = "linux")]
    if let Some(pid) = child.id() {
        return agent_process::observe_child_exit(pid);
    }
    child.try_wait()
}

/// Module shutdown: stop every live session with the same teardown as
/// `stop`, so a dispatcher teardown kills and reaps children instead of
/// leaving them to direct-child drop. Pending reservations carry no
/// child and are simply dropped. Best effort across sessions; the first
/// error is reported after the rest have been drained.
pub(crate) async fn drain_sessions(
    workspace: &Workspace,
    sessions: &SessionRegistry,
) -> AgentResult<()> {
    let mut slots = sessions.lock().await;
    let entries: Vec<(String, SessionSlot)> = std::mem::take(&mut *slots).into_iter().collect();
    drop(slots);
    let mut first_error: Option<AgentError> = None;
    for (id, slot) in entries {
        if let SessionSlot::Running { live, .. } = &slot {
            let mut session = live.lock().await;
            if let Err(error) = teardown_session(workspace, &mut session).await {
                if first_error.is_none() {
                    first_error = Some(error);
                }
                drop(session);
                // Unconfirmed teardown is still owned, never an empty registry.
                sessions.lock().await.entry(id).or_insert(slot);
            }
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_contracts::{EffectReconciler, EffectReconciliation};
    use serde_json::json;

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn failed_start_tree_wait_does_not_rearm_the_root_deadline() {
        let mut command = Command::new("sh");
        command
            .args(["-c", "sleep 30 & exit 0"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        agent_process::configure_process_group(command.as_std_mut());
        let mut child = command.spawn().unwrap();
        let pid = child.id().unwrap();
        let ready = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while agent_process::observe_child_exit(pid).unwrap().is_none() {
            assert!(tokio::time::Instant::now() < ready);
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let start = tokio::time::Instant::now();
        let outcome = reap_session_child(&mut child, None).await;
        let elapsed = start.elapsed();
        // The unreaped root still owns its group: cleanup the fixture even
        // if the following assertions fail, without signalling a stale ID.
        kill_session_fallback(pid);
        reap_session_child(
            &mut child,
            Some(tokio::time::Instant::now() + std::time::Duration::from_secs(5)),
        )
        .await
        .unwrap();
        finalize_session_root(&mut child).unwrap();
        assert!(matches!(outcome, Err(AgentError::RecoveryRequired(_))));
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "a new five-second wait was granted: {elapsed:?}"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn linux_natural_exit_keeps_the_session_root_reserved_until_stop() {
        let dir = tempfile::tempdir().unwrap();
        let registry = SessionRegistry::default();
        let tool = ProcessSessionTool::new(Workspace::open(dir.path()).await.unwrap(), registry);
        let run = RunId::new();
        let args = json!({"action":"start","argv":["sh","-c","echo ready"]});
        let started = value(
            tool.execute(
                run,
                "root-start",
                args.clone(),
                Some(start_ctx(run, &args)),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let id = started.metadata["session_id"].as_str().unwrap();
        let pid = started.metadata["pid"].as_u64().unwrap() as u32;
        let identity = agent_process::capture_process_identity(pid).unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let output = value(
                tool.execute(
                    run,
                    "root-poll",
                    json!({"action":"poll","session_id":id,"wait_ms":100}),
                    None,
                    CancellationToken::new(),
                )
                .await
                .unwrap(),
            );
            if output.metadata["status"] == "exited" {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline);
        }
        assert_eq!(
            agent_process::capture_process_identity(pid).unwrap(),
            identity
        );
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        assert_eq!(
            stat.rsplit_once(')').unwrap().1.split_whitespace().next(),
            Some("Z")
        );
        tool.execute(
            run,
            "root-stop",
            json!({"action":"stop","session_id":id}),
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(
            !agent_process::capture_process_identity(pid).is_ok_and(|current| current == identity)
        );
    }

    #[test]
    fn session_outcome_identity_uses_effective_environment_and_scope_not_labels() {
        let a: SessionArgs = serde_json::from_value(
            json!({"action":"start","argv":["program","check"],"label":"first"}),
        )
        .unwrap();
        let mut b: SessionArgs = serde_json::from_value(json!({"action":"start","argv":["program","check"],"label":"renamed","allow_parallel":true})).unwrap();
        let key = |args: &SessionArgs| {
            let launch = session_launch_identity(
                std::path::Path::new("."),
                std::path::Path::new("program"),
                args,
            );
            session_outcome_key(&launch, &json!(args.validation_scope))
        };
        assert_eq!(key(&a), key(&b));
        b.env.insert("LINEAGE_FIXTURE".into(), "changed".into());
        assert_ne!(key(&a), key(&b));
        b.env.clear();
        b.inherit_env = false;
        assert_ne!(key(&a), key(&b));
        b.inherit_env = true;
        b.env_remove.push("PATH".into());
        assert_ne!(key(&a), key(&b));
        assert_ne!(
            session_outcome_key("same launch", &json!({"phase":"candidate","target":"A"})),
            session_outcome_key("same launch", &json!({"phase":"delivery","target":"A"}))
        );
        let original_scope = json!({"phase":"delivery","target":"A"});
        let recheck_scope = json!({"phase":"delivery","target":"A","recheck_of":"failed-call"});
        assert_eq!(
            session_outcome_key("same launch", &original_scope),
            session_outcome_key("same launch", &recheck_scope)
        );
        assert_eq!(
            recheck_scope["recheck_of"], "failed-call",
            "identity projection must not strip native provenance"
        );
        assert_ne!(
            session_outcome_key("same launch", &recheck_scope),
            session_outcome_key(
                "same launch",
                &json!({"phase":"delivery","target":"B","recheck_of":"failed-call"})
            )
        );
        assert_ne!(
            session_outcome_key("same launch", &recheck_scope),
            session_outcome_key(
                "same launch",
                &json!({"phase":"candidate","target":"A","recheck_of":"failed-call"})
            )
        );
        let legacy_material = agent_contracts::jcs_serialize(&json!({
            "schema":"session-outcome/v1", "launch_identity":"same launch",
            "validation_scope":original_scope,
        }))
        .unwrap();
        assert_eq!(
            session_outcome_key("same launch", &original_scope),
            agent_contracts::ContentDigest::sha256_bytes(legacy_material.as_bytes()),
            "scopes without recheck retain their original v1 digest"
        );
        let mut scoped: SessionArgs = serde_json::from_value(json!({
            "action":"start","argv":["program","check"],
            "validation_scope":{"phase":"delivery","target":"A"},
        }))
        .unwrap();
        let before_recheck = key(&scoped);
        scoped.validation_scope.as_mut().unwrap().recheck_of = Some("failed-call".into());
        assert_eq!(before_recheck, key(&scoped));
        scoped
            .env
            .insert("LINEAGE_FIXTURE".into(), "changed".into());
        assert_ne!(
            before_recheck,
            key(&scoped),
            "recheck equivalence must retain effective environment identity"
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn contained_stop_uses_owned_job_without_a_second_pid_tree_kill() {
        let dir = tempfile::tempdir().unwrap();
        let registry = SessionRegistry::default();
        let tool =
            ProcessSessionTool::new(Workspace::open(dir.path()).await.unwrap(), registry.clone());
        let run = RunId::new();
        let args = json!({"action":"start","argv":silent_wait_argv()});
        let start = value(
            tool.execute(
                run,
                "owned-start",
                args.clone(),
                Some(start_ctx(run, &args)),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let id = start.metadata["session_id"].as_str().unwrap();
        let pid = start.metadata["pid"].as_u64().unwrap() as u32;
        {
            let slots = registry.lock().await;
            let SessionSlot::Running { live, .. } = slots.get(id).unwrap() else {
                panic!("session must be running")
            };
            assert!(
                live.lock().await.host_death_job.is_some(),
                "the native host must actually own an assigned job"
            );
        }
        let before = SESSION_FALLBACK_KILLS.with(std::cell::Cell::get);
        let stopped = value(
            tool.execute(
                run,
                "owned-stop",
                json!({"action":"stop","session_id":id}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        assert_eq!(stopped.metadata["status"], "stopped");
        assert!(
            !agent_process::process_is_running(pid),
            "stop ACK requires observed root exit"
        );
        assert_eq!(
            SESSION_FALLBACK_KILLS.with(std::cell::Cell::get),
            before,
            "a contained stop must not re-enter PID-based tree cleanup after closing its owned job"
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_session_assignment_failure_is_never_runnable() {
        // Re-exec one test so the existing assignment-failure seam never
        // changes the environment of concurrently running tests.
        if std::env::var_os("TB228_SESSION_ASSIGN_CHILD").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tools::session::tests::windows_session_assignment_failure_is_never_runnable",
                    "--nocapture",
                ])
                .env("TB228_SESSION_ASSIGN_CHILD", "1")
                .env("AGENT_PROCESS_TEST_FORCE_JOB_ASSIGN_FAILURE", "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "the child must actually run the exact failure regression"
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let sessions = SessionRegistry::default();
        let tool =
            ProcessSessionTool::new(Workspace::open(dir.path()).await.unwrap(), sessions.clone());
        let run = RunId::new();
        let args = json!({"action":"start","argv":write_marker_argv()});
        let result = tool
            .execute(
                run,
                "refused-job",
                args.clone(),
                Some(start_ctx(run, &args)),
                CancellationToken::new(),
            )
            .await;
        let error = match result {
            Err(error) => error,
            Ok(_) => panic!("required assignment must refuse the start"),
        };
        let text = error.to_string();
        assert!(
            text.contains("job assignment") && text.contains("death was confirmed"),
            "{text}"
        );
        assert!(
            !dir.path().join("marker.txt").exists(),
            "the suspended child executed before containment"
        );
        assert!(
            sessions.lock().await.is_empty(),
            "failed start must release its reservation"
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_session_root_exit_confirms_the_whole_owned_job_before_poll_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = SessionRegistry::default();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let tool = ProcessSessionTool::new(workspace.clone(), sessions.clone());
        let (argv, root_file, descendant_file) =
            super::super::test_procs::tree_pidfile_argv(dir.path());
        let run = RunId::new();
        let args = json!({"action":"start","argv":argv});
        let authority = start_ctx(run, &args);
        let started = value(
            tool.execute(
                run,
                "job-tree",
                args,
                Some(authority.clone()),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let id = started.metadata["session_id"].as_str().unwrap();
        super::super::test_procs::wait_for_path(&root_file).await;
        super::super::test_procs::wait_for_path(&descendant_file).await;
        let descendant = super::super::test_procs::read_pid(&descendant_file);
        let token = agent_process::capture_process_identity(descendant)
            .unwrap()
            .identity_token;
        let live = match sessions.lock().await.get(id).unwrap() {
            SessionSlot::Running { live, .. } => live.clone(),
            _ => panic!("running session"),
        };
        {
            let mut session = live.lock().await;
            assert!(
                session
                    .host_death_job
                    .as_ref()
                    .unwrap()
                    .active_processes()
                    .unwrap()
                    >= 2,
                "the earliest descendant must belong to the same lifetime Job"
            );
            session.child.start_kill().unwrap();
            session.child.wait().await.unwrap();
            assert!(agent_process::process_identity_matches(descendant, &token));
        }
        let polled = value(
            tool.execute(
                run,
                "poll-tree",
                json!({"action":"poll","session_id":id}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        assert_eq!(polled.metadata["status"], "exited");
        assert!(matches!(
            agent_process::inspect_process(descendant),
            Ok(agent_process::ProcessState::Exited)
        ));
        assert_eq!(
            live.lock()
                .await
                .host_death_job
                .as_ref()
                .unwrap()
                .active_processes()
                .unwrap(),
            0
        );
        assert!(matches!(
            workspace.reconcile(&authority).unwrap(),
            EffectReconciliation::CompletedValue { .. }
        ));
        tool.execute(
            run,
            "release-tree",
            json!({"action":"stop","session_id":id}),
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_session_host_death_ends_earliest_descendants() {
        if let Some(path) = std::env::var_os("TB228_SESSION_HOST_CHILD") {
            let dir = std::path::PathBuf::from(path);
            let workspace = Workspace::open(&dir).await.unwrap();
            let tool = ProcessSessionTool::new(workspace, SessionRegistry::default());
            let (argv, root, descendant) = super::super::test_procs::tree_pidfile_argv(&dir);
            let run = RunId::new();
            let args = json!({"action":"start","argv":argv});
            tool.execute(
                run,
                "host-tree",
                args.clone(),
                Some(start_ctx(run, &args)),
                CancellationToken::new(),
            )
            .await
            .unwrap();
            super::super::test_procs::wait_for_path(&root).await;
            super::super::test_procs::wait_for_path(&descendant).await;
            // Deliberately bypass Rust drops: OS process teardown must close
            // the Job handle, including the immediate descendant's membership.
            std::process::exit(0);
        }
        let dir = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tools::session::tests::windows_session_host_death_ends_earliest_descendants",
                "--nocapture",
            ])
            .env("TB228_SESSION_HOST_CHILD", dir.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let ids = [
            super::super::test_procs::read_pid(&dir.path().join("session.pid")),
            super::super::test_procs::read_pid(&dir.path().join("heir.pid")),
        ];
        super::super::test_procs::wait_for_all_dead(&ids, "sessions after native host death").await;
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn stop_without_owned_job_keeps_fallback_and_exit_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let registry = SessionRegistry::default();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let tool = ProcessSessionTool::new(workspace.clone(), registry.clone());
        let run = RunId::new();
        let args = json!({"action":"start","argv":silent_wait_argv()});
        let authority = start_ctx(run, &args);
        let started = value(
            tool.execute(
                run,
                "fallback-start",
                args,
                Some(authority.clone()),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let id = started.metadata["session_id"].as_str().unwrap();
        // Model a host that does not own the containment handle. Holding
        // the job here keeps the fixture alive; the stop path cannot use it.
        let detached_job = {
            let slots = registry.lock().await;
            let SessionSlot::Running { live, .. } = slots.get(id).unwrap() else {
                panic!("running session")
            };
            live.lock().await.host_death_job.take().unwrap()
        };
        let before = SESSION_FALLBACK_KILLS.with(std::cell::Cell::get);
        let stopped = value(
            tool.execute(
                run,
                "fallback-stop",
                json!({"action":"stop","session_id":id}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        assert_eq!(stopped.metadata["status"], "stopped");
        assert_eq!(
            SESSION_FALLBACK_KILLS.with(std::cell::Cell::get),
            before + 1
        );
        assert!(
            matches!(
                workspace.reconcile(&authority).unwrap(),
                EffectReconciliation::CompletedValue { .. }
            ),
            "the fallback must still observe exit before settling the start"
        );
        drop(detached_job);
    }

    #[tokio::test]
    async fn session_schema_accepts_native_optional_nulls_without_relaxing_actions() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        );
        let profile = agent_contracts::SchemaProfile::compile(&tool.spec().input_schema).unwrap();
        let args =
            json!({"action":"start","argv":["program"],"cwd":null,"label":null,"session_id":null});
        profile.validate(&args).unwrap();
        let decoded: SessionArgs = serde_json::from_value(args).unwrap();
        assert!(decoded.cwd.is_none() && decoded.label.is_none() && decoded.session_id.is_none());
        assert!(decoded.inherit_env && decoded.env_remove.is_empty());
        let clean = json!({"action":"start","argv":["program"],"inherit_env":false,"env_remove":["MYSQL_USER"]});
        profile.validate(&clean).unwrap();
        let clean: SessionArgs = serde_json::from_value(clean).unwrap();
        assert!(!clean.inherit_env);
        assert_ne!(
            session_launch_identity(
                std::path::Path::new("."),
                std::path::Path::new("program"),
                &decoded
            ),
            session_launch_identity(
                std::path::Path::new("."),
                std::path::Path::new("program"),
                &clean
            )
        );
        assert!(
            profile
                .validate(&json!({"action":"start","argv":["program"],"env_remove":["bad=name"]}))
                .is_err()
        );
        let error = tool
            .execute(
                RunId::new(),
                "poll-env",
                json!({"action":"poll","session_id":"fake","inherit_env":false}),
                None,
                CancellationToken::new(),
            )
            .await
            .err()
            .unwrap();
        assert!(
            matches!(error,AgentError::InvalidRequest(message) if message.contains("configure start only"))
        );
        assert!(
            profile
                .validate(&json!({"action":null,"argv":["program"]}))
                .is_err()
        );
        assert!(
            profile
                .validate(&json!({"action":"start","argv":["program"],"env":null}))
                .is_err()
        );
        assert!(
            profile
                .validate(&json!({"action":"poll","wait_ms":null}))
                .is_err()
        );
        assert!(
            profile
                .validate(&json!({"action":"start","argv":["program"],"label":"x".repeat(97)}))
                .is_err()
        );
        let error = profile
            .validate(&json!({"action":"start","argv":["program","x".repeat(MAX_ARG_CHARS+1)]}))
            .unwrap_err();
        assert_eq!(error.pointer, "/argv/1");
        let invalid_poll = tool
            .execute(
                RunId::new(),
                "missing-handle",
                json!({"action":"poll","session_id":null}),
                None,
                CancellationToken::new(),
            )
            .await;
        assert!(matches!(invalid_poll, Err(AgentError::InvalidRequest(_))));
    }

    fn value(outcome: ToolOutcome) -> ToolOutput {
        match outcome {
            ToolOutcome::Value(output) => output,
            ToolOutcome::PreparedEffect { .. }
            | ToolOutcome::RuntimeDirective { .. }
            | ToolOutcome::EngineQuery { .. } => {
                panic!("process.session must return a plain value")
            }
        }
    }

    /// A long-running argv that writes one line immediately and then
    /// sleeps; platform-independent enough for the tests.
    fn long_argv() -> Vec<String> {
        #[cfg(windows)]
        {
            vec![
                "ping".to_string(),
                "-n".to_string(),
                "20".to_string(),
                "127.0.0.1".to_string(),
            ]
        }
        #[cfg(not(windows))]
        {
            vec!["sleep".to_string(), "30".to_string()]
        }
    }

    fn start_ctx(run_id: RunId, arguments: &Value) -> agent_contracts::OperationEffectContext {
        crate::tools::test_process_effect_context(run_id, "c", "process.session", arguments)
    }

    #[tokio::test]
    async fn session_repetition_same_task_is_refused_but_explicit_parallelism_and_other_tasks_work()
    {
        let dir = tempfile::tempdir().unwrap();
        let registry = SessionRegistry::default();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let tool = ProcessSessionTool::new(workspace.clone(), registry.clone());
        let run = RunId::new();
        let task = agent_contracts::TaskId::new();
        let launch = json!({"action":"start","argv":long_argv(),"label":"initial intent"});
        let scoped = |arguments: &Value, task| {
            let mut ctx = start_ctx(run, arguments);
            ctx.identity.task_id = Some(task);
            ctx
        };
        let first = value(
            tool.execute(
                run,
                "c",
                launch.clone(),
                Some(scoped(&launch, task)),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let mut repeated = launch.clone();
        repeated["label"] = json!("different label must not hide equivalent launch");
        let refused = value(
            tool.execute(
                run,
                "c",
                repeated.clone(),
                Some(scoped(&repeated, task)),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        assert!(!refused.ok);
        assert_eq!(refused.metadata["executed"], false);
        assert_eq!(
            refused.metadata["existing_session_id"],
            first.metadata["session_id"]
        );
        assert_eq!(registry.lock().await.len(), 1);
        let own = session_inventory(&registry, task);
        assert_eq!(own.sessions.len(), 1);
        assert_eq!(
            own.sessions[0].status,
            agent_contracts::ProcessSessionStatus::Running
        );
        assert!(
            session_inventory(&registry, agent_contracts::TaskId::new())
                .sessions
                .is_empty()
        );
        let guard = registry.lock().await;
        assert!(session_inventory(&registry, task).incomplete);
        drop(guard);
        repeated["allow_parallel"] = json!(true);
        let parallel = value(
            tool.execute(
                run,
                "c",
                repeated.clone(),
                Some(scoped(&repeated, task)),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        assert!(parallel.ok);
        assert_ne!(
            parallel.metadata["session_id"],
            first.metadata["session_id"]
        );
        let other_task = agent_contracts::TaskId::new();
        let other = value(
            tool.execute(
                run,
                "c",
                launch.clone(),
                Some(scoped(&launch, other_task)),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        assert!(other.ok);
        assert_eq!(session_inventory(&registry, task).sessions.len(), 2);
        assert_eq!(session_inventory(&registry, other_task).sessions.len(), 1);
        for output in [first, parallel, other] {
            tool.execute(
                run,
                "c",
                json!({"action":"stop","session_id":output.metadata["session_id"]}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        }
        assert!(session_inventory(&registry, task).sessions.is_empty());
    }

    #[tokio::test]
    async fn session_inventory_does_not_poll_drain_or_restore_children() {
        let dir = tempfile::tempdir().unwrap();
        let registry = SessionRegistry::default();
        let tool =
            ProcessSessionTool::new(Workspace::open(dir.path()).await.unwrap(), registry.clone());
        let run = RunId::new();
        let args = json!({"action":"start","argv":long_argv()});
        let mut ctx = start_ctx(run, &args);
        let task = agent_contracts::TaskId::new();
        ctx.identity.task_id = Some(task);
        let start = value(
            tool.execute(run, "c", args, Some(ctx), CancellationToken::new())
                .await
                .unwrap(),
        );
        let inventory = session_inventory(&registry, task);
        assert_eq!(
            serde_json::to_value(&inventory.sessions[0]).unwrap()["pid"],
            start.metadata["pid"]
        );
        assert_eq!(
            inventory.sessions[0].status,
            agent_contracts::ProcessSessionStatus::Started
        );
        assert_eq!(inventory.sessions[0].quiet_polls, 0);
        let id = start.metadata["session_id"].as_str().unwrap();
        let live = match registry.lock().await.get(id).unwrap() {
            SessionSlot::Running { live, .. } => live.clone(),
            _ => panic!("pending"),
        };
        let locked = live.lock().await;
        let incomplete = session_inventory(&registry, task);
        assert!(incomplete.incomplete && incomplete.sessions.is_empty());
        assert_eq!(locked.capture.total_bytes(), 0);
        drop(locked);
        tool.execute(
            run,
            "c",
            json!({"action":"stop","session_id":id}),
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(
            session_inventory(&SessionRegistry::default(), task)
                .sessions
                .is_empty()
        );
    }

    #[tokio::test]
    async fn stop_captures_unpolled_output_before_sealing() {
        let dir = tempfile::tempdir().unwrap();
        let registry = SessionRegistry::default();
        let tool =
            ProcessSessionTool::new(Workspace::open(dir.path()).await.unwrap(), registry.clone());
        #[cfg(windows)]
        let argv = vec![
            "cmd",
            "/C",
            "echo FINAL_UNPOLLED_DIAGNOSTIC & ping -n 20 127.0.0.1 >NUL",
        ];
        #[cfg(not(windows))]
        let argv = vec![
            "sh",
            "-c",
            "printf 'FINAL_UNPOLLED_DIAGNOSTIC\\n'; sleep 30",
        ];
        let args = json!({"action":"start","argv":argv});
        let run = RunId::new();
        let start = value(
            tool.execute(
                run,
                "c",
                args.clone(),
                Some(start_ctx(run, &args)),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let id = start.metadata["session_id"].as_str().unwrap().to_string();
        let live = match registry.lock().await.get(&id).unwrap() {
            SessionSlot::Running { live, .. } => live.clone(),
            SessionSlot::Pending { .. } => panic!("start did not commit"),
        };
        // Wait for bytes in the channel without calling poll. This is the
        // exact gap the previous stop path sealed without draining.
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let session = live.lock().await;
                assert_eq!(session.capture.total_bytes(), 0);
                if !session.rx.is_empty() {
                    break;
                }
                drop(session);
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let stop = value(
            tool.execute(
                run,
                "c",
                json!({"action":"stop","session_id":id}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        assert_eq!(stop.metadata["status"], "stopped");
        assert_eq!(stop.metadata["stop_requested"], true);
        assert_eq!(stop.metadata["natural_completion_verified"], false);
        assert!(stop.metadata["output_bytes"].as_u64().unwrap() > 0);
        assert!(stop.metadata["artifact_bytes"].as_u64().unwrap() > 0);
        assert!(stop.model_content.contains("FINAL_UNPOLLED_DIAGNOSTIC"));
        assert!(live.lock().await.artifact.is_none());
        assert!(registry.lock().await.is_empty());
    }

    #[tokio::test]
    async fn quiet_poll_reports_elapsed_observation_without_claiming_a_stall() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        );
        #[cfg(windows)]
        let argv = vec!["cmd", "/C", "ping -n 20 127.0.0.1 >NUL"];
        #[cfg(not(windows))]
        let argv = vec!["sleep", "30"];
        let args = json!({"action":"start","argv":argv,"label":"finite caller intent"});
        let run = RunId::new();
        let start = value(
            tool.execute(
                run,
                "c",
                args.clone(),
                Some(start_ctx(run, &args)),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let id = start.metadata["session_id"].as_str().unwrap();
        let mut prior_elapsed = 0;
        for count in 1..=2 {
            let poll = value(
                tool.execute(
                    run,
                    "c",
                    json!({"action":"poll","session_id":id,"wait_ms":20}),
                    None,
                    CancellationToken::new(),
                )
                .await
                .unwrap(),
            );
            assert_eq!(poll.metadata["status"], "running");
            assert_eq!(poll.metadata["new_output_bytes"], 0);
            assert_eq!(poll.metadata["consecutive_quiet_polls"], count);
            assert_eq!(poll.metadata["progress_verified"], false);
            assert_eq!(
                poll.metadata["session_origin"],
                start.metadata["session_origin"]
            );
            let elapsed = poll.metadata["session_elapsed_ms"].as_u64().unwrap();
            assert!(elapsed >= prior_elapsed);
            assert_eq!(poll.metadata["no_output_observed_ms"], elapsed);
            prior_elapsed = elapsed;
            assert!(
                poll.model_content
                    .contains("Silence does not diagnose a stall")
            );
        }
        let stopped = value(
            tool.execute(
                run,
                "c",
                json!({"action":"stop","session_id":id}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        assert_eq!(stopped.metadata["natural_completion_verified"], false);
    }

    #[tokio::test]
    async fn session_origin_distinguishes_finished_work_from_a_running_service() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        );
        let run = RunId::new();
        #[cfg(windows)]
        let finite = vec!["cmd", "/C", "echo finite-work"];
        #[cfg(not(windows))]
        let finite = vec!["echo", "finite-work"];
        let mut starts = Vec::new();
        for (id, label, argv) in [
            ("service-start", "persistent service", long_argv()),
            (
                "work-start",
                "finite work",
                finite.into_iter().map(String::from).collect(),
            ),
        ] {
            let args = json!({"action":"start", "argv":argv, "label":label});
            let ctx = crate::tools::test_process_effect_context(run, id, "process.session", &args);
            starts.push(value(
                tool.execute(run, id, args, Some(ctx), CancellationToken::new())
                    .await
                    .unwrap(),
            ));
        }
        let service_id = starts[0].metadata["session_id"].as_str().unwrap();
        let work_id = starts[1].metadata["session_id"].as_str().unwrap();
        // wait_ms returns on output OR exit. The first echo can arrive
        // before the child exits, so observe status under the same original
        // two-second bound instead of treating an output wake as completion.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        let work = loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "finite work did not exit in its original observation budget"
            );
            let observed = value(tool.execute(run, "poll-work",
                json!({"action":"poll","session_id":work_id,"wait_ms":remaining.as_millis().min(2000) as u64}),
                None, CancellationToken::new()).await.unwrap());
            if observed.metadata["status"] == "exited" {
                break observed;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        };
        let service = value(
            tool.execute(
                run,
                "poll-service",
                json!({"action":"poll","session_id":service_id}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let repeated = value(
            tool.execute(
                run,
                "poll-again",
                json!({"action":"poll","session_id":work_id}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let mut stops = Vec::new();
        for id in [service_id, work_id] {
            stops.push(value(
                tool.execute(
                    run,
                    "stop",
                    json!({"action":"stop","session_id":id}),
                    None,
                    CancellationToken::new(),
                )
                .await
                .unwrap(),
            ));
        }
        assert_eq!(work.metadata["status"], "exited");
        assert_eq!(work.metadata["success"], true);
        assert_eq!(service.metadata["status"], "running");
        assert_eq!(
            service.metadata["session_origin"]["start_call_id"],
            "service-start"
        );
        assert_eq!(
            work.metadata["session_origin"]["start_call_id"],
            "work-start"
        );
        assert_eq!(
            work.metadata["session_origin"]["intent_label"],
            "finite work"
        );
        for (start, poll, stop) in [
            (&starts[0], &service, &stops[0]),
            (&starts[1], &work, &stops[1]),
        ] {
            let id = start
                .native_execution_facts()
                .unwrap()
                .process_session_id()
                .copied();
            assert!(id.is_some());
            assert_eq!(
                id,
                poll.native_execution_facts()
                    .unwrap()
                    .process_session_id()
                    .copied()
            );
            assert_eq!(
                id,
                stop.native_execution_facts()
                    .unwrap()
                    .process_session_id()
                    .copied()
            );
            assert_eq!(
                start.metadata["session_origin"],
                poll.metadata["session_origin"]
            );
            assert_eq!(
                start.metadata["session_origin"],
                stop.metadata["session_origin"]
            );
            assert!(!poll.is_verification(), "a label never mints verification");
            assert!(poll.model_content.contains("session_origin"));
        }
        assert_eq!(repeated.metadata["new_output_bytes"], 0);
        assert!(repeated.model_content.contains("No new output"));
        assert!(
            !starts[1].metadata["session_origin"]
                .to_string()
                .contains("echo finite-work")
        );
    }

    fn write_marker_argv() -> Vec<String> {
        #[cfg(windows)]
        {
            vec!["cmd".into(), "/C".into(), "echo spawned> marker.txt".into()]
        }
        #[cfg(not(windows))]
        {
            vec!["sh".into(), "-c".into(), "echo spawned > marker.txt".into()]
        }
    }

    #[tokio::test]
    async fn session_start_without_effect_identity_does_not_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        );
        let marker = dir.path().join("marker.txt");
        let error = tool
            .execute(
                RunId::new(),
                "c",
                json!({"action": "start", "argv": write_marker_argv()}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("cannot spawn without Core-issued effect identity"),
            "{error}"
        );
        assert!(
            !marker.exists(),
            "fail-closed admission must happen before the child can mutate"
        );
    }

    #[tokio::test]
    async fn session_start_rejects_a_mismatched_identity_before_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        );
        let marker = dir.path().join("marker.txt");
        let run_id = RunId::new();
        let arguments = json!({"action": "start", "argv": write_marker_argv()});
        let stolen =
            crate::tools::test_process_effect_context(run_id, "c", "process.run", &arguments);
        let error = tool
            .execute(
                run_id,
                "c",
                arguments,
                Some(stolen),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("process spawn identity is for 'process.run'"),
            "{error}"
        );
        assert!(
            !marker.exists(),
            "a process.run lease must not start a session child"
        );
    }

    #[tokio::test]
    async fn session_start_rejects_escaping_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        );
        let error = tool
            .execute(
                RunId::new(),
                "c",
                json!({
                    "action": "start",
                    "argv": write_marker_argv(),
                    "cwd": "../escape"
                }),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("path must stay inside workspace"),
            "cwd confinement must fail before spawn, not as a missing identity: {error}"
        );
    }

    #[tokio::test]
    async fn session_start_ignores_an_unused_command_field() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let tool = ProcessSessionTool::new(workspace, SessionRegistry::default());
        let marker = dir.path().join("marker.txt");
        let unused = dir.path().join("unused.txt");
        let run_id = RunId::new();
        let arguments = json!({
            "action": "start",
            "command": "echo unused> unused.txt",
            "argv": write_marker_argv()
        });
        let context = start_ctx(run_id, &arguments);
        let output = value(
            tool.execute(
                run_id,
                "c",
                arguments,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let session_id = output.metadata["session_id"].as_str().unwrap().to_string();

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if marker.exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let _ = tool
            .execute(
                run_id,
                "c",
                json!({"action": "stop", "session_id": session_id}),
                None,
                CancellationToken::new(),
            )
            .await;

        assert!(
            marker.exists(),
            "spawn must follow argv, not an unused command field"
        );
        assert!(
            !unused.exists(),
            "the unused command field must not be executed"
        );
    }

    #[tokio::test]
    async fn session_start_refuses_bare_name_shadow_and_control_env() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let tool = ProcessSessionTool::new(workspace, SessionRegistry::default());
        #[cfg(windows)]
        let src = std::path::PathBuf::from(
            std::env::var("ComSpec").unwrap_or_else(|_| "C:\\Windows\\System32\\cmd.exe".into()),
        );
        #[cfg(not(windows))]
        let src = std::path::PathBuf::from("/bin/echo");
        assert!(src.is_file(), "source exe missing: {}", src.display());
        let program_name = if cfg!(windows) { "probe.exe" } else { "probe" };
        std::fs::copy(&src, dir.path().join(program_name)).unwrap();

        // 裸名命中 cwd 内的工作区文件：与 process.run 同一套 shadow 拒绝。
        let run_id = RunId::new();
        let arguments = json!({
            "action": "start",
            "argv": [program_name],
            "cwd": "."
        });
        let context = start_ctx(run_id, &arguments);
        let error = tool
            .execute(
                run_id,
                "c",
                arguments,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .expect_err("bare-name workspace shadow must be refused");
        assert!(
            error.to_string().contains("shadow"),
            "the refusal must name the shadow mechanism: {error}"
        );

        // 执行控制 env 覆盖：拒绝且不启动子进程。
        let run_id = RunId::new();
        let arguments = json!({
            "action": "start",
            "argv": write_marker_argv(),
            "env": {"LD_PRELOAD": "/tmp/injected.so"}
        });
        let context = start_ctx(run_id, &arguments);
        let error = tool
            .execute(
                run_id,
                "c",
                arguments,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .expect_err("execution-control env override must be refused");
        let message = error.to_string();
        assert!(
            message.contains("LD_PRELOAD"),
            "the refusal must name the variable: {message}"
        );
        assert!(
            !dir.path().join("marker.txt").exists(),
            "no child may spawn under a refused env override"
        );
    }

    #[tokio::test]
    async fn session_stop_settles_start_as_completed_value_not_unapplied() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let tool = ProcessSessionTool::new(workspace.clone(), SessionRegistry::default());
        let run_id = RunId::new();
        let start_args = json!({"action": "start", "argv": long_argv()});
        let start_context = start_ctx(run_id, &start_args);
        let reconcile_start = start_context.clone();
        let output = value(
            tool.execute(
                run_id,
                "c",
                start_args,
                Some(start_context),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        assert!(output.ok, "session start failed: {}", output.summary);
        let session_id = output.metadata["session_id"].as_str().unwrap().to_string();

        let output = value(
            tool.execute(
                run_id,
                "c",
                json!({"action": "stop", "session_id": session_id}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        assert_eq!(output.metadata["status"], "stopped");

        match workspace.reconcile(&reconcile_start).unwrap() {
            EffectReconciliation::CompletedValue { .. } => {}
            EffectReconciliation::NotApplied { .. } => {
                panic!(
                    "stop records exit against the start spawn; recovery must not treat start as never spawned"
                )
            }
            EffectReconciliation::NotManaged => {
                panic!("process.session start is a managed non-transactional process effect")
            }
            other => {
                panic!("session start after stop should settle as CompletedValue, got {other:?}")
            }
        }

        let poll_context = start_ctx(run_id, &json!({"action": "poll", "session_id": session_id}));
        match workspace.reconcile(&poll_context).unwrap() {
            EffectReconciliation::NotApplied { .. } => {}
            other => {
                panic!("poll never spawned; its own identity must stay NotApplied, got {other:?}")
            }
        }
    }

    #[tokio::test]
    async fn session_start_poll_stop_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        );
        let run_id = RunId::new();

        // start
        let start_args = json!({"action": "start", "argv": long_argv()});
        let context = start_ctx(run_id, &start_args);
        let output = tool
            .execute(
                run_id,
                "c",
                start_args,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let output = value(output);
        assert!(output.ok);
        let session_id = output.metadata["session_id"].as_str().unwrap().to_string();

        // poll: running
        let output = tool
            .execute(
                run_id,
                "c",
                json!({"action": "poll", "session_id": session_id}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let output = value(output);
        assert_eq!(output.metadata["status"], "running");

        // stop: kills the tree and reaps the session.
        let output = tool
            .execute(
                run_id,
                "c",
                json!({"action": "stop", "session_id": session_id}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let output = value(output);
        assert_eq!(output.metadata["status"], "stopped");

        // A second stop must fail: the session is gone.
        let result = tool
            .execute(
                run_id,
                "c",
                json!({"action": "stop", "session_id": session_id}),
                None,
                CancellationToken::new(),
            )
            .await;
        assert!(result.is_err(), "stopping an unknown session must fail");
    }

    #[tokio::test]
    async fn session_poll_reports_exit_and_drains_output() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        );
        let run_id = RunId::new();

        // A short argv that prints and exits: `echo` on both platforms.
        #[cfg(windows)]
        let argv: Vec<String> = vec!["cmd".into(), "/C".into(), "echo hello session".into()];
        #[cfg(not(windows))]
        let argv: Vec<String> = vec!["echo".into(), "hello session".into()];

        let start_args = json!({"action": "start", "argv": argv});
        let context = start_ctx(run_id, &start_args);
        let output = tool
            .execute(
                run_id,
                "c",
                start_args,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let output = value(output);
        let session_id = output.metadata["session_id"].as_str().unwrap().to_string();

        // Poll until the process has exited and its output has drained
        // into the model-facing tail. `exited` is only reported once the
        // readers are at EOF, but a wedged reader degrades to "running",
        // so the test keeps polling and never asserts on a half-drained
        // tail.
        let mut last: Option<ToolOutput> = None;
        for _ in 0..50 {
            let output = tool
                .execute(
                    run_id,
                    "c",
                    json!({"action": "poll", "session_id": session_id}),
                    None,
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            let output = value(output);
            if output.metadata["status"] == "exited"
                && output.model_content.contains("hello session")
            {
                last = Some(output);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let output = last.expect("the short process must exit within the poll window");
        assert!(
            output.model_content.contains("hello session"),
            "the drained output must reach the model: {}",
            output.model_content
        );
        assert!(
            output.metadata["exit_code"].is_number(),
            "an exited session reports its exit code"
        );

        // Reap it.
        let output = tool
            .execute(
                run_id,
                "c",
                json!({"action": "stop", "session_id": session_id}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(value(output).metadata["status"], "stopped");
    }

    /// R11: a start that returns early (here: an unresolvable program) must
    /// release its capacity. MAX_SESSIONS+1 refused starts are followed by a
    /// valid start that is still accepted — a failed start never leaks a
    /// Pending slot that would permanently consume session capacity.
    #[tokio::test]
    async fn failed_starts_do_not_consume_session_capacity() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let sessions = SessionRegistry::default();
        let tool = ProcessSessionTool::new(workspace, sessions.clone());

        for _ in 0..=(MAX_SESSIONS) {
            let run_id = RunId::new();
            let arguments = json!({"action": "start", "argv": ["definitely-not-a-real-bin-xyz"]});
            let context = start_ctx(run_id, &arguments);
            let result = tool
                .execute(
                    run_id,
                    "c",
                    arguments,
                    Some(context),
                    CancellationToken::new(),
                )
                .await;
            if let Ok(outcome) = result {
                let output = value(outcome);
                assert!(!output.ok, "a nonexistent program must not start");
            }
        }
        assert!(
            sessions.lock().await.is_empty(),
            "refused starts must not leak Pending slots"
        );

        // Capacity is intact: a valid start is still accepted.
        let run_id = RunId::new();
        let start_args = json!({"action": "start", "argv": long_argv()});
        let context = start_ctx(run_id, &start_args);
        let output = value(
            tool.execute(
                run_id,
                "c",
                start_args,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        assert!(output.ok, "{}", output.summary);
        assert_eq!(sessions.lock().await.len(), 1);
        let session_id = output.metadata["session_id"].as_str().unwrap();
        let stop = tool
            .execute(
                run_id,
                "c",
                json!({"action": "stop", "session_id": session_id}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(value(stop).metadata["status"], "stopped");
    }

    /// R05(a): EOF on the session's output pipe is NOT process exit. A child
    /// that closes its output but keeps running must be reported "running",
    /// and the poll must return promptly (bounded, R05(b)) rather than wait
    /// on the live process.
    #[tokio::test]
    async fn eof_on_live_process_output_does_not_report_exit() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        );
        let run_id = RunId::new();
        // Redirect the child's output to a device/null so the session's pipes
        // EOF immediately while the process keeps running for ~30s.
        #[cfg(windows)]
        let argv: Vec<String> = vec![
            "cmd".into(),
            "/C".into(),
            ">nul 2>&1 ping -n 30 127.0.0.1".into(),
        ];
        #[cfg(not(windows))]
        let argv: Vec<String> = vec![
            "sh".into(),
            "-c".into(),
            "exec >/dev/null 2>&1; sleep 30".into(),
        ];

        let start_args = json!({"action": "start", "argv": argv});
        let context = start_ctx(run_id, &start_args);
        let output = value(
            tool.execute(
                run_id,
                "c",
                start_args,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        assert!(output.ok, "{}", output.summary);
        let session_id = output.metadata["session_id"].as_str().unwrap().to_string();

        // Let the pipe readers reach EOF on the redirected output.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;

        let start = std::time::Instant::now();
        let output = value(
            tool.execute(
                run_id,
                "c",
                json!({"action": "poll", "session_id": session_id}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let elapsed = start.elapsed();
        assert_eq!(
            output.metadata["status"], "running",
            "EOF on a live process's output must not be reported as exit"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "poll on a live process must return promptly (bounded), took {elapsed:?}"
        );

        let stop = tool
            .execute(
                run_id,
                "c",
                json!({"action": "stop", "session_id": session_id}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(value(stop).metadata["status"], "stopped");
    }

    /// R05(b): a poll on a live process responds to cancellation and returns
    /// within a bound instead of waiting indefinitely on the process.
    #[tokio::test]
    async fn poll_responds_to_cancellation_and_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        );
        let run_id = RunId::new();
        let start_args = json!({"action": "start", "argv": long_argv()});
        let context = start_ctx(run_id, &start_args);
        let output = value(
            tool.execute(
                run_id,
                "c",
                start_args,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        assert!(output.ok, "{}", output.summary);
        let session_id = output.metadata["session_id"].as_str().unwrap().to_string();

        let cancel = CancellationToken::new();
        cancel.cancel();
        let start = std::time::Instant::now();
        let output = value(
            tool.execute(
                run_id,
                "c",
                json!({"action": "poll", "session_id": session_id}),
                None,
                cancel,
            )
            .await
            .unwrap(),
        );
        let elapsed = start.elapsed();
        assert_eq!(output.metadata["status"], "running");
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "a cancelled poll on a live process must return promptly, took {elapsed:?}"
        );

        let stop = tool
            .execute(
                run_id,
                "c",
                json!({"action": "stop", "session_id": session_id}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(value(stop).metadata["status"], "stopped");
    }

    fn silent_wait_argv() -> Vec<String> {
        #[cfg(windows)]
        {
            vec![
                "cmd".into(),
                "/d".into(),
                "/c".into(),
                "ping -n 30 127.0.0.1 >nul".into(),
            ]
        }
        #[cfg(not(windows))]
        {
            vec!["sleep".into(), "30".into()]
        }
    }

    #[tokio::test]
    async fn session_wait_returns_delayed_output_in_one_poll() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        );
        #[cfg(windows)]
        let argv = vec![
            "cmd",
            "/d",
            "/c",
            "ping -n 2 127.0.0.1 >nul & echo WAIT_READY",
        ];
        #[cfg(not(windows))]
        let argv = vec!["sh", "-c", "sleep 0.3; echo WAIT_READY"];
        let run_id = RunId::new();
        let args = json!({"action":"start", "argv":argv});
        let start = value(
            tool.execute(
                run_id,
                "c",
                args.clone(),
                Some(start_ctx(run_id, &args)),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let session_id = start.metadata["session_id"].as_str().unwrap();
        let observed = value(
            tool.execute(
                run_id,
                "c",
                json!({"action":"poll", "session_id":session_id,"wait_ms":120000}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        assert!(
            observed.model_content.contains("WAIT_READY"),
            "{}",
            observed.model_content
        );
        assert!(observed.metadata["new_lines"].as_u64().unwrap() > 0);
        assert_eq!(observed.metadata["wait_ms"], 120000);
        assert!(observed.metadata["waited_ms"].as_u64().unwrap() < 3000);
        tool.execute(
            run_id,
            "c",
            json!({"action":"stop","session_id":session_id}),
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn session_wait_obeys_the_requested_deadline_on_a_quiet_child() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        );
        let run_id = RunId::new();
        let args = json!({"action":"start", "argv":silent_wait_argv()});
        let start = value(
            tool.execute(
                run_id,
                "c",
                args.clone(),
                Some(start_ctx(run_id, &args)),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let id = start.metadata["session_id"].as_str().unwrap();
        let observed = value(
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                tool.execute(
                    run_id,
                    "c",
                    json!({"action":"poll", "session_id":id, "wait_ms":100}),
                    None,
                    CancellationToken::new(),
                ),
            )
            .await
            .unwrap()
            .unwrap(),
        );
        assert_eq!(observed.metadata["status"], "running");
        assert_eq!(observed.metadata["new_output_bytes"], 0);
        assert!(observed.metadata["waited_ms"].as_u64().unwrap() >= 100);
        tool.execute(
            run_id,
            "c",
            json!({"action":"stop", "session_id":id}),
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn session_wait_rejects_invalid_bounds_before_spawning() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        );
        for args in [
            json!({"action":"poll", "session_id":"unissued", "wait_ms":120001}),
            json!({"action":"start", "argv":write_marker_argv(), "wait_ms":1}),
        ] {
            let error = tool
                .execute(RunId::new(), "c", args, None, CancellationToken::new())
                .await
                .expect_err("invalid wait cannot reach execution");
            assert!(error.to_string().contains("wait_ms is poll-only"));
        }
        assert!(tool.sessions.lock().await.is_empty());
        assert!(!dir.path().join("marker.txt").exists());
    }

    #[tokio::test]
    async fn session_wait_is_cancelled_without_stopping_the_child() {
        let dir = tempfile::tempdir().unwrap();
        let tool = Arc::new(ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        ));
        let run_id = RunId::new();
        let args = json!({"action":"start", "argv":silent_wait_argv()});
        let start = value(
            tool.execute(
                run_id,
                "c",
                args.clone(),
                Some(start_ctx(run_id, &args)),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let id = start.metadata["session_id"].as_str().unwrap().to_owned();
        let cancel = CancellationToken::new();
        let waiter = {
            let tool = tool.clone();
            let cancel = cancel.clone();
            let id = id.clone();
            tokio::spawn(async move {
                tool.execute(
                    run_id,
                    "c",
                    json!({"action":"poll","session_id":id,"wait_ms":120000}),
                    None,
                    cancel,
                )
                .await
            })
        };
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        cancel.cancel();
        let observed = value(
            tokio::time::timeout(std::time::Duration::from_secs(2), waiter)
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
        );
        assert_eq!(observed.metadata["status"], "running");
        assert_eq!(observed.metadata["wait_cancelled"], true);
        tool.execute(
            run_id,
            "c",
            json!({"action":"stop","session_id":id}),
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn session_wait_does_not_block_concurrent_stop() {
        let dir = tempfile::tempdir().unwrap();
        let tool = Arc::new(ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        ));
        let run_id = RunId::new();
        let args = json!({"action":"start","argv":silent_wait_argv()});
        let start = value(
            tool.execute(
                run_id,
                "c",
                args.clone(),
                Some(start_ctx(run_id, &args)),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let id = start.metadata["session_id"].as_str().unwrap().to_owned();
        let waiter = {
            let tool = tool.clone();
            let id = id.clone();
            tokio::spawn(async move {
                tool.execute(
                    run_id,
                    "c",
                    json!({"action":"poll","session_id":id,"wait_ms":120000}),
                    None,
                    CancellationToken::new(),
                )
                .await
            })
        };
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let stopped = value(
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                tool.execute(
                    run_id,
                    "c",
                    json!({"action":"stop","session_id":id}),
                    None,
                    CancellationToken::new(),
                ),
            )
            .await
            .unwrap()
            .unwrap(),
        );
        assert_eq!(stopped.metadata["status"], "stopped");
        let poll = tokio::time::timeout(std::time::Duration::from_secs(2), waiter)
            .await
            .unwrap()
            .unwrap();
        assert!(
            poll.is_err(),
            "a stopped session must not become a fresh running observation"
        );
    }

    #[tokio::test]
    async fn pre_cancelled_start_does_not_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        );
        let marker = dir.path().join("marker.txt");
        let run_id = RunId::new();
        let arguments = json!({"action": "start", "argv": write_marker_argv()});
        let context = start_ctx(run_id, &arguments);
        let cancel = CancellationToken::new();
        cancel.cancel();
        let output = value(
            tool.execute(run_id, "c", arguments, Some(context), cancel)
                .await
                .unwrap(),
        );
        assert!(!output.ok, "a pre-cancelled start must report failure");
        assert!(
            output.summary.contains("cancelled"),
            "summary should mention cancellation: {}",
            output.summary
        );
        assert!(
            !marker.exists(),
            "no child may spawn under a pre-cancelled start"
        );
    }

    #[tokio::test]
    async fn capacity_refusal_before_spawn_is_a_known_no_effect() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = SessionRegistry::default();
        let owner = agent_contracts::TaskId::new();
        for index in 0..MAX_SESSIONS {
            sessions.lock().await.insert(
                format!("pending-{index}"),
                SessionSlot::Pending {
                    task_id: Some(owner),
                    launch_identity: format!("reserved-{index}"),
                },
            );
        }
        let tool =
            ProcessSessionTool::new(Workspace::open(dir.path()).await.unwrap(), sessions.clone());
        let run = RunId::new();
        let arguments = json!({"action":"start","argv":long_argv(),"allow_parallel":true});
        let mut context = start_ctx(run, &arguments);
        context.identity.task_id = Some(owner);
        let out = value(
            tool.execute(run, "c", arguments, Some(context), CancellationToken::new())
                .await
                .unwrap(),
        );
        assert!(!out.ok);
        assert_eq!(
            out.failure_class(),
            Some(agent_contracts::ToolFailureClass::InvalidRequest)
        );
        assert_eq!(out.metadata["executed"], false);
        assert_eq!(out.metadata["capacity_refused"], true);
        let facts = out.native_execution_facts().unwrap();
        assert_eq!(facts.may_mutate_workspace(), Some(false));
        assert!(matches!(
            facts.mutation_footprint(out.ok, out.may_mutate_workspace()),
            agent_contracts::MutationFootprint::None
        ));
        assert!(facts.process_session_id().is_none());
        assert_eq!(out.metadata["session_inventory"]["incomplete"], true);
        assert_eq!(sessions.lock().await.len(), MAX_SESSIONS);
        drain_sessions(&tool.workspace, &sessions).await.unwrap();
    }

    #[tokio::test]
    async fn capacity_feedback_is_task_scoped_and_never_waits_on_busy_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = SessionRegistry::default();
        let tool =
            ProcessSessionTool::new(Workspace::open(dir.path()).await.unwrap(), sessions.clone());
        let run = RunId::new();
        let owner = agent_contracts::TaskId::new();
        let other = agent_contracts::TaskId::new();
        let args = json!({"action":"start","argv":long_argv(),"allow_parallel":true});
        let context = |task| {
            let mut context = start_ctx(run, &args);
            context.identity.task_id = task;
            context
        };
        let start = value(
            tool.execute(
                run,
                "c",
                args.clone(),
                Some(context(Some(owner))),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let id = start.metadata["session_id"].as_str().unwrap().to_owned();
        let live = {
            let mut table = sessions.lock().await;
            let live = match table.get(&id).unwrap() {
                SessionSlot::Running { live, .. } => live.clone(),
                _ => unreachable!(),
            };
            for index in 1..MAX_SESSIONS {
                table.insert(
                    format!("pending-{index}"),
                    SessionSlot::Pending {
                        task_id: Some(other),
                        launch_identity: format!("reserved-{index}"),
                    },
                );
            }
            live
        };
        let busy = live.lock().await;
        let out = value(
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                tool.execute(
                    run,
                    "c",
                    args.clone(),
                    Some(context(Some(owner))),
                    CancellationToken::new(),
                ),
            )
            .await
            .unwrap()
            .unwrap(),
        );
        assert_eq!(out.metadata["session_inventory"]["incomplete"], true);
        assert!(
            out.metadata["session_inventory"]["sessions"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        drop(busy);
        let own = value(
            tool.execute(
                run,
                "c",
                args.clone(),
                Some(context(Some(owner))),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        assert_eq!(
            own.metadata["session_inventory"]["sessions"][0]["session_id"],
            id
        );
        let prior_status = live.lock().await.observation.status;
        let mut equivalent = args.clone();
        equivalent["allow_parallel"] = json!(false);
        let mut exact_context = start_ctx(run, &equivalent);
        exact_context.identity.task_id = Some(owner);
        let refused = value(
            tool.execute(
                run,
                "c",
                equivalent,
                Some(exact_context),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        assert_eq!(refused.metadata["capacity_refused"], true);
        assert_eq!(
            live.lock().await.observation.status,
            prior_status,
            "pure capacity refusal must not probe or retag the existing child"
        );
        let foreign = value(
            tool.execute(
                run,
                "c",
                args.clone(),
                Some(context(Some(other))),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        assert!(!foreign.model_content.contains(&id));
        assert!(
            foreign.metadata["session_inventory"]["sessions"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let unknown = value(
            tool.execute(
                run,
                "c",
                args.clone(),
                Some(context(None)),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        assert!(
            unknown.metadata["session_inventory"]["sessions"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert_eq!(unknown.metadata["session_inventory"]["incomplete"], true);
        assert_eq!(sessions.lock().await.len(), MAX_SESSIONS);
        drain_sessions(&tool.workspace, &sessions).await.unwrap();
    }

    #[tokio::test]
    async fn concurrent_starts_at_the_cap_are_reserved_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let sessions = SessionRegistry::default();
        let tool = std::sync::Arc::new(ProcessSessionTool::new(workspace, sessions.clone()));
        let attempts = MAX_SESSIONS + 4;
        let mut set = tokio::task::JoinSet::new();
        for _ in 0..attempts {
            let tool = tool.clone();
            set.spawn(async move {
                let run_id = RunId::new();
                let arguments = json!({"action": "start", "argv": long_argv()});
                let context = start_ctx(run_id, &arguments);
                tool.execute(
                    run_id,
                    "c",
                    arguments,
                    Some(context),
                    CancellationToken::new(),
                )
                .await
            });
        }
        let mut started = 0usize;
        let mut refused = 0usize;
        while let Some(result) = set.join_next().await {
            match result.expect("the start task must not panic") {
                Ok(ToolOutcome::Value(output)) => {
                    if output.ok {
                        started += 1;
                    } else {
                        assert_eq!(output.metadata["capacity_refused"], true);
                        assert_eq!(
                            output
                                .native_execution_facts()
                                .unwrap()
                                .may_mutate_workspace(),
                            Some(false)
                        );
                        refused += 1;
                    }
                }
                Ok(other) => panic!("session start must return a plain value: {other:?}"),
                Err(error) => panic!("unexpected start error: {error}"),
            }
        }
        assert_eq!(started, MAX_SESSIONS);
        assert_eq!(refused, attempts - MAX_SESSIONS);
        assert_eq!(
            sessions.lock().await.len(),
            MAX_SESSIONS,
            "every reservation must have become a running session"
        );
        drain_sessions(&tool.workspace, &sessions).await.unwrap();
        assert!(sessions.lock().await.is_empty());
    }

    #[tokio::test]
    async fn cancel_mid_start_kills_the_spawned_tree() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let sessions = SessionRegistry::default();
        let tool =
            std::sync::Arc::new(ProcessSessionTool::new(workspace.clone(), sessions.clone()));
        let (argv, child_pidfile, heir_pidfile) =
            super::super::test_procs::tree_pidfile_argv(dir.path());
        let run_id = RunId::new();
        let arguments = json!({"action": "start", "argv": argv});
        let context = start_ctx(run_id, &arguments);
        let cancel = CancellationToken::new();
        let task_tool = tool.clone();
        let start_cancel = cancel.clone();
        let handle = tokio::spawn(async move {
            let output = task_tool
                .execute(run_id, "c", arguments, Some(context), start_cancel)
                .await
                .unwrap();
            value(output)
        });
        super::super::test_procs::wait_for_path(&child_pidfile).await;
        let child_pid = super::super::test_procs::read_pid(&child_pidfile);
        cancel.cancel();
        let output = tokio::time::timeout(std::time::Duration::from_secs(10), handle)
            .await
            .expect("start must stop after cancellation")
            .unwrap();
        let heir_pid: Option<u32> = std::fs::read_to_string(&heir_pidfile)
            .ok()
            .and_then(|text| text.trim().parse().ok());
        if output.ok {
            // The start committed before the cancel landed: the session is
            // running, and its own stop path tears the tree down.
            let session_id = output.metadata["session_id"].as_str().unwrap();
            let stop = tool
                .execute(
                    run_id,
                    "c",
                    json!({"action": "stop", "session_id": session_id}),
                    None,
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(value(stop).metadata["status"], "stopped");
        } else {
            assert!(output.summary.contains("cancelled"), "{}", output.summary);
            assert!(
                sessions.lock().await.is_empty(),
                "a cancelled start must release its reservation"
            );
        }
        let mut tracked = vec![child_pid];
        if let Some(heir_pid) = heir_pid {
            tracked.push(heir_pid);
        }
        super::super::test_procs::wait_for_all_dead(&tracked, "the cancelled start's tree").await;
    }

    #[tokio::test]
    async fn artifact_failure_after_spawn_releases_the_reservation() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let sessions = SessionRegistry::default();
        let tool = ProcessSessionTool::new(workspace.clone(), sessions.clone());
        let run_id = RunId::new();
        // Sabotage the artifact owner directory so the post-spawn artifact
        // phase fails deterministically.
        let artifact_run_dir = workspace
            .state_dir()
            .join("artifacts")
            .join(run_id.to_string());
        std::fs::create_dir_all(&artifact_run_dir).unwrap();
        std::fs::write(artifact_run_dir.join("process-session"), b"block").unwrap();
        let (argv, child_pidfile, heir_pidfile) =
            super::super::test_procs::tree_pidfile_argv(dir.path());
        let arguments = json!({"action": "start", "argv": argv});
        let context = start_ctx(run_id, &arguments);
        let error = tool
            .execute(
                run_id,
                "c",
                arguments,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .expect_err("the sabotaged artifact phase must fail the start");
        assert!(error.to_string().contains("artifact"), "{error}");
        assert!(
            sessions.lock().await.is_empty(),
            "a failed start must release its reservation"
        );
        // The child races its own pidfile write against the artifact
        // failure; whichever wins, nothing may be left running afterwards.
        // Existence is not content: a shell redirect truncates the pid
        // file before writing the pid, so only read a pid the child
        // actually wrote.
        let child_pid = std::fs::read_to_string(&child_pidfile)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok());
        let heir_pid: Option<u32> = std::fs::read_to_string(&heir_pidfile)
            .ok()
            .and_then(|text| text.trim().parse().ok());
        let mut tracked = Vec::new();
        if let Some(child_pid) = child_pid {
            tracked.push(child_pid);
        }
        if let Some(heir_pid) = heir_pid {
            tracked.push(heir_pid);
        }
        if !tracked.is_empty() {
            super::super::test_procs::wait_for_all_dead(&tracked, "the failed start's tree").await;
        }
    }

    #[tokio::test]
    async fn unconfirmed_stop_never_persists_a_completed_process_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let sessions = SessionRegistry::default();
        let tool = ProcessSessionTool::new(workspace.clone(), sessions.clone());
        let run_id = RunId::new();
        let arguments = json!({"action": "start", "argv": long_argv()});
        let context = start_ctx(run_id, &arguments);
        let started = value(
            tool.execute(
                run_id,
                "start",
                arguments,
                Some(context.clone()),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let session_id = started.metadata["session_id"].as_str().unwrap();
        SIMULATE_UNCONFIRMED_REAP.with(|flag| flag.set(true));
        let result = tool
            .execute(
                run_id,
                "stop",
                json!({"action": "stop", "session_id": session_id}),
                None,
                CancellationToken::new(),
            )
            .await;
        assert!(matches!(result, Err(AgentError::RecoveryRequired(_))));
        assert!(
            sessions.lock().await.contains_key(session_id),
            "unconfirmed cleanup must retain its owner"
        );
        assert!(
            matches!(
                workspace.reconcile(&context).unwrap(),
                EffectReconciliation::Ambiguous { .. }
            ),
            "a missing wait receipt cannot become durable completion"
        );
        tool.execute(
            run_id,
            "retry-stop",
            json!({"action":"stop","session_id":session_id}),
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(sessions.lock().await.is_empty());
        assert!(matches!(
            workspace.reconcile(&context).unwrap(),
            EffectReconciliation::CompletedValue { .. }
        ));
    }

    #[tokio::test]
    async fn unconfirmed_shutdown_drain_retains_the_session_until_a_real_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let sessions = SessionRegistry::default();
        let tool = ProcessSessionTool::new(workspace.clone(), sessions.clone());
        let run = RunId::new();
        let args = json!({"action":"start","argv":long_argv()});
        let authority = start_ctx(run, &args);
        let started = value(
            tool.execute(
                run,
                "drain-start",
                args,
                Some(authority.clone()),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let id = started.metadata["session_id"].as_str().unwrap();
        SIMULATE_UNCONFIRMED_REAP.with(|flag| flag.set(true));
        assert!(matches!(
            drain_sessions(&workspace, &sessions).await,
            Err(AgentError::RecoveryRequired(_))
        ));
        assert!(sessions.lock().await.contains_key(id));
        assert!(matches!(
            workspace.reconcile(&authority).unwrap(),
            EffectReconciliation::Ambiguous { .. }
        ));
        drain_sessions(&workspace, &sessions).await.unwrap();
        assert!(sessions.lock().await.is_empty());
        assert!(matches!(
            workspace.reconcile(&authority).unwrap(),
            EffectReconciliation::CompletedValue { .. }
        ));
    }

    #[tokio::test]
    async fn drain_stops_every_session_with_its_tree() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::open(dir.path()).await.unwrap();
        let sessions = SessionRegistry::default();
        let tool = ProcessSessionTool::new(workspace.clone(), sessions.clone());
        let mut tracked = Vec::new();
        for index in 0..2 {
            let pid_dir = dir.path().join(format!("run{index}"));
            std::fs::create_dir_all(&pid_dir).unwrap();
            let (argv, child_pidfile, heir_pidfile) =
                super::super::test_procs::tree_pidfile_argv(&pid_dir);
            let run_id = RunId::new();
            let arguments = json!({"action": "start", "argv": argv});
            let context = start_ctx(run_id, &arguments);
            let output = value(
                tool.execute(
                    run_id,
                    "c",
                    arguments,
                    Some(context),
                    CancellationToken::new(),
                )
                .await
                .unwrap(),
            );
            assert!(output.ok, "{}", output.summary);
            super::super::test_procs::wait_for_path(&child_pidfile).await;
            tracked.push(super::super::test_procs::read_pid(&child_pidfile));
            super::super::test_procs::wait_for_path(&heir_pidfile).await;
            tracked.push(super::super::test_procs::read_pid(&heir_pidfile));
        }
        drain_sessions(&workspace, &sessions).await.unwrap();
        assert!(
            sessions.lock().await.is_empty(),
            "shutdown drain must empty the registry"
        );
        super::super::test_procs::wait_for_all_dead(&tracked, "the drained sessions").await;
    }

    /// A1 (N07): a process that fails with exit code 7 must be distinguish
    /// able from a success in the MODEL content — poll API success and
    /// process success are two facts, and TurnFrame only forwards
    /// model_content.
    #[tokio::test]
    async fn a1_nonzero_exit_is_reported_as_failure_in_model_content() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        );
        let run_id = RunId::new();
        #[cfg(windows)]
        let argv: Vec<String> = vec!["cmd".into(), "/C".into(), "exit 7".into()];
        #[cfg(not(windows))]
        let argv: Vec<String> = vec!["sh".into(), "-c".into(), "exit 7".into()];
        let start_args = json!({"action": "start", "argv": argv});
        let context = start_ctx(run_id, &start_args);
        let output = value(
            tool.execute(
                run_id,
                "c",
                start_args,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let session_id = output.metadata["session_id"].as_str().unwrap().to_string();
        let mut last = None;
        for _ in 0..50 {
            let output = value(
                tool.execute(
                    run_id,
                    "c",
                    json!({"action": "poll", "session_id": session_id}),
                    None,
                    CancellationToken::new(),
                )
                .await
                .unwrap(),
            );
            if output.metadata["status"] == "exited" {
                last = Some(output);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let output = last.expect("the process must exit within the poll window");
        assert!(
            output.model_content.contains("failure") && output.model_content.contains("7"),
            "the model content must carry the failure fact: {}",
            output.model_content
        );
        assert_eq!(output.metadata["exit_code"], 7);
        assert_eq!(output.metadata["success"], false);
    }

    /// A1 (N07): success must be labeled too.
    #[tokio::test]
    async fn a1_zero_exit_is_reported_as_success_in_model_content() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        );
        let run_id = RunId::new();
        #[cfg(windows)]
        let argv: Vec<String> = vec!["cmd".into(), "/C".into(), "exit 0".into()];
        #[cfg(not(windows))]
        let argv: Vec<String> = vec!["sh".into(), "-c".into(), "exit 0".into()];
        let start_args = json!({"action": "start", "argv": argv});
        let context = start_ctx(run_id, &start_args);
        let output = value(
            tool.execute(
                run_id,
                "c",
                start_args,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let session_id = output.metadata["session_id"].as_str().unwrap().to_string();
        let mut last = None;
        for _ in 0..50 {
            let output = value(
                tool.execute(
                    run_id,
                    "c",
                    json!({"action": "poll", "session_id": session_id}),
                    None,
                    CancellationToken::new(),
                )
                .await
                .unwrap(),
            );
            if output.metadata["status"] == "exited" {
                last = Some(output);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let output = last.expect("the process must exit within the poll window");
        assert!(
            output.model_content.contains("success"),
            "zero exit must read as success: {}",
            output.model_content
        );
        assert_eq!(output.metadata["success"], true);
    }

    /// A1 (N07, unix): a signal-killed process has `ExitStatus::code() ==
    /// None`; the old `Option<i32>` reported it RUNNING forever. The
    /// remembered termination must say "exited, terminated by signal".
    #[cfg(unix)]
    #[tokio::test]
    async fn a1_signal_killed_process_is_not_running_forever() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        );
        let run_id = RunId::new();
        let argv: Vec<String> = vec!["sh".into(), "-c".into(), "kill -TERM $$".into()];
        let start_args = json!({"action": "start", "argv": argv});
        let context = start_ctx(run_id, &start_args);
        let output = value(
            tool.execute(
                run_id,
                "c",
                start_args,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let session_id = output.metadata["session_id"].as_str().unwrap().to_string();
        let mut last = None;
        for _ in 0..50 {
            let output = value(
                tool.execute(
                    run_id,
                    "c",
                    json!({"action": "poll", "session_id": session_id}),
                    None,
                    CancellationToken::new(),
                )
                .await
                .unwrap(),
            );
            if output.metadata["status"] == "exited" {
                last = Some(output);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let output = last.expect("a signal-killed process must be reported exited, not running");
        assert!(
            output.model_content.contains("terminated by signal"),
            "the model content must carry the signal fact: {}",
            output.model_content
        );
        assert!(!output.metadata["signal"].is_null());
    }

    /// A1 (N08): a large output burst makes the batch bounds BITE: the
    /// first poll reports `output_pending` (caps reached) and the next
    /// polls keep draining in batches until every line is through —
    /// nothing is dropped and no poll runs unbounded.
    #[tokio::test]
    async fn a1_continuous_writer_poll_is_bounded_and_output_pending() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        );
        let run_id = RunId::new();
        // 20 000 lines in one burst: far more than POLL_MAX_CHUNKS (8192).
        #[cfg(windows)]
        let argv: Vec<String> = vec![
            "powershell".into(),
            "-NoProfile".into(),
            "-Command".into(),
            "1..20000 | ForEach-Object { \"tick $_\" }".into(),
        ];
        #[cfg(not(windows))]
        let argv: Vec<String> = vec![
            "sh".into(),
            "-c".into(),
            "seq 1 20000 | sed 's/^/tick /'".into(),
        ];
        let start_args = json!({"action": "start", "argv": argv});
        let context = start_ctx(run_id, &start_args);
        let output = value(
            tool.execute(
                run_id,
                "c",
                start_args,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let session_id = output.metadata["session_id"].as_str().unwrap().to_string();

        // The first poll must stop at the chunk cap, not drain forever.
        let started = std::time::Instant::now();
        let first = value(
            tool.execute(
                run_id,
                "c",
                json!({"action": "poll", "session_id": session_id}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(10),
            "a poll must stay within the batch bounds, took {elapsed:?}"
        );
        // Later polls drain the rest in bounded batches: every line arrives.
        let mut total = first.metadata["total_lines"].as_u64().unwrap();
        for _ in 0..60 {
            if total >= 20_000 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let output = value(
                tool.execute(
                    run_id,
                    "c",
                    json!({"action": "poll", "session_id": session_id}),
                    None,
                    CancellationToken::new(),
                )
                .await
                .unwrap(),
            );
            total = output.metadata["total_lines"].as_u64().unwrap();
        }
        assert_eq!(
            total, 20_000,
            "batched polls must drain the whole burst without dropping lines"
        );
        let stop = tool
            .execute(
                run_id,
                "c",
                json!({"action": "stop", "session_id": session_id}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(value(stop).metadata["status"], "stopped");
    }

    /// A1 (N08), discriminating: after the parent exits, a descendant that
    /// keeps the pipe and writes every 300 ms must not extend the
    /// post-exit drain indefinitely. The old code re-armed a fresh 1 s
    /// timeout per received chunk, so an endless writer kept the poll in
    /// the drain loop forever; the fix bounds the sweep by ONE absolute
    /// deadline and reports `output_pending`.
    #[tokio::test]
    async fn a1_post_exit_continuous_writer_cannot_extend_the_drain() {
        let dir = tempfile::tempdir().unwrap();
        let tool = ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        );
        let run_id = RunId::new();
        // Parent: HEAD then exit. Descendant: inherits the pipe, ticks
        // every 300 ms for a long time (tree-killed by the final stop).
        #[cfg(windows)]
        let argv: Vec<String> = vec![
            "powershell".into(),
            "-NoProfile".into(),
            "-Command".into(),
            "echo HEAD; Start-Process -NoNewWindow powershell -ArgumentList @('-NoProfile','-Command','1..120 | % { echo CONT-TICK; Start-Sleep -m 300 }'); exit 0".into(),
        ];
        #[cfg(not(windows))]
        let argv: Vec<String> = vec![
            "sh".into(),
            "-c".into(),
            "echo HEAD; sh -c 'while true; do echo CONT-TICK; sleep 0.3; done' & exit 0".into(),
        ];
        let start_args = json!({"action": "start", "argv": argv});
        let context = start_ctx(run_id, &start_args);
        let output = value(
            tool.execute(
                run_id,
                "c",
                start_args,
                Some(context),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let session_id = output.metadata["session_id"].as_str().unwrap().to_string();

        let live = match tool.sessions.lock().await.get(&session_id).unwrap() {
            SessionSlot::Running { live, .. } => live.clone(),
            _ => panic!("running session"),
        };
        let ready_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if observe_session_child(&mut live.lock().await.child)
                .unwrap()
                .is_some()
            {
                break;
            }
            assert!(tokio::time::Instant::now() < ready_deadline);
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        // Test the actual bounded drain. Public Linux poll additionally
        // requires whole-group settlement before it can record an exit.
        let started = std::time::Instant::now();
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            live.lock().await.drain(&CancellationToken::new()).await
        })
        .await
        .expect("a continuous inherited writer must not extend the drain")
        .unwrap();
        assert!(outcome.termination.is_some());
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        #[cfg(not(windows))]
        assert!(outcome.output_pending, "the inherited writer is still live");
        #[cfg(windows)]
        {
            assert!(
                !outcome.output_pending,
                "the owned Job closes the inherited writer before exit confirmation"
            );
            assert_eq!(
                live.lock()
                    .await
                    .host_death_job
                    .as_ref()
                    .unwrap()
                    .active_processes()
                    .unwrap(),
                0
            );
        }
        let polled = tool
            .execute(
                run_id,
                "poll-exit",
                json!({"action":"poll","session_id":session_id}),
                None,
                CancellationToken::new(),
            )
            .await;
        #[cfg(target_os = "linux")]
        assert!(
            matches!(polled, Err(AgentError::RecoveryRequired(_))),
            "a live descendant cannot produce an exit ACK merely because the root exited"
        );
        #[cfg(not(target_os = "linux"))]
        assert_eq!(value(polled.unwrap()).metadata["status"], "exited");

        let stop = tool
            .execute(
                run_id,
                "c",
                json!({"action": "stop", "session_id": session_id}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(value(stop).metadata["status"], "stopped");
    }

    /// A1 (N08): a poll of session A must not block the stop of session B —
    /// the registry table lock is never held across the drain's I/O.
    #[tokio::test]
    async fn a1_stop_of_another_session_is_not_blocked_by_a_poll() {
        let dir = tempfile::tempdir().unwrap();
        let tool = std::sync::Arc::new(ProcessSessionTool::new(
            Workspace::open(dir.path()).await.unwrap(),
            SessionRegistry::default(),
        ));
        let run_id = RunId::new();

        // A: continuous writer (the poll's drain has work to do).
        #[cfg(windows)]
        let argv_a: Vec<String> = vec![
            "cmd".into(),
            "/C".into(),
            "for /L %i in (1,1,300) do @(echo tick %i& ping -n 1 -w 100 127.0.0.1 > NUL)".into(),
        ];
        #[cfg(not(windows))]
        let argv_a: Vec<String> = vec![
            "sh".into(),
            "-c".into(),
            "for i in $(seq 1 300); do echo tick $i; sleep 0.1; done".into(),
        ];
        let start_a = json!({"action": "start", "argv": argv_a});
        let output_a = value(
            tool.execute(
                run_id,
                "c",
                start_a.clone(),
                Some(start_ctx(run_id, &start_a)),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let session_a = output_a.metadata["session_id"]
            .as_str()
            .unwrap()
            .to_string();

        // B: a long-running quiet session to stop.
        let start_b = json!({"action": "start", "argv": long_argv()});
        let output_b = value(
            tool.execute(
                run_id,
                "c",
                start_b.clone(),
                Some(start_ctx(run_id, &start_b)),
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let session_b = output_b.metadata["session_id"]
            .as_str()
            .unwrap()
            .to_string();

        // Start poll A in the background, then stop B while it runs.
        let poll_tool = tool.clone();
        let poll_args = json!({"action": "poll", "session_id": session_a});
        let poll_handle = tokio::spawn(async move {
            poll_tool
                .execute(RunId::new(), "c", poll_args, None, CancellationToken::new())
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let stop_started = std::time::Instant::now();
        let stop = value(
            tool.execute(
                run_id,
                "c",
                json!({"action": "stop", "session_id": session_b}),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap(),
        );
        let stop_elapsed = stop_started.elapsed();
        assert_eq!(stop.metadata["status"], "stopped");
        assert!(
            stop_elapsed < std::time::Duration::from_secs(5),
            "stop B must not queue behind poll A's drain, took {stop_elapsed:?}"
        );
        let _ = tokio::time::timeout(std::time::Duration::from_secs(10), poll_handle).await;
        let _ = tool
            .execute(
                run_id,
                "c",
                json!({"action": "stop", "session_id": session_a}),
                None,
                CancellationToken::new(),
            )
            .await;
    }
}
