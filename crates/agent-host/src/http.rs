//! Loopback-only authenticated HTTP/1.1 + SSE gateway over [`BackendDaemon`].
//!
//! Design invariants (fail closed):
//! * Refuses any non-loopback bind address before binding a socket.
//! * Every `/v1/*` route requires `Authorization: Bearer <token>` verified in
//!   constant time. Only `GET /healthz` is unauthenticated and returns strictly
//!   `{"status":"ok"}`.
//! * Request headers (16 KiB, 64 headers) and bodies (`MAX_FRAME_BYTES`, 1 MiB)
//!   are strictly bounded with read timeouts; chunked request bodies are
//!   rejected to keep framing unambiguous.
//! * Every live session operation goes strictly through `WorkControlRouter`
//!   and `agent-platform-protocol` DTOs — never bypassing Core authority or
//!   exposing `CorePort` / raw `RuntimeCommand`.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use agent_contracts::{CancellationToken, TaskId, TurnId};
use agent_platform_protocol::{
    ApprovalRespondRequest, Causality, EnvelopeKind, MessageId, NegotiatedContractProfile,
    PlatformEnvelope, PlatformResponse, ProtocolIdentity, RequestId, Route, WorkActivateRequest,
    WorkArtifactRequest, WorkCancelRequest, WorkChangesRequest, WorkCheckpointRequest,
    WorkContextRequest, WorkContinueRequest, WorkRestoreRequest, WorkSnapshotRequest,
    WorkSteerRequest, WorkSubmitRequest, WorkSubmitResultRequest, WorkSubscribeRequest,
    WorkSuspendRequest, WorkTaskCompletionRequest, WorkTaskDetailRequest,
};
use anyhow::{Context as _, bail};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast};

use crate::daemon::{BackendDaemon, CloseSessionError, OpenSessionRequest, SessionLookupError};
use crate::{MAX_FRAME_BYTES, forward_against_watermark, open_connection_plane};

const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_HEADERS: usize = 64;
const MAX_HTTP_CONNECTIONS: usize = 64;
const MAX_SSE_CONNECTIONS: usize = 32;
const MAX_REJECT_WRITERS: usize = 16;
const HTTP_READ_TIMEOUT: Duration = Duration::from_secs(15);
const HTTP_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_REJECT_WRITE_TIMEOUT: Duration = Duration::from_secs(1);
const SSE_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const SSE_CLOSE_NOTICE_TIMEOUT: Duration = Duration::from_millis(250);
const SSE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Generate a 256-bit random hex bearer token using CSPRNG UUIDv4 bytes.
pub fn generate_bearer_token() -> String {
    let a = agent_contracts::RunId::new().0;
    let b = agent_contracts::RunId::new().0;
    let mut out = String::with_capacity(64);
    for byte in a.as_bytes().iter().chain(b.as_bytes()) {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Configuration for the loopback HTTP/1.1 + SSE gateway.
#[derive(Clone)]
pub struct HttpGatewayConfig {
    pub bind_addr: SocketAddr,
    pub bearer_token: String,
}

impl HttpGatewayConfig {
    pub fn validate(&self) -> anyhow::Result<()> {
        if !self.bind_addr.ip().is_loopback() {
            bail!(
                "refusing non-loopback HTTP bind address {}; bind 127.0.0.1 or [::1]",
                self.bind_addr
            );
        }
        if self.bearer_token.len() < 16 || self.bearer_token.chars().any(char::is_control) {
            bail!("HTTP bearer token must be at least 16 printable characters");
        }
        Ok(())
    }
}

/// Bound listener ready to accept authenticated loopback requests.
pub struct BoundHttpGateway {
    listener: TcpListener,
    local_addr: SocketAddr,
    bearer_token: Arc<str>,
    daemon: Arc<BackendDaemon>,
    stop: Arc<AtomicBool>,
}

impl BoundHttpGateway {
    pub async fn bind(
        config: HttpGatewayConfig,
        daemon: Arc<BackendDaemon>,
        stop: Arc<AtomicBool>,
    ) -> anyhow::Result<Self> {
        config.validate()?;
        let listener = TcpListener::bind(config.bind_addr)
            .await
            .with_context(|| format!("bind HTTP gateway on {}", config.bind_addr))?;
        let local_addr = listener.local_addr()?;
        Ok(Self {
            listener,
            local_addr,
            bearer_token: Arc::from(config.bearer_token),
            daemon,
            stop,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn base_url(&self) -> String {
        match self.local_addr {
            SocketAddr::V4(addr) => format!("http://{addr}"),
            SocketAddr::V6(addr) => format!("http://{addr}"),
        }
    }

    pub async fn serve(self) -> anyhow::Result<()> {
        let request_permits = Arc::new(Semaphore::new(MAX_HTTP_CONNECTIONS));
        let sse_permits = Arc::new(Semaphore::new(MAX_SSE_CONNECTIONS));
        let reject_permits = Arc::new(Semaphore::new(MAX_REJECT_WRITERS));
        let gateway_cancel = CancellationToken::new();
        loop {
            if self.stop.load(Ordering::Relaxed) {
                break;
            }
            match tokio::time::timeout(ACCEPT_POLL_INTERVAL, self.listener.accept()).await {
                Ok(Ok((stream, _peer))) => {
                    let Ok(request_permit) = Arc::clone(&request_permits).try_acquire_owned()
                    else {
                        // Never write synchronously inside the accept loop: a
                        // stalled peer would freeze accept() for the whole
                        // daemon. Offload 503 replies to a small bounded pool
                        // with a tight write timeout, or drop immediately.
                        if let Ok(reject_permit) = Arc::clone(&reject_permits).try_acquire_owned() {
                            tokio::spawn(async move {
                                let _permit = reject_permit;
                                let mut stream = stream;
                                let _ = write_json_response_with_timeout(
                                    &mut stream,
                                    503,
                                    "Service Unavailable",
                                    &json!({"error": "too_many_connections"}),
                                    HTTP_REJECT_WRITE_TIMEOUT,
                                )
                                .await;
                            });
                        }
                        continue;
                    };
                    let daemon = Arc::clone(&self.daemon);
                    let token = Arc::clone(&self.bearer_token);
                    let sse_permits = Arc::clone(&sse_permits);
                    let gateway_cancel = gateway_cancel.clone();
                    tokio::spawn(async move {
                        let _ = handle_connection(
                            stream,
                            daemon,
                            token,
                            request_permit,
                            sse_permits,
                            gateway_cancel,
                        )
                        .await;
                    });
                }
                Ok(Err(error)) => {
                    if self.stop.load(Ordering::Relaxed) {
                        break;
                    }
                    eprintln!("http gateway accept error: {error}");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(_) => continue,
            }
        }
        gateway_cancel.cancel();
        Ok(())
    }
}

struct ParsedHttpRequest {
    method: String,
    path: String,
    query: BTreeMap<String, String>,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

enum ParseError {
    BadRequest(&'static str),
    PayloadTooLarge,
    Timeout,
    Eof,
}

async fn read_http_request(stream: &mut TcpStream) -> Result<ParsedHttpRequest, ParseError> {
    let mut buffer = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    let header_end = loop {
        if let Some(pos) = find_header_end(&buffer) {
            break pos;
        }
        if buffer.len() >= MAX_HEADER_BYTES {
            return Err(ParseError::BadRequest("HTTP headers exceed 16 KiB bound"));
        }
        let read = tokio::time::timeout(HTTP_READ_TIMEOUT, stream.read(&mut chunk))
            .await
            .map_err(|_| ParseError::Timeout)?
            .map_err(|_| ParseError::Eof)?;
        if read == 0 {
            return Err(ParseError::Eof);
        }
        buffer.extend_from_slice(&chunk[..read]);
    };

    let header_bytes = &buffer[..header_end];
    let header_text = std::str::from_utf8(header_bytes)
        .map_err(|_| ParseError::BadRequest("non-UTF-8 header"))?;
    let mut lines = header_text.split("\r\n");
    let request_line = lines
        .next()
        .ok_or(ParseError::BadRequest("missing request line"))?;
    let mut parts = request_line.split(' ');
    let method = parts
        .next()
        .filter(|m| !m.is_empty())
        .ok_or(ParseError::BadRequest("missing HTTP method"))?
        .to_owned();
    let raw_target = parts
        .next()
        .filter(|t| t.starts_with('/'))
        .ok_or(ParseError::BadRequest("invalid request target"))?;
    let version = parts
        .next()
        .ok_or(ParseError::BadRequest("missing HTTP version"))?;
    if !matches!(version, "HTTP/1.1" | "HTTP/1.0") || parts.next().is_some() {
        return Err(ParseError::BadRequest("unsupported HTTP version"));
    }

    let mut headers = BTreeMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if headers.len() >= MAX_HEADERS {
            return Err(ParseError::BadRequest("too many HTTP headers"));
        }
        let (name, value) = line
            .split_once(':')
            .ok_or(ParseError::BadRequest("malformed HTTP header"))?;
        let key = name.trim().to_ascii_lowercase();
        if key.is_empty() {
            return Err(ParseError::BadRequest("empty HTTP header name"));
        }
        if headers.contains_key(&key)
            && matches!(key.as_str(), "content-length" | "authorization" | "host")
        {
            return Err(ParseError::BadRequest("duplicate critical HTTP header"));
        }
        headers.insert(key, value.trim().to_owned());
    }

    if headers.contains_key("transfer-encoding") {
        return Err(ParseError::BadRequest(
            "chunked request bodies are not supported",
        ));
    }

    let content_length: usize = match headers.get("content-length") {
        Some(raw) => raw
            .parse::<usize>()
            .map_err(|_| ParseError::BadRequest("invalid Content-Length"))?,
        None => 0,
    };
    if content_length > MAX_FRAME_BYTES as usize {
        return Err(ParseError::PayloadTooLarge);
    }

    let body_start = header_end + 4;
    let mut body = Vec::with_capacity(content_length);
    if buffer.len() > body_start {
        let already = &buffer[body_start..];
        let take = already.len().min(content_length);
        body.extend_from_slice(&already[..take]);
    }
    while body.len() < content_length {
        let remaining = content_length - body.len();
        let to_read = remaining.min(chunk.len());
        let read = tokio::time::timeout(HTTP_READ_TIMEOUT, stream.read(&mut chunk[..to_read]))
            .await
            .map_err(|_| ParseError::Timeout)?
            .map_err(|_| ParseError::Eof)?;
        if read == 0 {
            return Err(ParseError::BadRequest("truncated request body"));
        }
        body.extend_from_slice(&chunk[..read]);
    }

    let (raw_path, raw_query) = match raw_target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (raw_target, None),
    };
    let mut query = BTreeMap::new();
    if let Some(q) = raw_query {
        for pair in q.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let k = percent_decode(k).ok_or(ParseError::BadRequest("invalid query encoding"))?;
            let v = percent_decode(v).ok_or(ParseError::BadRequest("invalid query encoding"))?;
            query.insert(k, v);
        }
    }

    Ok(ParsedHttpRequest {
        method,
        path: raw_path.to_owned(),
        query,
        headers,
        body,
    })
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|window| window == b"\r\n\r\n")
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' => {
                if i + 2 >= bytes.len() {
                    return None;
                }
                let hi = hex_nibble(bytes[i + 1])?;
                let lo = hex_nibble(bytes[i + 2])?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&a, &b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn authorized(headers: &BTreeMap<String, String>, expected_token: &str) -> bool {
    let Some(header) = headers.get("authorization") else {
        return false;
    };
    let Some(token) = header.strip_prefix("Bearer ") else {
        return false;
    };
    constant_time_eq(token.as_bytes(), expected_token.as_bytes())
}

async fn write_bytes_bounded(
    stream: &mut TcpStream,
    bytes: &[u8],
    timeout: Duration,
) -> std::io::Result<()> {
    tokio::time::timeout(timeout, async {
        stream.write_all(bytes).await?;
        stream.flush().await
    })
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "HTTP write timed out"))?
}

async fn write_sse_bytes_cancellable(
    stream: &mut TcpStream,
    bytes: &[u8],
    timeout: Duration,
    session_cancel: &CancellationToken,
    gateway_cancel: &CancellationToken,
) -> std::io::Result<()> {
    tokio::select! {
        biased;
        _ = session_cancel.cancelled() => Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionAborted,
            "session closed",
        )),
        _ = gateway_cancel.cancelled() => Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionAborted,
            "gateway shutting down",
        )),
        result = write_bytes_bounded(stream, bytes, timeout) => result,
    }
}

