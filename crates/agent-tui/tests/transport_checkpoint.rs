//! An incomplete local Responses stream must preserve the settled task.
//! No paid provider or automatic retry/recovery is involved.
use std::{
    io::{Read, Write},
    net::TcpListener,
    process::Command,
    time::Duration,
};

#[test]
fn failed_transport_retains_the_final_task_without_marking_it_complete() {
    assert_failed_transport_retains_the_final_task(false);
}

#[test]
fn relay_retry_stop_preserves_reason_and_checkpoint_without_another_model_round() {
    assert_failed_transport_retains_the_final_task(true);
}

fn assert_failed_transport_retains_the_final_task(relay_stop: bool) {
    let temp = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let (mut stream, _) = loop {
            match listener.accept() {
                Ok(pair) => break pair,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "local provider was never called"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("local listener: {error}"),
            }
        };
        // Accepted sockets can inherit the listener's nonblocking mode on
        // Windows; the request reader below deliberately uses blocking I/O.
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut header = Vec::new();
        while !header.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            header.push(byte[0]);
            assert!(header.len() < 16384);
        }
        let header = String::from_utf8(header).unwrap();
        let length: usize = header
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse().unwrap())
            })
            .unwrap();
        assert!(length < 262144);
        let mut body = vec![0; length];
        stream.read_exact(&mut body).unwrap();
        assert!(
            String::from_utf8(body)
                .unwrap()
                .contains("retain-original-directive-on-transport-failure")
        );
        if relay_stop {
            stream.write_all(b"HTTP/1.1 423 Locked\r\nX-Relay-Stop-Reason: retry_request_limit\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        } else {
            let payload = b"data: {\"type\":\"response.in_progress\",\"response\":{\"id\":\"local-incomplete\"}}\n\n";
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", payload.len()).unwrap();
            stream.write_all(payload).unwrap();
        }
    });
    let events = temp.path().join("events.jsonl");
    let state = temp.path().join("isolated-state");
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_agent-tui"))
        .arg(workspace)
        .arg("--task-goal=retain the open task after a failed model stream")
        .arg("--prompt=retain-original-directive-on-transport-failure")
        .arg(format!("--jsonl-out={}", events.display()))
        .arg(format!("--state-dir={}", state.display()))
        .arg("--timeout-secs=15")
        .env_remove("AGENT_DEMO")
        .env("OPENAI_API_KEY", "local-test-only")
        .env("OPENAI_BASE_URL", endpoint)
        .env("OPENAI_MODEL", "local-failure-test")
        .env("OPENAI_API_PROTOCOL", "responses")
        .env("OPENAI_MAX_OUTPUT_TOKENS", "128")
        .env("OPENAI_CONTEXT_WINDOW", "65536")
        .env("OPENAI_RETRY_REQUIRE_USAGE", "1")
        .env("OPENAI_BUFFER_STREAM_FOR_RETRY", "1")
        .env(
            "OPENAI_REQUIRE_RELAY_RETRY_AUTHORIZATION",
            if relay_stop { "1" } else { "0" },
        )
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("no_proxy", "127.0.0.1,localhost")
        .env("MAINTENANCE_MAX_CALLS_PER_MAINTAIN", "0")
        .env("MAINTENANCE_MAX_TOKENS_PER_MAINTAIN", "0")
        .env_remove("OPENAI_RESPONSES_REASONING_EFFORT")
        .env_remove("OPENAI_CHAT_THINKING")
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        events.exists(),
        "no event file: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = std::fs::read_to_string(events).unwrap();
    if relay_stop {
        assert!(text.contains("relay_stop_reason=retry_request_limit"));
    }
    let end: serde_json::Value = text
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .rfind(|row| row["kind"] == "session_end")
        .unwrap_or_else(|| {
            panic!(
                "no session end: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
    server.join().unwrap();
    assert_eq!(end["stop"], "provider_transport");
    assert_eq!(end["task_completed"], false);
    assert_eq!(
        end["checkpoint_saved"], true,
        "a settled failed turn lost its final checkpoint: {end}"
    );
    let artifact = end["checkpoint_artifact"].as_str().unwrap();
    let bytes = std::fs::read(state.join("checkpoints").join(artifact)).unwrap();
    let checkpoint = agent_runtime::decode_checkpoint_bytes(&bytes).unwrap();
    assert_eq!(
        serde_json::to_value(checkpoint.current_task_id.unwrap()).unwrap(),
        end["task_id"]
    );
    assert!(
        String::from_utf8(bytes)
            .unwrap()
            .contains("retain-original-directive-on-transport-failure")
    );
    assert_eq!(
        text.matches("\"type\":\"model_started\"").count(),
        1,
        "failure preservation must not dispatch another model round"
    );
    assert_eq!(text.matches("\"type\":\"tool_started\"").count(), 0);
}
