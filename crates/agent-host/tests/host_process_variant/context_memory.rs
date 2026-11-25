use super::*;
use agent_compose::sessions::NamedSession;
use agent_contracts::{EventJournal, RuntimeEvent};
use agent_runtime::{CheckpointStore, ContextRootClaim, RootClaimRole, RootClaimStrength};
use anyhow::Context as _;
use std::{collections::VecDeque, ffi::OsStr, path::Path};

const WINDOW: usize = 12_288;
const CONSTRAINT: &str =
    "KEEP_ORIGINAL_CONSTRAINT use only the Python standard library and preserve the supplied tests";
const TASK: &str =
    "Fix the three rollup files. Start by collecting evidence and continue after the next session.";
const SIBLING: &str = "Apply the fixture's concurrent parser change.";
const CONTRACT_TAIL: &str = "rollup-fixture-canonical-contract-end";
const CONTRACT_PATH: &str = "README.md";
const PUBLIC: &str = include_str!("../../../agent-compose/tests/coding_revision/public_phase1.py");
const CHECKER: &str = include_str!("../../../agent-compose/tests/coding_revision/verify.py");
const SOURCES: [(&str, &str, &str); 3] = [
    (
        "rollup/parse.py",
        include_str!("../../../agent-compose/tests/coding_revision/initial_parse.py"),
        include_str!("../../../agent-compose/tests/coding_revision/good_parse.py"),
    ),
    (
        "rollup/report.py",
        include_str!("../../../agent-compose/tests/coding_revision/initial_report.py"),
        include_str!("../../../agent-compose/tests/coding_revision/good_report.py"),
    ),
    (
        "rollup/__main__.py",
        include_str!("../../../agent-compose/tests/coding_revision/initial_main.py"),
        include_str!("../../../agent-compose/tests/coding_revision/good_main.py"),
    ),
];

enum Reply {
    Turn(&'static str, String),
    Resume,
}

struct WireScript {
    replies: VecDeque<Reply>,
    restored_request: Option<String>,
    requests: usize,
    problems: Vec<String>,
}

impl WireScript {
    fn respond(&mut self, body: String) -> anyhow::Result<String> {
        self.requests += 1;
        match self
            .replies
            .pop_front()
            .context("unexpected model decision")?
        {
            Reply::Turn(expected, response) => {
                anyhow::ensure!(
                    body.contains(expected) && (expected == SIBLING || body.contains(CONSTRAINT)),
                    "call {} lost an expected direction or source: {expected}",
                    self.requests
                );
                Ok(response)
            }
            Reply::Resume => {
                self.restored_request = Some(body.clone());
                anyhow::ensure!(
                    body.contains(CONSTRAINT),
                    "the restored request lost the original constraint"
                );
                anyhow::ensure!(
                    body.contains("source_changed") && body.contains("parser-diagnosis"),
                    "the restored request did not invalidate the old parser note (present={}, needs_check={}, unnamed_state={})",
                    body.contains("parser-diagnosis"),
                    body.contains("needs_revalidation"),
                    body.contains("note_text_is_model_claim")
                );
                if body.contains("REQUIRED CONTEXT STATUS") {
                    anyhow::ensure!(
                        body.contains(&format!("item_ref={CONTRACT_PATH}")),
                        "required miss lost its source identity"
                    );
                    Ok(read("recover-contract", CONTRACT_PATH))
                } else {
                    anyhow::ensure!(
                        body.contains(CONTRACT_TAIL),
                        "the restored request silently omitted the end of the required source"
                    );
                    self.replies.pop_front();
                    Ok(read("read-modified-parser", SOURCES[0].0))
                }
            }
        }
    }
}

fn read(id: &str, path: &str) -> String {
    sse_tool_call(id, "fs.read", json!({"path":path}))
}

async fn start_provider(
    script: Arc<Mutex<WireScript>>,
) -> anyhow::Result<(u16, tokio::task::JoinHandle<()>)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let worker = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let Some(body) = read_provider_request(&mut socket).await else {
                continue;
            };
            let response = {
                let mut script = script.lock().unwrap();
                match script.respond(body) {
                    Ok(response) => ok_sse(&response),
                    Err(error) => {
                        script.problems.push(error.to_string());
                        REFUSED_RESPONSE.to_owned()
                    }
                }
            };
            let _ = socket.write_all(response.as_bytes()).await;
        }
    });
    Ok((port, worker))
}

