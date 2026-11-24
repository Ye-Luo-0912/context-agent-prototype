//! Actual process death while a local provider holds the first model call.
//! No external provider, credentials, tools or application effects are used.
use std::{
    io::{Read, Write},
    net::TcpListener,
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::Duration,
};

struct KillOnDrop(Child);
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn process_death_during_first_model_call_preserves_task_and_full_directive() {
    let temp = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let (seen_tx, seen_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    const DIRECTIVE: &str = "carry-the-full-accepted-directive-through-process-death";
    let server = std::thread::spawn(move || {
        for index in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(20)))
                .unwrap();
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                header.push(byte[0]);
                assert!(header.len() <= 16384);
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
            assert!(length <= 262144);
            let mut body = vec![0; length];
            stream.read_exact(&mut body).unwrap();
            seen_tx
                .send((index, String::from_utf8(body).unwrap().contains(DIRECTIVE)))
                .unwrap();
            if index == 0 {
                if release_rx.recv_timeout(Duration::from_secs(30)).is_err() {
                    return;
                }
                continue;
            }
            let payload = b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"resumed\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n";
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", payload.len()).unwrap();
            stream.write_all(payload).unwrap();
        }
    });
    let first_log = temp.path().join("first.jsonl");
    let second_log = temp.path().join("second.jsonl");
    let configured = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_agent-tui"));
        command
            .arg(temp.path())
            .env_remove("AGENT_DEMO")
            .env("OPENAI_API_KEY", "local-test-only")
            .env("OPENAI_BASE_URL", &url)
            .env("OPENAI_MODEL", "local-persistence-test")
            .env("OPENAI_API_PROTOCOL", "chat")
            .env("OPENAI_MAX_OUTPUT_TOKENS", "128")
            .env("OPENAI_REQUEST_TIMEOUT_SECS", "30")
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("no_proxy", "127.0.0.1,localhost")
            .env("MAINTENANCE_MAX_CALLS_PER_MAINTAIN", "0")
            .env("MAINTENANCE_MAX_TOKENS_PER_MAINTAIN", "0")
            .env_remove("OPENAI_CHAT_THINKING")
            .env_remove("OPENAI_RESPONSES_REASONING_EFFORT")
            .env_remove("OPENAI_BUFFER_STREAM_FOR_RETRY");
        command
    };
    let mut first = configured();
    let error_log = temp.path().join("first-stderr.txt");
    first
        .arg("--task-goal=preserve this task while the provider is pending")
        .arg(format!("--prompt={DIRECTIVE}"))
        .arg("--timeout-secs=30")
        .arg(format!("--jsonl-out={}", first_log.display()))
        .stdout(Stdio::null())
        .stderr(Stdio::from(std::fs::File::create(&error_log).unwrap()));
    let mut child = KillOnDrop(first.spawn().unwrap());
    let seen = seen_rx.recv_timeout(Duration::from_secs(15));
    assert!(
        seen.is_ok(),
        "first provider boundary not reached: {}",
        std::fs::read_to_string(error_log).unwrap()
    );
    assert_eq!(seen.unwrap(), (0, true));
    child.0.kill().unwrap();
    child.0.wait().unwrap();
    release_tx.send(()).unwrap();

    // The process died before ordinary final and its end-of-session save.
    let checkpoints = temp.path().join(".focus-agent/checkpoints");
    assert!(
        checkpoints.is_dir(),
        "accepted task/directive must be saved before provider dispatch"
    );
    let path = std::fs::read_dir(&checkpoints)
        .unwrap()
        .map(|row| row.unwrap().path())
        .find(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .unwrap();
    let saved = agent_runtime::decode_checkpoint_bytes(&std::fs::read(path).unwrap()).unwrap();
    let expected_task = serde_json::to_value(saved.current_task_id.unwrap()).unwrap();
    let mut second = configured();
    let output = second
        .arg("--resume")
        .arg("--timeout-secs=30")
        .arg(format!("--jsonl-out={}", second_log.display()))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        seen_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        (1, true)
    );
    server.join().unwrap();
    let last: serde_json::Value = std::fs::read_to_string(second_log)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .rfind(|row| row["kind"] == "session_end")
        .unwrap();
    assert!(last["task_id"].is_string());
    assert_eq!(last["task_id"], expected_task);
    assert_eq!(last["task_id_at_start"], last["task_id"]);
    assert_eq!(last["task_completed"], false);
}
