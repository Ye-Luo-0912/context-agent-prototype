//! Thin loopback HTTP/1.1 + SSE client for the unified `agent-host` daemon.
//!
//! Preserves every AGENTS.md client boundary:
//! - Enforces loopback-only endpoints (`127.0.0.1`, `localhost`, `[::1]`) and
//!   explicit `Authorization: Bearer` credentials (never guessing auth state).
//! - Consumes typed `RuntimeEventEnvelope` and `WorkSnapshotResponse` contracts
//!   instead of guessing completion, approvals, or recovery from display text.
//! - Keeps response sizes and socket waits strictly bounded.

use std::io::Write as _;
use std::path::Path;
use std::time::Duration;

use agent_contracts::{
    ApprovalDecision, RunId, RuntimeEvent, RuntimeEventEnvelope, TaskId, TurnId,
};
use agent_platform_protocol::{
    ApprovalRespondRequest, TaskSnapshotStatus, WorkContinueReason, WorkSnapshotResponse,
    WorkTurnOutcome, WorkTurnResult,
};
use anyhow::{Context as _, bail};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const HTTP_TIMEOUT: Duration = Duration::from_secs(60);
const SSE_POLL_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Debug, Clone)]
pub struct BackendClient {
    addr: String,
    host_header: String,
    bearer_token: String,
}

impl BackendClient {
    /// Parse a loopback HTTP base URL (`http://127.0.0.1:PORT`,
    /// `http://localhost:PORT`, or `http://[::1]:PORT`) and bind a bearer token.
    pub fn new(base_url: &str, bearer_token: String) -> anyhow::Result<Self> {
        let trimmed = base_url.trim().trim_end_matches('/');
        let rest = trimmed
            .strip_prefix("http://")
            .context("--backend-url must start with http:// (loopback only)")?;
        if rest.contains('/') || rest.contains('?') || rest.contains('#') {
            bail!("--backend-url must be a bare loopback origin http://127.0.0.1:PORT");
        }
        let (host, port_str) = if let Some(after_bracket) = rest.strip_prefix('[') {
            let (h, p) = after_bracket
                .split_once("]:")
                .context("IPv6 --backend-url must have format http://[::1]:PORT")?;
            (h, p)
        } else {
            rest.split_once(':')
                .context("--backend-url must include an explicit :PORT")?
        };
        let is_loopback = matches!(host, "127.0.0.1" | "localhost" | "::1");
        if !is_loopback {
            bail!(
                "refusing non-loopback --backend-url host {host:?}; only 127.0.0.1, localhost, or [::1] are permitted"
            );
        }
        let port: u16 = port_str
            .parse()
            .with_context(|| format!("invalid port in --backend-url: {port_str:?}"))?;
        if bearer_token.len() < 16 || bearer_token.chars().any(char::is_control) {
            bail!("backend bearer token must be at least 16 printable characters");
        }
        let addr = if host == "::1" {
            format!("[::1]:{port}")
        } else {
            format!("{host}:{port}")
        };
        Ok(Self {
            host_header: addr.clone(),
            addr,
            bearer_token,
        })
    }

    pub fn resolve_token(token_file: Option<&Path>) -> anyhow::Result<String> {
        if let Some(path) = token_file {
            let raw = std::fs::read_to_string(path)
                .with_context(|| format!("read --backend-token-file {}", path.display()))?;
            let token = raw.trim().to_owned();
            anyhow::ensure!(!token.is_empty(), "token file {} is empty", path.display());
            return Ok(token);
        }
        if let Ok(token) = std::env::var("AGENT_BACKEND_TOKEN") {
            let trimmed = token.trim().to_owned();
            if !trimmed.is_empty() {
                return Ok(trimmed);
            }
        }
        bail!(
            "backend authentication required: set AGENT_BACKEND_TOKEN or pass --backend-token-file=<path>"
        )
    }

