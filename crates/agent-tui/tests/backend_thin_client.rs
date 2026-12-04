//! Integration test proving `agent-session --backend-url=...` acts as a thin
//! HTTP+SSE client without requiring a local operator profile or local actor.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use agent_contracts::{
    OperationId, RunId, RuntimeCommitKind, RuntimeEvent, RuntimeEventEnvelope, TaskId,
    TurnCommitIdentity, TurnId,
};
use serde_json::{Value, json};

#[test]
fn agent_session_thin_client_delegates_list_turn_sse_and_review() {
    let token = "test-thin-client-token-0123456789abcdef";
    let dir = tempfile::tempdir().unwrap();
    let token_file = dir.path().join("backend.token");
    std::fs::write(&token_file, format!("{token}\n")).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let continued = Arc::new(AtomicBool::new(false));
    let continued_srv = Arc::clone(&continued);
    let run_id = RunId::new();
    let task_id = TaskId::new();
    let turn_id = TurnId::new();
    let failed_turn_id = TurnId::new();

    let server = thread::spawn(move || {
        let latest = || {
            if continued_srv.load(Ordering::Relaxed) {
                json!({"status":"known", "task_id":task_id, "run_id":run_id, "turn_id":failed_turn_id,
                       "sequence":8, "outcome":{"kind":"failed","class":"provider_transport","retryable":false}})
            } else {
                json!({"status":"known", "task_id":task_id, "run_id":run_id, "turn_id":turn_id,
                       "sequence":4, "outcome":{"kind":"completed"}})
            }
        };
        while !stop_srv.load(Ordering::Relaxed) {
            let Ok((mut stream, _)) = listener.accept() else {
                thread::sleep(std::time::Duration::from_millis(10));
                continue;
            };
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut raw = Vec::new();
            let mut chunk = [0u8; 2048];
            let header_end = loop {
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(pos);
                }
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break None,
                    Ok(n) => raw.extend_from_slice(&chunk[..n]),
                }
            };
            let Some(header_end) = header_end else {
                continue;
            };
            let head_str = String::from_utf8_lossy(&raw[..header_end]).into_owned();
            let content_len: usize = head_str
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            while raw.len() < header_end + 4 + content_len {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => raw.extend_from_slice(&chunk[..n]),
                }
            }
            let req = head_str;
            let auth_ok = req
                .lines()
                .any(|line| line.eq_ignore_ascii_case(&format!("Authorization: Bearer {token}")));
            if !auth_ok {
                let _ = stream.write_all(
                    b"HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: 24\r\nConnection: close\r\n\r\n{\"error\":\"unauthorized\"}",
                );
                continue;
            }
            let request_line = req.lines().next().unwrap_or("");
            let mut parts = request_line.split_whitespace();
            let method = parts.next().unwrap_or("");
            let path = parts.next().unwrap_or("");

            if method == "GET" && path == "/v1/sessions" {
                let body = json!({
                    "workspace": "/mock/ws",
                    "sessions": [{"session": "demo", "active": true}]
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            } else if method == "POST" && path == "/v1/sessions" {
                let body = json!({
                    "name": "demo",
                    "workspace": "/mock/ws",
                    "state_dir": "/mock/state",
                    "isolated": false,
                    "read_only": false,
                    "resumed_from_checkpoint": false,
                    "opened_at_ms": 1,
                    "model_banner": "mock"
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            } else if method == "GET" && path == "/v1/sessions/demo/events" {
                // Spawn SSE writer thread so subsequent POST /turns can proceed concurrently!
                thread::spawn(move || {
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n\
                          event: subscribed\ndata: {\"status\":\"success\",\"value\":{\"watermark\":0}}\n\n",
                    );
                    let _ = stream.flush();
                    thread::sleep(std::time::Duration::from_millis(80));
                    let events = [
                        RuntimeEventEnvelope {
                            run_id,
                            seq: 1,
                            timestamp_ms: 10,
                            event: RuntimeEvent::ModelStarted {
                                turn_id,
                                operation_id: OperationId::new(),
                                generation: 1,
                                surface_revision: 0,
                                model_round: 1,
                                prompt_layers: Default::default(),
                                turn_checkpoint: Default::default(),
                            },
                        },
                        RuntimeEventEnvelope {
                            run_id,
                            seq: 2,
                            timestamp_ms: 11,
                            event: RuntimeEvent::AssistantMessage {
                                content: "Hello from unified backend daemon!".into(),
                            },
                        },
                        RuntimeEventEnvelope {
                            run_id,
                            seq: 3,
                            timestamp_ms: 12,
                            event: RuntimeEvent::TurnCompleted,
                        },
                        RuntimeEventEnvelope {
                            run_id,
                            seq: 4,
                            timestamp_ms: 13,
                            event: RuntimeEvent::RuntimeCommitBarrier {
                                kind: RuntimeCommitKind::Turn,
                                checkpoint_sequence: None,
                                turn: Some(TurnCommitIdentity { task_id, turn_id }),
                            },
                        },
                    ];
                    for ev in events {
                        let data = serde_json::to_string(&ev).unwrap();
                        let frame =
                            format!("event: runtime_event\nid: {}\ndata: {data}\n\n", ev.seq);
                        if stream.write_all(frame.as_bytes()).is_err() {
                            break;
                        }
                        let _ = stream.flush();
                    }
                    let _ = stream.shutdown(std::net::Shutdown::Write);
                });
            } else if method == "POST" && path == "/v1/sessions/demo/turns" {
                continued_srv.store(false, Ordering::Relaxed);
                let body =
                    json!({"disposition": "accepted", "task_id": task_id, "turn_id": turn_id})
                        .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            } else if method == "POST" && path == "/v1/sessions/demo/continue" {
                continued_srv.store(true, Ordering::Relaxed);
                let body = json!({"task_id": task_id, "turn_id": failed_turn_id}).to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            } else if method == "GET" && path == "/v1/sessions/demo/snapshot" {
                let body = json!({
                    "run_started": true,
                    "run_completed": false,
                    "watermark": 4,
                    "run_id": run_id,
                    "workspace_root": "/mock/ws",
                    "focus": null,
                    "tasks": [{
                        "task_id": task_id,
                        "goal": "say hi",
                        "status": "active",
                        "anchor_revision": 1,
                        "tool_requirement_revision": 0,
                        "tool_requirement_count": 0
                    }],
                    "pending_approvals": [],
                    "resync_required": false,
                    "continue_readiness": {"can_continue": true, "reason": "ready"},
                    "last_turn_result": latest()
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            } else if method == "POST" && path == "/v1/sessions/demo/checkpoint" {
                let body = json!({
                    "artifact": "cp-1.json",
                    "payload_bytes": 128,
                    "checkpoint_version": 1,
                    "run_id": run_id,
                    "tasks": 1
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            } else if method == "GET" && path == "/v1/sessions/demo/review" {
                let body = json!({
                    "session": "demo",
                    "task_id": task_id,
                    "delivery": if continued_srv.load(Ordering::Relaxed) { "not_delivered" } else {"delivered"},
                    "latest_turn": latest(),
                    "answer": {"text":"Hello from unified backend daemon!", "turn_id":turn_id,
                               "addresses_current_instruction":true, "position":{"run_id":run_id,"sequence":4}}
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Write);
            } else {
                let _ = stream.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: 21\r\nConnection: close\r\n\r\n{\"error\":\"not_found\"}",
                );
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        }
    });

    let base_url = format!("http://{addr}");
    // Run inside an empty temp dir with NO local operator profile to prove
    // thin-client mode needs zero local project settings.
    let empty_cwd = dir.path().join("no_profile_here");
    std::fs::create_dir_all(&empty_cwd).unwrap();

    // 1. --list-sessions via thin client
    let list_out = Command::new(env!("CARGO_BIN_EXE_agent-session"))
        .current_dir(&empty_cwd)
        .args([
            &format!("--backend-url={base_url}"),
            &format!("--backend-token-file={}", token_file.display()),
            "--list-sessions",
        ])
        .env_remove("AGENT_SESSION_SETTINGS")
        .env_remove("AGENT_BACKEND_TOKEN")
        .output()
        .expect("run agent-session --list-sessions");
    assert!(
        list_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&list_out.stderr)
    );
    let listed: Value = serde_json::from_slice(&list_out.stdout).unwrap();
    assert_eq!(listed["sessions"][0]["session"], "demo");

    // 2. Live goal execution + SSE streaming + committed answer printing
    let turn_out = Command::new(env!("CARGO_BIN_EXE_agent-session"))
        .current_dir(&empty_cwd)
        .args([
            &format!("--backend-url={base_url}"),
            &format!("--backend-token-file={}", token_file.display()),
            "--session=demo",
            "say hi",
        ])
        .env_remove("AGENT_SESSION_SETTINGS")
        .env_remove("AGENT_BACKEND_TOKEN")
        .output()
        .expect("run agent-session goal via backend");
    assert!(
        turn_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&turn_out.stderr)
    );
    let answer = String::from_utf8(turn_out.stdout).unwrap();
    assert!(
        answer.contains("Hello from unified backend daemon!"),
        "stdout: {answer:?}"
    );

    // 3. --review via thin client
    let review_out = Command::new(env!("CARGO_BIN_EXE_agent-session"))
        .current_dir(&empty_cwd)
        .args([
            &format!("--backend-url={base_url}"),
            &format!("--backend-token-file={}", token_file.display()),
            "--session=demo",
            "--review",
        ])
        .env_remove("AGENT_SESSION_SETTINGS")
        .env_remove("AGENT_BACKEND_TOKEN")
        .output()
        .expect("run agent-session --review via backend");
    assert!(
        review_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&review_out.stderr)
    );
    let review: Value = serde_json::from_slice(&review_out.stdout).unwrap();
    assert_eq!(review["session"], "demo");

    // The named session can retain a committed answer across a failed
    // continuation, and an explicit goal still requires task completion.
    for (entry, delivered) in [("--continue", false), ("--goal=say hi", true)] {
        let run = Command::new(env!("CARGO_BIN_EXE_agent-session"))
            .current_dir(&empty_cwd)
            .args([
                &format!("--backend-url={base_url}"),
                &format!("--backend-token-file={}", token_file.display()),
                "--session=demo",
                entry,
                "--jsonl",
            ])
            .env_remove("AGENT_SESSION_SETTINGS")
            .env_remove("AGENT_BACKEND_TOKEN")
            .output()
            .unwrap();
        assert_eq!(
            run.status.code(),
            Some(2),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        let result = String::from_utf8(run.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|row| row["kind"] == "goal_result")
            .unwrap();
        assert_eq!(result["completed"], false);
        assert_eq!(result["delivered"], delivered);
    }

    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
}
