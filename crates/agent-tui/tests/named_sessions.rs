//! Persistent JSONL entry against a local scripted HTTP service.
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use serde_json::{Value, json};

const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jf8sAAAAASUVORK5CYII=";

const TIMING_EVIDENCE: &str = "Worker warm 45 min. Export wait 10697 ms, under 100 ms when paused.";

#[test]
fn default_profile_refreshes_managed_recipes_and_preserves_operator_rows() {
    let fixture = tempfile::tempdir().unwrap();
    let project = fixture.path().join("project");
    let home = fixture.path().join("operator");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&home).unwrap();
    let cargo = project.join("Cargo.toml");
    std::fs::write(&cargo, "[workspace]\nmembers=[]\n").unwrap();
    let open = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_agent-session"))
            .current_dir(&project)
            .env_remove("AGENT_SESSION_SETTINGS")
            .env(
                if cfg!(windows) {
                    "LOCALAPPDATA"
                } else {
                    "HOME"
                },
                &home,
            )
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let profile = std::path::PathBuf::from(open(&["--init"]).trim());
    let preview = || serde_json::from_str::<Value>(&open(&["--check-settings"])).unwrap();
    let contains = |value: &Value, recipe: &str| {
        value["verification_recipes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["recipe_id"] == recipe)
    };
    let initial = preview();
    assert!(contains(&initial, "rust.workspace"));
    assert_eq!(initial["recipe_discovery"]["added"], json!([]));
    let original = std::fs::read(&profile).unwrap();
    let mut legacy: Value = serde_json::from_slice(&original).unwrap();
    legacy
        .as_object_mut()
        .unwrap()
        .remove("discover_project_recipes");
    let detected = tool_runtime::VerificationRecipes::discover_at(&project).unwrap();
    let manual = tool_runtime::VerificationRecipe::new(
        "operator.acceptance",
        "Pinned operator verifier",
        "operator-v1",
        vec!["custom-check".into()],
    )
    .unwrap();
    let mut recipes = detected.as_slice().to_vec();
    recipes.push(manual);
    legacy["recipes"] = json!(recipes);
    let legacy = serde_json::to_vec(&legacy).unwrap();
    std::fs::write(&profile, &legacy).unwrap();
    std::fs::remove_file(&cargo).unwrap();
    std::fs::write(
        project.join("package.json"),
        br#"{"scripts":{"test":"node --test"}}"#,
    )
    .unwrap();

    let previewed = preview();
    assert!(contains(&previewed, "node.test.npm"));
    assert!(contains(&previewed, "operator.acceptance"));
    assert!(!contains(&previewed, "rust.workspace"));
    assert_eq!(
        previewed["recipe_discovery"]["removed"],
        json!(["rust.workspace"])
    );
    assert_eq!(previewed["runtime_started"], false);
    assert_eq!(previewed["supplier_calls"], 0);
    assert_eq!(previewed["declared_grants"], 0);
    assert_eq!(std::fs::read(&profile).unwrap(), legacy);
    assert_eq!(preview(), previewed);

    open(&["--init"]);
    assert_eq!(preview()["recipe_discovery"]["removed"], json!([]));
    std::fs::write(
        project.join("package.json"),
        br#"{"scripts":{"test":"node --test example.test.js"}}"#,
    )
    .unwrap();
    let revised = preview();
    assert_eq!(
        revised["recipe_discovery"]["revised"],
        json!(["node.test.npm"])
    );
    assert_eq!(std::fs::read(&profile).unwrap(), legacy);
    let explicit = format!("--settings={}", profile.display());
    let pinned: Value = serde_json::from_str(&open(&[&explicit, "--check-settings"])).unwrap();
    assert!(contains(&pinned, "rust.workspace"));
    assert!(!contains(&pinned, "node.test.npm"));
    assert_eq!(pinned["recipe_discovery"]["enabled"], false);
}

struct Provider {
    endpoint: String,
    generated: Arc<AtomicUsize>,
    main_requests: Arc<AtomicUsize>,
    release_held_model: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl Provider {
    fn new() -> Self {
        Self::with_isolation_script(false)
    }

    fn with_isolation_script(isolation_script: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let generated = Arc::new(AtomicUsize::new(0));
        let main_requests = Arc::new(AtomicUsize::new(0));
        let release_held_model = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let counter = generated.clone();
        let ending = stop.clone();
        let main = main_requests.clone();
        let release = release_held_model.clone();
        let join = std::thread::spawn(move || {
            let mut rounds = 0;
            while !ending.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((socket, _)) => serve(
                        socket,
                        &counter,
                        &main,
                        &release,
                        &mut rounds,
                        isolation_script,
                    ),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("fixture accept: {error}"),
                }
            }
        });
        Self {
            endpoint,
            generated,
            main_requests,
            release_held_model,
            stop,
            join: Some(join),
        }
    }
}

impl Drop for Provider {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.release_held_model.store(true, Ordering::SeqCst);
        let result = self.join.take().unwrap().join();
        if !std::thread::panicking() {
            result.unwrap();
        }
    }
}