    async fn json_request(
        &self,
        method: &str,
        path_and_query: &str,
        body: Option<&Value>,
    ) -> anyhow::Result<Value> {
        let mut stream = tokio::time::timeout(HTTP_TIMEOUT, TcpStream::connect(&self.addr))
            .await
            .context("timed out connecting to agent-host backend")?
            .with_context(|| format!("connect to agent-host backend at {}", self.addr))?;
        let body_bytes = match body {
            Some(v) => serde_json::to_vec(v)?,
            None => Vec::new(),
        };
        let mut head = format!(
            "{method} {path_and_query} HTTP/1.1\r\n\
             Host: {}\r\n\
             Authorization: Bearer {}\r\n\
             Connection: close\r\n",
            self.host_header, self.bearer_token
        );
        if !body_bytes.is_empty() {
            head.push_str("Content-Type: application/json\r\n");
            head.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
        }
        head.push_str("\r\n");
        let mut wire = head.into_bytes();
        wire.extend_from_slice(&body_bytes);
        tokio::time::timeout(HTTP_TIMEOUT, async {
            stream.write_all(&wire).await?;
            stream.flush().await
        })
        .await
        .context("timed out sending request to backend")??;

        let mut raw = Vec::new();
        let mut chunk = [0u8; 8192];
        let mut header_end: Option<usize> = None;
        let mut expected_total: Option<usize> = None;
        loop {
            if let Some(total) = expected_total
                && raw.len() >= total
            {
                break;
            }
            let n = tokio::time::timeout(HTTP_TIMEOUT, stream.read(&mut chunk))
                .await
                .context("timed out reading response from backend")??;
            if n == 0 {
                break;
            }
            if raw.len() + n > MAX_RESPONSE_BYTES {
                bail!("backend response exceeded {MAX_RESPONSE_BYTES} byte limit");
            }
            raw.extend_from_slice(&chunk[..n]);
            if header_end.is_none()
                && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
            {
                header_end = Some(pos);
                let head_str = std::str::from_utf8(&raw[..pos])
                    .context("non-UTF-8 HTTP response header from backend")?;
                if let Some(len) = head_str.lines().find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.trim()
                        .eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                }) {
                    expected_total = pos.checked_add(4).and_then(|s| s.checked_add(len));
                }
            }
        }
        let split = header_end.context("malformed HTTP response from backend")?;
        if let Some(total) = expected_total
            && raw.len() < total
        {
            bail!(
                "truncated HTTP response body from backend (got {} of {} bytes)",
                raw.len().saturating_sub(split + 4),
                total - (split + 4)
            );
        }
        let head_text = std::str::from_utf8(&raw[..split])
            .context("non-UTF-8 HTTP response header from backend")?;
        let status_line = head_text
            .lines()
            .next()
            .context("missing HTTP status line from backend")?;
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .context("missing HTTP status code")?
            .parse()
            .context("invalid HTTP status code")?;
        let body_end = expected_total.unwrap_or(raw.len()).min(raw.len());
        let body_slice = &raw[split + 4..body_end];
        let payload: Value = if body_slice.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(body_slice).context("backend returned non-JSON response body")?
        };
        if !(200..300).contains(&status) {
            let code = payload["error"].as_str().unwrap_or("backend_error");
            let msg = payload["message"].as_str().unwrap_or(status_line);
            bail!("backend HTTP {status} ({code}): {msg}");
        }
        Ok(payload)
    }

    pub async fn list_sessions(&self, workspace: Option<&Path>) -> anyhow::Result<Value> {
        let mut path = "/v1/sessions".to_owned();
        if let Some(ws) = workspace {
            path.push_str("?workspace=");
            path.push_str(&percent_encode(&ws.to_string_lossy()));
        }
        self.json_request("GET", &path, None).await
    }

    pub async fn search_sessions(
        &self,
        workspace: Option<&Path>,
        query: &str,
        after: Option<&str>,
    ) -> anyhow::Result<Value> {
        let mut params = vec![format!("query={}", percent_encode(query))];
        if let Some(after) = after {
            params.push(format!("after={}", percent_encode(after)));
        }
        if let Some(ws) = workspace {
            params.push(format!(
                "workspace={}",
                percent_encode(&ws.to_string_lossy())
            ));
        }
        self.json_request("GET", &format!("/v1/sessions?{}", params.join("&")), None)
            .await
    }

    pub async fn open_session(
        &self,
        name: &str,
        workspace: Option<&Path>,
        isolated: bool,
        settings: Option<&Path>,
        resume_with_unknown_usage: Option<TaskId>,
        resume_with_model_change: Option<TaskId>,
    ) -> anyhow::Result<Value> {
        let mut body = json!({
            "name": name,
            "isolated": isolated,
        });
        if let Some(ws) = workspace {
            body["workspace"] = json!(ws);
        }
        if let Some(settings) = settings {
            body["settings"] = json!(settings);
        }
        if let Some(task_id) = resume_with_unknown_usage {
            body["resume_with_unknown_usage"] = json!(task_id);
        }
        if let Some(task_id) = resume_with_model_change {
            body["resume_with_model_change"] = json!(task_id);
        }
        self.json_request("POST", "/v1/sessions", Some(&body)).await
    }

    pub async fn snapshot(&self, name: &str) -> anyhow::Result<WorkSnapshotResponse> {
        let path = format!("/v1/sessions/{}/snapshot", percent_encode(name));
        let val = self.json_request("GET", &path, None).await?;
        serde_json::from_value(val).context("decode WorkSnapshotResponse from backend")
    }

    pub async fn submit_turn(&self, name: &str, goal: &str) -> anyhow::Result<Value> {
        let path = format!("/v1/sessions/{}/turns", percent_encode(name));
        let client_request_id = agent_contracts::RunId::new().0.to_string();
        self.json_request(
            "POST",
            &path,
            Some(&json!({"goal": goal, "client_request_id": client_request_id})),
        )
        .await
    }

    pub async fn continue_turn(&self, name: &str) -> anyhow::Result<Value> {
        let path = format!("/v1/sessions/{}/continue", percent_encode(name));
        self.json_request("POST", &path, Some(&json!({}))).await
    }

    pub async fn checkpoint(&self, name: &str) -> anyhow::Result<Value> {
        let path = format!("/v1/sessions/{}/checkpoint", percent_encode(name));
        self.json_request("POST", &path, Some(&json!({}))).await
    }

    pub async fn respond_approval(
        &self,
        name: &str,
        request_id: String,
        decision: ApprovalDecision,
    ) -> anyhow::Result<Value> {
        let path = format!("/v1/sessions/{}/approvals/respond", percent_encode(name));
        let body = serde_json::to_value(ApprovalRespondRequest {
            request_id,
            decision,
        })?;
        self.json_request("POST", &path, Some(&body)).await
    }

    pub async fn review_session(
        &self,
        name: &str,
        settings: Option<&Path>,
    ) -> anyhow::Result<Value> {
        let mut path = format!("/v1/sessions/{}/review", percent_encode(name));
        if let Some(s) = settings {
            path.push_str("?settings=");
            path.push_str(&percent_encode(&s.to_string_lossy()));
        }
        self.json_request("GET", &path, None).await
    }

    pub async fn failure_history(
        &self,
        name: &str,
        settings: Option<&Path>,
        after: Option<&str>,
        turn: Option<TurnId>,
    ) -> anyhow::Result<Value> {
        let mut params = Vec::new();
        if let Some(s) = settings {
            params.push(format!("settings={}", percent_encode(&s.to_string_lossy())));
        }
        if let Some(after) = after {
            params.push(format!("after={}", percent_encode(after)));
        }
        if let Some(turn) = turn {
            params.push(format!("turn={}", percent_encode(&turn.to_string())));
        }
        let mut path = format!("/v1/sessions/{}/failures", percent_encode(name));
        if !params.is_empty() {
            path.push('?');
            path.push_str(&params.join("&"));
        }
        self.json_request("GET", &path, None).await
    }

    pub async fn export_failure(
        &self,
        name: &str,
        settings: Option<&Path>,
        turn: TurnId,
        destination: &Path,
    ) -> anyhow::Result<Value> {
        let path = format!(
            "/v1/sessions/{}/failures/{}/export",
            percent_encode(name),
            percent_encode(&turn.to_string())
        );
        let mut body = json!({"destination": destination});
        if let Some(s) = settings {
            body["settings"] = json!(s);
        }
        self.json_request("POST", &path, Some(&body)).await
    }

    pub async fn delivery_path_action(
        &self,
        name: &str,
        action: &str,
        settings: Option<&Path>,
        path_arg: &Path,
    ) -> anyhow::Result<Value> {
        let url = format!("/v1/sessions/{}/delivery/{action}", percent_encode(name));
        let mut body = json!({"path": path_arg});
        if let Some(s) = settings {
            body["settings"] = json!(s);
        }
        self.json_request("POST", &url, Some(&body)).await
    }

    pub async fn delivery_acceptance_action(
        &self,
        name: &str,
        action: &str,
        settings: Option<&Path>,
        bundle: &Path,
        recipe_id: &str,
    ) -> anyhow::Result<Value> {
        let url = format!("/v1/sessions/{}/delivery/{action}", percent_encode(name));
        let mut body = json!({"path": bundle, "recipe_id": recipe_id});
        if let Some(s) = settings {
            body["settings"] = json!(s);
        }
        self.json_request("POST", &url, Some(&body)).await
    }

    /// Connect to `GET /v1/sessions/{name}/events` and wait until the server
    /// confirms the subscription (`event: subscribed`) so no turn events are missed.
    pub async fn subscribe_events(&self, name: &str) -> anyhow::Result<SseStream> {
        let mut stream = tokio::time::timeout(HTTP_TIMEOUT, TcpStream::connect(&self.addr))
            .await
            .context("timed out connecting to backend SSE stream")?
            .with_context(|| format!("connect to backend SSE at {}", self.addr))?;
        let path = format!("/v1/sessions/{}/events", percent_encode(name));
        let req = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {}\r\n\
             Authorization: Bearer {}\r\n\
             Accept: text/event-stream\r\n\
             Connection: close\r\n\r\n",
            self.host_header, self.bearer_token
        );
        stream.write_all(req.as_bytes()).await?;
        stream.flush().await?;

        let mut buf = Vec::with_capacity(4096);
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            let n = tokio::time::timeout(HTTP_TIMEOUT, stream.read(&mut chunk))
                .await
                .context("timed out waiting for SSE headers")??;
            if n == 0 {
                bail!("backend closed connection before SSE headers");
            }
            buf.extend_from_slice(&chunk[..n]);
        };
        let header_text =
            std::str::from_utf8(&buf[..header_end]).context("non-UTF-8 SSE response headers")?;
        let status_line = header_text
            .lines()
            .next()
            .context("missing SSE status line")?;
        if !status_line.contains(" 200 ") {
            bail!("backend refused SSE stream: {status_line}");
        }
        let leftover = buf[header_end + 4..].to_vec();
        let mut sse = SseStream {
            stream,
            buffer: leftover,
        };
        // Wait for the initial `event: subscribed` frame.
        match sse.next_frame(Duration::from_secs(10)).await? {
            Some(SseFrame::Subscribed) => Ok(sse),
            Some(other) => bail!("unexpected initial SSE frame before subscribed: {other:?}"),
            None => bail!("SSE stream closed before subscribed handshake"),
        }
    }

    /// Execute one goal or `--continue` turn against the managed backend daemon,
    /// streaming typed `RuntimeEventEnvelope`s over SSE and checkpointing on exit.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_turn(
        &self,
        session_name: &str,
        settings: Option<&Path>,
        isolated: bool,
        resume_with_unknown_usage: Option<TaskId>,
        resume_with_model_change: Option<TaskId>,
        goal: Option<&str>,
        continue_goal: bool,
        accept_delivery: bool,
        jsonl: bool,
        interactive_approvals: bool,
    ) -> anyhow::Result<bool> {
        let opened = self
            .open_session(
                session_name,
                None,
                isolated,
                settings,
                resume_with_unknown_usage,
                resume_with_model_change,
            )
            .await?;
        if jsonl {
            writeln!(
                std::io::stdout().lock(),
                "{}",
                json!({"kind": "backend_session", "session": opened})
            )?;
        }
        let mut sse = Some(self.subscribe_events(session_name).await?);
        let submitted = if continue_goal {
            self.continue_turn(session_name).await?
        } else {
            self.submit_turn(
                session_name,
                goal.context("goal or --continue is required")?,
            )
            .await?
        };
        let accepted: AcceptedTurn = serde_json::from_value(submitted.clone())
            .context("backend did not identify the accepted turn")?;
        if jsonl {
            writeln!(
                std::io::stdout().lock(),
                "{}",
                json!({"kind": "goal_started", "value": submitted})
            )?;
        }

        let mut last_approval_prompted: Option<String> = None;
        loop {
            let frame = if let Some(stream) = &mut sse {
                stream.next_frame(SSE_POLL_INTERVAL).await?
            } else {
                tokio::time::sleep(SSE_POLL_INTERVAL).await;
                None
            };
            match frame {
                Some(SseFrame::RuntimeEvent(envelope)) => {
                    if jsonl && !envelope.event.is_live_only() {
                        writeln!(
                            std::io::stdout().lock(),
                            "{}",
                            json!({"kind": "event", "event": &envelope}),
                        )?;
                    }
                    if !matches!(
                        envelope.event,
                        RuntimeEvent::RuntimeCommitBarrier { .. }
                            | RuntimeEvent::TurnCompleted
                            | RuntimeEvent::TurnFailed { .. }
                            | RuntimeEvent::TurnCancelled { .. }
                            | RuntimeEvent::TurnCommitFailed { .. }
                            | RuntimeEvent::TaskCompleted { .. }
                    ) {
                        continue;
                    }
                }
                Some(SseFrame::ResyncRequired(payload)) => {
                    if jsonl {
                        writeln!(
                            std::io::stdout().lock(),
                            "{}",
                            json!({"kind": "event_gap", "resync_required": true, "detail": payload})
                        )?;
                    }
                    sse = None;
                }
                Some(SseFrame::Closed) => sse = None,
                Some(SseFrame::Subscribed) => continue,
                None => {}
            }
            let snap = self.snapshot(session_name).await?;
            if snap
                .last_turn_result
                .is_some_and(|result| accepted.matches(result))
                || snap
                    .active_turn_id
                    .is_some_and(|turn_id| turn_id != accepted.turn_id)
                || (!is_turn_busy(&snap) && snap.pending_approvals.is_empty())
            {
                break;
            }
            if interactive_approvals
                && snap.active_turn_id == Some(accepted.turn_id)
                && let Some(pending) = snap.pending_approvals.first()
                && last_approval_prompted.as_deref() != Some(pending.request_id.as_str())
            {
                let decision = prompt_terminal_approval(
                    &pending.request_id,
                    &pending.call_name,
                    pending.risk.as_str(),
                    pending.target_summary.as_deref(),
                )?;
                self.respond_approval(session_name, pending.request_id.clone(), decision)
                    .await?;
                last_approval_prompted = Some(pending.request_id.clone());
            }
        }

        let checkpoint = self.checkpoint(session_name).await;
        let checkpoint_ok = checkpoint.is_ok();
        let final_snap = self.snapshot(session_name).await?;
        let review: Option<DeliveryReview> = self
            .review_session(session_name, settings)
            .await
            .ok()
            .and_then(|raw| serde_json::from_value(raw).ok());
        let terminal = final_snap
            .last_turn_result
            .filter(|outcome| accepted.matches(*outcome))
            .or_else(|| {
                review
                    .as_ref()
                    .map(|row| row.latest_turn)
                    .filter(|outcome| accepted.matches(*outcome))
            });
        let completed_turn = matches!(terminal, Some(WorkTurnResult::Known {
            run_id, outcome: WorkTurnOutcome::Completed, ..
        }) if run_id == final_snap.run_id);
        let completed = completed_turn
            && final_snap.tasks.iter().any(|t| {
                t.task_id == accepted.task_id && t.status == TaskSnapshotStatus::Completed
            });
        let committed_answer = review.and_then(|row| row.answer_for(&accepted, final_snap.run_id));
        let delivered = committed_answer.is_some();
        let verified_completion_required = opened
            .get("require_verified_completion")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        if jsonl {
            writeln!(
                std::io::stdout().lock(),
                "{}",
                json!({
                    "kind": "goal_result",
                    "task_id": accepted.task_id,
                    "completed": completed,
                    "delivered": delivered,
                    "checkpoint_ok": checkpoint_ok,
                    "verified_completion_required": verified_completion_required,
                    "checkpoint": checkpoint.ok(),
                })
            )?;
        } else if let Some(answer) = &committed_answer {
            writeln!(std::io::stdout().lock(), "{answer}")?;
        } else if !completed {
            eprintln!("No final answer was committed for this turn.");
        }
        Ok(checkpoint_ok
            && (completed || (accept_delivery && !verified_completion_required && delivered)))
    }
}

