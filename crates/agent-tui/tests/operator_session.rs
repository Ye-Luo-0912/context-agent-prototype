//! Real persistent product binary; local scripted HTTP only, no supplier.
use agent_contracts::ContentDigest;
use serde_json::{Value, json};
use std::{
    io::{BufRead, Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const FIXED_INSTRUCTION: &str = "Complete report.md with the header and tail. Check the approved note if available and summarize the result.";

struct Server {
    endpoint: String,
    calls: Arc<AtomicUsize>,
    release: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
    sessions: Arc<Mutex<Vec<Option<String>>>>,
}
impl Server {
    fn new(gate_second: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let calls = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let sessions = Arc::new(Mutex::new(Vec::new()));
        let resumed_reads = Arc::new(AtomicUsize::new(0));
        let captured = sessions.clone();
        let (count, gate, ending) = (calls.clone(), release.clone(), stop.clone());
        let join = std::thread::spawn(move || {
            let mut workers = Vec::new();
            while !ending.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let (count, gate, sessions, resumed_reads) = (
                            count.clone(),
                            gate.clone(),
                            captured.clone(),
                            resumed_reads.clone(),
                        );
                        workers.push(std::thread::spawn(move|| {
                        stream.set_nonblocking(false).unwrap();stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();let mut header=Vec::new();
                        while !header.ends_with(b"\r\n\r\n") {let mut byte=[0];if stream.read_exact(&mut byte).is_err(){return;}header.push(byte[0]);assert!(header.len()<16384);}
                        let header=String::from_utf8(header).unwrap();let chat=header.starts_with("POST /v1/chat/completions ");assert!(chat||header.starts_with("POST /v1/responses "));
                        let session=header.lines().find_map(|line|{let (key,value)=line.split_once(':')?;key.eq_ignore_ascii_case("x-magpie-session").then(||value.trim().to_owned())});
                        sessions.lock().unwrap().push(session.clone());
                        let length=header.lines().find_map(|line|{let (k,v)=line.split_once(':')?;k.eq_ignore_ascii_case("content-length").then(||v.trim().parse::<usize>().unwrap())}).unwrap();assert!(length<2*1024*1024);
                        let mut bytes=vec![0;length];stream.read_exact(&mut bytes).unwrap();let request:Value=serde_json::from_slice(&bytes).unwrap();assert!(request["tools"].as_array().unwrap().iter().any(|t|if chat {t["function"]["name"]=="edit_append"}else{t["name"]=="edit_append"}));
                        if request.to_string().contains("GATEWAY_SESSION_TEST") {
                            if request.to_string().contains("GATEWAY_NATIVE_TEST") {
                                assert!(request.get("prompt_cache_key").is_none());
                                let upstream=header.lines().find_map(|line|{let (key,value)=line.split_once(':')?;key.eq_ignore_ascii_case("x-opencode-session").then(||value.trim())});
                                assert_eq!(upstream, session.as_deref());
                            } else { assert_eq!(request["prompt_cache_key"].as_str(), session.as_deref()); }
                            let messages=request["messages"].as_array().unwrap();
                            assert!(messages.iter().any(|m|m["role"]=="user"&&m["name"]=="runtime_state"));
                            assert!(!messages.iter().any(|m|m["role"]=="system"&&m["content"].as_str().is_some_and(|text|text.contains("CURRENT FOCUS"))));
                        }
                        if request.to_string().contains("DISABLED_TOOLS_TEST") {
                            for tool in request["tools"].as_array().unwrap() {
                                let name=if chat {tool["function"]["name"].as_str().unwrap()}else{tool["name"].as_str().unwrap()};
                                assert!(!matches!(name,"edit_patch"|"edit_replace"|"process_run"|"process_session"|"git_status"|"git_diff"));
                            }
                        }
                        let round=count.fetch_add(1,Ordering::SeqCst);
                        if gate_second&&round==1 {let deadline=Instant::now()+Duration::from_secs(20);while !gate.load(Ordering::SeqCst)&&Instant::now()<deadline {std::thread::sleep(Duration::from_millis(5));}}
                        let fixed=request.to_string().contains(FIXED_INSTRUCTION) && !gate_second && gate.load(Ordering::SeqCst);
                        let long_horizon=request.to_string().contains("LONG_HORIZON_TEST");let long_fault=long_horizon&&round==63;
                        let process_probe=request.to_string().contains("PROCESS_LAUNCH_TEST");let transport_fault=request.to_string().contains("TRANSPORT_FAULT_TEST");let verified_goal=request.to_string().contains("VERIFIED_GOAL_TEST");let retry_three=request.to_string().contains("RETRY_THREE_TEST");let chat_format=request.to_string().contains("CHAT_FORMAT_REGENERATION_TEST");let decision_round=if retry_three {round.saturating_sub(3)}else if chat_format {round.saturating_sub(1)}else if long_horizon&&round>63 {round-1}else{round};let goal_round=if long_horizon {decision_round.saturating_sub(128)}else{decision_round};let action=if long_horizon&&decision_round<128 {Some(("fs_write",json!({"path":"report.md","content":format!("checkpoint-{decision_round}\n")})))}else if verified_goal {match goal_round {
                            0=>Some(("fs_write",json!({"path":"report.md","content":"HEADER\nTAIL\n"}))),
                            1=>Some(("verify_run",json!({"recipe_id":"direct.exact"}))),
                            2=>{let text=request.to_string();let start=text.rfind("artifact://v1/").expect("real verification artifact");let reference=text[start..].chars().take_while(|c|c.is_ascii_alphanumeric()||":/_-".contains(*c)).collect::<String>();Some(("task_complete",json!({"summary":"The exact goal file passed trusted verification","artifacts":[reference],"verification_refs":[reference],"final_output_ref":reference})))},
                            _=>None,
                        }}else if fixed {
                            (resumed_reads.fetch_add(1,Ordering::SeqCst)==0).then(||("fs_read",json!({"path":"approved.txt"})))
                        }else{match round {
                            0 if process_probe=>Some(("process_run",json!({"argv":tool_runtime::resolve_python_interpreter(&[]).unwrap().command_argv(["-B".to_owned(),"-c".into(),"print(\"CHILD_OK\")".into()]),"inherit_env":false,"timeout_ms":2000}))),
                            0=>Some(("fs_write",json!({"path":"report.md","content":"HEADER\n"}))),
                            1 if transport_fault=>Some(("fs_write",json!({"path":"report.md","content":"HEADER\n"}))),
                            2=>Some(("edit_append",json!({"path":"report.md","base_revision":ContentDigest::sha256_bytes(b"HEADER\n").to_string(),"content":"TAIL\n"}))),
                            _=>None,
                        }};
                        let unknown_format=request.to_string().contains("UNKNOWN_FORMAT_TEST");let mut events=Vec::new();
                        if (transport_fault && round==0) || (retry_three && round<3) || long_fault {events.push(json!({"type":"response.output_item.done","output_index":0,"item":{"type":"function_call","call_id":"partial-must-not-run","name":"fs_write","arguments":json!({"path":"report.md","content":"BAD_PARTIAL"}).to_string()}}));}
                        else if unknown_format && round==0 {events.push(json!({"type":"response.output_item.done","output_index":0,"item":{"type":"function_call","call_id":"bad-format","name":"fs_write","arguments":"{invalid"}}));}
                        else if let Some((name,args))=action {events.push(json!({"type":"response.output_item.done","output_index":0,"item":{"type":"function_call","call_id":format!("action-{round}"),"name":name,"arguments":args.to_string()}}));}
                        else {
                            let answer=if fixed {
                                assert!(request.to_string().contains("Approved note: reconcile the tail."), "resumed model did not receive the new evidence");
                                "Reviewed the approved note and delivered the report."
                            }else{"Delivered for operator review."};
                            events.push(json!({"type":"response.output_text.delta","output_index":0,"delta":answer}));
                        }
                        if (transport_fault && round==0) || (retry_three && round<3) || long_fault {} else if unknown_format && round==0 {events.push(json!({"type":"response.completed","response":{"id":"unknown-format"}}));}else {events.push(json!({"type":"response.completed","response":{"id":format!("response-{round}"),"usage":{"input_tokens":50,"output_tokens":20,"input_tokens_details":{"cached_tokens":0}}}}));}
                        let body=if chat {
                            let interrupted=(transport_fault&&round==0)||(retry_three&&round<3)||long_fault;
                            let function=events.iter().find(|event|event["item"]["type"]=="function_call");
                            let (delta,finish)=if chat_format&&round==0 {(json!({"tool_calls":[{"index":0,"id":"chat-action-0","type":"function","function":{"name":"fs_write","arguments":"{\"path\":\"report.md\",\"content\":\"BAD_PARTIAL\",\"content\":\"DUPLICATE_MUST_NOT_RUN\"}"}}]}),"tool_calls")}else if let Some(event)=function {(json!({"tool_calls":[{"index":0,"id":if interrupted {"partial-must-not-run".to_owned()}else{format!("chat-action-{round}")},"type":"function","function":{"name":event["item"]["name"],"arguments":event["item"]["arguments"]}}]}),"tool_calls")}else{(json!({"content":"Delivered for operator review."}),"stop")};
                            let chunks=[json!({"id":format!("chat-{round}"),"choices":[{"index":0,"delta":delta,"finish_reason":null}]}),json!({"id":format!("chat-{round}"),"choices":[{"index":0,"delta":{},"finish_reason":finish}]}),json!({"id":format!("chat-{round}"),"choices":[],"usage":{"prompt_tokens":50,"completion_tokens":20,"prompt_tokens_details":{"cached_tokens":0}}})];
                            if interrupted {format!("data: {}\n\n",chunks[0])}else{chunks.iter().map(|e|format!("data: {e}\n\n")).collect::<String>()+"data: [DONE]\n\n"}
                        }else{events.iter().map(|e|format!("data: {e}\n\n")).collect::<String>()};
                        let _=write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
                    }));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(e) => panic!("fixture listener: {e}"),
                }
            }
            for worker in workers {
                worker.join().unwrap();
            }
        });
        Self {
            endpoint,
            calls,
            release,
            stop,
            join: Some(join),
            sessions,
        }
    }
    fn wait_calls(&self, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while self.calls.load(Ordering::SeqCst) < count {
            assert!(Instant::now() < deadline, "missing request {count}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.release.store(true, Ordering::SeqCst);
        self.stop.store(true, Ordering::SeqCst);
        let joined = self.join.take().unwrap().join();
        if !std::thread::panicking() {
            joined.unwrap();
        }
    }
}

struct Native {
    child: Child,
    input: Option<ChildStdin>,
    output: mpsc::Receiver<Value>,
    rows: Vec<Value>,
    stderr_path: PathBuf,
}
impl Native {
    fn new(dir: &Path, server: &Server, allow: bool) -> Self {
        Self::configured(dir, server, allow, 0)
    }
    fn configured(dir: &Path, server: &Server, allow: bool, transport_recoveries: u8) -> Self {
        Self::with_goal(dir, server, allow, transport_recoveries, None, false)
    }
    fn with_goal(
        dir: &Path,
        server: &Server,
        allow: bool,
        transport_recoveries: u8,
        goal: Option<&str>,
        verified: bool,
    ) -> Self {
        let settings =
            Self::write_profile(dir, server, allow, transport_recoveries, goal, verified);
        let mut command = Self::command(&settings);
        if let Some(goal) = goal {
            if verified {
                let path = dir.join("instruction.txt");
                std::fs::write(&path, goal).unwrap();
                command.arg(format!("--goal-file={}", path.display()));
            } else {
                command.arg(format!("--goal={goal}"));
            }
        }
        Self::launch(dir, command)
    }
    fn write_profile(
        dir: &Path,
        server: &Server,
        allow: bool,
        transport_recoveries: u8,
        goal: Option<&str>,
        verified: bool,
    ) -> PathBuf {
        let workspace = dir.join("project");
        let state = dir.join("session-state");
        std::fs::create_dir(&workspace).unwrap();
        let mut grants = if allow {
            json!([{"id":"report-write","risk":"WorkspaceWrite","target":{"workspace_path_prefix":"report.md"},"constraint":{"max_content_bytes":1024},"expires_at_ms":u64::MAX}])
        } else {
            json!([])
        };
        if allow {
            let prefix = tool_runtime::resolve_python_interpreter(&[])
                .unwrap()
                .command_argv(["-B".to_owned()]);
            grants.as_array_mut().unwrap().push(json!({"id":"python-probe","risk":"ProcessExecution","target":{"exec_argv_prefix":prefix},"constraint":{"max_runs":2},"expires_at_ms":u64::MAX}));
        }
        let settings = dir.join("settings.json");
        let mut settings_value = json!({"schema":"agent.session.v1","workspace":workspace,"state_dir":state,
            "max_decisions":8,"timeout_secs":60,"context":"dynamic","grants":grants,"transport_recoveries":transport_recoveries,
            "required_tools":["fs.read","fs.write","edit.append","process.run","verify.run","task.manage","task.complete"],"always_loaded_tools":["capability.manage","task.complete","task.manage","fs.list","fs.read","fs.write","process.run","verify.run","edit.append"],
            "recipes":[{"id":"session.help","description":"Read the session command help","revision":"v1","reuse":"task_scoped","source_read_only":false,"argv":[env!("CARGO_BIN_EXE_agent-session"),"--help"],"timeout_ms":1000}],
            "environment":{"OPENAI_API_PROTOCOL":"responses","OPENAI_MODEL":"local-session-fixture","OPENAI_BASE_URL":server.endpoint,
            "OPENAI_MAX_OUTPUT_TOKENS":"1024","OPENAI_CONTEXT_WINDOW":"32000","OPENAI_RETRY_ATTEMPT_LIMIT":"2","OPENAI_RETRY_REQUIRE_USAGE":"1","MAINTENANCE_MAX_CALLS_PER_MAINTAIN":"0","AGENT_PROMPT_LAYOUT":"protocol_before_context"}});
        if verified {
            // A direct long task needs managed jobs alongside its file and
            // completion tools, within the normal surface budget.
            settings_value["always_loaded_tools"]
                .as_array_mut()
                .unwrap()
                .extend([json!("process.session"), json!("fs.mkdir")]);
            settings_value["required_tools"]
                .as_array_mut()
                .unwrap()
                .push(json!("process.session"));
            let argv=tool_runtime::resolve_python_interpreter(&[]).unwrap().command_argv(["-B".to_owned(),"-c".into(),"from pathlib import Path; assert Path('report.md').read_text() == 'HEADER\\nTAIL\\n'; print('GOAL_VERIFIED')".into()]);
            settings_value["require_verified_completion"] = json!(true);
            settings_value["criteria"] = json!([{"description":"The actual report contains the complete header and tail","domain":"direct-goal"}]);
            settings_value["recipes"] = json!([{"id":"direct.exact","description":"Read the actual report","revision":"v1","reuse":"exact_current_world","source_read_only":true,"exact_inputs":["report.md"],"coverage_domain":"direct-goal","argv":argv,"timeout_ms":5000}]);
            settings_value["domains"] = json!([{"domain_id":"direct-goal","declaration_revision":1,"members":["direct.exact"]}]);
        }
        if goal.is_some_and(|text| text.contains("CHAT_FORMAT_REGENERATION_TEST")) {
            settings_value["environment"]["OPENAI_API_PROTOCOL"] = json!("chat");
            settings_value["environment"]["OPENAI_RETRY_ATTEMPT_LIMIT"] = json!(if goal
                .is_some_and(|text| text.contains("FORMAT_NO_RETRY_TEST"))
            {
                "1"
            } else {
                "2"
            });
        }
        if goal.is_some_and(|text| text.contains("LONG_HORIZON_TEST")) {
            settings_value["max_decisions"] = json!(160);
            settings_value["timeout_secs"] = json!(120);
        }
        if goal.is_some_and(|text| text.contains("GATEWAY_SESSION_TEST")) {
            settings_value["environment"]["OPENAI_GATEWAY_SESSION"] = json!("magpie");
            settings_value["environment"]["OPENAI_API_PROTOCOL"] = json!("chat");
            settings_value["environment"]["OPENAI_PROMPT_CACHE_MODE"] = json!("chat_keyed");
            settings_value["environment"]["AGENT_PROMPT_LAYOUT"] =
                json!("protocol_before_context_data");
        }
        if goal.is_some_and(|text| text.contains("GATEWAY_NATIVE_TEST")) {
            settings_value["environment"]["OPENAI_GATEWAY_SESSION"] = json!("magpie_opencode");
            settings_value["environment"]["OPENAI_PROMPT_CACHE_MODE"] = json!("provider_default");
        }
        if goal.is_some_and(|text| text.contains("DISABLED_TOOLS_TEST")) {
            let disabled = [
                "edit.patch",
                "edit.replace",
                "process.run",
                "process.session",
                "git.status",
                "git.diff",
            ];
            settings_value["disabled_tools"] = json!(disabled);
            for field in ["required_tools", "always_loaded_tools"] {
                settings_value[field]
                    .as_array_mut()
                    .unwrap()
                    .retain(|name| !disabled.contains(&name.as_str().unwrap()));
            }
        }
        std::fs::write(&settings, serde_json::to_vec(&settings_value).unwrap()).unwrap();
        settings
    }
    fn command(settings: &Path) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_agent-session"));
        for (key, _) in std::env::vars_os() {
            let name = key.to_string_lossy();
            if name.starts_with("OPENAI_")
                || name.starts_with("AGENT_")
                || name.starts_with("MAINTENANCE_")
            {
                command.env_remove(key);
            }
        }
        command
            .env("AGENT_SESSION_SETTINGS", settings)
            .env("OPENAI_API_KEY", "local-fixture-only");
        command
    }
    fn launch(dir: &Path, mut command: Command) -> Self {
        let stderr_path = dir.join("native.stderr.log");
        let stderr = std::fs::File::create(&stderr_path).unwrap();
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                let Ok(line) = line else {
                    break;
                };
                let value: Value = serde_json::from_str(&line).unwrap();
                if tx.send(value).is_err() {
                    break;
                }
            }
        });
        let mut native = Self {
            child,
            input: Some(input),
            output: rx,
            rows: Vec::new(),
            stderr_path,
        };
        native.wait(|row| row["kind"] == "session_ready");
        native
    }
    fn send(&mut self, id: &str, command: Value) {
        let input = self.input.as_mut().expect("command channel is open");
        writeln!(input, "{}", json!({"id":id,"command":command})).unwrap();
        input.flush().unwrap();
    }
    fn wait(&mut self, predicate: impl Fn(&Value) -> bool) -> Value {
        self.wait_for(predicate, Duration::from_secs(20))
    }
    fn wait_for(&mut self, predicate: impl Fn(&Value) -> bool, timeout: Duration) -> Value {
        let deadline = Instant::now() + timeout;
        loop {
            let row = self
                .output
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| {
                    panic!(
                        "missing product session reply/event: {error}; stderr={}; rows={:?}",
                        std::fs::read_to_string(&self.stderr_path).unwrap_or_default(),
                        self.rows.iter().rev().take(3).collect::<Vec<_>>()
                    )
                });
            let matched = predicate(&row);
            self.rows.push(row.clone());
            if matched {
                return row;
            }
        }
    }
    fn reply(&mut self, id: &str) -> Value {
        let row = self.wait(|row| row["kind"] == "reply" && row["id"] == id);
        assert_eq!(row["ok"], true, "{row}");
        row["value"].clone()
    }
    fn close(&mut self) {
        self.send("shutdown", json!({"op":"shutdown"}));
        self.reply("shutdown");
        let end = self.wait(|row| row["kind"] == "session_end");
        assert_eq!(end["shutdown_ok"], true, "{end}");
        assert_eq!(end["checkpoint_ok"], true, "{end}");
        assert!(self.child.wait().unwrap().success());
    }
}
impl Drop for Native {
    fn drop(&mut self) {
        if self.child.try_wait().unwrap().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[test]
fn product_commands_cancel_checkpoint_restore_continue_the_same_task_without_refunding_budget() {
    let temporary = tempfile::tempdir().unwrap();
    let server = Server::new(true);
    let mut native = Native::new(temporary.path(), &server, true);
    native.send("start",json!({"op":"start","goal":"write a chunked report","instruction":"Write the header and tail under existing grants."}));
    let start = native.reply("start");
    let task = start["task_id"].clone();
    server.wait_calls(2);
    native.send("cancel", json!({"op":"cancel","task_id":task}));
    let cancelled = native.reply("cancel");
    assert_eq!(cancelled["status"], "cancelled");
    server.release.store(true, Ordering::SeqCst);
    native.send("capture", json!({"op":"checkpoint"}));
    let before = native.reply("capture");
    let budget = before["budget_observations"][0]["autonomous_budget"].clone();
    assert_eq!(budget["decisions_used"], 2);
    assert_eq!(before["budget_observations"][0]["task_id"], task);
    native.send(
        "restore",
        json!({"op":"restore","artifact":before["artifact"]}),
    );
    let restored = native.reply("restore");
    assert_eq!(restored["snapshot"]["focus_task_id"], task);
    native.send("continue", json!({"op":"continue","task_id":task}));
    assert_eq!(native.reply("continue")["task_id"], task);
    native.wait(|row| row["kind"] == "event" && row["event"]["event"]["type"] == "turn_completed");
    assert_eq!(
        std::fs::read_to_string(temporary.path().join("project/report.md")).unwrap(),
        "HEADER\nTAIL\n"
    );
    native.send("after", json!({"op":"checkpoint"}));
    let after = native.reply("after");
    let current = &after["budget_observations"][0]["autonomous_budget"];
    assert_eq!(after["budget_observations"][0]["task_id"], task);
    assert_eq!(current["decisions_used"], 6);
    assert_eq!(current["deadline_ms"], budget["deadline_ms"]);
    assert_eq!(current["owner_run_id"], budget["owner_run_id"]);
    assert_eq!(current["reviews_used"], 2);
    native.send(
        "wrong",
        json!({"op":"continue","task_id":agent_contracts::TaskId::new()}),
    );
    assert_eq!(native.reply("wrong")["status"], "expected_task_mismatch");
    assert_eq!(server.calls.load(Ordering::SeqCst), 6);
    native.close();
}

#[test]
fn product_settings_keep_core_write_denial_and_do_not_close_an_unverified_task() {
    let temporary = tempfile::tempdir().unwrap();
    let server = Server::new(false);
    let mut native = Native::new(temporary.path(), &server, false);
    native.send("start",json!({"op":"start","goal":"write only if granted","instruction":"Try the requested report under the current policy."}));
    let task = native.reply("start")["task_id"].clone();
    native.wait(|row| row["kind"] == "event" && row["event"]["event"]["type"] == "turn_completed");
    assert!(!temporary.path().join("project/report.md").exists());
    assert!(native.rows.iter().any(|row| row["kind"] == "event"
        && row["event"]["event"]["type"] == "tool_finished"
        && row["event"]["event"]["output"]["metadata"]["failure_class"] == "approval_denied"));
    native.send("capture", json!({"op":"checkpoint"}));
    let captured = native.reply("capture");
    assert_eq!(captured["budget_observations"][0]["task_id"], task);
    assert_eq!(captured["budget_observations"][0]["status"], "active");
    assert_eq!(captured["completion_records"], json!([]));
    native.close();
}

#[test]
fn product_usage_requirement_also_blocks_format_retry_without_reported_usage() {
    let temporary = tempfile::tempdir().unwrap();
    let server = Server::new(false);
    let mut native = Native::new(temporary.path(), &server, true);
    native.send("start",json!({"op":"start","goal":"UNKNOWN_FORMAT_TEST","instruction":"Inspect the unknown-usage malformed response without replay."}));
    native.reply("start");
    native.wait(|row| row["kind"] == "event" && row["event"]["event"]["type"] == "turn_failed");
    assert_eq!(
        server.calls.load(Ordering::SeqCst),
        1,
        "unknown format usage must not cause another physical request"
    );
    assert!(!temporary.path().join("project/report.md").exists());
    assert!(native.rows.iter().any(|row| row["kind"] == "event"
        && row["event"]["event"]["type"] == "model_used"
        && row["event"]["event"]["usage_identity"] == "unknown"));
    native.close();
}

#[test]
fn checking_operator_settings_does_not_create_project_state_or_call_a_model() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().join("not-created-project");
    let state = dir.path().join("not-created-state");
    let settings = dir.path().join("settings.json");
    std::fs::write(&settings,serde_json::to_vec(&json!({"schema":"agent.session.v1","workspace":workspace,"state_dir":state,"max_decisions":8,"timeout_secs":60})).unwrap()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_agent-session"))
        .arg(format!("--settings={}", settings.display()))
        .arg("--check-settings")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["runtime_started"], false);
    assert_eq!(result["supplier_calls"], 0);
    assert!(!workspace.exists() && !state.exists());
}

#[test]
fn product_recovers_a_rejected_partial_model_response_in_the_same_task_without_dispatching_it() {
    let temporary = tempfile::tempdir().unwrap();
    let server = Server::new(false);
    let mut native = Native::configured(temporary.path(), &server, true, 2);
    native.send("start",json!({"op":"start","goal":"TRANSPORT_FAULT_TEST","instruction":"Finish the allowed chunked report under the original task."}));
    let task = native.reply("start")["task_id"].clone();
    native.wait(|row| row["kind"] == "event" && row["event"]["event"]["type"] == "turn_completed");
    assert!(!native.rows.iter().any(|row| row["kind"] == "event"
        && row["event"]["event"]["type"] == "tool_started"
        && row["event"]["event"]["call"]["id"] == "partial-must-not-run"));
    assert_eq!(
        std::fs::read_to_string(temporary.path().join("project/report.md")).unwrap(),
        "HEADER\nTAIL\n"
    );
    native.send("capture", json!({"op":"checkpoint"}));
    let snapshot = native.reply("capture");
    let observation = &snapshot["budget_observations"][0];
    assert_eq!(observation["task_id"], task);
    assert_eq!(
        observation["autonomous_budget"]["transport_recoveries_used"],
        1
    );
    assert_eq!(observation["autonomous_budget"]["decisions_used"], 6);
    assert_eq!(server.calls.load(Ordering::SeqCst), 6);
    assert!(native.rows.iter().any(|row| row["kind"] == "event"
        && row["event"]["event"]["type"] == "model_used"
        && row["event"]["event"]["usage_identity"] == "unknown"));
    native.close();
}

#[test]
fn product_session_can_run_a_real_child_without_sharing_the_operator_input_pipe() {
    let temporary = tempfile::tempdir().unwrap();
    let server = Server::new(false);
    let mut native = Native::new(temporary.path(), &server, true);
    native.send("start",json!({"op":"start","goal":"PROCESS_LAUNCH_TEST","instruction":"Run the granted Python child and observe CHILD_OK."}));
    native.reply("start");
    let row = native.wait(|row| {
        row["kind"] == "event"
            && row["event"]["event"]["type"] == "tool_finished"
            && row["event"]["event"]["output"]["tool_name"] == "process.run"
    });
    assert_eq!(row["event"]["event"]["output"]["ok"], true, "{row}");
    assert!(
        row["event"]["event"]["output"]["model_content"]
            .as_str()
            .unwrap()
            .contains("CHILD_OK")
    );
    native.send("cancel",json!({"op":"cancel","task_id":native.rows.iter().find(|r|r["kind"]=="reply"&&r["id"]=="start").unwrap()["value"]["task_id"]}));
    native.reply("cancel");
    native.close();
}

#[test]
fn direct_goal_keeps_running_after_stdin_eof_and_requires_real_core_completion() {
    let temporary = tempfile::tempdir().unwrap();
    let server = Server::new(false);
    let instruction = format!(
        "Write and verify the complete report.\n{}\nVERIFIED_GOAL_TEST",
        "保留全部用户要求。".repeat(100)
    );
    let mut native =
        Native::with_goal(temporary.path(), &server, true, 2, Some(&instruction), true);
    drop(native.input.take());
    let started = native.wait(|r| r["kind"] == "goal_started");
    let task = started["value"]["task_id"].clone();
    let result = native.wait(|r| r["kind"] == "goal_result");
    assert_eq!(result["task_id"], task);
    assert_eq!(result["completed"], true, "{result}");
    assert_eq!(result["checkpoint_ok"], true);
    assert_eq!(result["shutdown_ok"], true);
    assert!(native.child.wait().unwrap().success());
    assert_eq!(server.calls.load(Ordering::SeqCst), 3);
    assert_eq!(
        std::fs::read_to_string(temporary.path().join("project/report.md")).unwrap(),
        "HEADER\nTAIL\n"
    );
    // The final status can observe the durable commit before its queued
    // broadcast reaches this client. Its stored completion record is the
    // authority for this assertion, including after a resync.
    let end = native
        .rows
        .iter()
        .find(|r| r["kind"] == "session_end")
        .unwrap();
    let records = end["checkpoint"]["completion_records"].as_array().unwrap();
    assert_eq!(
        records
            .iter()
            .filter(|r| r["task_id"] == task && r["disposition"] == "verified")
            .count(),
        1
    );
}

#[test]
fn direct_goal_plain_final_remains_incomplete_and_exits_two() {
    let temporary = tempfile::tempdir().unwrap();
    let server = Server::new(false);
    let mut native = Native::with_goal(
        temporary.path(),
        &server,
        true,
        0,
        Some("Write the header and tail for operator review."),
        false,
    );
    drop(native.input.take());
    native.wait(|r| r["kind"] == "goal_started");
    let result = native.wait(|r| r["kind"] == "goal_result");
    assert_eq!(result["completed"], false, "{result}");
    assert_eq!(result["checkpoint_ok"], true);
    assert_eq!(native.child.wait().unwrap().code(), Some(2));
    assert!(
        server.calls.load(Ordering::SeqCst) > 1,
        "EOF did not terminate the model/tool loop"
    );
    assert!(
        !native
            .rows
            .iter()
            .any(|r| r["kind"] == "event" && r["event"]["event"]["type"] == "task_completed")
    );
}

#[test]
fn one_instruction_uses_one_source_across_cold_reopen_for_each_context_policy() {
    for policy in ["append", "rolling", "dynamic"] {
        let temporary = tempfile::tempdir().unwrap();
        let dir = temporary.path();
        let server = Server::new(false);
        let settings = Native::write_profile(dir, &server, true, 0, None, false);
        let mut profile: Value =
            serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
        profile["context"] = json!(policy);
        std::fs::write(&settings, serde_json::to_vec(&profile).unwrap()).unwrap();

        let mut start = Native::command(&settings);
        start.args(["--jsonl", FIXED_INSTRUCTION]);
        let mut first = Native::launch(dir, start);
        drop(first.input.take());
        let ready = &first.rows[0];
        let name = ready["session"].as_str().unwrap().to_owned();
        assert!(name.starts_with("task-"));
        let state = PathBuf::from(ready["state_dir"].as_str().unwrap());
        let result = first.wait(|r| r["kind"] == "goal_result");
        assert_eq!(result["delivered"], true, "{policy} {result}");
        assert_eq!(result["completed"], false);
        assert!(first.child.wait().unwrap().success(), "{policy}");
        let path = dir.join("project/report.md");
        assert!(path.is_file(), "{policy}");

        std::fs::write(
            dir.join("project/approved.txt"),
            "Approved note: reconcile the tail.\n",
        )
        .unwrap();
        server.release.store(true, Ordering::SeqCst);
        let resumed = Native::command(&settings)
            .arg(format!("--session={name}"))
            .arg("--continue")
            .output()
            .unwrap();
        assert!(
            resumed.status.success(),
            "{policy}: {}",
            String::from_utf8_lossy(&resumed.stderr)
        );
        assert_eq!(
            String::from_utf8(resumed.stdout).unwrap().trim(),
            "Reviewed the approved note and delivered the report."
        );

        let traces = std::fs::read_dir(state.join("traces"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|file| file.extension().is_some_and(|ext| ext == "jsonl"))
            .collect::<Vec<_>>();
        assert_eq!(traces.len(), 2, "{policy}");
        let mut directive = None;
        let mut accepted = 0;
        for trace in traces {
            let rows = std::fs::read_to_string(trace).unwrap();
            let mut dispatched = 0;
            for line in rows.lines() {
                let envelope: Value = serde_json::from_str(line).unwrap();
                let event = &envelope["event"];
                match event["type"].as_str() {
                    Some("user_message_accepted")
                        if event["kind"] == "dialogue" && event["lifecycle"] == "applied" =>
                    {
                        accepted += 1;
                    }
                    Some("model_dispatch_recorded_v1") => {
                        let observed = &event["directive"];
                        assert_eq!(observed["task_id"], result["task_id"], "{policy}");
                        assert_eq!(
                            observed["digest"],
                            ContentDigest::sha256_bytes(FIXED_INSTRUCTION.as_bytes()).to_string()
                        );
                        assert!(!observed["input_id"].is_null());
                        assert_eq!(directive.get_or_insert_with(|| observed.clone()), observed);
                        dispatched += 1;
                    }
                    _ => {}
                }
            }
            assert!(dispatched > 0, "{policy}");
        }
        assert_eq!(accepted, 1, "{policy}");
    }
}

#[test]
fn direct_goal_recovers_three_rejected_model_responses_in_one_task_without_partial_effects() {
    let temporary = tempfile::tempdir().unwrap();
    let server = Server::new(false);
    let mut native = Native::with_goal(
        temporary.path(),
        &server,
        true,
        3,
        Some("Complete the exact file and real verification. VERIFIED_GOAL_TEST RETRY_THREE_TEST"),
        true,
    );
    drop(native.input.take());
    let start = native.wait(|r| r["kind"] == "goal_started");
    let result = native.wait(|r| r["kind"] == "goal_result");
    assert_eq!(result["completed"], true, "{result}");
    assert_eq!(result["task_id"], start["value"]["task_id"]);
    assert!(native.child.wait().unwrap().success());
    assert_eq!(server.calls.load(Ordering::SeqCst), 6);
    assert_eq!(
        std::fs::read_to_string(temporary.path().join("project/report.md")).unwrap(),
        "HEADER\nTAIL\n"
    );
    let end = native
        .rows
        .iter()
        .find(|r| r["kind"] == "session_end")
        .unwrap();
    let budget = &end["checkpoint"]["budget_observations"][0]["autonomous_budget"];
    assert_eq!(budget["transport_recoveries_used"], 3);
    assert_eq!(budget["decisions_used"], 6);
    assert_eq!(
        native
            .rows
            .iter()
            .filter(|r| r["kind"] == "event"
                && r["event"]["event"]["type"] == "model_used"
                && r["event"]["event"]["usage_identity"] == "unknown")
            .count(),
        3
    );
    assert!(!native.rows.iter().any(|r| r["kind"] == "event"
        && r["event"]["event"]["type"] == "tool_finished"
        && r["event"]["event"]["output"]["call_id"] == "partial-must-not-run"));
}

#[test]
fn direct_chat_goal_accounts_for_runtime_and_provider_format_recovery() {
    for enabled in [false, true] {
        let temporary = tempfile::tempdir().unwrap();
        let server = Server::new(false);
        let goal = if enabled {
            "Complete the file and real verification. VERIFIED_GOAL_TEST CHAT_FORMAT_REGENERATION_TEST"
        } else {
            "Complete the file and real verification. VERIFIED_GOAL_TEST CHAT_FORMAT_REGENERATION_TEST FORMAT_NO_RETRY_TEST"
        };
        let mut native = Native::with_goal(temporary.path(), &server, true, 3, Some(goal), true);
        drop(native.input.take());
        let start = native.wait(|r| r["kind"] == "goal_started");
        let result = native.wait(|r| r["kind"] == "goal_result");
        assert_eq!(result["task_id"], start["value"]["task_id"]);
        assert_eq!(result["completed"], true, "{result}");
        assert!(native.child.wait().unwrap().success());
        assert_eq!(server.calls.load(Ordering::SeqCst), 4);
        let end = native
            .rows
            .iter()
            .find(|r| r["kind"] == "session_end")
            .unwrap();
        let budget = &end["checkpoint"]["budget_observations"][0]["autonomous_budget"];
        assert_eq!(budget["decisions_used"], if enabled { 3 } else { 4 });
        assert_eq!(budget["transport_recoveries_used"], 0);
        let usage: Vec<_> = native
            .rows
            .iter()
            .filter(|r| r["kind"] == "event" && r["event"]["event"]["type"] == "model_used")
            .map(|r| &r["event"]["event"])
            .collect();
        assert!(usage.iter().all(|row| row["usage_identity"] == "observed"));
        assert_eq!(
            usage
                .iter()
                .map(|row| row["input_tokens"].as_u64().unwrap())
                .sum::<u64>(),
            200
        );
        let path = temporary.path().join("project/report.md");
        assert_eq!(std::fs::read_to_string(path).unwrap(), "HEADER\nTAIL\n");
        assert!(!native.rows.iter().any(|r| r["kind"] == "event"
            && r["event"]["event"]["type"] == "tool_started"
            && r["event"]["event"]["call"]["id"] == "chat-action-0"));
    }
}

#[test]
fn long_native_goal_keeps_one_task_and_spent_budget_through_a_mid_run_transport_fault() {
    let temporary = tempfile::tempdir().unwrap();
    let server = Server::new(false);
    let mut native = Native::with_goal(
        temporary.path(),
        &server,
        true,
        3,
        Some(
            "Complete the long sequence and exact verification. VERIFIED_GOAL_TEST LONG_HORIZON_TEST GATEWAY_SESSION_TEST GATEWAY_NATIVE_TEST DISABLED_TOOLS_TEST",
        ),
        true,
    );
    drop(native.input.take());
    let start = native.wait(|row| row["kind"] == "goal_started");
    let result = native.wait_for(|row| row["kind"] == "goal_result", Duration::from_secs(90));
    assert_eq!(result["task_id"], start["value"]["task_id"]);
    assert_eq!(result["completed"], true, "{result}");
    assert!(native.child.wait().unwrap().success());
    assert_eq!(server.calls.load(Ordering::SeqCst), 132);
    let sessions = server.sessions.lock().unwrap();
    assert_eq!(sessions.len(), 132);
    assert!(sessions[0].as_ref().is_some_and(|value| !value.is_empty()));
    assert!(sessions.iter().all(|session| session == &sessions[0]));
    let end = native
        .rows
        .iter()
        .find(|row| row["kind"] == "session_end")
        .unwrap();
    let budget = &end["checkpoint"]["budget_observations"][0]["autonomous_budget"];
    assert_eq!(budget["decisions_used"], 132);
    assert_eq!(budget["decision_limit"], 160);
    assert_eq!(budget["transport_recoveries_used"], 1);
    assert_eq!(
        budget["deadline_ms"].as_u64().unwrap() - budget["started_at_ms"].as_u64().unwrap(),
        120_000
    );
    assert_eq!(
        std::fs::read_to_string(temporary.path().join("project/report.md")).unwrap(),
        "HEADER\nTAIL\n"
    );
    let events: Vec<_> = native
        .rows
        .iter()
        .filter(|row| row["kind"] == "event")
        .map(|row| &row["event"]["event"])
        .collect();
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "model_used" && event["usage_identity"] == "unknown")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "tool_finished"
                && event["output"]["tool_name"] == "fs.write"
                && event["output"]["ok"] == true)
            .count(),
        129
    );
    assert!(
        !events.iter().any(|event| event["type"] == "tool_started"
            && event["call"]["id"] == "partial-must-not-run")
    );
    let tasks = end["snapshot"]["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["id"], start["value"]["task_id"]);
    assert_eq!(tasks[0]["status"], "completed");
    eprintln!(
        "native_long_run decisions=132 task_count=1 recoveries=1 unknown=1 accepted_writes=129"
    );
}