fn serve(
    socket: TcpStream,
    counter: &AtomicUsize,
    main_requests: &AtomicUsize,
    release_held_model: &AtomicBool,
    rounds: &mut u64,
    isolation_script: bool,
) {
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut read = BufReader::new(socket);
    let mut start = String::new();
    read.read_line(&mut start).unwrap();
    let mut length = 0;
    loop {
        let mut line = String::new();
        assert_ne!(read.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        let (key, value) = line.split_once(':').unwrap();
        if key.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse().unwrap();
        }
    }
    assert!(length < 512 * 1024);
    let mut bytes = vec![0; length];
    read.read_exact(&mut bytes).unwrap();
    let request: Value = serde_json::from_slice(&bytes).unwrap();
    let (kind, body) = if start.starts_with("POST /v1/images/generations ") {
        assert_eq!(request["model"], "fixture-image");
        assert_eq!(request["prompt"], "a test pixel");
        counter.fetch_add(1, Ordering::SeqCst);
        (
            "application/json",
            json!({"data":[{"b64_json":PNG}]}).to_string(),
        )
    } else {
        assert!(start.starts_with("POST /v1/chat/completions "), "{start}");
        let index = main_requests.fetch_add(1, Ordering::SeqCst);
        let messages = request["messages"].to_string();
        if index == 0 && messages.contains("TB269_RETRY_ALL_KNOWN") {
            // Report usage but terminate before a final marker or a visible
            // delta. This is a genuinely sent and retryable request.
            let partial = "data: {\"id\":\"first-attempt\",\"choices\":[],\"usage\":{\"prompt_tokens\":31,\"completion_tokens\":4,\"prompt_tokens_details\":{\"cached_tokens\":7}}}\n\n";
            write!(
                read.into_inner(),
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{partial}",
                partial.len()
            ).unwrap();
            return;
        }
        if messages.contains("TB269_EXHAUST_RETRIES")
            || index == 0 && messages.contains("TB269_UNOBSERVED_RETRY")
        {
            write!(
                read.into_inner(),
                "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            return;
        }
        if messages.contains("TB237_HOLD_MODEL") {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !release_held_model.load(Ordering::SeqCst) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            return;
        }
        let generate = (
            "image_generate",
            "fixture-generate",
            json!({"prompt":"a test pixel"}),
        );
        let has_result = |id: &str| {
            request["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        };
        let verification = messages.contains("TB253_VERIFY_RESOURCES");
        let process_probe = if messages.contains("TB255_PROCESS_THREE") {
            Some("fixture-process-three")
        } else if messages.contains("TB237_PROCESS_TWO") {
            Some("fixture-process-two")
        } else if messages.contains("TB237_PROCESS_ONE") {
            Some("fixture-process-one")
        } else {
            None
        };
        let receipt_call = format!("receipt-{rounds}");
        let tool = if messages.contains("REVISIT_TIMING_ARCHIVE") {
            if has_result("recall-timing") {
                assert!(
                    request["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|message| {
                            message["tool_call_id"] == "recall-timing"
                                && message["content"]
                                    .as_str()
                                    .unwrap()
                                    .contains(TIMING_EVIDENCE)
                        })
                );
                None
            } else {
                assert!(!messages.contains("10697"));
                assert!(!messages.contains("Worker warm 45 min"));
                for index in 1..=14 {
                    assert!(
                        !messages.contains(&format!("Receipt {index} checked.")),
                        "an unrelated body crossed the turn boundary"
                    );
                }
                let reference = request["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|m| m["content"].as_str())
                    .flat_map(str::lines)
                    .find(|line| {
                        line.starts_with("context://") && line.contains("path=timing.log ")
                    })
                    .and_then(|line| line.split_whitespace().next())
                    .expect("a reference to the old observation remains discoverable");
                Some((
                    "context_manage",
                    "recall-timing",
                    json!({"op":"fetch","item_id":reference}),
                ))
            }
        } else if messages.contains("SEED_TIMING_ARCHIVE") {
            match *rounds {
                0 => Some(("fs_read", "read-timing", json!({"path":"timing.log"}))),
                1..=14 => Some((
                    "fs_read",
                    receipt_call.as_str(),
                    json!({"path":format!("{receipt_call}.txt")}),
                )),
                _ => None,
            }
        } else if verification {
            (!has_result("fixture-verification")).then_some((
                "verify_run",
                "fixture-verification",
                json!({"recipe_id":"crash.probe"}),
            ))
        } else if let Some(id) = process_probe {
            (!has_result(id)).then(|| {
                (
                    "process_run",
                    id,
                    json!({"argv":process_probe_argv(),"inherit_env":false,"timeout_ms":5000}),
                )
            })
        } else if messages.contains("TB237_SETTLED_MODEL") {
            None
        } else if isolation_script {
            if messages.contains("TB235_RESUMED") || has_result("fixture-generate") {
                None
            } else if has_result("fixture-write") {
                Some(generate)
            } else {
                let text = if messages.contains("TB235_ALPHA") {
                    "alpha\n"
                } else {
                    assert!(
                        messages.contains("TB235_BETA"),
                        "missing isolation task fixture"
                    );
                    "beta\n"
                };
                Some((
                    "fs_write",
                    "fixture-write",
                    json!({"path":"report.txt","content":text}),
                ))
            }
        } else {
            (*rounds == 0).then_some(generate)
        };
        *rounds += 1;
        let (delta, finish) = if let Some((name, id, arguments)) = tool {
            assert!(
                request["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|tool| tool["function"]["name"] == name)
            );
            (
                json!({"tool_calls":[{"index":0,"id":id,"type":"function","function":{
                    "name":name,"arguments":arguments.to_string()
                }}]}),
                "tool_calls",
            )
        } else {
            (json!({"content":"Image returned for review."}), "stop")
        };
        let mut usage = json!({"prompt_tokens":80,"completion_tokens":20});
        if messages.contains("TB269_") {
            usage["prompt_tokens_details"] = json!({"cached_tokens":24});
        }
        let chunks = [
            json!({"id":"fixture-response","choices":[{"index":0,"delta":delta,"finish_reason":null}]}),
            json!({"id":"fixture-response","choices":[{"index":0,"delta":{},"finish_reason":finish}]}),
            json!({"id":"fixture-response","choices":[],"usage":usage}),
        ];
        let body = chunks
            .iter()
            .map(|value| format!("data: {value}\n\n"))
            .collect::<String>()
            + "data: [DONE]\n\n";
        ("text/event-stream", body)
    };
    write!(read.into_inner(), "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
}

fn process_probe_argv() -> Vec<String> {
    tool_runtime::resolve_python_interpreter(&[])
        .unwrap()
        .command_argv(["-B".to_owned(), "-c".into(), "print('BUDGET_PROBE')".into()])
}

fn command(settings: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_agent-session"));
    for (key, _) in std::env::vars_os() {
        let key_str = key.to_string_lossy();
        if ["OPENAI_", "AGENT_", "MAINTENANCE_", "BRAVE_"]
            .iter()
            .any(|p| key_str.starts_with(p))
        {
            command.env_remove(key);
        }
    }
    command.env_remove("FOCUS_AGENT_FAILPOINTS");
    command.arg(format!("--settings={}", settings.display()));
    command
}

struct Session {
    child: Child,
    stdin: ChildStdin,
    rows: mpsc::Receiver<Value>,
}

impl Session {
    fn spawn(settings: &Path, name: &str) -> Self {
        Self::spawn_with_mode(settings, name, false)
    }

    fn spawn_with_mode(settings: &Path, name: &str, isolated: bool) -> Self {
        Self::spawn_command(command(settings), name, isolated)
    }

    fn spawn_command(mut entry: Command, name: &str, isolated: bool) -> Self {
        if isolated {
            entry.arg("--isolated");
        }
        let mut child = entry
            .arg(format!("--session={name}"))
            .arg("--interactive-approvals")
            .env("OPENAI_API_KEY", "fixture-only")
            .env("NO_PROXY", "127.0.0.1,localhost")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let stdin = child.stdin.take().unwrap();
        let (tx, rows) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let row = serde_json::from_str(&line).expect("session JSONL");
                if tx.send(row).is_err() {
                    break;
                }
            }
        });
        Self { child, stdin, rows }
    }

    fn send(&mut self, id: &str, command: Value) {
        writeln!(&mut self.stdin, "{}", json!({"id":id,"command":command})).unwrap();
        self.stdin.flush().unwrap();
    }

    #[track_caller]
    fn wait(&self, predicate: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let row = self
                .rows
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("expected session reply/event within deadline");
            if predicate(&row) {
                return row;
            }
        }
    }

    fn close(mut self) -> Value {
        self.send("shutdown", json!({"op":"shutdown"}));
        let end = self.wait(|row| row["kind"] == "session_end");
        assert_eq!(end["checkpoint_ok"], true, "{end}");
        assert_eq!(end["shutdown_ok"], true, "{end}");
        assert!(self.child.wait().unwrap().success());
        end
    }
}

fn approve_tool(session: &mut Session, name: &str) -> Value {
    let pending = session.wait(|row| row["kind"] == "approval_requested");
    assert_eq!(pending["request"]["tool"], name, "{pending}");
    session.send(
        "allow",
        json!({"op":"approval_respond",
        "request_id":pending["request"]["request_id"],"decision":"Allow"}),
    );
    assert_eq!(
        session.wait(|row| row["id"] == "allow")["value"]["accepted"],
        true
    );
    let finished = session.wait(|row| row["event"]["event"]["type"] == "tool_finished");
    let output = &finished["event"]["event"]["output"];
    assert_eq!(output["tool_name"], name);
    assert_eq!(output["ok"], true, "{output}");
    output.clone()
}

fn capture(session: &mut Session) -> Value {
    session.send("capture", json!({"op":"checkpoint"}));
    let result = session.wait(|row| row["id"] == "capture");
    assert_eq!(result["ok"], true, "{result}");
    result["value"]["budget_observations"][0]["autonomous_budget"].clone()
}

#[test]
fn resumed_task_fetches_evidence_omitted_from_the_first_model_request() {
    let provider = Provider::new();
    let fixture = tempfile::tempdir().unwrap();
    let settings = budget_settings(fixture.path(), &provider);
    let mut config: Value = serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
    config["max_decisions"] = json!(32);
    config["context"] = json!("dynamic");
    config["always_loaded_tools"] = json!(["fs.read", "context.manage"]);
    std::fs::write(&settings, serde_json::to_vec(&config).unwrap()).unwrap();
    let project = fixture.path().join("project");
    std::fs::write(project.join("timing.log"), TIMING_EVIDENCE).unwrap();
    for i in 1..=14 {
        std::fs::write(
            project.join(format!("receipt-{i}.txt")),
            format!("Receipt {i} checked."),
        )
        .unwrap();
    }

    let mut warm = Session::spawn(&settings, "timing");
    let ready = warm.wait(|row| row["kind"] == "session_ready");
    assert_eq!(ready["resumed_from_checkpoint"], false);
    let first_run = ready["snapshot"]["run_id"].clone();
    warm.send("start", json!({"op":"start","goal":"Review report timings","instruction":"SEED_TIMING_ARCHIVE. Review the timing and receipt records."}));
    let started = warm.wait(|row| row["id"] == "start");
    assert_eq!(started["ok"], true, "{started}");
    let task = &started["value"]["task_id"];
    assert!(task.is_string());
    warm.wait(|row| row["event"]["event"]["type"] == "turn_completed");
    warm.close();

    let mut cold = Session::spawn(&settings, "timing");
    let ready = cold.wait(|row| row["kind"] == "session_ready");
    assert_eq!(ready["resumed_from_checkpoint"], true);
    assert_eq!(ready["snapshot"]["focus_task_id"], *task);
    assert_ne!(ready["snapshot"]["run_id"], first_run);
    cold.send("revisit", json!({"op":"steer","task_id":task,"instruction":"REVISIT_TIMING_ARCHIVE. What could explain the first report taking eleven seconds and the second one second?"}));
    let steered = cold.wait(|row| row["id"] == "revisit");
    assert_eq!(steered["ok"], true, "{steered}");
    let fetched = cold.wait(|row| row["event"]["event"]["output"]["call_id"] == "recall-timing");
    let output = &fetched["event"]["event"]["output"];
    assert_eq!(output["ok"], true, "{output}");
    assert!(
        output["model_content"]
            .as_str()
            .unwrap()
            .contains(TIMING_EVIDENCE)
    );
    cold.wait(|row| row["event"]["event"]["type"] == "turn_completed");
    cold.close();
}

#[test]
fn isolated_named_workspaces_restore_after_an_abrupt_exit() {
    let provider = Provider::with_isolation_script(true);
    let fixture = tempfile::tempdir().unwrap();
    let project = fixture.path().join("project");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("seed.txt"), "baseline").unwrap();
    std::fs::write(project.join("unselected.txt"), "keep in the source").unwrap();
    let settings = fixture.path().join("settings.json");
    let state_root = fixture.path().join("operator-session-state".repeat(4));
    std::fs::write(
        &settings,
        json!({
            "schema":"agent.session.v1","workspace":project,"state_dir":state_root,
            "isolation_sources":["seed.txt"],
            "max_decisions":12,"timeout_secs":60,
            "environment":{
                "OPENAI_BASE_URL":provider.endpoint,"OPENAI_MODEL":"fixture-agent",
                "OPENAI_API_PROTOCOL":"chat","AGENT_IMAGE_MODEL":"fixture-image",
                "MAINTENANCE_MAX_CALLS_PER_MAINTAIN":"0"
            },
            "always_loaded_tools":["capability.manage","task.complete","fs.write","image.generate"]
        })
        .to_string(),
    )
    .unwrap();
    let checked = command(&settings)
        .args(["--check-settings", "--session=alpha", "--isolated"])
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let checked: Value = serde_json::from_slice(&checked.stdout).unwrap();
    assert_eq!(checked["session_plan"]["mode"], "isolated");
    assert_eq!(checked["session_plan"]["source_paths"], json!(["seed.txt"]));
    assert_eq!(checked["session_plan"]["checkpoint_sequence"], Value::Null);
    assert!(!state_root.exists());

    let mut alpha = Session::spawn_with_mode(&settings, "alpha", true);
    let alpha_ready = alpha.wait(|row| row["kind"] == "session_ready");
    let mut beta = Session::spawn_with_mode(&settings, "beta", true);
    let beta_ready = beta.wait(|row| row["kind"] == "session_ready");
    assert_ne!(alpha_ready["workspace"], beta_ready["workspace"]);
    assert_ne!(alpha_ready["state_dir"], beta_ready["state_dir"]);
    assert_eq!(alpha_ready["resumed_from_checkpoint"], false);
    let alpha_root = Path::new(alpha_ready["workspace"].as_str().unwrap());
    let beta_root = Path::new(beta_ready["workspace"].as_str().unwrap());
    for root in [alpha_root, beta_root] {
        assert_eq!(
            std::fs::read_to_string(root.join("seed.txt")).unwrap(),
            "baseline"
        );
        assert!(!root.join("unselected.txt").exists());
    }
    let dupe = command(&settings).arg("--session=alpha").output().unwrap();
    assert!(!dupe.status.success());
    assert!(String::from_utf8_lossy(&dupe.stderr).contains("already has an owner"));
    let delivery = fixture.path().join("alpha-delivery");
    let export_arg = format!("--export-delivery={}", delivery.display());
    let verify_arg = format!("--verify-delivery={}", delivery.display());
    let live_export = command(&settings)
        .args(["--session=alpha", &export_arg])
        .output()
        .unwrap();
    assert!(!live_export.status.success());
    assert!(String::from_utf8_lossy(&live_export.stderr).contains("already has an owner"));
    assert!(!delivery.exists());

    for (session, marker, ready) in [
        (&mut alpha, "TB235_ALPHA", &alpha_ready),
        (&mut beta, "TB235_BETA", &beta_ready),
    ] {
        session.send(
            "start",
            json!({"op":"start","goal":marker,"instruction":marker}),
        );
        let reply = session.wait(|row| row["id"] == "start");
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(
            reply["value"]["task_id"],
            ready["task_workspace"]["task_id"]
        );
    }
    approve_tool(&mut alpha, "fs.write");
    approve_tool(&mut beta, "fs.write");
    let alpha_image = approve_tool(&mut alpha, "image.generate");
    let beta_image = approve_tool(&mut beta, "image.generate");
    for session in [&alpha, &beta] {
        session.wait(|row| row["event"]["event"]["type"] == "turn_completed");
    }
    assert_eq!(
        std::fs::read_to_string(alpha_root.join("report.txt")).unwrap(),
        "alpha\n"
    );
    assert_eq!(
        std::fs::read_to_string(beta_root.join("report.txt")).unwrap(),
        "beta\n"
    );
    assert!(!project.join("report.txt").exists());
    let budget = capture(&mut alpha);
    assert!(budget["decisions_used"].as_u64().unwrap() > 0);
    // Abort only the fixture's child after observing a durable checkpoint.
    alpha.child.kill().unwrap();
    assert!(!alpha.child.wait().unwrap().success());
    drop(alpha);
    let beta_end = beta.close();
    std::fs::write(project.join("seed.txt"), "edited after allocation").unwrap();

    // Reopen by name without requesting another allocation.
    let mut reopened = Session::spawn(&settings, "alpha");
    let restored = reopened.wait(|row| row["kind"] == "session_ready");
    let task_id = &alpha_ready["task_workspace"]["task_id"];
    assert_eq!(restored["task_workspace"], alpha_ready["task_workspace"]);
    assert_eq!(restored["resumed_from_checkpoint"], true);
    assert_eq!(restored["snapshot"]["focus_task_id"], *task_id);
    assert_eq!(
        std::fs::read_to_string(alpha_root.join("seed.txt")).unwrap(),
        "baseline"
    );
    assert_eq!(capture(&mut reopened), budget);
    reopened.send(
        "artifact",
        json!({"op":"artifact","reference":alpha_image["artifact_ref"]}),
    );
    assert_eq!(
        reopened.wait(|row| row["id"] == "artifact")["value"]["content_base64"],
        PNG
    );
    reopened.send(
        "foreign",
        json!({"op":"artifact","reference":beta_image["artifact_ref"]}),
    );
    assert_eq!(reopened.wait(|row| row["id"] == "foreign")["ok"], false);
    let requests_before_steer = provider.main_requests.load(Ordering::SeqCst);
    reopened.send(
        "steer",
        json!({"op":"steer","task_id":task_id,"instruction":"TB235_RESUMED observe only"}),
    );
    let steered = reopened.wait(|row| row["id"] == "steer");
    assert_eq!(steered["value"]["task_id"], *task_id);
    reopened.wait(|row| row["event"]["event"]["type"] == "turn_completed");
    assert!(provider.main_requests.load(Ordering::SeqCst) > requests_before_steer);
    let continued_budget = capture(&mut reopened);
    assert_eq!(continued_budget["owner_run_id"], budget["owner_run_id"]);
    assert_eq!(continued_budget["deadline_ms"], budget["deadline_ms"]);
    assert!(continued_budget["decisions_used"].as_u64() > budget["decisions_used"].as_u64());
    reopened.close();
    let mut again = Session::spawn(&settings, "alpha");
    let ready = again.wait(|row| row["kind"] == "session_ready");
    assert_eq!(ready["snapshot"]["focus_task_id"], *task_id);
    assert_eq!(capture(&mut again), continued_budget);
    again.close();
    assert_eq!(provider.generated.load(Ordering::SeqCst), 2);
    assert_eq!(
        std::fs::read_to_string(alpha_root.join("report.txt")).unwrap(),
        "alpha\n"
    );

    let requests = provider.main_requests.load(Ordering::SeqCst);
    let offline_settings = fixture.path().join("offline-settings.json");
    let mut offline: Value = serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
    offline["env_file"] = json!(fixture.path().join("missing-provider.env"));
    std::fs::write(&offline_settings, serde_json::to_vec(&offline).unwrap()).unwrap();
    let preflight = command(&offline_settings)
        .args(["--session=alpha", "--check-settings"])
        .output()
        .unwrap();
    assert!(!preflight.status.success());
    assert!(
        String::from_utf8_lossy(&preflight.stderr).contains("resolve explicit provider env file")
    );
    let export = command(&offline_settings)
        .args(["--session=alpha", &export_arg])
        .output()
        .unwrap();
    assert!(
        export.status.success(),
        "{}",
        String::from_utf8_lossy(&export.stderr)
    );
    let receipt: Value = serde_json::from_slice(&export.stdout).unwrap();
    assert_eq!(receipt["task_id"], *task_id);
    assert_eq!(receipt["changed_entries"], 1);
    assert_eq!(
        std::fs::read(delivery.join("after/report.txt")).unwrap(),
        b"alpha\n"
    );
    assert!(!delivery.join("before/report.txt").exists());
    assert!(!delivery.join("after/seed.txt").exists());

    let different_settings = fixture.path().join("changed-scope.json");
    let mut changed: Value = serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
    changed["isolation_sources"] = json!(["seed.txt", "unselected.txt"]);
    std::fs::write(&different_settings, serde_json::to_vec(&changed).unwrap()).unwrap();
    let different = command(&different_settings)
        .args(["--session=alpha", "--check-settings"])
        .output()
        .unwrap();
    assert!(!different.status.success());
    assert!(String::from_utf8_lossy(&different.stderr).contains("sealed source scope"));

    let found = command(&settings)
        .arg("--search-sessions=TB235_ALPHA")
        .output()
        .unwrap();
    assert!(found.status.success());
    let found: Value = serde_json::from_slice(&found.stdout).unwrap();
    assert_eq!(
        found["search"]["matches"][0]["tasks"][0]["task_id"],
        *task_id
    );
    let stored = command(&settings)
        .args(["--check-settings", "--session=alpha"])
        .output()
        .unwrap();
    assert!(stored.status.success());
    let stored: Value = serde_json::from_slice(&stored.stdout).unwrap();
    assert_eq!(stored["session_plan"]["has_autonomous_budget"], true);
    assert_eq!(stored["session_plan"]["checkpoint_task_id"], *task_id);

    let checkpoint_name = beta_end["checkpoint"]["artifact"].as_str().unwrap();
    let beta_checkpoints = Path::new(beta_ready["state_dir"].as_str().unwrap()).join("checkpoints");
    let foreign = Path::new(alpha_ready["state_dir"].as_str().unwrap())
        .join("checkpoints")
        .join(checkpoint_name);
    std::fs::copy(beta_checkpoints.join(checkpoint_name), &foreign).unwrap();
    let mismatch = command(&settings)
        .args(["--check-settings", "--session=alpha"])
        .output()
        .unwrap();
    assert!(!mismatch.status.success());
    assert!(String::from_utf8_lossy(&mismatch.stderr).contains("checkpoint workspace binding"));
    let verified = command(&offline_settings)
        .args(["--session=alpha", &verify_arg])
        .output()
        .unwrap();
    assert!(
        verified.status.success(),
        "{}",
        String::from_utf8_lossy(&verified.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&verified.stdout).unwrap(),
        receipt
    );
    assert_eq!(provider.main_requests.load(Ordering::SeqCst), requests);
    std::fs::remove_file(foreign).unwrap();

    let directory = Path::new(alpha_ready["task_workspace"]["directory"].as_str().unwrap());
    std::fs::create_dir(directory.parent().unwrap().join("ambiguous-allocation")).unwrap();
    let refused = command(&settings)
        .args(["--check-settings", "--session=alpha"])
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("multiple allocations"));

    let pool = directory.parent().unwrap().canonicalize().unwrap();
    let test_state = state_root.canonicalize().unwrap();
    assert!(pool.starts_with(&test_state) && pool != test_state);
    std::fs::rename(&pool, test_state.join("parked-isolation-fixture")).unwrap();
    let missing = command(&settings)
        .args(["--check-settings", "--session=alpha"])
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("isolated session workspace is missing")
    );
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[path = "named_sessions/verification_recovery.rs"]
mod verification_recovery;