#[derive(serde::Deserialize)]
struct AcceptedTurn {
    task_id: TaskId,
    turn_id: TurnId,
}

impl AcceptedTurn {
    fn matches(&self, result: WorkTurnResult) -> bool {
        matches!(result, WorkTurnResult::Known { task_id, turn_id, .. }
            if task_id == self.task_id && turn_id == self.turn_id)
    }
}

#[derive(serde::Deserialize)]
struct DeliveryReview {
    latest_turn: WorkTurnResult,
    delivery: DeliveryStatus,
    answer: Option<DeliveredAnswer>,
}

#[derive(PartialEq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum DeliveryStatus {
    Delivered,
    NotDelivered,
    Unconfirmed,
}

#[derive(serde::Deserialize)]
struct DeliveredAnswer {
    turn_id: TurnId,
    addresses_current_instruction: bool,
    position: DeliveryPosition,
    text: String,
}

#[derive(serde::Deserialize)]
struct DeliveryPosition {
    run_id: RunId,
    sequence: u64,
}

impl DeliveryReview {
    fn answer_for(self, accepted: &AcceptedTurn, expected_run: RunId) -> Option<String> {
        let WorkTurnResult::Known {
            run_id,
            turn_id,
            sequence,
            outcome: WorkTurnOutcome::Completed,
            ..
        } = self.latest_turn
        else {
            return None;
        };
        let answer = self.answer?;
        (self.delivery == DeliveryStatus::Delivered
            && accepted.matches(self.latest_turn)
            && run_id == expected_run
            && answer.turn_id == turn_id
            && answer.position.run_id == run_id
            && answer.position.sequence == sequence
            && answer.addresses_current_instruction
            && !answer.text.trim().is_empty())
        .then_some(answer.text)
    }
}

