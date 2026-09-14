//! Real binary -> production provider -> localhost SSE. No vendor credentials.
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[test]
fn truncated_chat_and_responses_end_promptly_without_executing_partial_tools() {
    for (protocol, reported, output_override) in [
        ("chat", true, None),
        ("chat", false, Some(8)),
        ("responses", true, Some(32_000)),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "provider did not connect");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("accept: {error}"),
                }
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut bytes = Vec::new();
            let (header_end, body_length) = loop {
                let mut chunk = [0; 4096];
                let count = stream.read(&mut chunk).unwrap();
                assert!(count > 0);
                bytes.extend_from_slice(&chunk[..count]);
                assert!(bytes.len() <= 1024 * 1024, "bounded capture");
                if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&bytes[..end]);
                    let length = headers
                        .lines()
                        .find_map(|line| {
                            let (key, value) = line.split_once(':')?;
                            key.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().unwrap())
                        })
                        .unwrap();
                    assert!(length <= 1024 * 1024);
                    break (end + 4, length);
                }
            };
            while bytes.len() < header_end + body_length {
                let mut chunk = [0; 4096];
                let count = stream.read(&mut chunk).unwrap();
                assert!(count > 0);
                bytes.extend_from_slice(&chunk[..count]);
            }
            let request: Value =
                serde_json::from_slice(&bytes[header_end..header_end + body_length]).unwrap();
            let event = if protocol == "chat" {
                let mut event = json!({"choices":[{"index":0,"delta":{"tool_calls":[{
                    "index":0,"id":"truncated-write","type":"function",
                    "function":{"name":"fs.write","arguments":"{\"path\":\"must-not-exist.txt\",\"content\":\"partial\"}"}
                }]},"finish_reason":"length"}]});
                if reported {
                    event["usage"] = json!({"prompt_tokens":20,"completion_tokens":8});
                }
                event
            } else {
                json!({"type":"response.incomplete","response":{
                    "incomplete_details":{"reason":"max_output_tokens"},
                    "usage":{"input_tokens":20,"output_tokens":8}
                }})
            };
            let body = format!("data: {event}\n\ndata: [DONE]\n\n");
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
            request
        });
        let stdout = temp.path().join("stdout.jsonl");
        let stderr = temp.path().join("stderr.txt");
        let mut command = Command::new(env!("CARGO_BIN_EXE_agent-tui"));
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("OPENAI_") || key == "AGENT_DEMO" {
                command.env_remove(key);
            }
        }
        command
            .arg(temp.path())
            .arg("--work")
            .arg("--prompt=Return a short greeting")
            .arg("--timeout-secs=30")
            .env("OPENAI_API_KEY", "local-test-placeholder")
            .env("OPENAI_BASE_URL", format!("http://{address}/v1"))
            .env("OPENAI_MODEL", "local-test-model")
            .env("OPENAI_API_PROTOCOL", protocol)
            .env("NO_PROXY", "*")
            .stdin(Stdio::null())
            .stdout(std::fs::File::create(&stdout).unwrap())
            .stderr(std::fs::File::create(&stderr).unwrap());
        if let Some(limit) = output_override {
            command.env("OPENAI_MAX_OUTPUT_TOKENS", limit.to_string());
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let mut child = command.spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("headless waited for its 30s deadline after an output-limit failure");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let request = server.join().unwrap();
        let field = if protocol == "chat" {
            "max_tokens"
        } else {
            "max_output_tokens"
        };
        assert_eq!(request[field], output_override.unwrap_or(16_384));
        assert_eq!(
            status.code(),
            Some(1),
            "{}",
            std::fs::read_to_string(stderr).unwrap()
        );
        let text = std::fs::read_to_string(stdout).unwrap();
        let rows: Vec<Value> = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let usage: Vec<_> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row["event"]["type"] == "model_used")
            .collect();
        assert_eq!(usage.len(), 1);
        assert_eq!(
            usage[0].1["event"]["usage_identity"],
            if reported { "observed" } else { "unknown" }
        );
        if reported {
            assert_eq!(usage[0].1["event"]["output_tokens"], 8);
        }
        let failed = rows
            .iter()
            .position(|row| row["event"]["type"] == "turn_failed")
            .unwrap();
        assert!(usage[0].0 < failed);
        assert!(
            !rows
                .iter()
                .any(|row| row["event"]["type"] == "tool_started")
        );
        assert!(!temp.path().join("must-not-exist.txt").exists());
        let end = rows.last().unwrap();
        assert_eq!(end["status"], "failed");
        assert_eq!(end["stop"], "model_output_limit");
        assert_eq!(end["task_completed"], false);
    }
}