async fn write_json_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    body: &Value,
) -> std::io::Result<()> {
    write_json_response_with_timeout(stream, status, reason, body, HTTP_WRITE_TIMEOUT).await
}

async fn write_json_response_with_timeout(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    body: &Value,
    timeout: Duration,
) -> std::io::Result<()> {
    let payload = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: application/json; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\r\n",
        payload.len()
    );
    let mut wire = header.into_bytes();
    wire.extend_from_slice(&payload);
    write_bytes_bounded(stream, &wire, timeout).await?;
    let _ = tokio::time::timeout(Duration::from_millis(500), stream.shutdown()).await;
    Ok(())
}

async fn write_unauthorized(stream: &mut TcpStream) -> std::io::Result<()> {
    let payload = br#"{"error":"unauthorized"}"#;
    let header = format!(
        "HTTP/1.1 401 Unauthorized\r\n\
         WWW-Authenticate: Bearer\r\n\
         Content-Type: application/json; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\r\n",
        payload.len()
    );
    let mut wire = header.into_bytes();
    wire.extend_from_slice(payload);
    write_bytes_bounded(stream, &wire, HTTP_WRITE_TIMEOUT).await?;
    let _ = tokio::time::timeout(Duration::from_millis(500), stream.shutdown()).await;
    Ok(())
}

fn static_route(namespace: &str, operation: &str) -> Route {
    Route::new(namespace, operation).expect("valid static route")
}

fn build_envelope<P>(
    profile: &NegotiatedContractProfile,
    route: Route,
    payload: P,
) -> PlatformEnvelope<P> {
    let message_id = MessageId::new();
    PlatformEnvelope {
        protocol: ProtocolIdentity {
            name: profile.name.clone(),
            version: profile.version,
            active_features: profile.active_features.clone(),
            schema_digest: profile.schema_digest,
        },
        message_id,
        request_id: Some(RequestId::new()),
        kind: EnvelopeKind::Request,
        route,
        work: None,
        causality: Causality::root(message_id),
        payload,
    }
}

fn decode_body<T: DeserializeOwned>(body: &[u8]) -> Result<T, (u16, &'static str, Value)> {
    if body.is_empty() {
        return serde_json::from_slice(b"{}").map_err(|error| {
            (
                400,
                "Bad Request",
                json!({"error": "invalid_json", "message": error.to_string()}),
            )
        });
    }
    serde_json::from_slice(body).map_err(|error| {
        (
            400,
            "Bad Request",
            json!({"error": "invalid_json", "message": error.to_string()}),
        )
    })
}