fn prompt_terminal_approval(
    request_id: &str,
    call_name: &str,
    risk: &str,
    target: Option<&str>,
) -> anyhow::Result<ApprovalDecision> {
    let mut err = std::io::stderr().lock();
    writeln!(
        err,
        "\nApproval requested [{request_id}] tool={call_name} risk={risk} target={}",
        target.unwrap_or("unavailable")
    )?;
    write!(err, "Allow once? [y/N]: ")?;
    err.flush()?;
    drop(err);
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    let answer = line.trim().to_ascii_lowercase();
    if matches!(answer.as_str(), "y" | "yes") {
        Ok(ApprovalDecision::Allow)
    } else {
        Ok(ApprovalDecision::Deny)
    }
}

fn is_turn_busy(snap: &WorkSnapshotResponse) -> bool {
    snap.continue_readiness.as_ref().is_some_and(|r| {
        matches!(
            r.reason,
            WorkContinueReason::TurnRunning | WorkContinueReason::CleanupInFlight
        )
    })
}

#[derive(Debug)]
pub enum SseFrame {
    Subscribed,
    RuntimeEvent(Box<RuntimeEventEnvelope>),
    ResyncRequired(Value),
    Closed,
}

pub struct SseStream {
    stream: TcpStream,
    buffer: Vec<u8>,
}