#[test]
fn autonomous_demo_uses_the_current_instruction_and_reports_a_write_attempt() {
    for allow in [false, true] {
        let fixture = tempfile::tempdir().unwrap();
        let project = fixture.path().join("project");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("seed.txt"), b"keep").unwrap();
        let settings = fixture.path().join("operator.json");
        let grants = if allow {
            json!([{"id":"demo-hello","risk":"WorkspaceWrite","target":{"workspace_path_prefix":"hello.txt"},
                "constraint":{"max_content_bytes":64},"expires_at_ms":u64::MAX}])
        } else {
            json!([])
        };
        std::fs::write(&settings, serde_json::to_vec(&json!({
            "schema":"agent.session.v1","workspace":project,"state_dir":fixture.path().join("sessions"),
            "isolation_sources":["seed.txt"],"max_decisions":4,"final_reviews":1,"timeout_secs":30,
            "grants":grants,
            "environment":{"AGENT_DEMO":"1","MAINTENANCE_MAX_CALLS_PER_MAINTAIN":"0"}
        })).unwrap()).unwrap();
        let result = command(&settings)
            .args(["--session=demo", "--isolated", "--goal=demo: write hello"])
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(2),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let rows: Vec<Value> = std::str::from_utf8(&result.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let finished: Vec<_> = rows
            .iter()
            .map(|row| &row["event"]["event"])
            .filter(|event| {
                event["type"] == "tool_finished" && event["output"]["tool_name"] == "fs.write"
            })
            .collect();
        assert_eq!(finished.len(), 1);
        assert_eq!(finished[0]["output"]["ok"], allow);
        let ready = rows
            .iter()
            .find(|row| row["kind"] == "session_ready")
            .unwrap();
        let hello = Path::new(ready["workspace"].as_str().unwrap()).join("hello.txt");
        assert_eq!(hello.exists(), allow);
        if allow {
            assert_eq!(std::fs::read(hello).unwrap(), b"hello from the demo agent");
        }
        assert!(!project.join("hello.txt").exists());
        let final_message = rows
            .iter()
            .map(|row| &row["event"]["event"])
            .find(|event| event["type"] == "assistant_message")
            .unwrap();
        assert_eq!(
            final_message["content"],
            "[mock model] The hello.txt write attempt returned a tool result."
        );
    }
}