fn unwrap_platform_response<T: serde::Serialize>(
    result: Result<PlatformEnvelope<PlatformResponse<T>>, impl std::fmt::Display>,
) -> (u16, &'static str, Value) {
    match result {
        Ok(envelope) => match envelope.payload {
            PlatformResponse::Success { value } => (
                200,
                "OK",
                serde_json::to_value(value).unwrap_or_else(|_| json!({})),
            ),
            PlatformResponse::Error { error } => {
                let status = match error.class {
                    agent_platform_protocol::PlatformErrorClass::Protocol => (400, "Bad Request"),
                    agent_platform_protocol::PlatformErrorClass::Domain => {
                        match error.code.as_str() {
                            code if code.contains("unauthorized")
                                || code.contains("forbidden")
                                || code.contains("read_only")
                                || code.contains("capability") =>
                            {
                                (403, "Forbidden")
                            }
                            code if code.contains("not_found") => (404, "Not Found"),
                            code if code.contains("conflict")
                                || code.contains("busy")
                                || code.contains("active") =>
                            {
                                (409, "Conflict")
                            }
                            code if code.contains("unavailable") || code.contains("capacity") => {
                                (503, "Service Unavailable")
                            }
                            _ => (422, "Unprocessable Entity"),
                        }
                    }
                };
                (
                    status.0,
                    status.1,
                    json!({
                        "error": error.code,
                        "class": error.class,
                        "message": error.message,
                        "retry": error.retry,
                        "effect_state": error.effect_state,
                    }),
                )
            }
        },
        Err(error) => (
            400,
            "Bad Request",
            json!({"error": "protocol_error", "message": error.to_string()}),
        ),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HttpWorkSubmitBody {
    goal: String,
    #[serde(default)]
    client_request_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportFailureBody {
    destination: PathBuf,
    #[serde(default)]
    workspace: Option<PathBuf>,
    #[serde(default)]
    settings: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeliveryPathBody {
    path: PathBuf,
    #[serde(default)]
    workspace: Option<PathBuf>,
    #[serde(default)]
    settings: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeliveryAcceptanceBody {
    path: PathBuf,
    recipe_id: String,
    #[serde(default)]
    workspace: Option<PathBuf>,
    #[serde(default)]
    settings: Option<PathBuf>,
}

async fn handle_connection(
    mut stream: TcpStream,
    daemon: Arc<BackendDaemon>,
    bearer_token: Arc<str>,
    request_permit: OwnedSemaphorePermit,
    sse_permits: Arc<Semaphore>,
    gateway_cancel: CancellationToken,
) -> std::io::Result<()> {
    let request = match read_http_request(&mut stream).await {
        Ok(req) => req,
        Err(ParseError::Eof) => return Ok(()),
        Err(ParseError::Timeout) => {
            return write_json_response(
                &mut stream,
                408,
                "Request Timeout",
                &json!({"error": "request_timeout"}),
            )
            .await;
        }
        Err(ParseError::PayloadTooLarge) => {
            return write_json_response(
                &mut stream,
                413,
                "Payload Too Large",
                &json!({"error": "payload_too_large"}),
            )
            .await;
        }
        Err(ParseError::BadRequest(msg)) => {
            return write_json_response(
                &mut stream,
                400,
                "Bad Request",
                &json!({"error": "bad_request", "message": msg}),
            )
            .await;
        }
    };

    // Unauthenticated liveness probe (no sensitive info).
    if request.method == "GET" && request.path == "/healthz" {
        return write_json_response(&mut stream, 200, "OK", &json!({"status": "ok"})).await;
    }

    if !authorized(&request.headers, &bearer_token) {
        return write_unauthorized(&mut stream).await;
    }

    let segments: Vec<String> = match request
        .path
        .trim_start_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .map(percent_decode)
        .collect::<Option<Vec<_>>>()
    {
        Some(segs) => segs,
        None => {
            return write_json_response(
                &mut stream,
                400,
                "Bad Request",
                &json!({"error": "invalid_path_encoding"}),
            )
            .await;
        }
    };
    let seg_refs: Vec<&str> = segments.iter().map(String::as_str).collect();

    // Streaming SSE endpoint uses its own dedicated permit pool and releases
    // the control-plane `request_permit` immediately so long-lived event
    // streams can never starve control-plane HTTP RPCs (health/cancel/delete).
    if request.method == "GET" && matches!(seg_refs.as_slice(), ["v1", "sessions", _, "events"]) {
        let Ok(sse_permit) = sse_permits.try_acquire_owned() else {
            return write_json_response(
                &mut stream,
                503,
                "Service Unavailable",
                &json!({"error": "too_many_sse_connections"}),
            )
            .await;
        };
        drop(request_permit);
        let session_name = seg_refs[2];
        let _sse_permit = sse_permit;
        return handle_sse_events(
            &mut stream,
            &daemon,
            session_name,
            &request.query,
            gateway_cancel,
        )
        .await;
    }

    let (status, reason, payload) = dispatch_json(&daemon, &request, &seg_refs).await;
    let res = write_json_response(&mut stream, status, reason, &payload).await;
    drop(request_permit);
    res
}

async fn handle_sse_events(
    stream: &mut TcpStream,
    daemon: &BackendDaemon,
    session_name: &str,
    query: &BTreeMap<String, String>,
    gateway_cancel: CancellationToken,
) -> std::io::Result<()> {
    let query_workspace = query.get("workspace").map(PathBuf::from);
    let (plane, read_only, session_cancel) = match daemon
        .session_plane_checked(session_name, query_workspace.as_deref())
        .await
    {
        Ok(triple) => triple,
        Err(SessionLookupError::NotOpen) => {
            return write_json_response(
                stream,
                404,
                "Not Found",
                &json!({"error": "session_not_open", "session": session_name}),
            )
            .await;
        }
        Err(SessionLookupError::WorkspaceConflict(message)) => {
            return write_json_response(
                stream,
                409,
                "Conflict",
                &json!({"error": "session_workspace_conflict", "session": session_name, "message": message}),
            )
            .await;
        }
    };
    if session_cancel.is_cancelled() || gateway_cancel.is_cancelled() {
        return write_json_response(
            stream,
            404,
            "Not Found",
            &json!({"error": "session_not_open", "session": session_name}),
        )
        .await;
    }
    let (router, _guard) = match open_connection_plane(&plane, read_only) {
        Ok(pair) => pair,
        Err(error) => {
            return write_json_response(
                stream,
                503,
                "Service Unavailable",
                &json!({"error": "session_unavailable", "message": error.to_string()}),
            )
            .await;
        }
    };
    let replay_after_seq = query
        .get("replay_after_seq")
        .and_then(|raw| raw.parse::<u64>().ok());
    let envelope = build_envelope(
        &plane.profile,
        Route::work_subscribe(),
        WorkSubscribeRequest { replay_after_seq },
    );
    let (response, mut receiver) = match router.subscribe(envelope).await {
        Ok(pair) => pair,
        Err(error) => {
            return write_json_response(
                stream,
                400,
                "Bad Request",
                &json!({"error": "subscribe_failed", "message": error.to_string()}),
            )
            .await;
        }
    };
    let watermark = match &response.payload {
        PlatformResponse::Success { value } => value.watermark,
        PlatformResponse::Error { error } => {
            return write_json_response(
                stream,
                403,
                "Forbidden",
                &json!({"error": error.code, "message": error.message}),
            )
            .await;
        }
    };

    let subscribed_json = serde_json::to_string(&response.payload).unwrap_or_else(|_| "{}".into());
    let initial = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: text/event-stream; charset=utf-8\r\n\
         Cache-Control: no-cache\r\n\
         Connection: close\r\n\r\n\
         event: subscribed\ndata: {subscribed_json}\n\n"
    );
    if write_sse_bytes_cancellable(
        stream,
        initial.as_bytes(),
        SSE_WRITE_TIMEOUT,
        &session_cancel,
        &gateway_cancel,
    )
    .await
    .is_err()
    {
        let _ = tokio::time::timeout(Duration::from_millis(250), stream.shutdown()).await;
        return Ok(());
    }

    loop {
        tokio::select! {
            biased;
            _ = session_cancel.cancelled() => {
                let _ = write_bytes_bounded(
                    stream,
                    b"event: session_closed\ndata: {\"closed\":true}\n\n",
                    SSE_CLOSE_NOTICE_TIMEOUT,
                )
                .await;
                break;
            }
            _ = gateway_cancel.cancelled() => break,
            received = tokio::time::timeout(SSE_KEEPALIVE_INTERVAL, receiver.recv()) => {
                match received {
                    Ok(Ok(envelope)) => {
                        if !forward_against_watermark(&envelope, watermark) {
                            continue;
                        }
                        let seq = envelope.seq;
                        let data = serde_json::to_string(&envelope).unwrap_or_else(|_| "{}".into());
                        let frame = format!("event: runtime_event\nid: {seq}\ndata: {data}\n\n");
                        if write_sse_bytes_cancellable(
                            stream,
                            frame.as_bytes(),
                            SSE_WRITE_TIMEOUT,
                            &session_cancel,
                            &gateway_cancel,
                        )
                        .await
                        .is_err()
                        {
                            break;
                        }
                    }
                    Ok(Err(broadcast::error::RecvError::Lagged(skipped))) => {
                        let data = json!({"skipped": skipped, "resync_required": true}).to_string();
                        let frame = format!("event: resync_required\ndata: {data}\n\n");
                        let _ = write_sse_bytes_cancellable(
                            stream,
                            frame.as_bytes(),
                            SSE_CLOSE_NOTICE_TIMEOUT,
                            &session_cancel,
                            &gateway_cancel,
                        )
                        .await;
                        break;
                    }
                    Ok(Err(broadcast::error::RecvError::Closed)) => break,
                    Err(_) => {
                        if write_sse_bytes_cancellable(
                            stream,
                            b": keepalive\n\n",
                            SSE_WRITE_TIMEOUT,
                            &session_cancel,
                            &gateway_cancel,
                        )
                        .await
                        .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        }
    }
    let _ = tokio::time::timeout(Duration::from_millis(250), stream.shutdown()).await;
    Ok(())
}

async fn dispatch_json(
    daemon: &BackendDaemon,
    request: &ParsedHttpRequest,
    segments: &[&str],
) -> (u16, &'static str, Value) {
    let method = request.method.as_str();
    let query_workspace = request.query.get("workspace").map(PathBuf::from);
    let query_settings = request.query.get("settings").map(PathBuf::from);

    match (method, segments) {
        ("GET", ["v1", "health"]) => {
            let health = daemon.health().await;
            (
                200,
                "OK",
                serde_json::to_value(health).unwrap_or_else(|_| json!({})),
            )
        }
        ("GET", ["v1", "sessions"]) => {
            let ws = query_workspace.as_deref();
            if let Some(q) = request.query.get("query") {
                let after = request.query.get("after").map(String::as_str);
                match daemon.search_sessions(ws, q, after).await {
                    Ok(page) => (
                        200,
                        "OK",
                        json!({
                            "workspace": ws.unwrap_or(&daemon.config().default_workspace),
                            "search": page,
                        }),
                    ),
                    Err(error) => (
                        400,
                        "Bad Request",
                        json!({"error": "search_failed", "message": error.to_string()}),
                    ),
                }
            } else {
                match daemon.list_sessions(ws).await {
                    Ok(sessions) => (
                        200,
                        "OK",
                        json!({
                            "workspace": ws.unwrap_or(&daemon.config().default_workspace),
                            "sessions": sessions,
                        }),
                    ),
                    Err(error) => (
                        500,
                        "Internal Server Error",
                        json!({"error": "list_failed", "message": error.to_string()}),
                    ),
                }
            }
        }
        ("POST", ["v1", "sessions"]) => {
            let req: OpenSessionRequest = match decode_body(&request.body) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            match daemon.open_session(req).await {
                Ok(info) => (
                    200,
                    "OK",
                    serde_json::to_value(info).unwrap_or_else(|_| json!({})),
                ),
                Err(error) => (
                    400,
                    "Bad Request",
                    json!({"error": "session_open_failed", "message": error.to_string()}),
                ),
            }
        }
        ("DELETE", ["v1", "sessions", name]) => {
            match daemon
                .close_session_checked(name, query_workspace.as_deref())
                .await
            {
                Ok(true) => (200, "OK", json!({"closed": true, "session": name})),
                Ok(false) => (
                    404,
                    "Not Found",
                    json!({"error": "session_not_open", "session": name}),
                ),
                Err(CloseSessionError::WorkspaceConflict(message)) => (
                    409,
                    "Conflict",
                    json!({"error": "session_workspace_conflict", "session": name, "message": message}),
                ),
                Err(CloseSessionError::AttachedPrimary) => (
                    409,
                    "Conflict",
                    json!({
                        "error": "session_attached",
                        "session": name,
                        "message": "cannot close host-attached primary session over HTTP"
                    }),
                ),
                Err(CloseSessionError::ShutdownFailed(error)) => (
                    500,
                    "Internal Server Error",
                    json!({"error": "session_close_failed", "message": error.to_string()}),
                ),
            }
        }
        // Offline/live unified review, failures, and delivery routes
        ("GET", ["v1", "sessions", name, "review"]) => {
            match daemon
                .review_session(name, query_workspace.as_deref(), query_settings.as_deref())
                .await
            {
                Ok(report) => (
                    200,
                    "OK",
                    serde_json::to_value(report).unwrap_or_else(|_| json!({})),
                ),
                Err(error) => (
                    400,
                    "Bad Request",
                    json!({"error": "review_failed", "message": error.to_string()}),
                ),
            }
        }
        ("GET", ["v1", "sessions", name, "failures"]) => {
            let after = request.query.get("after").map(String::as_str);
            let turn = match request.query.get("turn") {
                Some(raw) => match raw.parse::<TurnId>() {
                    Ok(id) => Some(id),
                    Err(error) => {
                        return (
                            400,
                            "Bad Request",
                            json!({"error": "invalid_turn_id", "message": error.to_string()}),
                        );
                    }
                },
                None => None,
            };
            match daemon
                .failure_history(
                    name,
                    query_workspace.as_deref(),
                    query_settings.as_deref(),
                    after,
                    turn,
                )
                .await
            {
                Ok(page) => (
                    200,
                    "OK",
                    serde_json::to_value(page).unwrap_or_else(|_| json!({})),
                ),
                Err(error) => (
                    400,
                    "Bad Request",
                    json!({"error": "failures_failed", "message": error.to_string()}),
                ),
            }
        }
        ("POST", ["v1", "sessions", name, "failures", turn_raw, "export"]) => {
            let turn = match turn_raw.parse::<TurnId>() {
                Ok(id) => id,
                Err(error) => {
                    return (
                        400,
                        "Bad Request",
                        json!({"error": "invalid_turn_id", "message": error.to_string()}),
                    );
                }
            };
            let body: ExportFailureBody = match decode_body(&request.body) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            match daemon
                .export_failure(
                    name,
                    body.workspace.as_deref(),
                    body.settings.as_deref(),
                    turn,
                    &body.destination,
                )
                .await
            {
                Ok(receipt) => (
                    200,
                    "OK",
                    serde_json::to_value(receipt).unwrap_or_else(|_| json!({})),
                ),
                Err(error) => (
                    400,
                    "Bad Request",
                    json!({"error": "failure_export_failed", "message": error.to_string()}),
                ),
            }
        }
        ("POST", ["v1", "sessions", name, "delivery", "export"]) => {
            let body: DeliveryPathBody = match decode_body(&request.body) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            match daemon
                .export_delivery(
                    name,
                    body.workspace.as_deref(),
                    body.settings.as_deref(),
                    &body.path,
                )
                .await
            {
                Ok(receipt) => (
                    200,
                    "OK",
                    serde_json::to_value(receipt).unwrap_or_else(|_| json!({})),
                ),
                Err(error) => (
                    400,
                    "Bad Request",
                    json!({"error": "delivery_export_failed", "message": error.to_string()}),
                ),
            }
        }
        ("POST", ["v1", "sessions", name, "delivery", "verify"]) => {
            let body: DeliveryPathBody = match decode_body(&request.body) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            match daemon
                .verify_delivery(
                    name,
                    body.workspace.as_deref(),
                    body.settings.as_deref(),
                    &body.path,
                )
                .await
            {
                Ok(receipt) => (
                    200,
                    "OK",
                    serde_json::to_value(receipt).unwrap_or_else(|_| json!({})),
                ),
                Err(error) => (
                    400,
                    "Bad Request",
                    json!({"error": "delivery_verify_failed", "message": error.to_string()}),
                ),
            }
        }
        ("POST", ["v1", "sessions", name, "delivery", "validate"]) => {
            let body: DeliveryAcceptanceBody = match decode_body(&request.body) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            match daemon
                .validate_delivery(
                    name,
                    body.workspace.as_deref(),
                    body.settings.as_deref(),
                    &body.path,
                    &body.recipe_id,
                )
                .await
            {
                Ok(report) => (
                    200,
                    "OK",
                    serde_json::to_value(report).unwrap_or_else(|_| json!({})),
                ),
                Err(error) => (
                    400,
                    "Bad Request",
                    json!({"error": "delivery_validate_failed", "message": error.to_string()}),
                ),
            }
        }
        ("POST", ["v1", "sessions", name, "delivery", "acceptance"]) => {
            let body: DeliveryAcceptanceBody = match decode_body(&request.body) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            match daemon
                .check_delivery_acceptance(
                    name,
                    body.workspace.as_deref(),
                    body.settings.as_deref(),
                    &body.path,
                    &body.recipe_id,
                )
                .await
            {
                Ok(report) => (
                    200,
                    "OK",
                    serde_json::to_value(report).unwrap_or_else(|_| json!({})),
                ),
                Err(error) => (
                    400,
                    "Bad Request",
                    json!({"error": "delivery_acceptance_failed", "message": error.to_string()}),
                ),
            }
        }
        // Live session work-control routes (routed strictly via WorkControlRouter)
        (method, ["v1", "sessions", name, rest @ ..]) if !rest.is_empty() => {
            dispatch_live_session_route(daemon, name, method, rest, request).await
        }
        _ => (
            404,
            "Not Found",
            json!({"error": "route_not_found", "path": request.path}),
        ),
    }
}

async fn dispatch_live_session_route(
    daemon: &BackendDaemon,
    name: &str,
    method: &str,
    rest: &[&str],
    request: &ParsedHttpRequest,
) -> (u16, &'static str, Value) {
    let query_workspace = request.query.get("workspace").map(PathBuf::from);
    let (plane, read_only, _cancel) = match daemon
        .session_plane_checked(name, query_workspace.as_deref())
        .await
    {
        Ok(triple) => triple,
        Err(SessionLookupError::NotOpen) => {
            return (
                404,
                "Not Found",
                json!({"error": "session_not_open", "session": name}),
            );
        }
        Err(SessionLookupError::WorkspaceConflict(message)) => {
            return (
                409,
                "Conflict",
                json!({"error": "session_workspace_conflict", "session": name, "message": message}),
            );
        }
    };
    let (router, _guard) = match open_connection_plane(&plane, read_only) {
        Ok(pair) => pair,
        Err(error) => {
            return (
                503,
                "Service Unavailable",
                json!({"error": "session_unavailable", "message": error.to_string()}),
            );
        }
    };
    let profile = &plane.profile;

    match (method, rest) {
        ("GET", ["snapshot"]) => {
            let env = build_envelope(
                profile,
                static_route("work", "snapshot_with_turn_result"),
                WorkSnapshotRequest {},
            );
            unwrap_platform_response(router.snapshot_with_active_turn(env).await)
        }
        ("POST", ["turns"]) => {
            let body: HttpWorkSubmitBody = match decode_body(&request.body) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            let payload = WorkSubmitRequest {
                goal: body.goal,
                client_request_id: body
                    .client_request_id
                    .unwrap_or_else(|| RequestId::new().to_string()),
            };
            let env = build_envelope(profile, Route::work_submit(), payload);
            unwrap_platform_response(router.submit_with_turn(env).await)
        }
        ("POST", ["turns", "result"]) => {
            let payload: WorkSubmitResultRequest = match decode_body(&request.body) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            let env = build_envelope(profile, Route::work_submit_result(), payload);
            unwrap_platform_response(router.submit_result(env).await)
        }
        ("POST", ["steer"]) => {
            let payload: WorkSteerRequest = match decode_body(&request.body) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            let env = build_envelope(profile, Route::work_steer(), payload);
            unwrap_platform_response(router.steer(env).await)
        }
        ("POST", ["continue"]) => {
            let payload: WorkContinueRequest = match decode_body(&request.body) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            let env = build_envelope(profile, Route::work_continue(), payload);
            unwrap_platform_response(router.continue_work_with_turn(env).await)
        }
        ("POST", ["cancel"]) => {
            let payload: WorkCancelRequest = match decode_body(&request.body) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            let env = build_envelope(profile, Route::work_cancel(), payload);
            unwrap_platform_response(router.cancel(env).await)
        }
        ("POST", ["activate"]) => {
            let payload: WorkActivateRequest = match decode_body(&request.body) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            let env = build_envelope(profile, Route::work_activate(), payload);
            unwrap_platform_response(router.activate(env).await)
        }
        ("POST", ["suspend"]) => {
            let payload: WorkSuspendRequest = match decode_body(&request.body) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            let env = build_envelope(profile, Route::work_suspend(), payload);
            unwrap_platform_response(router.suspend(env).await)
        }
        ("POST", ["complete"]) => {
            let payload: WorkTaskCompletionRequest = match decode_body(&request.body) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            let env = build_envelope(profile, Route::work_task_completion(), payload);
            unwrap_platform_response(router.task_completion(env).await)
        }
        ("GET", ["tasks", task_raw]) => {
            let task_id = match task_raw.parse::<TaskId>() {
                Ok(id) => id,
                Err(error) => {
                    return (
                        400,
                        "Bad Request",
                        json!({"error": "invalid_task_id", "message": error.to_string()}),
                    );
                }
            };
            let env = build_envelope(
                profile,
                Route::work_task_detail(),
                WorkTaskDetailRequest { task_id },
            );
            unwrap_platform_response(router.task_detail(env).await)
        }
        ("GET", ["tasks", task_raw, "verification"]) => {
            let task_id = match task_raw.parse::<TaskId>() {
                Ok(id) => id,
                Err(error) => {
                    return (
                        400,
                        "Bad Request",
                        json!({"error": "invalid_task_id", "message": error.to_string()}),
                    );
                }
            };
            let env = build_envelope(
                profile,
                static_route("work", "task_verification_v2"),
                WorkTaskDetailRequest { task_id },
            );
            unwrap_platform_response(router.task_verification(env).await)
        }
        ("GET", ["tasks", task_raw, "verification-actions"]) => {
            let task_id = match task_raw.parse::<TaskId>() {
                Ok(id) => id,
                Err(error) => {
                    return (
                        400,
                        "Bad Request",
                        json!({"error": "invalid_task_id", "message": error.to_string()}),
                    );
                }
            };
            let env = build_envelope(
                profile,
                static_route("work", "task_verification_actions_v1"),
                WorkTaskDetailRequest { task_id },
            );
            unwrap_platform_response(router.task_verification_actions(env).await)
        }
        ("GET", ["changes"]) => {
            let limit = request
                .query
                .get("limit")
                .and_then(|v| v.parse::<usize>().ok());
            let after_tx = request.query.get("after_tx").cloned();
            let env = build_envelope(
                profile,
                Route::work_changes(),
                WorkChangesRequest { limit, after_tx },
            );
            unwrap_platform_response(router.changes(env).await)
        }
        ("GET", ["context"]) => {
            let limit = request
                .query
                .get("limit")
                .and_then(|v| v.parse::<u32>().ok());
            let env = build_envelope(profile, Route::work_context(), WorkContextRequest { limit });
            unwrap_platform_response(router.context(env).await)
        }
        ("POST", ["artifact"]) => {
            let payload: WorkArtifactRequest = match decode_body(&request.body) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            let env = build_envelope(profile, Route::work_artifact(), payload);
            unwrap_platform_response(router.artifact(env).await)
        }
        ("POST", ["checkpoint"]) => {
            let env = build_envelope(profile, Route::work_checkpoint(), WorkCheckpointRequest {});
            unwrap_platform_response(router.checkpoint(env).await)
        }
        ("POST", ["restore"]) => {
            let payload: WorkRestoreRequest = match decode_body(&request.body) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            let env = build_envelope(profile, Route::work_restore(), payload);
            unwrap_platform_response(router.restore(env).await)
        }
        ("POST", ["approvals", "respond"]) => {
            let payload: ApprovalRespondRequest = match decode_body(&request.body) {
                Ok(v) => v,
                Err(resp) => return resp,
            };
            let env = build_envelope(profile, Route::approval_respond(), payload);
            unwrap_platform_response(router.respond(env).await)
        }
        _ => (
            404,
            "Not Found",
            json!({"error": "route_not_found", "path": request.path}),
        ),
    }
}

/// Write a newly generated bearer token to an operator-owned private file
/// (mode 0600 on Unix) so automation never has to read secrets from argv/logs.
pub fn write_private_token_file(path: &Path, token: &str) -> anyhow::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(token.as_bytes())?;
        file.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, token.as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::DaemonConfig;
    use agent_compose::ContextPolicy;

    async fn http_exchange(
        addr: SocketAddr,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<&str>,
    ) -> (u16, Value) {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let body_bytes = body.unwrap_or("").as_bytes();
        let mut req = format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\n");
        if let Some(tok) = token {
            req.push_str(&format!("Authorization: Bearer {tok}\r\n"));
        }
        if !body_bytes.is_empty() {
            req.push_str("Content-Type: application/json\r\n");
            req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
        }
        req.push_str("Connection: close\r\n\r\n");
        stream.write_all(req.as_bytes()).await.unwrap();
        if !body_bytes.is_empty() {
            stream.write_all(body_bytes).await.unwrap();
        }
        stream.flush().await.unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let text = String::from_utf8(raw).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        let status: u16 = head
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        (status, serde_json::from_str(body).unwrap())
    }

    #[test]
    fn non_loopback_bind_is_refused_fail_closed() {
        let config = HttpGatewayConfig {
            bind_addr: "0.0.0.0:8787".parse().unwrap(),
            bearer_token: generate_bearer_token(),
        };
        assert!(config.validate().is_err());
    }

    #[tokio::test]
    async fn unified_daemon_serves_auth_multi_session_sse_and_review() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("project");
        let sessions_root = dir.path().join("sessions");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&sessions_root).unwrap();
        std::fs::write(workspace.join("hello.txt"), "hello world\n").unwrap();

        let daemon = Arc::new(
            BackendDaemon::new(DaemonConfig {
                default_workspace: workspace.clone(),
                sessions_root: sessions_root.clone(),
                default_settings: None,
                context_policy: ContextPolicy::Rolling,
                system_policy_file: None,
                max_rounds: Some(4),
                read_only: false,
                cargo_test_targets: Vec::new(),
                ipc_endpoint: None,
                http_bind: Some("127.0.0.1:0".into()),
            })
            .with_model_override(Arc::new(agent_compose::MockModelTransport)),
        );
        let token = generate_bearer_token();
        let stop = Arc::new(AtomicBool::new(false));
        let gateway = BoundHttpGateway::bind(
            HttpGatewayConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                bearer_token: token.clone(),
            },
            Arc::clone(&daemon),
            Arc::clone(&stop),
        )
        .await
        .unwrap();
        let addr = gateway.local_addr();
        let server = tokio::spawn(async move { gateway.serve().await.unwrap() });

        // 1. /healthz works without auth; /v1/health fails closed without auth.
        let (status, healthz) = http_exchange(addr, "GET", "/healthz", None, None).await;
        assert_eq!(status, 200);
        assert_eq!(healthz["status"], "ok");

        let (status, _) = http_exchange(addr, "GET", "/v1/health", None, None).await;
        assert_eq!(status, 401);
        let (status, _) = http_exchange(addr, "GET", "/v1/health", Some("wrong-token"), None).await;
        assert_eq!(status, 401);

        let (status, health) = http_exchange(addr, "GET", "/v1/health", Some(&token), None).await;
        assert_eq!(status, 200);
        assert_eq!(health["status"], "ok");
        assert_eq!(health["active_sessions"].as_array().unwrap().len(), 0);

        // 2. Open two independent managed sessions simultaneously in one daemon.
        let (status, s1) = http_exchange(
            addr,
            "POST",
            "/v1/sessions",
            Some(&token),
            Some(r#"{"name":"alpha"}"#),
        )
        .await;
        assert_eq!(status, 200, "{s1}");
        assert_eq!(s1["name"], "alpha");

        let (status, s2) = http_exchange(
            addr,
            "POST",
            "/v1/sessions",
            Some(&token),
            Some(r#"{"name":"beta"}"#),
        )
        .await;
        assert_eq!(status, 200, "{s2}");
        assert_eq!(s2["name"], "beta");

        // 3. Listing shows both sessions as active.
        let (status, listed) = http_exchange(addr, "GET", "/v1/sessions", Some(&token), None).await;
        assert_eq!(status, 200, "{listed}");
        let rows = listed["sessions"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row["active"] == true));

        // 4. Snapshot, SSE subscribe, live turn submission + streaming, and review.
        let (status, snap) = http_exchange(
            addr,
            "GET",
            "/v1/sessions/alpha/snapshot",
            Some(&token),
            None,
        )
        .await;
        assert_eq!(status, 200, "{snap}");
        assert!(snap.get("watermark").is_some(), "{snap}");
        assert!(snap.get("run_id").is_some(), "{snap}");

        let mut sse = TcpStream::connect(addr).await.unwrap();
        let sse_req = format!(
            "GET /v1/sessions/alpha/events HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        );
        sse.write_all(sse_req.as_bytes()).await.unwrap();
        sse.flush().await.unwrap();
        let mut sse_buf = Vec::new();
        let mut sse_chunk = [0u8; 2048];
        let mut subscribed_seen = false;
        while !subscribed_seen {
            let n = tokio::time::timeout(Duration::from_secs(3), sse.read(&mut sse_chunk))
                .await
                .unwrap()
                .unwrap();
            assert!(n > 0);
            sse_buf.extend_from_slice(&sse_chunk[..n]);
            let text = String::from_utf8_lossy(&sse_buf);
            if text.contains("event: subscribed") {
                assert!(text.contains("text/event-stream"), "{text}");
                subscribed_seen = true;
            }
        }

        // Submit a live turn over HTTP and observe TurnCompleted over SSE.
        let (status, submitted) = http_exchange(
            addr,
            "POST",
            "/v1/sessions/alpha/turns",
            Some(&token),
            Some(r#"{"goal":"Inspect hello.txt and summarize"}"#),
        )
        .await;
        assert_eq!(status, 200, "{submitted}");

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut turn_completed = false;
        while !turn_completed && tokio::time::Instant::now() < deadline {
            let n = tokio::time::timeout(Duration::from_secs(3), sse.read(&mut sse_chunk))
                .await
                .unwrap()
                .unwrap();
            assert!(n > 0, "SSE stream closed before turn_completed");
            sse_buf.extend_from_slice(&sse_chunk[..n]);
            let text = String::from_utf8_lossy(&sse_buf);
            if text.contains("event: runtime_event")
                && (text.contains(r#""type":"turn_completed""#)
                    || text.contains(r#""TurnCompleted""#))
            {
                turn_completed = true;
            }
        }
        assert!(
            turn_completed,
            "expected TurnCompleted over SSE, got: {}",
            String::from_utf8_lossy(&sse_buf)
        );
        drop(sse);

        // Save a verified checkpoint via HTTP route so review has a committed task.
        let (status, cp) = http_exchange(
            addr,
            "POST",
            "/v1/sessions/alpha/checkpoint",
            Some(&token),
            Some("{}"),
        )
        .await;
        assert_eq!(status, 200, "{cp}");

        // 5. Offline/live review & failures routes serve directly from daemon.
        let (status, review) =
            http_exchange(addr, "GET", "/v1/sessions/alpha/review", Some(&token), None).await;
        assert_eq!(status, 200, "{review}");
        assert_eq!(review["session"], "alpha");

        let (status, failures) = http_exchange(
            addr,
            "GET",
            "/v1/sessions/alpha/failures",
            Some(&token),
            None,
        )
        .await;
        assert_eq!(status, 200, "{failures}");
        assert_eq!(failures["task_id"], review["task_id"]);
        assert!(failures["failed_turns"].is_array());

        // 6. Closing sessions shuts down actors and releases OS locks cleanly.
        let (status, closed) =
            http_exchange(addr, "DELETE", "/v1/sessions/alpha", Some(&token), None).await;
        assert_eq!(status, 200, "{closed}");
        assert_eq!(closed["closed"], true);
        let (status, _) =
            http_exchange(addr, "DELETE", "/v1/sessions/beta", Some(&token), None).await;
        assert_eq!(status, 200);

        // Reopening proves OS lock was released.
        let (status, reopened) = http_exchange(
            addr,
            "POST",
            "/v1/sessions",
            Some(&token),
            Some(r#"{"name":"alpha"}"#),
        )
        .await;
        assert_eq!(status, 200, "{reopened}");
        assert_eq!(reopened["resumed_from_checkpoint"], true);

        stop.store(true, Ordering::Relaxed);
        server.await.unwrap();
        daemon.shutdown_all().await.unwrap();
    }

    async fn connect_sse_and_wait_subscribed(
        addr: SocketAddr,
        path: &str,
        token: &str,
    ) -> TcpStream {
        let mut sse = TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        );
        sse.write_all(req.as_bytes()).await.unwrap();
        sse.flush().await.unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 2048];
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            let n = tokio::time::timeout(Duration::from_secs(3), sse.read(&mut chunk))
                .await
                .unwrap()
                .unwrap();
            assert!(n > 0, "SSE closed before subscribed");
            buf.extend_from_slice(&chunk[..n]);
            if String::from_utf8_lossy(&buf).contains("event: subscribed") {
                return sse;
            }
        }
        panic!(
            "timed out waiting for SSE subscribed: {}",
            String::from_utf8_lossy(&buf)
        );
    }

    fn percent_encode_path(path: &Path) -> String {
        path.to_str()
            .unwrap()
            .bytes()
            .map(|b| format!("%{b:02X}"))
            .collect()
    }

    #[tokio::test]
    async fn delete_session_closes_active_sse_immediately_and_sse_pool_never_starves_control_plane()
    {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("project");
        let sessions_root = dir.path().join("sessions");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&sessions_root).unwrap();

        let daemon = Arc::new(
            BackendDaemon::new(DaemonConfig {
                default_workspace: workspace,
                sessions_root,
                default_settings: None,
                context_policy: ContextPolicy::Rolling,
                system_policy_file: None,
                max_rounds: Some(4),
                read_only: false,
                cargo_test_targets: Vec::new(),
                ipc_endpoint: None,
                http_bind: Some("127.0.0.1:0".into()),
            })
            .with_model_override(Arc::new(agent_compose::MockModelTransport)),
        );
        let token = generate_bearer_token();
        let stop = Arc::new(AtomicBool::new(false));
        let gateway = BoundHttpGateway::bind(
            HttpGatewayConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                bearer_token: token.clone(),
            },
            Arc::clone(&daemon),
            Arc::clone(&stop),
        )
        .await
        .unwrap();
        let addr = gateway.local_addr();
        let server = tokio::spawn(async move { gateway.serve().await.unwrap() });

        let (status, opened) = http_exchange(
            addr,
            "POST",
            "/v1/sessions",
            Some(&token),
            Some(r#"{"name":"alpha"}"#),
        )
        .await;
        assert_eq!(status, 200, "{opened}");

        // Fill the entire dedicated SSE pool (MAX_SSE_CONNECTIONS = 32).
        let mut streams = Vec::with_capacity(MAX_SSE_CONNECTIONS);
        for _ in 0..MAX_SSE_CONNECTIONS {
            streams.push(
                connect_sse_and_wait_subscribed(addr, "/v1/sessions/alpha/events", &token).await,
            );
        }

        // The 33rd SSE connection must fail fast with 503 too_many_sse_connections.
        let (status, overflow) =
            http_exchange(addr, "GET", "/v1/sessions/alpha/events", Some(&token), None).await;
        assert_eq!(status, 503, "{overflow}");
        assert_eq!(overflow["error"], "too_many_sse_connections");

        // Control-plane RPCs must remain completely responsive even when the SSE pool is 100% full.
        let (status, health) = http_exchange(addr, "GET", "/v1/health", Some(&token), None).await;
        assert_eq!(status, 200, "{health}");
        let (status, snap) = http_exchange(
            addr,
            "GET",
            "/v1/sessions/alpha/snapshot",
            Some(&token),
            None,
        )
        .await;
        assert_eq!(status, 200, "{snap}");

        // MA-4: DELETE must close all 32 active SSE streams promptly (well below the 15s keepalive).
        let (status, closed) =
            http_exchange(addr, "DELETE", "/v1/sessions/alpha", Some(&token), None).await;
        assert_eq!(status, 200, "{closed}");
        assert_eq!(closed["closed"], true);

        for mut sse in streams {
            let mut rest = Vec::new();
            let read_res =
                tokio::time::timeout(Duration::from_secs(3), sse.read_to_end(&mut rest)).await;
            assert!(
                read_res.is_ok(),
                "DELETE /v1/sessions/alpha must terminate active SSE streams immediately"
            );
            let text = String::from_utf8_lossy(&rest);
            assert!(
                text.contains("event: session_closed") || rest.is_empty(),
                "unexpected SSE tail on close: {text}"
            );
        }

        stop.store(true, Ordering::Relaxed);
        server.await.unwrap();
        daemon.shutdown_all().await.unwrap();
    }

    #[test]
    fn daemon_verified_completion_conflicts_attached_protection_and_failed_boot_cleanup() {
        std::thread::Builder::new()
            .name("agent-host-http-verified-completion".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                    .expect("test runtime")
                    .block_on(daemon_verified_completion_conflicts_attached_protection_and_failed_boot_cleanup_inner());
            })
            .expect("spawn large-stack host HTTP test")
            .join()
            .expect("host HTTP test thread");
    }

    async fn daemon_verified_completion_conflicts_attached_protection_and_failed_boot_cleanup_inner()
     {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("project");
        let other_workspace = dir.path().join("other-project");
        let sessions_root = dir.path().join("sessions");
        let verified_state = dir.path().join("verified-state");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&other_workspace).unwrap();
        std::fs::create_dir_all(&sessions_root).unwrap();
        std::fs::create_dir_all(&verified_state).unwrap();
        std::fs::write(workspace.join("report.md"), "HEADER\nTAIL\n").unwrap();

        let daemon = Arc::new(
            BackendDaemon::new(DaemonConfig {
                default_workspace: workspace.clone(),
                sessions_root: sessions_root.clone(),
                default_settings: None,
                context_policy: ContextPolicy::Rolling,
                system_policy_file: None,
                max_rounds: Some(4),
                read_only: false,
                cargo_test_targets: Vec::new(),
                ipc_endpoint: None,
                http_bind: Some("127.0.0.1:0".into()),
            })
            .with_model_override(Arc::new(agent_compose::MockModelTransport)),
        );
        let token = generate_bearer_token();
        let stop = Arc::new(AtomicBool::new(false));
        let gateway = BoundHttpGateway::bind(
            HttpGatewayConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                bearer_token: token.clone(),
            },
            Arc::clone(&daemon),
            Arc::clone(&stop),
        )
        .await
        .unwrap();
        let addr = gateway.local_addr();
        let server = tokio::spawn(async move { gateway.serve().await.unwrap() });

        // 1. LONG-3: operator profile with require_verified_completion=true configures
        // EvidenceRequired + criteria + required_tools on tasks created via POST /turns.
        let settings_file = dir.path().join("verified-profile.json");
        let argv: Vec<String> = if cfg!(windows) {
            vec!["cmd.exe".into(), "/C".into(), "echo".into(), "ok".into()]
        } else {
            vec!["/bin/echo".into(), "ok".into()]
        };
        let profile_json = json!({
            "schema": "agent.session.v1",
            "workspace": workspace,
            "state_dir": verified_state,
            "max_decisions": 4,
            "timeout_secs": 30,
            "final_reviews": 1,
            "require_verified_completion": true,
            "criteria": [
                {"description": "Report matches expected content", "domain": "direct-goal"}
            ],
            "recipes": [
                {
                    "id": "direct.exact",
                    "description": "Check report",
                    "revision": "v1",
                    "reuse": "exact_current_world",
                    "source_read_only": true,
                    "exact_inputs": ["report.md"],
                    "coverage_domain": "direct-goal",
                    "argv": argv,
                    "timeout_ms": 5000
                }
            ],
            "domains": [
                {"domain_id": "direct-goal", "declaration_revision": 1, "members": ["direct.exact"]}
            ],
            "required_tools": ["verify.run"],
            "environment": {"AGENT_DEMO": "1"}
        });
        std::fs::write(&settings_file, profile_json.to_string()).unwrap();

        let open_verified = json!({"name": "verified", "settings": settings_file}).to_string();
        let (status, opened) = http_exchange(
            addr,
            "POST",
            "/v1/sessions",
            Some(&token),
            Some(&open_verified),
        )
        .await;
        assert_eq!(status, 200, "{opened}");
        assert_eq!(opened["require_verified_completion"], true);

        // MA-8a: an unqualified open without settings must NOT hijack a profile-bound session.
        let (status, hijack) = http_exchange(
            addr,
            "POST",
            "/v1/sessions",
            Some(&token),
            Some(r#"{"name":"verified"}"#),
        )
        .await;
        assert_eq!(status, 400, "{hijack}");
        assert_eq!(hijack["error"], "session_open_failed");

        // Submit a turn and verify the created TaskAnchor has EvidenceRequired + criteria.
        let (status, submitted) = http_exchange(
            addr,
            "POST",
            "/v1/sessions/verified/turns",
            Some(&token),
            Some(r#"{"goal":"Verify report.md"}"#),
        )
        .await;
        assert_eq!(status, 200, "{submitted}");
        let task_id = submitted["task_id"].as_str().unwrap();
        let (status, detail) = http_exchange(
            addr,
            "GET",
            &format!("/v1/sessions/verified/tasks/{task_id}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(status, 200, "{detail}");
        let criteria = detail["anchor"]["acceptance_criteria"]
            .as_array()
            .expect("acceptance_criteria array");
        assert!(
            criteria.iter().any(|c| c
                .as_str()
                .is_some_and(|s| s.contains("Report matches expected content"))),
            "daemon verified-completion session must attach operator criteria, got: {detail}"
        );
        let (status, ver) = http_exchange(
            addr,
            "GET",
            &format!("/v1/sessions/verified/tasks/{task_id}/verification"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(status, 200, "{ver}");
        assert_eq!(
            ver["criteria"][0]["domain"], "direct-goal",
            "daemon verified-completion session must bind operator criterion domain: {ver}"
        );
        // Wait for the mock turn to settle (or cancel it) and inspect the
        // checkpointed TaskAnchor + tool requirements directly.
        let _ = http_exchange(
            addr,
            "POST",
            "/v1/sessions/verified/cancel",
            Some(&token),
            Some("{}"),
        )
        .await;
        let (verified_plane, _) = daemon.session_plane("verified").await.unwrap();
        let mut checkpoint = None;
        let settle_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < settle_deadline {
            if let Ok(cp) = verified_plane.checkpoints.as_ref().unwrap().capture().await {
                checkpoint = Some(cp);
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let cp = checkpoint.expect("verified session should reach idle for checkpoint capture");
        let saved_task = cp
            .tasks
            .tasks
            .iter()
            .find(|t| t.id.to_string() == task_id)
            .expect("created task must exist in checkpoint");
        assert_eq!(
            saved_task.anchor.completion_policy,
            agent_runtime::TaskCompletionPolicy::EvidenceRequired,
            "daemon verified-completion session must switch task policy to EvidenceRequired"
        );
        assert!(
            saved_task
                .tool_requirements
                .entries
                .iter()
                .any(|req| req.tool_name == "verify.run"),
            "daemon verified-completion session must install operator required_tools"
        );
        let (status, _) =
            http_exchange(addr, "DELETE", "/v1/sessions/verified", Some(&token), None).await;
        assert_eq!(status, 200);

        // 2. MA-8b: workspace-bound session rejects unqualified open & mismatched ?workspace= routes.
        let open_other = json!({"name": "other-ws", "workspace": other_workspace}).to_string();
        let (status, opened_other) = http_exchange(
            addr,
            "POST",
            "/v1/sessions",
            Some(&token),
            Some(&open_other),
        )
        .await;
        assert_eq!(status, 200, "{opened_other}");

        let (status, unqualified) = http_exchange(
            addr,
            "POST",
            "/v1/sessions",
            Some(&token),
            Some(r#"{"name":"other-ws"}"#),
        )
        .await;
        assert_eq!(status, 400, "{unqualified}");
        assert_eq!(unqualified["error"], "session_open_failed");

        let default_ws_q = percent_encode_path(&workspace);
        let other_ws_q = percent_encode_path(&other_workspace);
        let (status, wrong_snap) = http_exchange(
            addr,
            "GET",
            &format!("/v1/sessions/other-ws/snapshot?workspace={default_ws_q}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(status, 409, "{wrong_snap}");
        assert_eq!(wrong_snap["error"], "session_workspace_conflict");

        let (status, wrong_del) = http_exchange(
            addr,
            "DELETE",
            &format!("/v1/sessions/other-ws?workspace={default_ws_q}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(status, 409, "{wrong_del}");
        assert_eq!(wrong_del["error"], "session_workspace_conflict");

        let (status, right_del) = http_exchange(
            addr,
            "DELETE",
            &format!("/v1/sessions/other-ws?workspace={other_ws_q}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(status, 200, "{right_del}");
        assert_eq!(right_del["closed"], true);

        // 3. MA-9: attached primary session cannot be orphaned via HTTP DELETE.
        let (status, _) = http_exchange(
            addr,
            "POST",
            "/v1/sessions",
            Some(&token),
            Some(r#"{"name":"donor"}"#),
        )
        .await;
        assert_eq!(status, 200);
        let (donor_plane, _) = daemon.session_plane("donor").await.unwrap();
        daemon
            .register_attached_session(
                "primary".into(),
                workspace.clone(),
                sessions_root.join("primary"),
                false,
                false,
                false,
                "attached-test".into(),
                None,
                agent_workspace::TaskWorkspaceScope::default(),
                donor_plane,
            )
            .await
            .unwrap();
        let (status, refused_del) =
            http_exchange(addr, "DELETE", "/v1/sessions/primary", Some(&token), None).await;
        assert_eq!(status, 409, "{refused_del}");
        assert_eq!(refused_del["error"], "session_attached");
        let (status, still_live) = http_exchange(
            addr,
            "GET",
            "/v1/sessions/primary/snapshot",
            Some(&token),
            None,
        )
        .await;
        assert_eq!(status, 200, "{still_live}");
        let (status, _) =
            http_exchange(addr, "DELETE", "/v1/sessions/donor", Some(&token), None).await;
        assert_eq!(status, 200);

        // 4. MA-7: startup boot failure cleanly shuts down the runtime and releases session.lock.
        let bad_session =
            agent_compose::sessions::NamedSession::open(&workspace, &sessions_root, "corrupt-boot")
                .await
                .unwrap();
        let cp_dir = bad_session.state_dir().join("checkpoints");
        std::fs::create_dir_all(&cp_dir).unwrap();
        std::fs::write(cp_dir.join("checkpoint-corrupt.json"), b"{not valid").unwrap();
        let failed = daemon
            .open_session(OpenSessionRequest {
                name: "corrupt-boot".into(),
                ..Default::default()
            })
            .await;
        assert!(failed.is_err(), "corrupt checkpoint must fail session open");
        let _lock = bad_session
            .acquire()
            .expect("failed session open must cleanly release session.lock");

        stop.store(true, Ordering::Relaxed);
        server.await.unwrap();
        daemon.shutdown_all().await.unwrap();
    }
}