impl SseStream {
    pub async fn next_frame(&mut self, timeout: Duration) -> anyhow::Result<Option<SseFrame>> {
        loop {
            if let Some(frame) = self.take_buffered_frame()? {
                return Ok(Some(frame));
            }
            let mut chunk = [0u8; 4096];
            match tokio::time::timeout(timeout, self.stream.read(&mut chunk)).await {
                Ok(Ok(0)) => return Ok(Some(SseFrame::Closed)),
                Ok(Ok(n)) => {
                    if self.buffer.len() + n > MAX_RESPONSE_BYTES {
                        bail!("SSE frame exceeded buffer limit");
                    }
                    self.buffer.extend_from_slice(&chunk[..n]);
                }
                Ok(Err(error)) => return Err(error.into()),
                Err(_) => return Ok(None),
            }
        }
    }

    fn take_buffered_frame(&mut self) -> anyhow::Result<Option<SseFrame>> {
        loop {
            let delimiter = find_sse_delimiter(&self.buffer);
            let Some((end, skip)) = delimiter else {
                return Ok(None);
            };
            let raw = self.buffer[..end].to_vec();
            self.buffer.drain(..end + skip);
            let text = std::str::from_utf8(&raw).context("non-UTF-8 SSE frame")?;
            let mut event_name = String::new();
            let mut data_lines = Vec::new();
            for line in text.lines() {
                let line = line.trim_end_matches('\r');
                if line.is_empty() || line.starts_with(':') {
                    continue;
                }
                if let Some(v) = line.strip_prefix("event:") {
                    event_name = v.trim().to_owned();
                } else if let Some(v) = line.strip_prefix("data:") {
                    data_lines.push(v.trim_start());
                }
            }
            if data_lines.is_empty() {
                // Keepalive comment or empty frame: continue to next buffered frame.
                continue;
            }
            let data = data_lines.join("\n");
            match event_name.as_str() {
                "subscribed" => {
                    let _: Value = serde_json::from_str(&data)?;
                    return Ok(Some(SseFrame::Subscribed));
                }
                "runtime_event" => {
                    let env: RuntimeEventEnvelope = serde_json::from_str(&data)?;
                    return Ok(Some(SseFrame::RuntimeEvent(Box::new(env))));
                }
                "resync_required" => {
                    let val: Value = serde_json::from_str(&data)?;
                    return Ok(Some(SseFrame::ResyncRequired(val)));
                }
                _ => continue,
            }
        }
    }
}

fn find_sse_delimiter(buf: &[u8]) -> Option<(usize, usize)> {
    let lf = buf.windows(2).position(|w| w == b"\n\n").map(|p| (p, 2));
    let crlf = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|p| (p, 4));
    match (lf, crlf) {
        (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_client_rejects_non_loopback_and_weak_tokens() {
        let token = "0123456789abcdef0123456789abcdef".to_owned();
        assert!(BackendClient::new("http://127.0.0.1:8787", token.clone()).is_ok());
        assert!(BackendClient::new("http://localhost:8787", token.clone()).is_ok());
        assert!(BackendClient::new("http://[::1]:8787", token.clone()).is_ok());
        assert!(BackendClient::new("http://0.0.0.0:8787", token.clone()).is_err());
        assert!(BackendClient::new("http://192.168.1.2:8787", token.clone()).is_err());
        assert!(BackendClient::new("https://127.0.0.1:8787", token.clone()).is_err());
        assert!(BackendClient::new("http://127.0.0.1:8787/v1", token).is_err());
        assert!(BackendClient::new("http://127.0.0.1:8787", "short".into()).is_err());
    }
}