#[tokio::test]
async fn delivery_acceptance_binds_the_reconstructed_tree_and_recipe() {
    let fixture = tempfile::tempdir().unwrap();
    let project = fixture.path().join("project");
    let home = fixture.path().join("sessions");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("seed.txt"), b"sealed seed").unwrap();
    std::fs::write(project.join("old.txt"), b"remove this").unwrap();
    std::fs::write(project.join("unselected.txt"), b"outside scope").unwrap();
    let scope = agent_workspace::TaskWorkspaceScope::new(vec!["seed.txt".into(), "old.txt".into()])
        .unwrap();
    let named = agent_compose::sessions::NamedSession::open(&project, &home, "delivery-check")
        .await
        .unwrap();
    let owner = named.acquire().unwrap();
    let plan = named.plan_with_scope(true, scope).await.unwrap();
    let workspace = plan.open_workspace().await.unwrap();
    std::fs::remove_file(workspace.root().join("old.txt")).unwrap();
    std::fs::write(workspace.root().join("result.txt"), b"delivery one").unwrap();
    drop(owner);

    let settings = fixture.path().join("operator.json");
    let interpreter = tool_runtime::resolve_python_interpreter(&[]).unwrap();
    let write_recipe = |revision: &str, program: &str, timeout_ms: u64| {
        let argv = interpreter.command_argv(["-B".to_owned(), "-c".into(), program.into()]);
        let mut recipe = tool_runtime::VerificationRecipe::new(
            "delivery.test",
            "Check delivered files",
            revision,
            argv,
        )
        .unwrap();
        recipe.timeout_ms = timeout_ms;
        std::fs::write(
            &settings,
            serde_json::to_vec(&json!({
                "schema":"agent.session.v1", "workspace":project, "state_dir":home,
                "env_file":fixture.path().join("removed-provider.env"),
                "max_decisions":4, "timeout_secs":30, "recipes":[recipe]
            }))
            .unwrap(),
        )
        .unwrap();
    };
    let run = |option: &str, bundle: &Path, code: i32| -> Value {
        let mut invocation = command(&settings);
        invocation.args([
            "--session=delivery-check",
            &format!("{option}={}", bundle.display()),
        ]);
        if matches!(
            option,
            "--validate-delivery" | "--check-delivery-acceptance"
        ) {
            invocation.arg("--recipe=delivery.test");
        }
        let result = invocation.output().unwrap();
        assert_eq!(
            result.status.code(),
            Some(code),
            "stdout={}\nstderr={}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice(&result.stdout).unwrap()
    };
    write_recipe(
        "v1",
        "from pathlib import Path; assert Path('seed.txt').read_bytes() == b'sealed seed'; assert not Path('old.txt').exists(); assert not Path('unselected.txt').exists(); assert Path('result.txt').read_bytes() == b'delivery one'; Path('target').mkdir(); print('candidate accepted')",
        10_000,
    );
    let first = fixture.path().join("first-delivery");
    let exported = run("--export-delivery", &first, 0);
    let missing = run("--check-delivery-acceptance", &first, 2);
    assert_eq!(missing["status"], "missing");
    std::fs::write(workspace.root().join("result.txt"), b"delivery two").unwrap();
    let accepted = run("--validate-delivery", &first, 0);
    assert_eq!(accepted["status"], "passed");
    assert_eq!(accepted["record"]["run"]["exit_code"], 0);
    assert!(
        accepted["record"]["run"]["stdout_tail"]
            .as_str()
            .unwrap()
            .contains("candidate accepted")
    );
    assert_eq!(accepted["delivery"], exported);
    assert_eq!(run("--check-delivery-acceptance", &first, 0), accepted);
    assert!(!workspace.root().join("target").exists());
    let changed_body = first.join("after/result.txt");
    std::fs::write(&changed_body, b"tampered").unwrap();
    let tampered = command(&settings)
        .args([
            "--session=delivery-check",
            "--recipe=delivery.test",
            &format!("--check-delivery-acceptance={}", first.display()),
        ])
        .output()
        .unwrap();
    assert_eq!(tampered.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&tampered.stderr).contains("delivery after bytes"));
    std::fs::write(&changed_body, b"delivery one").unwrap();

    let second = fixture.path().join("second-delivery");
    let second_exported = run("--export-delivery", &second, 0);
    assert_ne!(
        second_exported["resulting_tree_sha256"],
        exported["resulting_tree_sha256"]
    );
    assert_eq!(
        run("--check-delivery-acceptance", &second, 2)["status"],
        "stale"
    );
    let failed = run("--validate-delivery", &second, 2);
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["record"]["run"]["exit_code"], 1);
    assert_eq!(run("--check-delivery-acceptance", &second, 2), failed);

    write_recipe(
        "v2",
        "from pathlib import Path; Path('seed.txt').write_text('mutated by checker')",
        10_000,
    );
    assert_eq!(
        run("--check-delivery-acceptance", &second, 2)["status"],
        "stale"
    );
    let invalidated = run("--validate-delivery", &second, 2);
    assert_eq!(invalidated["status"], "invalidated");
    assert_eq!(invalidated["record"]["run"]["exit_code"], 0);
    assert_eq!(
        std::fs::read(workspace.root().join("seed.txt")).unwrap(),
        b"sealed seed"
    );
    assert_eq!(
        std::fs::read(project.join("old.txt")).unwrap(),
        b"remove this"
    );
    assert!(!project.join("result.txt").exists());

    write_recipe("v3", "import time; time.sleep(5)", 100);
    let timed_out = run("--validate-delivery", &second, 2);
    assert_eq!(timed_out["status"], "timed_out");
    assert_eq!(timed_out["record"]["run"]["timed_out"], true);
}

fn budget_settings(root: &Path, provider: &Provider) -> std::path::PathBuf {
    let project = root.join("project");
    std::fs::create_dir(&project).unwrap();
    let settings = root.join("settings.json");
    std::fs::write(
        &settings,
        json!({
            "schema":"agent.session.v1","workspace":project,"state_dir":root.join("sessions"),
            "max_decisions":6,"final_reviews":1,"timeout_secs":60,
            "environment":{
                "OPENAI_BASE_URL":provider.endpoint,"OPENAI_MODEL":"fixture-agent",
                "OPENAI_API_PROTOCOL":"chat","MAINTENANCE_MAX_CALLS_PER_MAINTAIN":"0"
            }
        })
        .to_string(),
    )
    .unwrap();
    settings
}

#[test]
fn cold_restore_retains_a_decision_reserved_before_any_main_request() {
    let provider = Provider::new();
    let fixture = tempfile::tempdir().unwrap();
    let settings = budget_settings(fixture.path(), &provider);
    let mut armed = command(&settings);
    armed.env(
        "FOCUS_AGENT_FAILPOINTS",
        "autonomous-after-decision-reservation",
    );
    let mut interrupted = Session::spawn_command(armed, "before-send", false);
    interrupted.wait(|row| row["kind"] == "session_ready");
    interrupted.send(
        "start",
        json!({"op":"start","goal":"retain the original decision budget","instruction":"TB237_SETTLED_MODEL initial"}),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = interrupted.child.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "reservation failpoint did not fire"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(status.code(), Some(9));
    assert_eq!(provider.main_requests.load(Ordering::SeqCst), 0);

    let mut resumed = Session::spawn(&settings, "before-send");
    let ready = resumed.wait(|row| row["kind"] == "session_ready");
    let task = &ready["snapshot"]["focus_task_id"];
    assert!(task.is_string());
    let saved = capture(&mut resumed);
    assert_eq!(saved["decisions_used"], 1);
    assert_eq!(
        ready["snapshot"]["autonomous_recovery"]["phase"],
        "reserved"
    );
    assert_eq!(saved["durable_receipt"]["last_dispatch"], Value::Null);
    resumed.send("continue", json!({"op":"continue","task_id":task}));
    let reply = resumed.wait(|row| row["id"] == "continue");
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["value"]["task_id"], *task);
    resumed.wait(|row| row["event"]["event"]["type"] == "turn_completed");
    let continued = capture(&mut resumed);
    let requests = provider.main_requests.load(Ordering::SeqCst);
    assert!(requests > 0);
    assert_eq!(continued["decisions_used"], 1 + requests);
    assert_eq!(continued["deadline_ms"], saved["deadline_ms"]);
    resumed.close();

    let mut edited: Value = serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
    edited["max_decisions"] = json!(7);
    std::fs::write(&settings, serde_json::to_vec(&edited).unwrap()).unwrap();
    let mut changed = Session::spawn(&settings, "before-send");
    changed.wait(|row| row["kind"] == "session_ready");
    changed.send(
        "steer",
        json!({"op":"steer","task_id":task,"instruction":"TB237_SETTLED_MODEL changed limit"}),
    );
    let refused = changed.wait(|row| row["id"] == "steer");
    assert_eq!(refused["ok"], false);
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("autonomous budget recovery")
    );
    assert_eq!(provider.main_requests.load(Ordering::SeqCst), requests);
    changed.close();
}

