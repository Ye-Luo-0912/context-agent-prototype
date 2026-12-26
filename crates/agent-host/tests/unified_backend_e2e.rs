//! End-to-end test of the real `agent-host --daemon` binary:
//! - Loopback authenticated HTTP/1.1 + SSE gateway with private token file
//!   (verifying secrets are never printed to stdout)
//! - Multi-session management (`alpha` + `beta` open concurrently)
//! - Live SSE event streaming + turn execution + checkpoint
//! - Unified review & failure history routes served by the daemon

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

struct ChildGuard(std::process::Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn http_json(
    addr: SocketAddr,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&str>,
) -> (u16, Value) {
    let mut stream = TcpStream::connect(addr).expect("connect daemon");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let body_bytes = body.unwrap_or("").as_bytes();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\n");
    if let Some(tok) = token {
        req.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    if !body_bytes.is_empty() {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    req.push_str("Connection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).unwrap();
    if !body_bytes.is_empty() {
        stream.write_all(body_bytes).unwrap();
    }
    stream.flush().unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let text = String::from_utf8(raw).unwrap();
    let (head, body_text) = text.split_once("\r\n\r\n").expect("HTTP response split");
    let status: u16 = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, serde_json::from_str(body_text).unwrap())
}

#[test]
fn real_daemon_binary_serves_multi_session_http_sse_and_review() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().join("workspace");
    let sessions_root = dir.path().join("sessions");
    let token_file = dir.path().join("daemon.token");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&sessions_root).unwrap();
    std::fs::write(workspace.join("README.md"), "# Unified Daemon Test\n").unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_agent-host"))
        .args([
            "--daemon",
            "--workdir",
            workspace.to_str().unwrap(),
            "--sessions-root",
            sessions_root.to_str().unwrap(),
            "--http-bind",
            "127.0.0.1:0",
            "--http-token-file",
            token_file.to_str().unwrap(),
        ])
        .env("AGENT_DEMO", "1")
        // Exercise the host with its own worker stack defaults even when
        // the enclosing test runner uses an increased stack size.
        .env_remove("RUST_MIN_STACK")
        .env_remove("OPENAI_API_KEY")
        .env_remove("AGENT_BACKEND_TOKEN")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn agent-host --daemon");

    let stdout = child.stdout.take().expect("daemon stdout");
    let _guard = ChildGuard(child);
    let mut reader = BufReader::new(stdout);
    let mut ready_line = String::new();
    reader
        .read_line(&mut ready_line)
        .expect("read daemon readiness line");
    let ready: Value = serde_json::from_str(ready_line.trim())
        .unwrap_or_else(|e| panic!("invalid ready json {ready_line:?}: {e}"));
    assert_eq!(ready["status"], "ready");
    assert_eq!(ready["mode"], "daemon");

    let token = std::fs::read_to_string(&token_file)
        .expect("read private token file")
        .trim()
        .to_owned();
    assert!(token.len() >= 32, "token should be strong");
    assert!(
        !ready_line.contains(&token),
        "bearer token must never be printed to stdout"
    );

    let http_url = ready["http_url"].as_str().expect("http_url");
    let addr: SocketAddr = http_url
        .strip_prefix("http://")
        .expect("http:// prefix")
        .parse()
        .expect("loopback socket addr");
    assert!(addr.ip().is_loopback());

    // Fail-closed auth check + liveness.
    let (status, healthz) = http_json(addr, "GET", "/healthz", None, None);
    assert_eq!(status, 200);
    assert_eq!(healthz["status"], "ok");

    let (status, _) = http_json(addr, "GET", "/v1/health", None, None);
    assert_eq!(status, 401);

    let (status, health) = http_json(addr, "GET", "/v1/health", Some(&token), None);
    assert_eq!(status, 200);
    assert_eq!(health["status"], "ok");

    // Open two concurrent sessions inside the single daemon process.
    let (status, s1) = http_json(
        addr,
        "POST",
        "/v1/sessions",
        Some(&token),
        Some(r#"{"name":"s1"}"#),
    );
    assert_eq!(status, 200, "{s1}");

    let other_project = dir.path().join("another-workspace");
    let other_home = dir.path().join("another-session-home");
    let profile = dir.path().join("another-profile.json");
    let model_env = dir.path().join("another-profile.env");
    std::fs::create_dir(&other_project).unwrap();
    std::fs::create_dir(&other_home).unwrap();
    std::fs::write(&model_env, "OPENAI_API_KEY=synthetic-local-key\n").unwrap();
    std::fs::write(&profile, serde_json::json!({
        "schema":"agent.session.v1","workspace":other_project,"state_dir":other_home,
        "env_file":model_env,"max_decisions":4,"timeout_secs":20,"final_reviews":1,
        "environment":{"AGENT_DEMO":"0","OPENAI_BASE_URL":"http://127.0.0.1:9/v1","OPENAI_MODEL":"another-session-model"}
    }).to_string()).unwrap();
    let conflicting = serde_json::json!({"name":"s1","settings":profile}).to_string();
    let (status, refusal) = http_json(
        addr,
        "POST",
        "/v1/sessions",
        Some(&token),
        Some(&conflicting),
    );
    assert_eq!(status, 400, "{refusal}");
    assert_eq!(refusal["error"], "session_open_failed");
    let distinct = serde_json::json!({"name":"bound-model","settings":profile}).to_string();
    let (status, bound) = http_json(addr, "POST", "/v1/sessions", Some(&token), Some(&distinct));
    assert_eq!(status, 200, "{bound}");
    let (status, snapshot) = http_json(
        addr,
        "GET",
        "/v1/sessions/bound-model/snapshot",
        Some(&token),
        None,
    );
    assert_eq!(status, 200, "{snapshot}");
    assert_eq!(
        snapshot["effective_config"]["model_id"],
        "another-session-model"
    );
    assert_ne!(bound["workspace"], s1["workspace"]);
    let encoded_workspace = other_project
        .to_str()
        .unwrap()
        .bytes()
        .map(|byte| format!("%{byte:02X}"))
        .collect::<String>();
    let (status, listed) = http_json(
        addr,
        "GET",
        &format!("/v1/sessions?workspace={encoded_workspace}"),
        Some(&token),
        None,
    );
    assert_eq!(status, 200, "{listed}");
    assert_eq!(
        listed["sessions"][0]["active_info"]["workspace"],
        bound["workspace"]
    );
    assert_eq!(
        http_json(
            addr,
            "DELETE",
            "/v1/sessions/bound-model",
            Some(&token),
            None
        )
        .0,
        200
    );
    let (status, s2) = http_json(
        addr,
        "POST",
        "/v1/sessions",
        Some(&token),
        Some(r#"{"name":"s2"}"#),
    );
    assert_eq!(status, 200, "{s2}");

    let (status, list) = http_json(addr, "GET", "/v1/sessions", Some(&token), None);
    assert_eq!(status, 200, "{list}");
    assert_eq!(list["sessions"].as_array().unwrap().len(), 2);

    // Subscribe over SSE before submitting a turn.
    let mut sse = TcpStream::connect(addr).expect("connect SSE");
    sse.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let sse_req = format!(
        "GET /v1/sessions/s1/events HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    );
    sse.write_all(sse_req.as_bytes()).unwrap();
    sse.flush().unwrap();
    let mut sse_buf = Vec::new();
    let mut chunk = [0u8; 2048];
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        let n = sse.read(&mut chunk).unwrap();
        assert!(n > 0);
        sse_buf.extend_from_slice(&chunk[..n]);
        if String::from_utf8_lossy(&sse_buf).contains("event: subscribed") {
            break;
        }
    }
    assert!(String::from_utf8_lossy(&sse_buf).contains("event: subscribed"));

    // Exercise a real model -> tool -> model round trip before TurnCompleted.
    let (status, submit) = http_json(
        addr,
        "POST",
        "/v1/sessions/s1/turns",
        Some(&token),
        Some(r#"{"goal":"demo: list files"}"#),
    );
    assert_eq!(status, 200, "{submit}");

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut saw_completed = false;
    while Instant::now() < deadline {
        let n = sse.read(&mut chunk).unwrap();
        assert!(n > 0);
        sse_buf.extend_from_slice(&chunk[..n]);
        let text = String::from_utf8_lossy(&sse_buf);
        if text.contains("event: runtime_event")
            && (text.contains(r#""type":"turn_completed""#) || text.contains(r#""TurnCompleted""#))
        {
            saw_completed = true;
            break;
        }
    }
    assert!(saw_completed, "expected TurnCompleted over SSE");
    assert!(
        String::from_utf8_lossy(&sse_buf).contains(r#""type":"tool_finished""#),
        "the host must deliver the tool event before completing the turn"
    );
    drop(sse);

    // Checkpoint + Review + Failures via unified backend API.
    let (status, cp) = http_json(
        addr,
        "POST",
        "/v1/sessions/s1/checkpoint",
        Some(&token),
        Some("{}"),
    );
    assert_eq!(status, 200, "{cp}");

    let (status, review) = http_json(addr, "GET", "/v1/sessions/s1/review", Some(&token), None);
    assert_eq!(status, 200, "{review}");
    assert_eq!(review["session"], "s1");

    let (status, failures) = http_json(addr, "GET", "/v1/sessions/s1/failures", Some(&token), None);
    assert_eq!(status, 200, "{failures}");
    assert_eq!(failures["task_id"], review["task_id"]);

    // Close both sessions cleanly.
    let (status, closed) = http_json(addr, "DELETE", "/v1/sessions/s1", Some(&token), None);
    assert_eq!(status, 200, "{closed}");
    assert_eq!(closed["closed"], true);
    let (status, _) = http_json(addr, "DELETE", "/v1/sessions/s2", Some(&token), None);
    assert_eq!(status, 200);
}