fn submit(
    stream: &mut (impl Read + Write),
    name: &str,
    goal: String,
) -> anyhow::Result<WorkSubmitResponse> {
    Ok(expect_value(exchange(
        stream,
        &request(
            "work",
            "submit",
            WorkSubmitRequest {
                goal,
                client_request_id: name.into(),
            },
        ),
    )?))
}

fn write_fixture(root: &Path, relative: &str, contents: &str) -> anyhow::Result<()> {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().context("fixture parent")?)?;
    std::fs::write(path, contents)?;
    Ok(())
}

async fn run_journey(policy: Option<&str>) -> anyhow::Result<()> {
    let fixture = tempfile::tempdir()?;
    let root = fixture.path().join("workspace");
    let sessions = fixture.path().join("sessions");
    let mut args = vec![
        OsStr::new("--sessions-root"),
        sessions.as_os_str(),
        OsStr::new("--max-rounds"),
        OsStr::new("22"),
    ];
    if let Some(policy) = policy {
        args.extend([OsStr::new("--context-policy"), OsStr::new(policy)]);
    }

    let contract = format!(
        "{}\n{CONTRACT_TAIL}\n",
        include_str!("../../../agent-compose/tests/coding_revision/phase1.md")
    );
    write_fixture(&root, CONTRACT_PATH, &contract)?;
    write_fixture(&root, "rollup/__init__.py", "")?;
    write_fixture(&root, "tests/test_public.py", PUBLIC)?;
    write_fixture(&root, "tests/test_agent.py", "")?;
    write_fixture(
        &root,
        "fixtures/current.jsonl",
        "{\"id\":\"sample-1\",\"service\":\"api\",\"latency_ms\":4}\n",
    )?;
    for (path, initial, _) in SOURCES {
        write_fixture(&root, path, initial)?;
    }
    let turn = |response| Reply::Turn(CONSTRAINT, response);
    let mut replies = VecDeque::from([
        turn(read("inspect-contract", CONTRACT_PATH)),
        turn(read("inspect-parser", SOURCES[0].0)),
        turn(sse_tool_call(
            "load-note",
            "capability.manage",
            json!({"op":"find_load","query":"task.notes"}),
        )),
        turn(sse_tool_call(
            "save-diagnosis",
            "task.notes",
            json!({
                "op":"put", "id":"parser-diagnosis", "expected_revision":0, "kind":"finding",
                "scope":"sources", "text":"The original parser needs a canonical events repair.",
                "evidence_call_ids":["inspect-parser"]
            }),
        )),
    ]);
    // Independent files force an actual protocol trim under the provider window.
    for index in 0..9 {
        let path = format!("logs/history-{index}.txt");
        let contents: String = (0..74)
            .map(|line| format!("trace {index}/{line} example event aggregation record in the retained tool protocol\n"))
            .collect();
        write_fixture(&root, &path, &contents)?;
        replies.push_back(turn(read(&format!("inspect-history-{index}"), &path)));
    }
    let changed_source = format!("# sibling-only change\n{}", SOURCES[0].1);
    replies.extend([
        turn(sse_final_text("Evidence is ready for the next session.")),
        Reply::Turn(
            SIBLING,
            sse_function_call("sibling-write", SOURCES[0].0, &changed_source),
        ),
        Reply::Turn(SIBLING, sse_final_text("The parser changed.")),
        Reply::Resume,
        Reply::Turn(CONTRACT_TAIL, read("read-modified-parser", SOURCES[0].0)),
    ]);
    for (index, (path, _, repair)) in SOURCES.into_iter().enumerate() {
        let expected = if index == 0 {
            "# sibling-only change"
        } else {
            CONSTRAINT
        };
        replies.push_back(Reply::Turn(
            expected,
            sse_function_call(&format!("repair-{index}"), path, repair),
        ));
    }
    replies.push_back(turn(sse_final_text(
        "The repair is ready for independent verification.",
    )));
    let script = Arc::new(Mutex::new(WireScript {
        replies,
        restored_request: None,
        requests: 0,
        problems: Vec::new(),
    }));
    let (port, provider) = start_provider(script.clone()).await?;

    let mut main_args = args.clone();
    main_args.extend([OsStr::new("--session"), OsStr::new("repair")]);
    let endpoint = procvar_endpoint("context-first");
    let mut main =
        spawn_host_process_with_window(&root, &endpoint, port, &main_args, Some(WINDOW)).await?;
    wait_host_ready(&mut main, &endpoint, "initial context host").await?;
    let mut stream = connect(&endpoint).await;
    let result = submit(&mut stream, "context-main", format!("{TASK} {CONSTRAINT}."))?;
    assert_eq!(result.disposition, WorkSubmitDisposition::Accepted);
    let initial = drive_turn_to_idle(&mut stream, 0, "initial collection").await?;
    assert_eq!(
        initial.effective_config.as_ref().unwrap().context_policy,
        policy.unwrap_or("rolling")
    );
    let captured: WorkCheckpointResponse = expect_value(exchange(
        &mut stream,
        &request("work", "checkpoint", WorkCheckpointRequest {}),
    )?);
    drop(stream);
    kill_and_confirm_exit(main, "initial context host").await?;

    let session = NamedSession::inspect(&root, &sessions, "repair").await?;
    let checkpoint_dir = session.state_dir().join("checkpoints");
    let journal = agent_storage::FileEventJournal::open(session.state_dir().join("traces")).await?;
    let (rows, _) = journal
        .read_tail(initial.run_id, 512)
        .await?
        .context("initial journal")?;
    assert!(
        rows.iter().any(
            |row| matches!(&row.event, RuntimeEvent::ModelStarted {turn_checkpoint,..}
        if turn_checkpoint.compacted_exchanges > 0)
        ),
        "the journey never compacted protocol"
    );
    let stored_note = rows
        .iter()
        .find_map(|row| match &row.event {
            RuntimeEvent::ToolFinished { output, .. } if output.call_id == "save-diagnosis" => {
                Some(output)
            }
            _ => None,
        })
        .context("task note tool result before restart")?;
    assert!(stored_note.ok, "{stored_note:?}");
    let store = CheckpointStore::new(&checkpoint_dir);
    let mut saved =
        agent_runtime::decode_checkpoint_bytes(&store.load_verified(&captured.artifact).await?)?;
    let task = saved
        .tasks
        .tasks
        .iter_mut()
        .find(|task| task.id == result.task_id)
        .context("task in saved checkpoint")?;
    assert!(
        !task.resume.task_notes.is_empty(),
        "the saved checkpoint lost the note"
    );
    // Establish a trusted fixture claim at the normal checkpoint boundary.
    // The host's remote protocol intentionally exposes no raw anchor patch.
    task.anchor.working_refs.push(ContextRootClaim {
        item_ref: CONTRACT_PATH.into(),
        role: RootClaimRole::ConstraintSource,
        strength: RootClaimStrength::PromptRequired,
        source_field_id: "fixture-contract".into(),
    });
    task.anchor.revision += 1;
    task.resume.anchor_revision = task.anchor.revision;
    saved.snapshot_sequence += 1;
    store.write_runtime_checkpoint(&saved).await?;

    args.extend([OsStr::new("--session"), OsStr::new("sibling")]);
    let endpoint = procvar_endpoint("context-sibling");
    let mut sibling =
        spawn_host_process_with_window(&root, &endpoint, port, &args, Some(WINDOW)).await?;
    wait_host_ready(&mut sibling, &endpoint, "sibling context host").await?;
    let mut stream = connect(&endpoint).await;
    let submitted = submit(&mut stream, "sibling", SIBLING.into())?;
    assert_eq!(submitted.disposition, WorkSubmitDisposition::Accepted);
    drive_turn_to_idle(&mut stream, 0, "sibling edit").await?;
    assert_eq!(
        std::fs::read_to_string(root.join(SOURCES[0].0))?,
        changed_source
    );
    drop(stream);
    kill_and_confirm_exit(sibling, "sibling context host").await?;

    let endpoint = procvar_endpoint("context-restart");
    let mut main =
        spawn_host_process_with_window(&root, &endpoint, port, &main_args, Some(WINDOW)).await?;
    wait_host_ready(&mut main, &endpoint, "restored context host").await?;
    let mut stream = connect(&endpoint).await;
    let cold: WorkSnapshotResponse = expect_value(exchange(&mut stream, &snapshot_request())?);
    assert_ne!(cold.run_id, initial.run_id);
    let continued: WorkContinueResponse = expect_value(exchange(
        &mut stream,
        &request(
            "work",
            "continue",
            WorkContinueRequest {
                expected_task_id: Some(result.task_id),
            },
        ),
    )?);
    assert_eq!(continued.disposition, WorkContinueDisposition::Continued);
    drive_turn_to_idle(&mut stream, cold.watermark, "repair after cold restore").await?;
    drop(stream);
    kill_and_confirm_exit(main, "restored context host").await?;
    provider.abort();

    let (missing, requests) = {
        let script = script.lock().unwrap();
        assert!(
            script.problems.is_empty() && script.replies.is_empty(),
            "{:?}, {} pending",
            script.problems,
            script.replies.len()
        );
        let request = script
            .restored_request
            .as_ref()
            .context("cold model request")?;
        (request.contains("REQUIRED CONTEXT STATUS"), script.requests)
    };
    assert_eq!(
        missing,
        policy.is_none(),
        "the default host reports the required miss, and the dynamic host carries the retained body"
    );
    let (rows, _) = journal
        .read_tail(cold.run_id, 512)
        .await?
        .context("cold journal")?;
    let reads: Vec<_> = rows
        .iter()
        .filter_map(|row| match &row.event {
            RuntimeEvent::ToolStarted { call } if call.name == "fs.read" => {
                call.arguments["path"].as_str()
            }
            _ => None,
        })
        .collect();
    if missing {
        assert_eq!(reads, [CONTRACT_PATH, SOURCES[0].0]);
    } else {
        assert_eq!(reads, [SOURCES[0].0]);
    }
    let judge = fixture.path().join("verify.py");
    std::fs::write(&judge, CHECKER)?;
    let python = tool_runtime::resolve_python_interpreter(&[]).map_err(anyhow::Error::msg)?;
    let argv = python.command_argv([
        "-I".into(),
        judge.to_string_lossy().into_owned(),
        root.to_string_lossy().into_owned(),
        "baseline".into(),
    ]);
    let checked = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .output()?;
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&checked.stdout)?["checks"],
        8
    );
    assert_eq!(
        std::fs::read_to_string(root.join("tests/test_public.py"))?,
        PUBLIC
    );
    assert_eq!(std::fs::read_to_string(root.join(CONTRACT_PATH))?, contract);
    eprintln!(
        "context {}: required miss={missing}, resumed reads={reads:?}, combined model decisions={requests}, judge=8/8",
        policy.unwrap_or("default")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn default_and_dynamic_hosts_resume_with_narrow_context_and_external_change()
-> anyhow::Result<()> {
    run_journey(None).await?;
    run_journey(Some("dynamic")).await
}