#[test]
fn a_sent_request_with_unknown_usage_stays_fenced_after_repeated_reopens() {
    let provider = Provider::new();
    let fixture = tempfile::tempdir().unwrap();
    let settings = budget_settings(fixture.path(), &provider);
    let mut interrupted = Session::spawn(&settings, "after-send");
    let original = interrupted.wait(|row| row["kind"] == "session_ready");
    interrupted.send(
        "start",
        json!({"op":"start","goal":"retain a request with unknown usage","instruction":"TB237_HOLD_MODEL"}),
    );
    let started = interrupted.wait(|row| row["id"] == "start");
    let task = &started["value"]["task_id"];
    assert!(task.is_string(), "{started}");
    let deadline = Instant::now() + Duration::from_secs(12);
    while provider.main_requests.load(Ordering::SeqCst) == 0 {
        assert!(
            Instant::now() < deadline,
            "main request did not reach the fixture"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    interrupted.child.kill().unwrap();
    assert!(!interrupted.child.wait().unwrap().success());
    provider.release_held_model.store(true, Ordering::SeqCst);

    let events = run_events(&original);
    let attempts: Vec<_> = events
        .iter()
        .filter(|row| row["type"] == "model_attempt")
        .collect();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    let admitted = attempts[0];
    assert_eq!(admitted["state"]["kind"], "admitted");
    assert_eq!(admitted["attempt"]["task_id"], *task);
    assert_eq!(admitted["attempt"]["number"], 1);
    assert!(
        !events
            .iter()
            .any(|row| row["type"] == "autonomous_dispatch_accounted")
    );

    for authorize_gap in [false, true] {
        let mut entry = command(&settings);
        if authorize_gap {
            entry.arg(format!(
                "--resume-with-unknown-usage={}",
                task.as_str().unwrap()
            ));
        }
        let mut resumed = Session::spawn_command(entry, "after-send", false);
        let ready = resumed.wait(|row| row["kind"] == "session_ready");
        assert_eq!(ready["snapshot"]["focus_task_id"], *task);
        let diagnostic = &ready["snapshot"]["autonomous_recovery"];
        assert_eq!(diagnostic["phase"], "usage_pending");
        assert_eq!(diagnostic["task_id"], *task);
        assert_eq!(diagnostic["decisions_used"], 1);
        assert_eq!(
            diagnostic["operation_id"],
            admitted["attempt"]["operation_id"]
        );
        assert_eq!(
            diagnostic["dispatch_turn_id"],
            admitted["attempt"]["turn_id"]
        );
        assert_eq!(
            ready["snapshot"]["continue_readiness"]["reason"],
            "recovery_required"
        );
        resumed.send(
            "steer",
            json!({"op":"steer","task_id":task,"instruction":"TB237_SETTLED_MODEL another attempt"}),
        );
        let refused = resumed.wait(|row| row["id"] == "steer");
        assert_eq!(refused["ok"], false);
        assert!(
            refused["error"]
                .as_str()
                .unwrap()
                .contains("autonomous budget recovery")
        );
        resumed.send("continue", json!({"op":"continue","task_id":task}));
        assert_eq!(resumed.wait(|row| row["id"] == "continue")["ok"], false);
        assert_eq!(provider.main_requests.load(Ordering::SeqCst), 1);
        resumed.close();
    }
}

#[test]
fn original_deadline_cancels_a_held_provider_and_keeps_the_unknown_receipt() {
    let provider = Provider::new();
    let fixture = tempfile::tempdir().unwrap();
    let settings = budget_settings(fixture.path(), &provider);
    let mut config: Value = serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
    config["timeout_secs"] = json!(1);
    std::fs::write(&settings, serde_json::to_vec(&config).unwrap()).unwrap();
    let mut session = Session::spawn(&settings, "deadline");
    session.wait(|row| row["kind"] == "session_ready");
    let start = Instant::now();
    session.send(
        "start",
        json!({"op":"start","goal":"stop an in-flight request","instruction":"TB237_HOLD_MODEL"}),
    );
    let started = session.wait(|row| row["id"] == "start");
    assert_eq!(started["ok"], true, "{started}");
    let task = &started["value"]["task_id"];
    session.send("status", json!({"op":"status"}));
    let status = session.wait(|row| row["id"] == "status");
    assert_eq!(status["value"]["focus_task_id"], *task);
    let cancelled = session.wait(|row| row["event"]["event"]["type"] == "turn_cancelled");
    assert_eq!(cancelled["event"]["event"]["reason"], "deadline");
    assert_eq!(cancelled["event"]["event"]["task_id"], *task);
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(4),
        "late cancellation after {elapsed:?}"
    );
    assert_eq!(provider.main_requests.load(Ordering::SeqCst), 1);
    eprintln!("held model cancelled in {} ms", elapsed.as_millis());
    session.close();
    provider.release_held_model.store(true, Ordering::SeqCst);
    let mut session = Session::spawn(&settings, "deadline");
    let ready = session.wait(|row| row["kind"] == "session_ready");
    assert_eq!(
        ready["snapshot"]["autonomous_recovery"]["phase"],
        "usage_pending"
    );
    session.send("continue", json!({"op":"continue","task_id":task}));
    assert_eq!(session.wait(|row| row["id"] == "continue")["ok"], false);
    assert_eq!(provider.main_requests.load(Ordering::SeqCst), 1);
    session.close();
}

#[test]
fn original_deadline_reaps_a_started_verifier_before_the_recipe_timeout() {
    let provider = Provider::new();
    let fixture = tempfile::tempdir().unwrap();
    let settings = budget_settings(fixture.path(), &provider);
    let pid_file = fixture.path().join("verify.pid");
    let python = tool_runtime::resolve_python_interpreter(&[]).unwrap();
    let argv = python.command_argv([
        "-B".to_owned(), "-c".to_owned(),
        "import os,pathlib,sys,time;pathlib.Path(sys.argv[1]).write_text(str(os.getpid()));time.sleep(15)".to_owned(),
        pid_file.to_str().unwrap().to_owned(),
    ]);
    let mut config: Value = serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
    config["timeout_secs"] = json!(3);
    config["always_loaded_tools"] = json!(["verify.run"]);
    config["recipes"] = json!([{"id":"crash.probe","description":"Deadline fixture","revision":"v1","reuse":"task_scoped","source_read_only":true,"timeout_ms":15000,"argv":argv}]);
    std::fs::write(&settings, serde_json::to_vec(&config).unwrap()).unwrap();
    let mut session = Session::spawn(&settings, "deadline-verify");
    session.wait(|row| row["kind"] == "session_ready");
    let started = Instant::now();
    session.send("start", json!({"op":"start","goal":"finish only within original deadline","instruction":"TB253_VERIFY_RESOURCES"}));
    let started_task = session.wait(|row| row["id"] == "start");
    let task_id = &started_task["value"]["task_id"];
    let pending = session.wait(|row| row["kind"] == "approval_requested");
    assert_eq!(pending["request"]["tool"], "verify.run");
    session.send("allow", json!({"op":"approval_respond","request_id":pending["request"]["request_id"],"decision":"Allow"}));
    assert_eq!(
        session.wait(|row| row["id"] == "allow")["value"]["accepted"],
        true
    );
    let pid = loop {
        if let Ok(pid) = std::fs::read_to_string(&pid_file)
            .and_then(|data| data.parse::<u32>().map_err(std::io::Error::other))
        {
            break pid;
        }
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "verifier was never observed"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(agent_process::process_is_running(pid));
    let cancelled = session.wait(|row| row["event"]["event"]["type"] == "turn_cancelled");
    assert_eq!(cancelled["event"]["event"]["task_id"], *task_id);
    assert_eq!(cancelled["event"]["event"]["reason"], "deadline");
    while agent_process::process_is_running(pid) {
        assert!(
            started.elapsed() < Duration::from_secs(9),
            "verifier cleanup missed its bound"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    eprintln!(
        "held verifier reaped after {} ms",
        started.elapsed().as_millis()
    );
    let end = session.close();
    assert_eq!(
        end["snapshot"]["pending_tool_cleanup_operation_id"],
        Value::Null
    );
    assert_eq!(provider.main_requests.load(Ordering::SeqCst), 1);
}

#[test]
fn cold_restore_reconciles_accounted_usage_before_writeback() {
    let provider = Provider::new();
    let fixture = tempfile::tempdir().unwrap();
    let settings = budget_settings(fixture.path(), &provider);
    let mut armed = command(&settings);
    armed.env("FOCUS_AGENT_FAILPOINTS", "autonomous-after-usage-audit");
    let mut interrupted = Session::spawn_command(armed, "accounted", false);
    let original = interrupted.wait(|row| row["kind"] == "session_ready");
    interrupted.send(
        "start",
        json!({"op":"start","goal":"reconcile the budget audit","instruction":"TB237_SETTLED_MODEL initial"}),
    );
    assert_eq!(interrupted.child.wait().unwrap().code(), Some(9));
    assert_eq!(provider.main_requests.load(Ordering::SeqCst), 1);
    let trace = Path::new(original["state_dir"].as_str().unwrap())
        .join("traces")
        .join(format!(
            "{}.jsonl",
            original["snapshot"]["run_id"].as_str().unwrap()
        ));
    let account: Value = serde_json::from_str(
        std::fs::read_to_string(trace)
            .unwrap()
            .lines()
            .last()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(account["event"]["type"], "autonomous_dispatch_accounted");
    let task = &account["event"]["task_id"];
    let mut resumed = Session::spawn(&settings, "accounted");
    let ready = resumed.wait(|row| row["kind"] == "session_ready");
    let diagnostic = &ready["snapshot"]["autonomous_recovery"];
    assert_eq!(diagnostic["phase"], "usage_accounted", "{ready}");
    assert_eq!(diagnostic["task_id"], *task);
    assert_eq!(diagnostic["operation_id"], account["event"]["operation_id"]);
    assert_eq!(diagnostic["decisions_used"], 1);
    assert_eq!(provider.main_requests.load(Ordering::SeqCst), 1);
    resumed.send("continue", json!({"op":"continue","task_id":task}));
    assert_eq!(resumed.wait(|row| row["id"] == "continue")["ok"], true);
    resumed.wait(|row| row["event"]["event"]["type"] == "turn_completed");
    let saved = capture(&mut resumed);
    assert_eq!(
        saved["decisions_used"],
        provider.main_requests.load(Ordering::SeqCst)
    );
    assert_eq!(saved["deadline_ms"], diagnostic["deadline_ms"]);
    resumed.close();
}

fn retry_budget_settings(
    root: &Path,
    provider: &Provider,
    require_usage: bool,
    max_decisions: usize,
) -> std::path::PathBuf {
    let settings = budget_settings(root, provider);
    let mut value: Value = serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
    value["max_decisions"] = json!(max_decisions);
    value["transport_recoveries"] = json!(0);
    value["environment"]["OPENAI_RETRY_ATTEMPT_LIMIT"] = json!("2");
    value["environment"]["OPENAI_RETRY_REQUIRE_USAGE"] =
        json!(if require_usage { "1" } else { "0" });
    std::fs::write(&settings, serde_json::to_vec(&value).unwrap()).unwrap();
    settings
}

fn run_events(ready: &Value) -> Vec<Value> {
    let trace = Path::new(ready["state_dir"].as_str().unwrap())
        .join("traces")
        .join(format!(
            "{}.jsonl",
            ready["snapshot"]["run_id"].as_str().unwrap()
        ));
    std::fs::read_to_string(trace)
        .unwrap()
        .lines()
        .map(|row| serde_json::from_str::<Value>(row).unwrap()["event"].clone())
        .collect()
}

fn assert_retry_accounting(
    events: &[Value],
    fully_reported: u32,
    totals: (u64, u64, u64),
) -> Value {
    let book: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "model_attempt")
        .collect();
    assert_eq!(book.len(), 4, "{book:?}");
    for (index, pair) in book.chunks_exact(2).enumerate() {
        assert_eq!(pair[0]["state"]["kind"], "admitted");
        assert_eq!(pair[1]["state"]["kind"], "settled");
        assert_eq!(pair[0]["attempt"], pair[1]["attempt"]);
        assert_eq!(pair[0]["attempt"]["number"], index + 1);
        assert_eq!(
            pair[0]["attempt"]["operation_id"],
            book[0]["attempt"]["operation_id"]
        );
    }
    let booked: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "model_used")
        .collect();
    assert_eq!(booked.len(), 1, "{booked:?}");
    let usage = booked[0];
    assert_eq!(usage["attempts"], 2);
    assert_eq!(usage["retries"], 1);
    assert_eq!(usage["input_tokens"], totals.0);
    assert_eq!(usage["output_tokens"], totals.1);
    assert_eq!(usage["cached_input_tokens"], totals.2);
    assert_eq!(
        usage["usage_identity"],
        if fully_reported == 2 {
            "observed"
        } else {
            "unknown"
        }
    );
    let receipt = &usage["usage"]["attempt_accounting"];
    assert_eq!(receipt["admitted"], 2);
    assert_eq!(receipt["settled"], 2);
    assert_eq!(receipt["fully_reported"], fully_reported);
    assert_eq!(receipt["operation_id"], book[0]["attempt"]["operation_id"]);
    usage.clone()
}

#[test]
fn observed_physical_retries_survive_the_budget_writeback_crash() {
    let provider = Provider::new();
    let fixture = tempfile::tempdir().unwrap();
    let settings = retry_budget_settings(fixture.path(), &provider, true, 6);
    let mut armed = command(&settings);
    armed.env("FOCUS_AGENT_FAILPOINTS", "autonomous-after-usage-audit");
    let mut interrupted = Session::spawn_command(armed, "known-retry", false);
    let original = interrupted.wait(|row| row["kind"] == "session_ready");
    interrupted.send(
        "start",
        json!({
            "op":"start","goal":"verify two reported attempts after restart",
            "instruction":"TB237_SETTLED_MODEL TB269_RETRY_ALL_KNOWN"
        }),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = interrupted.child.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "complete retry ledger did not reach writeback barrier"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(status.code(), Some(9));
    assert_eq!(provider.main_requests.load(Ordering::SeqCst), 2);
    let events = run_events(&original);
    let usage = assert_retry_accounting(&events, 2, (111, 24, 31));
    let last = events.last().unwrap();
    assert_eq!(last["type"], "autonomous_dispatch_accounted");
    assert_eq!(
        last["operation_id"],
        usage["usage"]["attempt_accounting"]["operation_id"]
    );
    let budget_path = Path::new(original["state_dir"].as_str().unwrap()).join(format!(
        "autonomous-budget-{}.json",
        last["task_id"].as_str().unwrap()
    ));
    let persisted: Value = serde_json::from_slice(&std::fs::read(budget_path).unwrap()).unwrap();
    let original_budget = &persisted["record"]["budget"];
    assert_eq!(original_budget["durable_receipt"]["pending_usage"], true);
    let mut resumed = Session::spawn(&settings, "known-retry");
    let ready = resumed.wait(|row| row["kind"] == "session_ready");
    let recovered = &ready["snapshot"]["autonomous_recovery"];
    assert_eq!(recovered["phase"], "usage_accounted", "{ready}");
    assert_eq!(recovered["operation_id"], last["operation_id"]);
    assert_eq!(recovered["decisions_used"], 1);
    assert_eq!(recovered["deadline_ms"], original_budget["deadline_ms"]);
    assert_eq!(provider.main_requests.load(Ordering::SeqCst), 2);
    resumed.send(
        "continue",
        json!({"op":"continue","task_id":last["task_id"]}),
    );
    assert_eq!(resumed.wait(|row| row["id"] == "continue")["ok"], true);
    resumed.wait(|row| row["event"]["event"]["type"] == "turn_completed");
    let budget = capture(&mut resumed);
    assert_eq!(
        budget["decisions_used"],
        provider.main_requests.load(Ordering::SeqCst) - 1
    );
    assert_eq!(budget["deadline_ms"], original_budget["deadline_ms"]);
    resumed.close();
}

#[test]
fn unknown_attempts_remain_unsettled_after_success_or_retry_exhaustion() {
    for (name, origin, terminal, reported, totals) in [
        (
            "unknown-retry",
            "TB269_UNOBSERVED_RETRY",
            "turn_completed",
            1,
            (80, 20, 24),
        ),
        (
            "retry-exhausted",
            "TB269_EXHAUST_RETRIES",
            "turn_failed",
            0,
            (0, 0, 0),
        ),
    ] {
        let provider = Provider::new();
        let fixture = tempfile::tempdir().unwrap();
        let settings = retry_budget_settings(fixture.path(), &provider, false, 1);
        let mut session = Session::spawn(&settings, name);
        let ready = session.wait(|row| row["kind"] == "session_ready");
        session.send(
            "start",
            json!({
                "op":"start","goal":"retain every unknown attempt",
                "instruction":format!("TB237_SETTLED_MODEL {origin}")
            }),
        );
        let started = session.wait(|row| row["id"] == "start");
        let task = &started["value"]["task_id"];
        assert!(task.is_string(), "{started}");
        session.wait(|row| row["event"]["event"]["type"] == terminal);
        session.close();
        assert_eq!(provider.main_requests.load(Ordering::SeqCst), 2);
        let events = run_events(&ready);
        assert_retry_accounting(&events, reported, totals);
        assert!(
            !events
                .iter()
                .any(|event| event["type"] == "autonomous_dispatch_accounted")
        );
        if reported == 0 {
            assert!(
                events
                    .iter()
                    .filter(|event| event["state"]["kind"] == "settled")
                    .all(|event| event["state"]["usage"].is_null())
            );
        }
        for _ in 0..2 {
            let mut reopened = Session::spawn(&settings, name);
            let ready = reopened.wait(|row| row["kind"] == "session_ready");
            assert_eq!(
                ready["snapshot"]["autonomous_recovery"]["phase"],
                "usage_pending"
            );
            assert_eq!(ready["snapshot"]["focus_task_id"], *task);
            reopened.send("continue", json!({"op":"continue","task_id":task}));
            assert_eq!(reopened.wait(|row| row["id"] == "continue")["ok"], false);
            reopened.close();
        }
        assert_eq!(provider.main_requests.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn explicit_unknown_usage_resume_requires_a_failed_turn_without_output() {
    for (name, attempt_limit, max_decisions, terminal) in [
        ("closed-failure", "1", 2, "turn_failed"),
        ("accepted-output", "2", 1, "turn_completed"),
    ] {
        let provider = Provider::new();
        let fixture = tempfile::tempdir().unwrap();
        let settings = retry_budget_settings(fixture.path(), &provider, false, max_decisions);
        let mut config: Value = serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
        config["environment"]["OPENAI_RETRY_ATTEMPT_LIMIT"] = json!(attempt_limit);
        std::fs::write(&settings, serde_json::to_vec(&config).unwrap()).unwrap();
        let mut session = Session::spawn(&settings, name);
        let ready = session.wait(|row| row["kind"] == "session_ready");
        session.send(
            "start",
            json!({
                "op":"start","goal":"check a closed dispatch with missing usage",
                "instruction":"TB237_SETTLED_MODEL TB269_UNOBSERVED_RETRY"
            }),
        );
        let started = session.wait(|row| row["id"] == "start");
        let task = &started["value"]["task_id"];
        assert!(task.is_string(), "{started}");
        let terminal_event = session.wait(|row| row["event"]["event"]["type"] == terminal);
        let end = session.close();
        let before = &end["checkpoint"]["budget_observations"][0]["autonomous_budget"];
        let events = run_events(&ready);
        let first_used = events
            .iter()
            .find(|row| row["type"] == "model_used")
            .unwrap();
        assert_eq!(first_used["usage_identity"], "unknown");
        let failed_operation = &first_used["usage"]["attempt_accounting"]["operation_id"];
        let failed = terminal == "turn_failed";

        let mut entry = command(&settings);
        entry.arg(format!(
            "--resume-with-unknown-usage={}",
            task.as_str().unwrap()
        ));
        let mut resumed = Session::spawn_command(entry, name, false);
        let resumed_ready = resumed.wait(|row| row["kind"] == "session_ready");
        assert_eq!(resumed_ready["snapshot"]["focus_task_id"], *task);
        if failed {
            assert_eq!(
                terminal_event["event"]["event"]["class"],
                "provider_transport"
            );
            assert_eq!(before["decisions_used"], 1);
            assert_eq!(before["durable_receipt"]["pending_usage"], true);
            let recovered = &resumed_ready["snapshot"]["autonomous_recovery"];
            assert_eq!(recovered["operation_id"], *failed_operation);
            assert_eq!(recovered["phase"], "usage_pending");
            assert_eq!(recovered["deadline_ms"], before["deadline_ms"]);
            assert_eq!(recovered["decisions_used"], 1);
            assert_eq!(provider.main_requests.load(Ordering::SeqCst), 1);
        } else {
            // A successful provider output can advance the task even when
            // its usage is incomplete. Use the first round's execution
            // boundary as the control (no second decision was admitted).
            assert_eq!(before["durable_receipt"]["pending_usage"], true);
            assert_eq!(before["decisions_used"], 1);
            assert_eq!(
                resumed_ready["snapshot"]["continue_readiness"]["reason"],
                "recovery_required"
            );
        }
        resumed.send("continue", json!({"op":"continue","task_id":task}));
        let reply = resumed.wait(|row| row["id"] == "continue");
        assert_eq!(
            reply["ok"], failed,
            "{reply}\n{resumed_ready}\n{end}\n{events:?}"
        );
        if failed {
            resumed.wait(|row| row["event"]["event"]["type"] == "turn_completed");
            let after = capture(&mut resumed);
            assert_eq!(after["decisions_used"], 2);
            assert_eq!(after["deadline_ms"], before["deadline_ms"]);
            assert_eq!(
                after["transport_recoveries_used"],
                before["transport_recoveries_used"]
            );
            assert_ne!(after["durable_receipt"]["last_dispatch"], *failed_operation);
            assert_eq!(after["durable_receipt"]["pending_usage"], false);
            assert_eq!(after["durable_receipt"]["earlier_usage_unknown"], true);
        }
        resumed.close();

        let events = run_events(&resumed_ready);
        let audit = events
            .iter()
            .find(|row| row["type"] == "autonomous_usage_gap_resume_authorized");
        if failed {
            let audit = audit.unwrap();
            assert_eq!(audit["last_failed_operation_id"], *failed_operation);
            assert!(audit["last_accounted_operation_id"].is_null());
        } else {
            assert!(audit.is_none());
        }
        assert_eq!(provider.main_requests.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn a_later_accounted_decision_cannot_clear_an_earlier_unknown_dispatch() {
    let provider = Provider::new();
    let fixture = tempfile::tempdir().unwrap();
    let settings = retry_budget_settings(fixture.path(), &provider, false, 6);
    let mut session = Session::spawn(&settings, "unknown-before-review");
    let ready = session.wait(|row| row["kind"] == "session_ready");
    session.send(
        "start",
        json!({
            "op":"start","goal":"retain unknown usage across the next decision",
            "instruction":"TB237_SETTLED_MODEL TB269_UNOBSERVED_RETRY"
        }),
    );
    let started = session.wait(|row| row["id"] == "start");
    let task = &started["value"]["task_id"];
    assert!(task.is_string(), "{started}");
    session.wait(|row| row["event"]["event"]["type"] == "turn_completed");
    session.close();
    assert_eq!(provider.main_requests.load(Ordering::SeqCst), 3);
    let events = run_events(&ready);
    let usage: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "model_used")
        .collect();
    assert_eq!(usage.len(), 2);
    assert_eq!(usage[0]["usage_identity"], "unknown");
    assert_eq!(usage[0]["usage"]["attempt_accounting"]["admitted"], 2);
    assert_eq!(usage[1]["usage_identity"], "observed");
    let accounted: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "autonomous_dispatch_accounted")
        .collect();
    assert_eq!(accounted.len(), 1);
    assert_eq!(
        accounted[0]["operation_id"],
        usage[1]["usage"]["attempt_accounting"]["operation_id"]
    );
    let mut reopened = Session::spawn(&settings, "unknown-before-review");
    let ready = reopened.wait(|row| row["kind"] == "session_ready");
    let recovery = &ready["snapshot"]["autonomous_recovery"];
    assert_eq!(recovery["phase"], "earlier_usage_unknown");
    assert_eq!(recovery["decisions_used"], 2);
    reopened.send("continue", json!({"op":"continue","task_id":task}));
    assert_eq!(reopened.wait(|row| row["id"] == "continue")["ok"], false);
    reopened.close();
    assert_eq!(provider.main_requests.load(Ordering::SeqCst), 3);

    let mut entry = command(&settings);
    entry.arg(format!(
        "--resume-with-unknown-usage={}",
        task.as_str().unwrap()
    ));
    let mut authorized = Session::spawn_command(entry, "unknown-before-review", false);
    let continued_ready = authorized.wait(|row| row["kind"] == "session_ready");
    let continued_budget = &continued_ready["snapshot"]["autonomous_recovery"];
    assert_eq!(continued_ready["snapshot"]["focus_task_id"], *task);
    assert_eq!(
        continued_ready["snapshot"]["continue_readiness"]["can_continue"],
        true
    );
    assert_eq!(continued_budget, recovery);
    authorized.send("save-one", json!({"op":"checkpoint"}));
    let first_snapshot = authorized.wait(|row| row["id"] == "save-one");
    authorized.send("save-two", json!({"op":"checkpoint"}));
    let second_snapshot = authorized.wait(|row| row["id"] == "save-two");
    assert!(
        second_snapshot["value"]["snapshot_sequence"]
            .as_u64()
            .unwrap()
            > first_snapshot["value"]["snapshot_sequence"]
                .as_u64()
                .unwrap()
    );
    authorized.send("continue", json!({"op":"continue","task_id":task}));
    assert_eq!(authorized.wait(|row| row["id"] == "continue")["ok"], true);
    authorized.wait(|row| row["event"]["event"]["type"] == "turn_completed");
    authorized.close();
    assert_eq!(provider.main_requests.load(Ordering::SeqCst), 4);
    let continued_events = run_events(&continued_ready);
    let audit = continued_events
        .iter()
        .find(|event| event["type"] == "autonomous_usage_gap_resume_authorized")
        .unwrap();
    assert_eq!(
        audit["last_accounted_operation_id"],
        accounted[0]["operation_id"]
    );
    assert_eq!(audit["decisions_used"], 2);
    assert_eq!(audit["deadline_ms"], recovery["deadline_ms"]);

    let reopened = Session::spawn(&settings, "unknown-before-review");
    let after = reopened.wait(|row| row["kind"] == "session_ready");
    let after_budget = &after["snapshot"]["autonomous_recovery"];
    assert_eq!(after_budget["phase"], "earlier_usage_unknown");
    assert_eq!(after_budget["decisions_used"], 3);
    assert_eq!(after_budget["deadline_ms"], recovery["deadline_ms"]);
    assert_eq!(
        after["snapshot"]["continue_readiness"]["can_continue"],
        false
    );
    reopened.close();
}

#[test]
fn cold_resume_does_not_refill_a_consumed_process_grant() {
    let provider = Provider::new();
    let fixture = tempfile::tempdir().unwrap();
    let settings = budget_settings(fixture.path(), &provider);
    let mut config: Value = serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
    config["max_decisions"] = json!(16);
    config["always_loaded_tools"] = json!(["process.run"]);
    config["grants"] = json!([{
        "id":"one-process","risk":"ProcessExecution",
        "target":{"exec_argv_prefix":process_probe_argv()},
        "constraint":{"max_runs":2},"expires_at_ms":u64::MAX
    }]);
    std::fs::write(&settings, serde_json::to_vec(&config).unwrap()).unwrap();

    let mut initial = Session::spawn(&settings, "finite-grant");
    let ready = initial.wait(|row| row["kind"] == "session_ready");
    assert_eq!(ready["withheld_finite_grants"], 0);
    initial.send(
        "start",
        json!({"op":"start","goal":"one authorized process","instruction":"TB237_PROCESS_ONE"}),
    );
    let started = initial.wait(|row| row["id"] == "start");
    let task = &started["value"]["task_id"];
    let executed = initial.wait(|row| {
        row["kind"] == "approval_requested" || row["event"]["event"]["type"] == "tool_finished"
    });
    assert_eq!(
        executed["event"]["event"]["output"]["ok"], true,
        "{executed}"
    );
    initial.wait(|row| row["event"]["event"]["type"] == "turn_completed");
    initial.close();

    let mut resumed = Session::spawn(&settings, "finite-grant");
    let ready = resumed.wait(|row| row["kind"] == "session_ready");
    assert_eq!(ready["snapshot"]["focus_task_id"], *task);
    assert_eq!(ready["withheld_finite_grants"], 0);
    assert_eq!(ready["finite_grants"][0]["remaining_uses"], 1);
    resumed.send(
        "steer",
        json!({"op":"steer","task_id":task,"instruction":"TB237_PROCESS_TWO"}),
    );
    assert_eq!(resumed.wait(|row| row["id"] == "steer")["ok"], true);
    let spent = resumed.wait(|row| {
        row["kind"] == "approval_requested" || row["event"]["event"]["type"] == "tool_finished"
    });
    assert_eq!(spent["event"]["event"]["output"]["ok"], true, "{spent}");
    resumed.wait(|row| row["event"]["event"]["type"] == "turn_completed");
    resumed.close();

    let mut resumed = Session::spawn(&settings, "finite-grant");
    let ready = resumed.wait(|row| row["kind"] == "session_ready");
    assert_eq!(ready["finite_grants"][0]["remaining_uses"], 0);
    resumed.send(
        "steer",
        json!({"op":"steer","task_id":task,"instruction":"TB255_PROCESS_THREE"}),
    );
    assert_eq!(resumed.wait(|row| row["id"] == "steer")["ok"], true);
    let pending = resumed.wait(|row| {
        row["kind"] == "approval_requested" || row["event"]["event"]["type"] == "tool_finished"
    });
    assert_eq!(pending["request"]["tool"], "process.run", "{pending}");
    resumed.send(
        "deny",
        json!({"op":"approval_respond","request_id":pending["request"]["request_id"],"decision":"Deny"}),
    );
    assert_eq!(
        resumed.wait(|row| row["id"] == "deny")["value"]["accepted"],
        true
    );
    let denied = resumed.wait(|row| row["event"]["event"]["type"] == "tool_finished");
    assert_eq!(
        denied["event"]["event"]["output"]["metadata"]["failure_class"],
        "approval_denied"
    );
    resumed.wait(|row| row["event"]["event"]["type"] == "turn_completed");
    resumed.close();
}

#[test]
fn named_session_persists_original_task_and_searches_without_opening_runtime() {
    let provider = Provider::new();
    let fixture = tempfile::tempdir().unwrap();
    let project = fixture.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let settings = fixture.path().join("settings.json");
    std::fs::write(
        &settings,
        json!({
            "schema":"agent.session.v1","workspace":project,
            "state_dir":fixture.path().join("sessions"),
            "max_decisions":8,"timeout_secs":30,
            "environment":{
                "OPENAI_BASE_URL":provider.endpoint,"OPENAI_MODEL":"fixture-agent",
                "OPENAI_API_PROTOCOL":"chat","AGENT_IMAGE_MODEL":"fixture-image",
                "MAINTENANCE_MAX_CALLS_PER_MAINTAIN":"0"
            },
            "always_loaded_tools":["capability.manage","task.complete","image.generate"]
        })
        .to_string(),
    )
    .unwrap();
    let mut one = Session::spawn(&settings, "review");
    let ready = one.wait(|row| row["kind"] == "session_ready");
    assert_eq!(ready["session"], "review");
    assert!(ready["snapshot"]["tasks"].as_array().unwrap().is_empty());
    let dupe = command(&settings).arg("--session=review").output().unwrap();
    assert!(!dupe.status.success());
    assert!(String::from_utf8_lossy(&dupe.stderr).contains("already has an owner"));

    one.send(
        "start",
        json!({"op":"start","goal":"审查 Web 证据","instruction":"Generate one test pixel"}),
    );
    let started = one.wait(|row| row["id"] == "start");
    assert_eq!(started["ok"], true, "{started}");
    let task = started["value"]["task_id"].clone();
    let pending = one.wait(|row| row["kind"] == "approval_requested");
    assert_eq!(pending["request"]["tool"], "image.generate");
    assert_eq!(pending["request"]["risk"], "external_request");
    assert_eq!(provider.generated.load(Ordering::SeqCst), 0);
    one.send("pending", json!({"op":"approvals"}));
    let pending_snapshot = one.wait(|row| row["id"] == "pending");
    assert_eq!(pending_snapshot["value"]["requests"][0], pending["request"]);
    let request_id = &pending["request"]["request_id"];
    one.send(
        "allow",
        json!({"op":"approval_respond","request_id":request_id,"decision":"Allow"}),
    );
    assert_eq!(
        one.wait(|row| row["id"] == "allow")["value"]["accepted"],
        true
    );
    let finished = one.wait(|row| row["event"]["event"]["type"] == "tool_finished");
    let output = &finished["event"]["event"]["output"];
    assert_eq!(output["tool_name"], "image.generate");
    assert_eq!(output["ok"], true, "{output}");
    let artifact = output["artifact_ref"].as_str().unwrap();
    one.send(
        "artifact",
        json!({"op":"artifact","reference":artifact,"max_bytes":8}),
    );
    let page = one.wait(|row| row["id"] == "artifact");
    assert_eq!(page["ok"], true, "{page}");
    assert_eq!(page["value"]["content_base64"], "iVBORw0KGgo=");
    assert_eq!(page["value"]["next_offset"], 8);
    one.send(
        "stale",
        json!({"op":"approval_respond","request_id":request_id,"decision":"Allow"}),
    );
    assert_eq!(
        one.wait(|row| row["id"] == "stale")["value"]["accepted"],
        false
    );
    let ended = one.close();
    let convert = command(&settings)
        .args(["--session=review", "--isolated", "--check-settings"])
        .output()
        .unwrap();
    assert!(!convert.status.success());
    assert!(String::from_utf8_lossy(&convert.stderr).contains("already uses shared project files"));
    let budget = &ended["checkpoint"]["budget_observations"][0]["autonomous_budget"];
    assert!(budget["decisions_used"].as_u64().unwrap() > 0);
    assert_eq!(provider.generated.load(Ordering::SeqCst), 1);

    let other = Session::spawn(&settings, "notes");
    let empty = other.wait(|row| row["kind"] == "session_ready");
    assert!(empty["snapshot"]["tasks"].as_array().unwrap().is_empty());
    assert_ne!(empty["state_dir"], ready["state_dir"]);
    other.close();

    let mut reopened = Session::spawn(&settings, "review");
    let restored = reopened.wait(|row| row["kind"] == "session_ready");
    assert_eq!(restored["snapshot"]["focus_task_id"], task);
    assert_eq!(restored["snapshot"]["tasks"][0]["goal"], "审查 Web 证据");
    reopened.send(
        "restored-artifact",
        json!({"op":"artifact","reference":artifact}),
    );
    let page = reopened.wait(|row| row["id"] == "restored-artifact");
    assert_eq!(page["value"]["content_base64"], PNG, "{page}");
    let reopened_end = reopened.close();
    assert_eq!(
        reopened_end["checkpoint"]["budget_observations"][0]["autonomous_budget"],
        *budget
    );
    let duplicate_goal = command(&settings)
        .args(["--session=review", "--goal=repeat"])
        .output()
        .unwrap();
    assert!(!duplicate_goal.status.success());
    assert!(String::from_utf8_lossy(&duplicate_goal.stderr).contains("already exists"));

    let list = command(&settings).arg("--list-sessions").output().unwrap();
    assert!(list.status.success());
    let list: Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(list["sessions"], json!(["notes", "review"]));
    let search = command(&settings)
        .arg("--search-sessions=web 证据")
        .output()
        .unwrap();
    assert!(search.status.success());
    let search: Value = serde_json::from_slice(&search.stdout).unwrap();
    assert_eq!(search["search"]["matches"][0]["session"], "review");
    assert_eq!(search["search"]["matches"][0]["tasks"][0]["task_id"], task);
    assert_eq!(search["search"]["unavailable"], json!([]));

    // A damaged retained owner cannot produce an empty search or fall back
    // silently to an older conversation on startup.
    let checkpoint_dir = Path::new(ready["state_dir"].as_str().unwrap()).join("checkpoints");
    std::fs::write(
        checkpoint_dir.join("checkpoint-damaged.json"),
        b"bad envelope",
    )
    .unwrap();
    let checkpoint_bytes = || {
        std::fs::read_dir(&checkpoint_dir)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.file_name(), std::fs::read(entry.path()).unwrap())
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let damaged = checkpoint_bytes();
    let partial = command(&settings)
        .arg("--search-sessions=web 证据")
        .output()
        .unwrap();
    assert!(partial.status.success());
    let partial: Value = serde_json::from_slice(&partial.stdout).unwrap();
    assert_eq!(partial["search"]["unavailable"], json!(["review"]));
    let refused = command(&settings).arg("--session=review").output().unwrap();
    assert!(!refused.status.success());
    assert!(
        refused.stdout.is_empty(),
        "failed startup emitted session data"
    );
    // Restore verifies each retained envelope. Require the damaged owner to
    // be identified and leave all recovery material intact.
    let diagnostic = String::from_utf8_lossy(&refused.stderr);
    assert!(
        diagnostic.contains("checkpoint artifact checkpoint-damaged.json has no header"),
        "{diagnostic}"
    );
    assert!(checkpoint_bytes() == damaged, "recovery material changed");
}