#[test]
fn operator_tool_exclusions_reach_the_real_model_surface_without_granting_writes() {
    for allow in [true, false] {
        let temporary = tempfile::tempdir().unwrap();
        let server = Server::new(false);
        let goal = if allow {
            "VERIFIED_GOAL_TEST GATEWAY_SESSION_TEST DISABLED_TOOLS_TEST"
        } else {
            "GATEWAY_SESSION_TEST DISABLED_TOOLS_TEST"
        };
        let mut native = Native::with_goal(temporary.path(), &server, allow, 3, Some(goal), allow);
        drop(native.input.take());
        let result = native.wait(|row| row["kind"] == "goal_result");
        assert_eq!(result["completed"], allow);
        assert_eq!(native.child.wait().unwrap().success(), allow);
        if !allow {
            assert!(!temporary.path().join("project/report.md").exists());
        }
    }
}

#[test]
fn direct_chat_data_layout_maps_the_existing_task_key_without_weakening_core_denial() {
    let mut observed = Vec::new();
    for mode in [
        "GATEWAY_SESSION_TEST",
        "GATEWAY_SESSION_TEST GATEWAY_NATIVE_TEST",
    ] {
        for allow in [true, false] {
            let temporary = tempfile::tempdir().unwrap();
            let server = Server::new(false);
            let goal = if allow {
                format!("Complete exact verification. VERIFIED_GOAL_TEST {mode}")
            } else {
                format!("Write the report under the current grants. {mode}")
            };
            let mut native =
                Native::with_goal(temporary.path(), &server, allow, 3, Some(&goal), allow);
            drop(native.input.take());
            let start = native.wait(|row| row["kind"] == "goal_started");
            let result = native.wait(|row| row["kind"] == "goal_result");
            assert_eq!(result["task_id"], start["value"]["task_id"]);
            assert_eq!(result["completed"], allow);
            assert_eq!(native.child.wait().unwrap().success(), allow);
            let ready = native
                .rows
                .iter()
                .find(|row| row["kind"] == "session_ready")
                .unwrap();
            assert!(
                ready["serving"]
                    .as_str()
                    .unwrap()
                    .contains("gateway_session=magpie")
            );
            assert!(ready["serving"].as_str().unwrap().contains(
                if mode.contains("GATEWAY_NATIVE_TEST") {
                    "gateway_session=magpie_opencode"
                } else {
                    "chat_keyed"
                }
            ));
            let keys = server.sessions.lock().unwrap();
            assert!(!keys.is_empty() && keys.iter().all(|key| key == &keys[0]));
            let key = keys[0]
                .as_ref()
                .expect("native requests must carry the host-enabled session key");
            assert!(key.len() <= 128);
            let routing = agent_contracts::PromptCacheRouting {
                isolation: "session".into(),
                workspace: ready["workspace"].as_str().unwrap().into(),
                endpoint: server.endpoint.clone(),
            };
            assert_eq!(
                key,
                &routing.key_for(start["value"]["task_id"].as_str().unwrap(), "main")
            );
            observed.push(key.clone());
            if !allow {
                assert!(!temporary.path().join("project/report.md").exists());
                assert!(native.rows.iter().any(|row| row["kind"] == "event"
                    && row["event"]["event"]["type"] == "tool_finished"
                    && row["event"]["event"]["output"]["metadata"]["failure_class"]
                        == "approval_denied"));
            }
        }
    }
    assert_eq!(observed.len(), 4);
    let unique: std::collections::BTreeSet<_> = observed.iter().collect();
    assert_eq!(
        unique.len(),
        4,
        "different task isolation domains must not share a gateway session"
    );
}
