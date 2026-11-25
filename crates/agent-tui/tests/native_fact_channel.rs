//! Actual headless Native binary -> Core -> workspace broker -> Responses
//! request projection. The only HTTP peer is a bounded local fixture.
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::TcpListener,
    process::Command,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

fn assert_native_report_guidance(request: &Value) {
    let specs = request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|spec| {
            spec["parameters"]["properties"]
                .get("validation_check_id")
                .is_some()
        })
        .collect::<Vec<_>>();
    assert_eq!(specs.len(), 2);
    for spec in specs {
        let rules = spec["parameters"]["description"]
            .as_str()
            .expect("report call semantics must survive in root schema description");
        assert!(rules.contains("agent.validation.v1"));
        assert!(rules.contains("positive_passed") && rules.contains("negative_passed"));
        assert!(
            rules
                .replace(' ', "")
                .contains("positive_passed+negative_passed<=passed")
        );
        assert!(
            spec["parameters"]["properties"]["validation_scope"]["properties"]["phase"]["enum"]
                .as_array()
                .unwrap()
                .iter()
                .any(|phase| phase == "delivery")
        );
        assert!(
            rules
                .to_ascii_lowercase()
                .contains("fail/unknown => exit nonzero")
        );
        assert!(
            rules.contains("distinct consumer") && rules.contains("ACTUAL_PREPARATION_CALL_ID")
        );
        assert!(rules.contains("recheck_of=old call_id"));
        assert!(rules.contains("No Host/Core/judge acceptance, grants or loaded-code proof"));
        assert!(
            spec["description"].as_str().unwrap().chars().count()
                <= agent_contracts::MAX_TOOL_SURFACE_DESCRIPTION_CHARS
        );
    }
}

#[test]
fn headless_native_uses_cumulative_budget_to_close_out_under_existing_grant() {
    native_cumulative_budget_fixture(false);
}

#[test]
fn headless_native_preserves_open_task_and_nonzero_exit_on_cumulative_exhaustion() {
    native_cumulative_budget_fixture(true);
}

fn native_cumulative_budget_fixture(exhausted: bool) {
    let temporary = tempfile::tempdir().unwrap();
    let workspace = temporary.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("source.txt"), "known source").unwrap();
    std::fs::write(workspace.join("optional.txt"), "optional exploration").unwrap();
    #[cfg(windows)]
    let argv = json!(["cmd", "/D", "/C", "echo BUDGET_CLOSEOUT>delivery.txt"]);
    #[cfg(not(windows))]
    let argv = json!(["sh", "-c", "printf 'BUDGET_CLOSEOUT\\n' > delivery.txt"]);
    let grants = temporary.path().join("grants.json");
    std::fs::write(
        &grants,
        serde_json::to_vec(&json!([{
            "id":"budget-closeout","risk":"ProcessExecution","target":{"exec_argv_prefix":argv},
            "constraint":{"max_runs":1},"expires_at_ms":u64::MAX
        }]))
        .unwrap(),
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let captured = requests.clone();
    let server = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(45);
        let mut posts = 0usize;
        let mut gets = 0usize;
        let expected_calls = if exhausted { 1 } else { 5 };
        while posts < expected_calls || gets < expected_calls {
            let (mut socket, _) = loop {
                match listener.accept() {
                    Ok(pair) => break pair,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "missing budget fixture request");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("budget fixture accept: {error}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                socket.read_exact(&mut byte).unwrap();
                header.push(byte[0]);
                assert!(header.len() < 16384);
            }
            let header = String::from_utf8(header).unwrap();
            let length = header
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            assert!(length < 2 * 1024 * 1024);
            let mut body = vec![0; length];
            socket.read_exact(&mut body).unwrap();
            if header.starts_with("GET /v1/budget-status ") {
                assert!(
                    header
                        .to_ascii_lowercase()
                        .contains("authorization: bearer local-only")
                );
                gets += 1;
                let input_committed = if exhausted { 9000 } else { 6900 + posts * 100 };
                let value = json!({"schema":agent_contracts::CUMULATIVE_BUDGET_SCHEMA,"scope":"f".repeat(32),
                    "sequence":4+posts*2,"request_limit":20,"requests_used":2+posts,
                    "input_limit":10000,"output_limit":5000,"input_committed":input_committed,
                    "output_committed":80+posts*20,"input_reserved":1000,"output_reserved":500,
                    "unknown_input_reserved":1000,"unknown_output_reserved":500,"unknown_requests":1,
                    "observed_input_reservation_peak":5000,"observed_output_reservation_peak":500,"admission_closed":false});
                let body = value.to_string();
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
                continue;
            }
            assert!(header.starts_with("POST /v1/responses "));
            let request: Value = serde_json::from_slice(&body).unwrap();
            let round = posts;
            posts += 1;
            let action = match round {
                0 => Some(("fs_read", json!({"path":"source.txt"}))),
                1 if public_request_text(&request).contains("CONVERGENCE phase=deliver") => {
                    Some(("process_run", json!({"argv":argv})))
                }
                1 => Some(("fs_read", json!({"path":"optional.txt"}))),
                2 => Some(("fs_read", json!({"path":"delivery.txt"}))),
                3 => Some((
                    "task_manage",
                    json!({"base_anchor_revision":0,"execution_disposition":{
                    "kind":"ready_for_review","reason":"bounded delivery and readback"}}),
                )),
                _ => None,
            };
            let mut events = Vec::new();
            if let Some((name, args)) = action {
                events.push(json!({"type":"response.output_item.done","output_index":0,"item":{
                    "type":"function_call","call_id":format!("budget-{round}"),"name":name,"arguments":args.to_string()}}));
            } else {
                events.push(json!({"type":"response.output_text.delta","output_index":0,"delta":"Known work delivered for review."}));
            }
            let usage = if round == 1 {
                json!({"input_tokens":50,"output_tokens":20})
            } else {
                json!({"input_tokens":50,"output_tokens":20,"input_tokens_details":{"cached_tokens":40}})
            };
            events.push(json!({"type":"response.completed","response":{"id":format!("budget-response-{round}"),
                "usage":usage}}));
            assert!(request.get("cache_capabilities").is_none());
            captured.lock().unwrap().push(request);
            let body = events
                .iter()
                .map(|event| format!("data: {event}\n\n"))
                .collect::<String>();
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        }
        (posts, gets)
    });
    let events = temporary.path().join("events.jsonl");
    let output = scope_native_command(
        &workspace,
        &temporary.path().join("state"),
        &grants,
        &events,
        &endpoint,
    )
    .arg("--autonomous")
    .arg("--task-goal=deliver bounded authorized work")
    .arg("--task-require-tool=task.manage")
    .arg("--task-require-tool=process.run")
    .arg("--task-require-tool=fs.read")
    .arg("--max-rounds=12")
    .arg("--prompt=finish the authorized work")
    .env("OPENAI_CUMULATIVE_BUDGET_FEEDBACK", "1")
    .env(
        "AGENT_MODEL_CACHE_PROFILE",
        r#"{"mechanism":"automatic_prefix","usage_reporting":"read"}"#,
    )
    .env(
        "AGENT_DEBUG_MODEL_REQUEST_DIR",
        temporary.path().join("capture"),
    )
    .output()
    .unwrap();
    let served = server.join();
    let rows = read_fixture_events(&events);
    let session = rows
        .iter()
        .rfind(|row| row["kind"] == "session_end")
        .unwrap();
    let cache = &session["cache_observation"];
    let diagnostics = &cache["final_request_diagnostics"]["snapshot"];
    let expected_attempts = if exhausted { 1 } else { 5 };
    assert_eq!(diagnostics["available"], true);
    assert_eq!(diagnostics["operations_observed"], expected_attempts);
    assert_eq!(diagnostics["wire_attempts"], expected_attempts);
    assert_eq!(diagnostics["completed_attempts"], expected_attempts);
    assert_eq!(diagnostics["abandoned_attempts"], 0);
    assert_eq!(diagnostics["failed_attempts"], 0);
    assert_eq!(diagnostics["changes"]["no_previous_request"], 1);
    assert_eq!(
        diagnostics["positive_cache_reads"],
        if exhausted { 1 } else { 4 }
    );
    assert_eq!(
        diagnostics["cache_read_missing"],
        if exhausted { 0 } else { 1 }
    );
    let captured_requests = requests.lock().unwrap();
    let final_body = serde_json::to_vec(captured_requests.last().unwrap()).unwrap();
    assert_eq!(
        diagnostics["last_attempt"]["body_sha256"],
        agent_contracts::ContentDigest::sha256_bytes(&final_body).to_string()
    );
    drop(captured_requests);
    assert_eq!(
        cache["declared_capabilities"]["mechanism"],
        "automatic_prefix"
    );
    assert_eq!(cache["event_drain_complete"], true);
    assert_eq!(
        cache["reported"]["reported_cache_write_tokens"],
        Value::Null
    );
    assert_eq!(cache["hit_ratio_on_covered_input"], 0.8);
    if exhausted {
        assert_eq!(cache["reported"]["reported_input_tokens"], 50);
        assert_eq!(cache["reporting_coverage_on_known_input"], 1.0);
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(served.unwrap(), (1, 1));
        assert_eq!(session["autonomous_stop_reason"], "cumulative_budget");
        assert_eq!(session["stop"], "autonomous_cumulative_budget");
        assert_eq!(session["status"], "stopped");
        assert_eq!(session["round_budget"], false);
        assert_eq!(session["checkpoint_saved"], true);
        assert!(!workspace.join("delivery.txt").exists());
        assert_eq!(requests.lock().unwrap().len(), 1);
        assert_eq!(
            std::fs::read_to_string(workspace.join("source.txt")).unwrap(),
            "known source"
        );
    } else {
        assert_eq!(cache["reported"]["reported_input_tokens"], 250);
        assert_eq!(cache["reported"]["reported_cached_input_tokens"], 160);
        assert_eq!(cache["reported"]["cache_missing_observations"], 1);
        assert_eq!(cache["reporting_coverage_on_known_input"], 0.8);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(served.unwrap(), (5, 5));
        assert_eq!(
            std::fs::read_to_string(workspace.join("delivery.txt"))
                .unwrap()
                .trim(),
            "BUDGET_CLOSEOUT"
        );
        let requests = requests.lock().unwrap();
        let second = public_request_text(&requests[1]);
        assert!(second.contains(
            "input_committed=7000 input_reserved=1000 unknown_input_retained=1000 input_remaining=2000"
        ));
        assert!(second.contains("input_headroom"));
    }
    assert_eq!(
        rows.iter()
            .filter(|row| row["event"]["type"] == "tool_started"
                && row["event"]["call"]["name"] == "process.run")
            .count(),
        usize::from(!exhausted)
    );
    assert_eq!(session["task_completed"], false);
}

#[test]
fn headless_native_rejects_unsupported_blocker_and_continues_authorized_work() {
    let temporary = tempfile::tempdir().unwrap();
    let workspace = temporary.path().join("workspace");
    let state = temporary.path().join("state");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("source.txt"), "available evidence").unwrap();
    #[cfg(windows)]
    let argv = json!([
        "cmd",
        "/D",
        "/C",
        "echo AGENT_AUTHORIZED_WORK>agent-output.txt"
    ]);
    #[cfg(not(windows))]
    let argv = json!([
        "sh",
        "-c",
        "printf 'AGENT_AUTHORIZED_WORK\\n' > agent-output.txt"
    ]);
    let grants = temporary.path().join("grants.json");
    std::fs::write(
        &grants,
        serde_json::to_vec(&json!([{
            "id":"single-authorized-work","risk":"ProcessExecution",
            "target":{"exec_argv_prefix":argv},"constraint":{"max_runs":1},"expires_at_ms":u64::MAX
        }]))
        .unwrap(),
    )
    .unwrap();
    let actions = vec![
        ("fs_read".into(), json!({"path":"source.txt"})),
        (
            "task_manage".into(),
            json!({"base_anchor_revision":0,"execution_disposition":{
            "kind":"blocked","blocker":"permission","reason":"NATIVE_BLOCKER_UNTRUSTED",
            "evidence_call_ids":["check-step-0"]}}),
        ),
        (
            "task_manage".into(),
            json!({"base_anchor_revision":0,"execution_disposition":{
            "kind":"blocked","blocker":"external_dependency","reason":"control report failed",
            "evidence_call_ids":["check-step-1"]}}),
        ),
        ("fixture_final".into(), json!({})),
        ("process_run".into(), json!({"argv":argv})),
        ("fs_read".into(), json!({"path":"agent-output.txt"})),
        (
            "task_manage".into(),
            json!({"base_anchor_revision":0,"execution_disposition":{
            "kind":"ready_for_review","reason":"authorized work performed"}}),
        ),
    ];
    let (endpoint, requests, server) = check_map_fixture_server(actions, false);
    let event_path = temporary.path().join("events.jsonl");
    let output = scope_native_command(&workspace, &state, &grants, &event_path, &endpoint)
        .arg("--autonomous")
        .arg("--task-goal=perform authorized work and leave durable closure to the operator")
        .arg("--task-require-tool=task.manage")
        .arg("--task-require-tool=process.run")
        .arg("--task-require-tool=fs.read")
        .arg("--max-rounds=12")
        .arg("--prompt=perform the existing authorized work")
        .output()
        .unwrap();
    let served = server.join();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    served.unwrap();
    assert_eq!(
        std::fs::read_to_string(workspace.join("agent-output.txt"))
            .unwrap()
            .trim(),
        "AGENT_AUTHORIZED_WORK"
    );
    let captured = requests.lock().unwrap();
    assert_eq!(captured.len(), 8);
    let tool = captured[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "task_manage")
        .unwrap();
    assert!(
        tool["parameters"]["properties"]["execution_disposition"]["description"]
            .as_str()
            .unwrap()
            .contains("permission needs Core approval refusal")
    );
    assert!(public_request_text(&captured[2]).contains("failed current-turn tool observation"));
    assert!(public_request_text(&captured[3]).contains("task.manage control feedback"));
    for request in captured.iter() {
        assert!(
            !request["instructions"]
                .as_str()
                .unwrap_or_default()
                .contains("NATIVE_BLOCKER_UNTRUSTED")
        );
        for item in request["input"].as_array().unwrap() {
            if item["role"] == "system" || item["role"] == "developer" {
                assert!(!item.to_string().contains("NATIVE_BLOCKER_UNTRUSTED"));
            }
        }
    }
    drop(captured);
    let rows = read_fixture_events(&event_path);
    let refused = rows
        .iter()
        .find(|row| {
            row["event"]["type"] == "tool_finished"
                && row["event"]["output"]["call_id"] == "check-step-1"
        })
        .unwrap();
    assert_eq!(refused["event"]["output"]["ok"], false);
    assert_eq!(
        refused["event"]["output"]["metadata"]["execution_disposition_accepted"],
        false
    );
    assert!(
        rows.iter()
            .any(|row| row["event"]["type"] == "autonomous_execution_stopped"
                && row["event"]["reason"] == "model_ready_for_review")
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row["event"]["type"] == "autonomous_execution_reviewed")
            .count(),
        1
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row["event"]["type"] == "tool_started"
                && row["event"]["call"]["name"] == "process.run")
            .count(),
        1
    );
    let end = rows
        .iter()
        .rfind(|row| row["kind"] == "session_end")
        .unwrap();
    assert_eq!(end["task_completed"], false);
}

#[test]
fn headless_native_recalls_failed_session_by_handle_after_protocol_spill() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let state = temp.path().join("state");
    std::fs::create_dir(&workspace).unwrap();
    for i in 0..12 {
        std::fs::write(
            workspace.join(format!("read-{i}.txt")),
            format!("unrelated body {i}\n"),
        )
        .unwrap();
    }
    #[cfg(windows)]
    let argv = json!([
        "cmd",
        "/D",
        "/C",
        "echo NATIVE_BACKGROUND_FAILURE & exit /B 7"
    ]);
    #[cfg(not(windows))]
    let argv = json!(["sh", "-c", "printf 'NATIVE_BACKGROUND_FAILURE\\n'; exit 7"]);
    let grants = temp.path().join("grants.json");
    std::fs::write(&grants,serde_json::to_vec(&json!([{
        "id":"background-observation","risk":"ProcessExecution","target":{"exec_argv_prefix":argv},
        "constraint":{"max_runs":1},"expires_at_ms":u64::MAX
    }])).unwrap()).unwrap();
    let mut actions = vec![
        (
            "process_session".into(),
            json!({"action":"start","argv":argv}),
        ),
        ("fixture_poll".into(), json!({})),
    ];
    for i in 0..12 {
        actions.push(("fs_read".into(), json!({"path":format!("read-{i}.txt")})));
    }
    actions.push(("fixture_context_session_search".into(), json!({})));
    actions.push(("fixture_context_failed_fetch".into(), json!({})));
    let (endpoint, requests, server) = check_map_fixture_server(actions, false);
    let event_path = temp.path().join("events.jsonl");
    let output = scope_native_command(&workspace, &state, &grants, &event_path, &endpoint)
        .arg("--task-goal=inspect the background failure without restarting it")
        .arg("--task-require-tool=process.session")
        .arg("--task-require-tool=fs.read")
        .arg("--task-require-tool=context.manage")
        .arg("--max-rounds=25")
        .arg("--prompt=bounded background evidence fixture")
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 17);
    let final_text = public_request_text(requests.last().unwrap());
    assert!(final_text.contains("NATIVE_BACKGROUND_FAILURE"));
    assert!(final_text.contains("source=tool:process.session"));
    let events = read_fixture_events(&event_path);
    let poll = events
        .iter()
        .find(|r| {
            r["event"]["type"] == "tool_finished"
                && r["event"]["output"]["metadata"]["action"] == "poll"
        })
        .unwrap();
    assert_eq!(poll["event"]["output"]["ok"], true);
    let facts = &poll["event"]["output"]["metadata"]["_execution_facts"];
    assert_eq!(facts["process_outcome"]["success"], false);
    assert_eq!(
        facts["process_session_id"],
        poll["event"]["output"]["metadata"]["session_id"]
    );
    assert_eq!(
        events.iter().find(|r| r["kind"] == "session_end").unwrap()["task_completed"],
        false
    );
}

#[test]
fn headless_native_feedback_cycle_keeps_report_repairs_read_revisits_and_live_pid_on_wire() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let state = temp.path().join("state");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("bad.jsonl"),"{\"schema\":\"agent.validation.v1\",\"passed\":1,\"failed\":0,\"unknown\":0,\"positive_passed\":1,\"negative_passed\":0,\"p95_ms\":63.1}\n").unwrap();
    std::fs::write(workspace.join("good.jsonl"),"{\"schema\":\"agent.validation.v1\",\"passed\":1,\"failed\":1,\"unknown\":0,\"positive_passed\":1,\"negative_passed\":0}\n").unwrap();
    std::fs::write(workspace.join("a.txt"), "stable-a\n").unwrap();
    std::fs::write(workspace.join("b.txt"), "stable-b\n").unwrap();
    #[cfg(windows)]
    let commands = [
        json!(["cmd", "/D", "/C", "type bad.jsonl"]),
        json!(["cmd", "/D", "/C", "echo native-session-identity"]),
        json!(["cmd", "/D", "/C", "type good.jsonl"]),
    ];
    #[cfg(not(windows))]
    let commands = [
        json!(["sh", "-c", "cat bad.jsonl"]),
        json!(["sh", "-c", "printf 'native-session-identity\\n'"]),
        json!(["sh", "-c", "cat good.jsonl"]),
    ];
    let grants = temp.path().join("grants.json");
    let rules = commands
        .iter()
        .enumerate()
        .map(|(i, argv)| {
            json!({"id":format!("feedback-{i}"),
        "risk":"ProcessExecution","target":{"exec_argv_prefix":argv},
        "constraint":{"max_runs":1},"expires_at_ms":u64::MAX})
        })
        .collect::<Vec<_>>();
    std::fs::write(&grants, serde_json::to_vec(&rules).unwrap()).unwrap();
    let scope = json!({"phase":"candidate","target":"bounded local report producer"});
    let mut actions = vec![
        (
            "process_run".into(),
            json!({"argv":commands[0],"validation_scope":scope}),
        ),
        (
            "process_session".into(),
            json!({"action":"start","argv":commands[1]}),
        ),
        ("fixture_poll".into(), json!({})),
    ];
    for _ in 0..4 {
        actions.push(("fs_read".into(), json!({"path":"a.txt"})));
        actions.push(("fs_read".into(), json!({"path":"b.txt"})));
    }
    actions.push((
        "process_run".into(),
        json!({"argv":commands[2],"validation_scope":scope}),
    ));
    let (endpoint, requests, server) = check_map_fixture_server(actions, true);
    let event_path = temp.path().join("events.jsonl");
    let output = scope_native_command(&workspace, &state, &grants, &event_path, &endpoint)
        .arg("--task-goal=repair local report format and inspect only missing evidence")
        .arg("--task-require-tool=process.run")
        .arg("--task-require-tool=process.session")
        .arg("--task-require-tool=fs.read")
        .arg("--max-rounds=25")
        .arg("--prompt=bounded local feedback fixture")
        .output()
        .unwrap();
    let joined = server.join();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    joined.unwrap();
    let requests = requests.lock().unwrap();
    let next = public_request_text(&requests[1]);
    assert!(
        next.contains("CHILD REPORT REPAIR")
            && next.contains("/p95_ms")
            && next.contains("unknown_field"),
        "{next}"
    );
    let events = read_fixture_events(&event_path);
    let start = events
        .iter()
        .find(|row| {
            row["event"]["type"] == "tool_finished"
                && row["event"]["output"]["tool_name"] == "process.session"
                && row["event"]["output"]["metadata"]["action"] == "start"
        })
        .unwrap();
    let pid = start["event"]["output"]["metadata"]["pid"]
        .as_u64()
        .unwrap();
    assert!(pid > 0);
    let handles = public_request_text(&requests[2]);
    assert!(
        handles.contains("PROCESS SESSION HANDLES") && handles.contains(&format!("\"pid\":{pid}")),
        "{handles}"
    );
    assert!(
        requests
            .iter()
            .any(|r| public_request_text(r).contains("READ REVISIT"))
    );
    let final_text = public_request_text(requests.last().unwrap());
    assert!(
        !final_text.contains("CHILD REPORT REPAIR"),
        "a later same-scope well-formed report corrects format only: {final_text}"
    );
    let last_native = events
        .iter()
        .rev()
        .find(|row| {
            row["event"]["type"] == "tool_finished"
                && row["event"]["output"]["tool_name"] == "process.run"
        })
        .unwrap();
    let report =
        &last_native["event"]["output"]["metadata"]["_execution_facts"]["reported_validation"];
    assert_eq!(report["invalid"], false);
    assert_eq!(
        report["failed"], 1,
        "fixing report format does not erase business failures"
    );
    let end = events
        .iter()
        .find(|row| row["kind"] == "session_end")
        .unwrap();
    assert_eq!(end["task_completed"], false);
}

#[test]
fn headless_native_preserves_business_write_readback_after_closure_refusal_and_public_restore() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let state = temp.path().join("state");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("business-report.jsonl"),"{\"schema\":\"agent.validation.v1\",\"passed\":2,\"failed\":0,\"unknown\":0,\"positive_passed\":2,\"negative_passed\":0}\n").unwrap();
    for i in 0..12 {
        std::fs::write(
            workspace.join(format!("scratch-{i}.txt")),
            "unrelated local evidence\n".repeat(200),
        )
        .unwrap();
    }
    #[cfg(windows)]
    let argv = json!([
        "cmd",
        "/D",
        "/C",
        r#"echo BUSINESS_WRITE_READBACK>business-result.txt&findstr /X BUSINESS_WRITE_READBACK business-result.txt >nul || exit /B 7&type business-report.jsonl"#
    ]);
    #[cfg(not(windows))]
    let argv = json!([
        "sh",
        "-c",
        r#"printf 'BUSINESS_WRITE_READBACK\n' >business-result.txt; [ "$(cat business-result.txt)" = BUSINESS_WRITE_READBACK ] || exit 7; printf '{"schema":"agent.validation.v1","passed":2,"failed":0,"unknown":0,"positive_passed":2,"negative_passed":0}\n'"#
    ]);
    let grants = temp.path().join("grants.json");
    std::fs::write(
        &grants,
        serde_json::to_vec(
            &json!([{"id":"business-after-closure","risk":"ProcessExecution",
        "target":{"exec_argv_prefix":argv},"constraint":{"max_runs":2},"expires_at_ms":u64::MAX}]),
        )
        .unwrap(),
    )
    .unwrap();
    let run_args = json!({"argv":argv,"validation_scope":{"phase":"delivery","target":"isolated business-result fixture"}});
    let mut actions = vec![
        (
            "task_complete".into(),
            json!({"summary":"premature durable closure","artifacts":[]}),
        ),
        ("process_run".into(), run_args.clone()),
        ("fs_read".into(), json!({"path":"business-result.txt"})),
    ];
    for i in 0..12 {
        actions.push(("fs_read".into(), json!({"path":format!("scratch-{i}.txt")})));
    }
    let (endpoint, requests, server) = check_map_fixture_server(actions, true);
    let events = temp.path().join("seed.jsonl");
    let seed = scope_native_command(&workspace, &state, &grants, &events, &endpoint)
        .arg("--task-goal=unfinished business write/readback, operator-owned durable closure")
        .arg("--task-require-tool=task.complete")
        .arg("--task-require-tool=process.run")
        .arg("--task-require-tool=process.session")
        .arg("--task-require-tool=fs.read")
        .arg("--max-rounds=25")
        .arg("--prompt=bounded local closure and business fixture")
        .output()
        .unwrap();
    let result = server.join();
    assert!(
        seed.status.success(),
        "{}",
        String::from_utf8_lossy(&seed.stderr)
    );
    result.unwrap();
    let requests = requests.lock().unwrap();
    assert!(
        requests[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "task_complete")
    );
    for (index, request) in requests[1..].iter().enumerate() {
        assert!(
            request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .all(|s| s["name"] != "task_complete")
        );
        assert!(
            request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["name"] == "process_run")
        );
        let text = public_request_text(request);
        assert!(
            text.contains("operator_required/durable_task_closure"),
            "scope advice absent at request {}; repair marker={} operator={} bytes={}",
            index + 1,
            text.contains("completion_repair"),
            text.contains("operator_required"),
            text.len()
        );
        assert_native_report_guidance(request);
    }
    assert!(public_request_text(requests.last().unwrap()).contains("BUSINESS_WRITE_READBACK"));
    drop(requests);
    assert_eq!(
        std::fs::read_to_string(workspace.join("business-result.txt"))
            .unwrap()
            .trim(),
        "BUSINESS_WRITE_READBACK"
    );
    let rows = read_fixture_events(&events);
    let native_results = rows
        .iter()
        .filter(|r| r["event"]["output"]["tool_name"] == "process.run")
        .map(|r| {
            json!({"ok":r["event"]["output"]["ok"],"summary":r["event"]["output"]["summary"],
            "text":r["event"]["output"]["model_content"],"facts":r["event"]["facts"],
            "legacy_facts":r["event"]["output"]["metadata"]["_execution_facts"]})
        })
        .collect::<Vec<_>>();
    assert!(
        rows.iter()
            .any(|r| r["event"]["facts"]["facts"]["reported_validation"]["positive_passed"] == 2),
        "seed child must actually complete the write/readback assertions: {native_results:?}"
    );
    assert!(rows.iter().any(|r| {
        r["event"]["type"] == "tool_surface_planned"
            && r["event"]["report"]["omitted"]
                .as_array()
                .unwrap()
                .iter()
                .any(|o| {
                    o["tool_name"] == "task.complete"
                        && o["reason"] == "completion_authority_unavailable"
                })
    }));
    assert!(!rows.iter().any(|r| r["event"]["type"] == "task_completed"));
    let end = rows.iter().rfind(|r| r["kind"] == "session_end").unwrap();
    assert_eq!(end["task_completed"], false);
    let (endpoint, requests, server) = check_map_fixture_server(
        vec![
            ("process_run".into(), run_args),
            ("fs_read".into(), json!({"path":"business-result.txt"})),
        ],
        false,
    );
    let resumed_events = temp.path().join("resumed.jsonl");
    let resumed = scope_native_command(&workspace, &state, &grants, &resumed_events, &endpoint)
        .arg("--resume")
        .arg("--max-rounds=5")
        .arg("--prompt=continue the authorized business fixture")
        .output()
        .unwrap();
    let result = server.join();
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    result.unwrap();
    assert!(requests.lock().unwrap().iter().all(|q| {
        q["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "process_run")
    }));
    let resumed = read_fixture_events(&resumed_events);
    let resumed_end = resumed
        .iter()
        .rfind(|r| r["kind"] == "session_end")
        .unwrap();
    assert_eq!(resumed_end["task_id"], end["task_id"]);
    assert_eq!(resumed_end["task_completed"], false);
    assert!(
        resumed
            .iter()
            .any(|r| r["event"]["facts"]["facts"]["reported_validation"]["positive_passed"] == 2),
        "resumed child must actually complete the same assertions"
    );
}

#[test]
fn headless_native_keeps_reference_success_separate_from_delivery_fault_and_rechecks_after_restore()
{
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let state = temp.path().join("state");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("schema.txt"), "materialized-state-v1\n").unwrap();
    std::fs::write(workspace.join("consumer.txt"), "consumer-v1\n").unwrap();
    std::fs::write(workspace.join("bad.jsonl"), concat!(
        "FINAL_WRITE_WITNESS expected=201 observed=500\n",
        "{\"schema\":\"agent.validation.v1\",\"passed\":0,\"failed\":1,\"unknown\":0,\"positive_passed\":0,\"negative_passed\":0}\n"
    )).unwrap();
    std::fs::write(workspace.join("good.jsonl"), "{\"schema\":\"agent.validation.v1\",\"passed\":2,\"failed\":0,\"unknown\":0,\"positive_passed\":1,\"negative_passed\":1}\n").unwrap();
    for i in 0..12 {
        std::fs::write(
            workspace.join(format!("scratch-{i}.txt")),
            "unrelated fixture\n".repeat(200),
        )
        .unwrap();
    }
    #[cfg(windows)]
    let commands = [
        json!(["cmd", "/D", "/C", "type bad.jsonl"]),
        json!(["cmd", "/D", "/C", "type good.jsonl"]),
    ];
    #[cfg(not(windows))]
    let commands = [
        json!(["sh", "-c", "cat bad.jsonl"]),
        json!(["sh", "-c", "cat good.jsonl"]),
    ];
    let grants = temp.path().join("grants.json");
    let entries=commands.iter().enumerate().map(|(i,argv)| json!({"id":format!("phase-{i}"),"risk":"ProcessExecution","target":{"exec_argv_prefix":argv},"constraint":{"max_runs":3},"expires_at_ms":u64::MAX})).collect::<Vec<_>>();
    std::fs::write(&grants, serde_json::to_vec(&entries).unwrap()).unwrap();
    let checks = |mode: &str| json!([{"id":"consumer-write","requirement":"normal write/readback on final materialized state","source_paths":["schema.txt","consumer.txt"],"runtime_mode":mode}]);
    let mut actions = vec![
        ("fs_read".into(), json!({"path":"schema.txt"})),
        ("fs_read".into(), json!({"path":"consumer.txt"})),
        (
            "task_manage".into(),
            json!({"base_anchor_revision":0,"validation_checks":checks("initial delivery")}),
        ),
        (
            "process_run".into(),
            json!({"argv":commands[0],"validation_check_id":"consumer-write","validation_scope":{"phase":"delivery","target":"imported-artifact"}}),
        ),
        (
            "process_session".into(),
            json!({"action":"start","argv":commands[1],"validation_check_id":"consumer-write","validation_scope":{"phase":"reference","target":"source-baseline"}}),
        ),
        ("fixture_poll".into(), json!({})),
        (
            "task_manage".into(),
            json!({"base_anchor_revision":1,"validation_checks":checks("delivery after reload")}),
        ),
    ];
    for i in 0..12 {
        actions.push(("fs_read".into(), json!({"path":format!("scratch-{i}.txt")})));
    }
    let (endpoint, requests, server) = check_map_fixture_server(actions, true);
    let events = temp.path().join("seed.jsonl");
    let run = scope_native_command(&workspace, &state, &grants, &events, &endpoint)
        .arg("--task-goal=verify final materialized consumer, separate reference baseline")
        .arg("--task-require-tool=process.run")
        .arg("--task-require-tool=process.session")
        .arg("--task-require-tool=task.manage")
        .arg("--task-require-tool=fs.read")
        .arg("--max-rounds=30")
        .arg("--prompt=bounded local validation lifecycle fixture")
        .output()
        .unwrap();
    let result = server.join();
    if !run.status.success() {
        let diagnostics: Vec<_> = read_fixture_events(&events)
            .into_iter()
            .filter(|r| {
                r["event"]["type"]
                    .as_str()
                    .is_some_and(|s| s.contains("tool_surface"))
            })
            .map(|r| r["event"].clone())
            .collect();
        eprintln!("local surface diagnostics: {diagnostics:?}");
    }
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    result.unwrap();
    let requests = requests.lock().unwrap();
    for request in requests.iter() {
        assert_native_report_guidance(request);
    }
    let text = public_request_text(requests.last().unwrap());
    assert!(
        text.contains("prior_unresolved")
            && text.contains("FINAL_WRITE_WITNESS expected=201 observed=500")
    );
    assert!(
        text.contains("NEXT DELIVERY CHECK")
            && text.contains("\"requirement_success\":\"unknown\"")
    );
    drop(requests);
    let rows = read_fixture_events(&events);
    let polls = rows
        .iter()
        .filter(|r| {
            r["event"]["output"]["tool_name"] == "process.session"
                && r["event"]["output"]["metadata"]["action"] == "poll"
        })
        .collect::<Vec<_>>();
    assert_eq!(polls.len(), 1);
    assert_eq!(
        polls[0]["event"]["facts"]["facts"]["validation_scope"]["phase"],
        "reference"
    );
    let end = rows.iter().rfind(|r| r["kind"] == "session_end").unwrap();
    assert_eq!(end["task_completed"], false);
    let actions = vec![
        ("fs_read".into(), json!({"path":"schema.txt"})),
        ("fs_read".into(), json!({"path":"consumer.txt"})),
        (
            "process_run".into(),
            json!({"argv":commands[1],"validation_check_id":"consumer-write","validation_scope":{"phase":"delivery","target":"imported-artifact","recheck_of":"check-step-3"}}),
        ),
    ];
    let (endpoint, requests, server) = check_map_fixture_server(actions, false);
    let resumed_events = temp.path().join("resumed.jsonl");
    let run = scope_native_command(&workspace, &state, &grants, &resumed_events, &endpoint)
        .arg("--resume")
        .arg("--max-rounds=6")
        .arg("--prompt=explicitly recheck the original observed delivery failure")
        .output()
        .unwrap();
    let result = server.join();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    result.unwrap();
    let requests = requests.lock().unwrap();
    assert!(public_request_text(&requests[0]).contains("prior_unresolved"));
    let text = public_request_text(requests.last().unwrap());
    assert!(
        text.contains("prior_unresolved") && text.contains("consumer_gap=runtime_restored"),
        "legacy positive counters do not establish a post-cleanup consumer: {text}"
    );
    let resumed = read_fixture_events(&resumed_events);
    let completed = resumed
        .iter()
        .rfind(|r| r["kind"] == "session_end")
        .unwrap();
    assert_eq!(completed["task_id"], end["task_id"]);
    assert_eq!(completed["task_completed"], false);
    let checkpoint = agent_runtime::decode_checkpoint_bytes(
        &std::fs::read(
            state
                .join("checkpoints")
                .join(completed["checkpoint_artifact"].as_str().unwrap()),
        )
        .unwrap(),
    )
    .unwrap();
    let check = checkpoint.tasks.tasks[0]
        .resume
        .validation_check_observations
        .iter()
        .find(|check| check.id == "consumer-write")
        .unwrap();
    assert!(
        check.unresolved.is_some(),
        "positive counters cannot retire the restored original failure"
    );
    assert!(
        check
            .observation
            .reported
            .as_ref()
            .unwrap()
            .delivery
            .is_none(),
        "this recheck supplies no post-cleanup consumer evidence"
    );
}

#[test]
fn headless_native_preserves_reported_failure_and_original_witness_across_rewording_and_restore() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let state = temp.path().join("state");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("schema.txt"), "SOURCE_BASIS_SCHEMA\n").unwrap();
    std::fs::write(workspace.join("consumer.txt"), "SOURCE_BASIS_CONSUMER\n").unwrap();
    std::fs::write(workspace.join("report.jsonl"), concat!(
        "RAW_REQUIRED_WITNESS expected=201 observed=500\n",
        "{\"schema\":\"agent.validation.v1\",\"passed\":1,\"failed\":1,\"unknown\":0,\"positive_passed\":0,\"negative_passed\":1}\n"
    )).unwrap();
    for i in 0..12 {
        std::fs::write(
            workspace.join(format!("scratch-{i}.txt")),
            "unrelated fixture bytes\n".repeat(200),
        )
        .unwrap();
    }
    #[cfg(windows)]
    let argv = json!(["cmd", "/D", "/C", "type report.jsonl"]);
    #[cfg(not(windows))]
    let argv = json!(["sh", "-c", "cat report.jsonl"]);
    let grants = temp.path().join("grants.json");
    std::fs::write(&grants, serde_json::to_vec(&json!([{
        "id":"report-witness-native","risk":"ProcessExecution","target":{"exec_argv_prefix":argv},
        "constraint":{"max_runs":2},"expires_at_ms":u64::MAX
    }])).unwrap()).unwrap();
    let check = |mode: &str| {
        json!([{"id":"consumer-write","requirement":"successful normal behavior and rejected invalid input",
        "source_paths":["schema.txt","consumer.txt"],"runtime_mode":mode}])
    };
    let mut actions = vec![
        ("fs_read".into(), json!({"path":"schema.txt"})),
        ("fs_read".into(), json!({"path":"consumer.txt"})),
        (
            "task_manage".into(),
            json!({"base_anchor_revision":0,"validation_checks":check("original")}),
        ),
        (
            "process_run".into(),
            json!({"argv":argv,"validation_check_id":"consumer-write"}),
        ),
        (
            "task_manage".into(),
            json!({"base_anchor_revision":1,"validation_checks":check("reworded before session")}),
        ),
        (
            "process_session".into(),
            json!({"action":"start","argv":argv,"validation_check_id":"consumer-write"}),
        ),
        (
            "task_manage".into(),
            json!({"base_anchor_revision":2,"validation_checks":check("reworded while child ran")}),
        ),
        ("fixture_poll_after_rewording".into(), json!({})),
    ];
    for i in 0..12 {
        actions.push(("fs_read".into(), json!({"path":format!("scratch-{i}.txt")})));
    }
    let expected_requests = actions.len() + 1;
    let (endpoint, requests, server) = check_map_fixture_server(actions, true);
    let events = temp.path().join("seed.jsonl");
    let seed = scope_native_command(&workspace, &state, &grants, &events, &endpoint)
        .arg("--task-goal=structured negative observation and raw witness regression")
        .arg("--task-require-tool=process.run")
        .arg("--task-require-tool=process.session")
        .arg("--task-require-tool=task.manage")
        .arg("--task-require-tool=fs.read")
        .arg("--max-rounds=30")
        .arg("--prompt=execute only the bounded local fixture")
        .output()
        .unwrap();
    let server_result = server.join();
    assert!(
        seed.status.success(),
        "{}",
        String::from_utf8_lossy(&seed.stderr)
    );
    server_result.unwrap();
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), expected_requests);
    for request in requests.iter() {
        assert_native_report_guidance(request);
    }
    let last = public_request_text(requests.last().unwrap());
    assert!(last.contains("prior_unresolved") && last.contains("ORIGINAL VALIDATION OUTPUT"));
    assert!(last.contains("RAW_REQUIRED_WITNESS expected=201 observed=500"));
    assert!(last.contains("\"failed\":1") && last.contains("\"positive_passed\":0"));
    assert!(last.contains("\"success\":true") && last.contains("\"prior_scope\":true"));
    assert!(last.contains("\"requirement_success\":\"unknown\""));
    drop(requests);
    let rows = read_fixture_events(&events);
    let observed_reports = rows
        .iter()
        .filter(|row| row["event"]["type"] == "tool_finished")
        .filter(|row| {
            row["event"]["output"]["metadata"]["_execution_facts"]["reported_validation"]["failed"]
                == 1
        })
        .collect::<Vec<_>>();
    assert!(
        observed_reports
            .iter()
            .any(|row| row["event"]["output"]["tool_name"] == "process.run")
    );
    assert!(
        observed_reports
            .iter()
            .any(|row| row["event"]["output"]["tool_name"] == "process.session")
    );
    let end = rows
        .iter()
        .rfind(|row| row["kind"] == "session_end")
        .unwrap();
    assert_eq!(end["task_completed"], false);
    let (endpoint, requests, server) = check_map_fixture_server(
        vec![("fs_read".into(), json!({"path":"schema.txt"}))],
        false,
    );
    let resumed_events = temp.path().join("resumed.jsonl");
    let resumed = scope_native_command(&workspace, &state, &grants, &resumed_events, &endpoint)
        .arg("--resume")
        .arg("--max-rounds=3")
        .arg("--prompt=continue with the original pending check evidence")
        .output()
        .unwrap();
    let server_result = server.join();
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    server_result.unwrap();
    for request in requests.lock().unwrap().iter() {
        assert_native_report_guidance(request);
        let text = public_request_text(request);
        assert!(
            text.contains("prior_unresolved")
                && text.contains("RAW_REQUIRED_WITNESS expected=201 observed=500"),
            "local fixture original witness projection: {}",
            text.lines()
                .filter(|line| line.starts_with('{') && line.contains("fragments"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
    let resumed_rows = read_fixture_events(&resumed_events);
    let resumed_end = resumed_rows
        .iter()
        .rfind(|row| row["kind"] == "session_end")
        .unwrap();
    assert_eq!(resumed_end["task_id"], end["task_id"]);
    let restored = resumed_rows
        .iter()
        .find(|row| row["event"]["type"] == "runtime_restored")
        .unwrap();
    assert_ne!(
        restored["run_id"],
        rows.iter()
            .find(|row| row["event"]["type"] == "focus_changed")
            .unwrap()["run_id"]
    );
}

#[test]
fn headless_native_projects_real_process_windows_into_wire_and_private_requests() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let state = temp.path().join("state");
    let logs = temp.path().join("private-requests");
    let events = temp.path().join("events.jsonl");
    std::fs::create_dir(&workspace).unwrap();
    #[cfg(windows)]
    let argv = [
        json!(["cmd", "/D", "/C", "echo native-headless-pass & exit /B 0"]),
        json!(["cmd", "/D", "/C", "echo native-headless-fail & exit /B 7"]),
    ];
    #[cfg(not(windows))]
    let argv = [
        json!(["sh", "-c", "printf native-headless-pass; exit 0"]),
        json!(["sh", "-c", "printf native-headless-fail; exit 7"]),
    ];
    let grants = argv.iter().enumerate().map(|(i, args)| json!({
        "id":format!("native-fixture-{i}"),"risk":"ProcessExecution",
        "target":{"exec_argv_prefix":args},"constraint":{"max_runs":1},"expires_at_ms":u64::MAX,
    })).collect::<Vec<_>>();
    let grant_path = temp.path().join("grants.json");
    std::fs::write(&grant_path, serde_json::to_vec(&grants).unwrap()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = requests.clone();
    let server = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        for (round, arguments) in argv
            .iter()
            .map(Some)
            .chain(std::iter::once(None))
            .enumerate()
        {
            let (mut stream, _) = loop {
                match listener.accept() {
                    Ok(pair) => break pair,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "Native fixture request {round} missing"
                        );
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("local accept failed: {error}"),
                }
            };
            // Windows accepted sockets inherit the listener's nonblocking
            // mode. Blocking bounded reads must select their mode explicitly.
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
            let length: usize = String::from_utf8(header)
                .unwrap()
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
            captured
                .lock()
                .unwrap()
                .push(serde_json::from_slice(&body).unwrap());
            let event = if let Some(arguments) = arguments {
                json!({"type":"response.output_item.done","output_index":0,"item":{"type":"function_call","call_id":format!("native-{round}"),"name":"process.run","arguments":json!({"argv":arguments}).to_string()}})
            } else {
                json!({"type":"response.output_text.delta","output_index":0,"delta":"fixture finished; operator review remains"})
            };
            let terminal = json!({"type":"response.completed","response":{"id":format!("local-{round}"),"usage":{"input_tokens":50,"output_tokens":10}}});
            let payload = format!("data: {event}\n\ndata: {terminal}\n\n");
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",payload.len()).unwrap();
        }
    });
    let output = Command::new(env!("CARGO_BIN_EXE_agent-tui"))
        .arg(&workspace)
        .arg("--task-goal=native invocation facts regression")
        .arg("--task-require-tool=process.run")
        .arg("--prompt=execute the two bounded native fixture commands")
        .arg(format!("--grant-file={}", grant_path.display()))
        .arg(format!("--jsonl-out={}", events.display()))
        .arg(format!("--state-dir={}", state.display()))
        .arg("--timeout-secs=25")
        .env_remove("AGENT_DEMO")
        .env_remove("OPENAI_CUMULATIVE_BUDGET_FEEDBACK")
        .env_remove("AGENT_MODEL_CACHE_PROFILE")
        .env("OPENAI_API_KEY", "local-test-only")
        .env("OPENAI_BASE_URL", endpoint)
        .env("OPENAI_MODEL", "local-native-facts-fixture")
        .env("OPENAI_API_PROTOCOL", "responses")
        .env("OPENAI_MAX_OUTPUT_TOKENS", "128")
        .env("OPENAI_CONTEXT_WINDOW", "65536")
        .env("OPENAI_RETRY_REQUIRE_USAGE", "1")
        .env("OPENAI_BUFFER_STREAM_FOR_RETRY", "1")
        .env("AGENT_DEBUG_MODEL_REQUEST_DIR", &logs)
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("no_proxy", "127.0.0.1,localhost")
        .env("MAINTENANCE_MAX_CALLS_PER_MAINTAIN", "0")
        .env("MAINTENANCE_MAX_TOKENS_PER_MAINTAIN", "0")
        .env_remove("OPENAI_RESPONSES_REASONING_EFFORT")
        .env_remove("OPENAI_CHAT_THINKING")
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows = std::fs::read_to_string(events)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    let finished = rows
        .iter()
        .filter(|row| row["event"]["type"] == "tool_finished")
        .collect::<Vec<_>>();
    assert_eq!(finished.len(), 2);
    assert_eq!(finished[0]["event"]["output"]["ok"], true);
    assert_eq!(finished[1]["event"]["output"]["ok"], false);
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    for (i, row) in finished.iter().enumerate() {
        let facts: agent_contracts::ExecutionFactsEnvelope =
            serde_json::from_value(row["event"]["facts"].clone()).unwrap();
        facts.validate().unwrap();
        let (start, end) = facts
            .facts
            .observation_window_ms()
            .expect("Native lost invocation window");
        let launcher = facts
            .facts
            .launch_context()
            .expect("Native lost host launch context");
        #[cfg(target_os = "linux")]
        {
            assert_eq!(
                launcher.platform,
                agent_contracts::ExecutionLaunchPlatform::Linux
            );
            assert!(launcher.effective_uid.is_some());
        }
        #[cfg(windows)]
        {
            assert_eq!(
                launcher.platform,
                agent_contracts::ExecutionLaunchPlatform::Windows
            );
            assert_eq!(launcher.effective_uid, None);
        }
        let wire = serde_json::to_string(&requests[i + 1]).unwrap();
        assert!(
            wire.contains("VALIDATION OBSERVATIONS")
                && wire.contains(&start.to_string())
                && wire.contains(&end.to_string())
        );
        assert!(wire.contains("opaque_invocation") && wire.contains("exact_host_pass=false"));
        assert!(wire.contains("launch_context") && wire.contains("deployment_user"));
    }
    let end = rows
        .iter()
        .rfind(|row| row["kind"] == "session_end")
        .unwrap();
    assert_eq!(end["task_completed"], false);
    assert_eq!(end["checkpoint_saved"], true);
    let checkpoint = agent_runtime::decode_checkpoint_bytes(
        &std::fs::read(
            state
                .join("checkpoints")
                .join(end["checkpoint_artifact"].as_str().unwrap()),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        checkpoint.tasks.tasks[0]
            .resume
            .validation_observations
            .len(),
        2
    );
    assert!(checkpoint.tasks.tasks[0].resume.verifications.is_empty());
    let mut request_logs = std::fs::read_dir(logs)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    request_logs.sort();
    assert_eq!(request_logs.len(), 3);
    for (i, path) in request_logs.iter().enumerate() {
        let logical: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(logical["schema"], "model_request_debug.v1");
        let request = serde_json::to_string(&logical["request"]).unwrap();
        assert_eq!(request.contains("VALIDATION OBSERVATIONS"), i > 0);
    }
}

#[test]
fn headless_native_restores_saturated_task_and_keeps_latest_scope_with_repair() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let state = temp.path().join("state");
    std::fs::create_dir(&workspace).unwrap();
    let mut commands = Vec::new();
    for index in 0..6 {
        #[cfg(windows)]
        let argv = json!([
            "cmd",
            "/D",
            "/C",
            format!("echo scope-seed-{index} & exit /B 7")
        ]);
        #[cfg(not(windows))]
        let argv = json!(["sh", "-c", format!("printf scope-seed-{index}; exit 7")]);
        commands.push(argv);
    }
    #[cfg(windows)]
    let resumed = json!(["cmd", "/D", "/C", "echo scope-resumed & exit /B 0"]);
    #[cfg(not(windows))]
    let resumed = json!(["sh", "-c", "printf scope-resumed; exit 0"]);
    let grants = commands.iter().chain(std::iter::once(&resumed)).enumerate().map(|(i,argv)|json!({
        "id":format!("restored-scope-{i}"),"risk":"ProcessExecution", "target":{"exec_argv_prefix":argv},
        "constraint":{"max_runs":1},"expires_at_ms":u64::MAX,
    })).collect::<Vec<_>>();
    let grant_path = temp.path().join("grants.json");
    std::fs::write(&grant_path, serde_json::to_vec(&grants).unwrap()).unwrap();
    let (endpoint, seed_requests, seed_server) = scope_fixture_server(commands);
    let seed_events = temp.path().join("seed-events.jsonl");
    let seed = scope_native_command(&workspace, &state, &grant_path, &seed_events, &endpoint)
        .arg("--task-goal=preserve a long diagnostic task across public restore")
        .arg("--task-require-tool=process.run")
        .arg("--prompt=record the failed fixture commands before continuing")
        .output()
        .unwrap();
    seed_server.join().unwrap();
    assert!(
        seed.status.success(),
        "{}",
        String::from_utf8_lossy(&seed.stderr)
    );
    assert_eq!(seed_requests.lock().unwrap().len(), 7);
    let rows = std::fs::read_to_string(&seed_events)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    let seed_end = rows
        .iter()
        .rfind(|row| row["kind"] == "session_end")
        .unwrap();
    assert_eq!(seed_end["checkpoint_saved"], true);
    assert_eq!(seed_end["task_completed"], false);
    let checkpoint = agent_runtime::decode_checkpoint_bytes(
        &std::fs::read(
            state
                .join("checkpoints")
                .join(seed_end["checkpoint_artifact"].as_str().unwrap()),
        )
        .unwrap(),
    )
    .unwrap();
    assert!(!checkpoint.tasks.tasks[0].resume.failed_commands.is_empty());
    assert_eq!(
        checkpoint.tasks.tasks[0]
            .resume
            .validation_observations
            .len(),
        4
    );

    let (endpoint, requests, server) = scope_fixture_server(vec![resumed]);
    let events = temp.path().join("resume-events.jsonl");
    let output = scope_native_command(&workspace, &state, &grant_path, &events, &endpoint)
        .arg("--resume")
        .arg("--max-rounds=2")
        .arg("--prompt=continue the same diagnostic task and preserve unresolved failures")
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows = std::fs::read_to_string(&events)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    let restored = rows
        .iter()
        .find(|row| row["event"]["type"] == "runtime_restored")
        .unwrap();
    let end = rows
        .iter()
        .rfind(|row| row["kind"] == "session_end")
        .unwrap();
    assert_eq!(end["task_id"], seed_end["task_id"]);
    assert_ne!(
        restored["event"]["current_run_id"],
        restored["event"]["restored_run_id"]
    );
    assert_eq!(end["task_completed"], false);
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    for request in requests.iter() {
        let wire = serde_json::to_string(request).unwrap();
        assert!(wire.contains("VALIDATION OBSERVATIONS"));
        assert!(wire.contains("launch_context") && wire.contains("deployment_user"));
        assert!(wire.contains("continuous_coverage") && wire.contains("unknown"));
        assert!(
            wire.contains("execution_recovery_advice"),
            "restore must preserve actionable failure routes"
        );
    }
    assert!(
        serde_json::to_string(&requests[1])
            .unwrap()
            .contains("scope-local-0")
    );
}

fn scope_native_command(
    workspace: &std::path::Path,
    state: &std::path::Path,
    grants: &std::path::Path,
    events: &std::path::Path,
    endpoint: &str,
) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_agent-tui"));
    command
        .arg(workspace)
        .arg(format!("--state-dir={}", state.display()))
        .arg(format!("--grant-file={}", grants.display()))
        .arg(format!("--jsonl-out={}", events.display()))
        .arg("--timeout-secs=45")
        .env_remove("AGENT_DEMO")
        .env("OPENAI_API_KEY", "local-only")
        .env("OPENAI_BASE_URL", endpoint)
        .env("OPENAI_MODEL", "local-restored-scope")
        .env("OPENAI_API_PROTOCOL", "responses")
        .env("OPENAI_MAX_OUTPUT_TOKENS", "128")
        .env("OPENAI_CONTEXT_WINDOW", "65536")
        .env("OPENAI_BUFFER_STREAM_FOR_RETRY", "1")
        .env("OPENAI_RETRY_REQUIRE_USAGE", "1")
        .env("MAINTENANCE_MAX_CALLS_PER_MAINTAIN", "0")
        .env("MAINTENANCE_MAX_TOKENS_PER_MAINTAIN", "0")
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("no_proxy", "127.0.0.1,localhost")
        .env_remove("OPENAI_RESPONSES_REASONING_EFFORT")
        .env_remove("OPENAI_CHAT_THINKING");
    command
}

/// Full Native/Core/broker path with a long turn, real schema refusal,
/// declared related sources, native child failure, and public cold restore.
/// All HTTP requests terminate at the local fixture; no supplier is contacted.
#[test]
fn headless_native_restores_check_map_related_sources_and_persistent_bound_repair() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let state = temp.path().join("state");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("schema.txt"), "PAIR_SCHEMA_BODY_v1\n").unwrap();
    std::fs::write(workspace.join("consumer.txt"), "PAIR_CONSUMER_BODY_v1\n").unwrap();
    for i in 0..12 {
        std::fs::write(
            workspace.join(format!("scratch-{i}.txt")),
            format!("unrelated source {i}\n").repeat(200),
        )
        .unwrap();
    }
    #[cfg(windows)]
    let argv = json!(["cmd", "/D", "/C", "echo local-check-failure & exit /B 7"]);
    #[cfg(not(windows))]
    let argv = json!(["sh", "-c", "printf local-check-failure; exit 7"]);
    let grants = temp.path().join("grants.json");
    std::fs::write(
        &grants,
        serde_json::to_vec(&json!([{
            "id":"check-map-native","risk":"ProcessExecution","target":{"exec_argv_prefix":argv},
            "constraint":{"max_runs":1},"expires_at_ms":u64::MAX
        }]))
        .unwrap(),
    )
    .unwrap();
    let mut checks = (0..5)
        .map(|i| {
            json!({
                "id":format!("earlier-scope-{i}"),
                "requirement":"r".repeat(200),
                "source_paths":["schema.txt","consumer.txt"],
                "runtime_mode":"m".repeat(200),
            })
        })
        .collect::<Vec<_>>();
    checks.push(json!({
        "id":"write-flow",
        "requirement":"write and read back after independent startup",
        "source_paths":["schema.txt","consumer.txt"],
        "runtime_mode":"clean starting environment",
    }));
    let mut actions = vec![
        (
            "task_manage".into(),
            json!({"base_anchor_revision":0,"plan_progress":["x".repeat(201)]}),
        ),
        ("fs_read".into(), json!({"path":"schema.txt"})),
        ("fs_read".into(), json!({"path":"consumer.txt"})),
        (
            "task_manage".into(),
            json!({"base_anchor_revision":0,"plan_progress":["related sources observed"],
            "validation_checks":checks}),
        ),
    ];
    for i in 0..12 {
        actions.push(("fs_read".into(), json!({"path":format!("scratch-{i}.txt")})));
    }
    actions.push((
        "task_manage".into(),
        json!({"base_anchor_revision":1,"next_action":"y".repeat(201)}),
    ));
    actions.push((
        "process_session".into(),
        json!({"action":"start","argv":argv,
        "inherit_env":false,"validation_check_id":"write-flow"}),
    ));
    actions.push(("fixture_poll".into(), json!({})));
    actions.push(("fs_read".into(), json!({"path":"scratch-0.txt"})));
    let (endpoint, requests, server) = check_map_fixture_server(actions, true);
    let events = temp.path().join("seed-events.jsonl");
    let logs = temp.path().join("seed-private-requests");
    let seed = scope_native_command(&workspace, &state, &grants, &events, &endpoint)
        .arg("--task-goal=bounded check map and related source preservation")
        .arg("--task-require-tool=process.session")
        .arg("--task-require-tool=task.manage")
        .arg("--task-require-tool=fs.read")
        .arg("--max-rounds=30")
        .arg("--prompt=perform the local bounded fixture checks and report observed results")
        .env("AGENT_DEBUG_MODEL_REQUEST_DIR", &logs)
        .output()
        .unwrap();
    let server_result = server.join();
    assert!(
        seed.status.success(),
        "{}",
        String::from_utf8_lossy(&seed.stderr)
    );
    server_result.unwrap();
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 21);
    let last = public_request_text(requests.last().unwrap());
    assert!(last.contains("VALIDATION CHECK MAP") && last.contains("write-flow"));
    for i in 0..5 {
        assert!(last.contains(&format!("\"id\":\"earlier-scope-{i}\"")));
    }
    assert!(last.contains("\"state\":\"process_failed\""));
    assert!(last.contains("check_rows_omitted=0"));
    assert!(last.contains("\"external_state_current\":\"unknown\""));
    assert!(last.contains("PAIR_SCHEMA_BODY_v1") && last.contains("PAIR_CONSUMER_BODY_v1"));
    assert!(last.contains("ARGUMENT BOUND REPAIR") && last.contains("/next_action"));
    assert!(last.contains("\"max_length\":200"));
    assert!(
        last.contains("\"api_ok\":true")
            && last.contains("\"success\":false")
            && last.contains("\"exit_code\":7")
    );
    assert!(
        last.contains("\"environment_inherited\":false")
            && last.contains("\"requirement_success\":\"unknown\"")
    );
    drop(requests);
    let rows = read_fixture_events(&events);
    let end = rows
        .iter()
        .rfind(|row| row["kind"] == "session_end")
        .unwrap();
    assert_eq!(end["task_completed"], false);
    let checkpoint = agent_runtime::decode_checkpoint_bytes(
        &std::fs::read(
            state
                .join("checkpoints")
                .join(end["checkpoint_artifact"].as_str().unwrap()),
        )
        .unwrap(),
    )
    .unwrap();
    let task = &checkpoint.tasks.tasks[0];
    assert_eq!(task.anchor.validation_checks.len(), 6);
    assert!(task.anchor.acceptance_coverage.is_empty());
    assert_eq!(task.resume.argument_repairs.len(), 1);
    assert_eq!(
        task.resume.argument_repairs[0].repair.pointer,
        "/next_action"
    );
    assert_eq!(task.resume.validation_check_observations.len(), 1);
    let actual = &task.resume.validation_check_observations[0].observation;
    assert_eq!(actual.source_versions.len(), 2);
    assert_eq!(actual.process.as_ref().unwrap().success, Some(false));
    // The original observation remains immutable when current bytes change.
    std::fs::write(workspace.join("schema.txt"), "PAIR_SCHEMA_BODY_v2\n").unwrap();
    let (endpoint, resumed_requests, server) = check_map_fixture_server(
        vec![("fs_read".into(), json!({"path":"schema.txt"}))],
        false,
    );
    let resumed_events = temp.path().join("resumed-events.jsonl");
    let resumed = scope_native_command(&workspace, &state, &grants, &resumed_events, &endpoint)
        .arg("--resume").arg("--max-rounds=3")
        .arg("--prompt=continue the same check map, observe schema.txt and retain the pending argument correction")
        .output().unwrap();
    let server_result = server.join();
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    server_result.unwrap();
    let rows = read_fixture_events(&resumed_events);
    let restored = rows
        .iter()
        .find(|row| row["event"]["type"] == "runtime_restored")
        .unwrap();
    let resumed_end = rows
        .iter()
        .rfind(|row| row["kind"] == "session_end")
        .unwrap();
    assert_eq!(resumed_end["task_id"], end["task_id"]);
    assert_ne!(
        restored["event"]["current_run_id"],
        restored["event"]["restored_run_id"]
    );
    assert_eq!(resumed_end["task_completed"], false);
    let requests = resumed_requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let first = public_request_text(&requests[0]);
    let second = public_request_text(&requests[1]);
    assert!(first.contains("ARGUMENT BOUND REPAIR") && first.contains("VALIDATION CHECK MAP"));
    assert!(first.contains("check_rows_omitted=0") && second.contains("check_rows_omitted=0"));
    for i in 0..5 {
        assert!(second.contains(&format!("\"id\":\"earlier-scope-{i}\"")));
    }
    assert!(second.contains("\"source_basis_current\":false"));
    assert!(second.contains("PAIR_SCHEMA_BODY_v2") && second.contains("PAIR_CONSUMER_BODY_v1"));
    assert!(second.contains("/next_action") && second.contains("\"success\":false"));
}

fn read_fixture_events(path: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn headless_native_isolated_allocator_pass_requires_post_cleanup_consumer_and_measured_coverage() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let state = temp.path().join("state");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("next.txt"), "1\n").unwrap();
    std::fs::write(workspace.join("keys.txt"), "1\n").unwrap();
    for i in 0..12 {
        std::fs::write(
            workspace.join(format!("scratch-{i}.txt")),
            "unrelated fixture\n".repeat(200),
        )
        .unwrap();
    }
    let isolated=json!({"schema":"agent.validation.v1","passed":1,"failed":0,"unknown":0,"positive_passed":1,"negative_passed":0,
        "delivery":{"after_call_id":"check-step-1","isolated":true,"after_cleanup":true,"coverage":["write_readback"]}}).to_string();
    std::fs::write(workspace.join("isolated.jsonl"), isolated + "\n").unwrap();
    #[cfg(windows)]
    let commands = {
        std::fs::write(workspace.join("consumer.ps1"),r#"param([string]$After,[string]$Mode)
$ErrorActionPreference='Stop'
$next=[long](Get-Content -Raw next.txt); $max=[long]((Get-Content keys.txt | Measure-Object -Maximum).Maximum)
if($next -le $max) { Write-Output 'ALLOCATOR_COLLISION'; Write-Output '{"schema":"agent.validation.v1","passed":0,"failed":1,"unknown":0,"positive_passed":0,"negative_passed":0}'; exit 7 }
Add-Content keys.txt $next; Set-Content next.txt ($next+1); Set-Content result.txt $next
if([long](Get-Content -Raw result.txt) -ne $next -or [long](Get-Content -Raw next.txt) -ne ($next+1)) {exit 8}
$samples=@(); for($i=0;$i -lt 20;$i++){ $clock=[Diagnostics.Stopwatch]::StartNew(); if([long](Get-Content -Raw result.txt) -ne $next){exit 9}; $samples+=([long]($clock.Elapsed.TotalMilliseconds*1000)) }
$p95=($samples|Sort-Object)[18]; if($p95 -gt 5000000){exit 10}
$coverage=@('write_readback','content','freshness'); $delivery=@{after_call_id=$After;isolated=$false;after_cleanup=$true;coverage=$coverage}
if($Mode -eq 'full'){ $delivery.coverage+= 'latency';$delivery.latency=@{samples=20;p95_us=$p95;budget_us=5000000} }
Write-Output "MEASURED samples=20 p95_us=$p95"
@{schema='agent.validation.v1';passed=4;failed=0;unknown=0;positive_passed=4;negative_passed=0;delivery=$delivery}|ConvertTo-Json -Depth 5 -Compress
"#).unwrap();
        let ps = |code: &str| {
            json!([
                "powershell.exe",
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                code
            ])
        };
        vec![
            ps("Get-Content next.txt | Out-Null"),
            ps(
                "$old=Get-Content -Raw next.txt; try { Set-Content next.txt 1000000001; if([long](Get-Content -Raw next.txt) -ne 1000000001){exit 9} } finally {Set-Content next.txt $old}; Get-Content isolated.jsonl",
            ),
            json!([
                "powershell.exe",
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-File",
                "consumer.ps1",
                "check-step-1",
                "full"
            ]),
            ps("Set-Content next.txt 2"),
            json!([
                "powershell.exe",
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-File",
                "consumer.ps1",
                "check-step-4",
                "partial"
            ]),
            json!([
                "powershell.exe",
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-File",
                "consumer.ps1",
                "check-step-6",
                "full"
            ]),
        ]
    };
    #[cfg(not(windows))]
    let commands = {
        std::fs::write(workspace.join("consumer.sh"),r#"set -eu
after=$1; mode=$2; next=$(cat next.txt); max=$(sort -n keys.txt | tail -n 1)
if [ "$next" -le "$max" ]; then printf '%s\n' ALLOCATOR_COLLISION '{"schema":"agent.validation.v1","passed":0,"failed":1,"unknown":0,"positive_passed":0,"negative_passed":0}'; exit 7; fi
printf '%s\n' "$next" >> keys.txt; printf '%s\n' "$((next+1))" > next.txt; printf '%s\n' "$next" > result.txt
[ "$(cat result.txt)" = "$next" ]; [ "$(cat next.txt)" = "$((next+1))" ]
samples=''; i=0
while [ "$i" -lt 20 ]; do start=$(date +%s%N); [ "$(cat result.txt)" = "$next" ]; stop=$(date +%s%N); samples="$samples $(((stop-start)/1000))"; i=$((i+1)); done
p95=$(printf '%s\n' $samples | sort -n | sed -n '19p'); [ "$p95" -le 5000000 ]
coverage='"write_readback","content","freshness"'; latency=''
if [ "$mode" = full ]; then coverage="$coverage,\"latency\""; latency=",\"latency\":{\"samples\":20,\"p95_us\":$p95,\"budget_us\":5000000}"; fi
printf 'MEASURED samples=20 p95_us=%s\n' "$p95"
printf '%s\n' "{\"schema\":\"agent.validation.v1\",\"passed\":4,\"failed\":0,\"unknown\":0,\"positive_passed\":4,\"negative_passed\":0,\"delivery\":{\"after_call_id\":\"$after\",\"isolated\":false,\"after_cleanup\":true,\"coverage\":[$coverage]$latency}}"
"#).unwrap();
        vec![
            json!(["sh", "-c", "cat next.txt >/dev/null"]),
            json!([
                "sh",
                "-c",
                "old=$(cat next.txt); printf '1000000001\n' > next.txt; test \"$(cat next.txt)\" = 1000000001; printf '%s\n' \"$old\" > next.txt; cat isolated.jsonl"
            ]),
            json!(["sh", "consumer.sh", "check-step-1", "full"]),
            json!(["sh", "-c", "printf '2\n' > next.txt"]),
            json!(["sh", "consumer.sh", "check-step-4", "partial"]),
            json!(["sh", "consumer.sh", "check-step-6", "full"]),
        ]
    };
    let grants = temp.path().join("grants.json");
    std::fs::write(&grants,serde_json::to_vec(&commands.iter().enumerate().map(|(i,argv)|json!({
        "id":format!("delivery-{i}"),"risk":"ProcessExecution","target":{"exec_argv_prefix":argv},
        "constraint":{"max_runs":if i==0 {2} else {1}},"expires_at_ms":u64::MAX
    })).collect::<Vec<_>>()).unwrap()).unwrap();
    let scope = json!({"phase":"delivery","target":"delivered-file-allocator"});
    let process = |argv: &Value| {
        (
            "process_run".into(),
            json!({"argv":argv,"validation_check_id":"consumer","validation_scope":scope}),
        )
    };
    let mut actions = vec![
        (
            "task_manage".into(),
            json!({"base_anchor_revision":0,"validation_checks":[{"id":"consumer","requirement":"final allocator write/readback and measured latency","required_coverage":["write_readback","content","freshness","latency"]}]}),
        ),
        ("process_run".into(), json!({"argv":commands[0]})),
        process(&commands[1]),
        process(&commands[2]),
        ("process_run".into(), json!({"argv":commands[3]})),
        process(&commands[4]),
        ("process_run".into(), json!({"argv":commands[0]})),
        process(&commands[5]),
        ("fs_read".into(), json!({"path":"result.txt"})),
    ];
    for i in 0..12 {
        actions.push(("fs_read".into(), json!({"path":format!("scratch-{i}.txt")})));
    }
    let (endpoint, requests, server) = check_map_fixture_server(actions, true);
    let events = temp.path().join("events.jsonl");
    let run = scope_native_command(&workspace, &state, &grants, &events, &endpoint)
        .arg("--task-goal=local final consumer regression")
        .arg("--task-require-tool=task.manage")
        .arg("--task-require-tool=process.run")
        .arg("--task-require-tool=fs.read")
        .arg("--max-rounds=28")
        .arg("--prompt=execute the bounded native fixture")
        .output()
        .unwrap();
    let server_result = server.join();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    server_result.unwrap();
    let requests = requests.lock().unwrap();
    assert!(public_request_text(&requests[3]).contains("consumer_gap=isolated_only"));
    assert!(public_request_text(&requests[4]).contains("ALLOCATOR_COLLISION"));
    let partial = public_request_text(&requests[6]);
    assert!(
        partial.contains("consumer_gap=coverage_unobserved")
            && partial.contains("missing=[\"latency\"]"),
        "{partial}"
    );
    assert!(public_request_text(requests.last().unwrap()).contains("reported_pass_only"));
    assert_eq!(
        std::fs::read_to_string(workspace.join("result.txt"))
            .unwrap()
            .trim(),
        "3"
    );
    drop(requests);
    let rows = read_fixture_events(&events);
    let end = rows
        .iter()
        .rfind(|row| row["kind"] == "session_end")
        .unwrap();
    assert_eq!(end["task_completed"], false);
    let checkpoint = agent_runtime::decode_checkpoint_bytes(
        &std::fs::read(
            state
                .join("checkpoints")
                .join(end["checkpoint_artifact"].as_str().unwrap()),
        )
        .unwrap(),
    )
    .unwrap();
    let task = &checkpoint.tasks.tasks[0];
    let row = &task.resume.validation_check_observations[0];
    assert!(row.unresolved.is_none());
    let prior = row.basis.as_ref().unwrap().consumer_after.as_ref().unwrap();
    assert_eq!(prior.call_id, "check-step-6");
    assert_eq!(prior.invocation.identity.task_id, Some(task.id));
    assert_eq!(
        row.observation
            .reported
            .as_ref()
            .unwrap()
            .delivery
            .as_ref()
            .unwrap()
            .latency
            .as_ref()
            .unwrap()
            .samples,
        20
    );
    let (endpoint, requests, server) = check_map_fixture_server(
        vec![("fs_read".into(), json!({"path":"result.txt"}))],
        false,
    );
    let resumed = scope_native_command(
        &workspace,
        &state,
        &grants,
        &temp.path().join("resumed.jsonl"),
        &endpoint,
    )
    .arg("--resume")
    .arg("--max-rounds=3")
    .arg("--prompt=observe restored evidence only")
    .output()
    .unwrap();
    let server_result = server.join();
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    server_result.unwrap();
    assert!(public_request_text(&requests.lock().unwrap()[0]).contains("state_changed"));
}

#[test]
fn headless_native_invalidates_old_delivery_session_then_validates_final_consumer_and_restore() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let state = temp.path().join("state");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("stage.txt"), "pre\n").unwrap();
    std::fs::write(workspace.join("positive.jsonl"),"{\"schema\":\"agent.validation.v1\",\"passed\":2,\"failed\":0,\"unknown\":0,\"positive_passed\":1,\"negative_passed\":1}\n").unwrap();
    std::fs::write(workspace.join("delivered.jsonl"),json!({"schema":"agent.validation.v1","passed":2,"failed":0,"unknown":0,
        "positive_passed":1,"negative_passed":1,"delivery":{"after_call_id":"check-step-4","isolated":false,
        "after_cleanup":true,"coverage":["write_readback"]}}).to_string()+"\n").unwrap();
    for i in 0..12 {
        std::fs::write(
            workspace.join(format!("scratch-{i}.txt")),
            "unrelated source\n".repeat(200),
        )
        .unwrap();
    }
    #[cfg(windows)]
    let commands = [
        json!([
            "powershell.exe",
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "if ((Get-Content -Raw stage.txt).Trim() -ne 'pre') { exit 7 }; Get-Content positive.jsonl"
        ]),
        json!(["cmd", "/D", "/C", "type positive.jsonl"]),
        json!([
            "powershell.exe",
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Set-Content -Path stage.txt -Value 'final'"
        ]),
        json!([
            "powershell.exe",
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "if ((Get-Content -Raw stage.txt).Trim() -ne 'final') { exit 7 }; Set-Content -Path result.txt -Value 'delivery-write'; if ((Get-Content -Raw result.txt).Trim() -ne 'delivery-write') { exit 8 }; Get-Content delivered.jsonl"
        ]),
    ];
    #[cfg(not(windows))]
    let commands = [
        json!(["sh", "-c", "grep -qx pre stage.txt && cat positive.jsonl"]),
        json!(["sh", "-c", "cat positive.jsonl"]),
        json!(["sh", "-c", "printf 'final\n' > stage.txt"]),
        json!([
            "sh",
            "-c",
            "grep -qx final stage.txt && printf 'delivery-write\n' > result.txt && grep -qx delivery-write result.txt && cat delivered.jsonl"
        ]),
    ];
    let grants = temp.path().join("grants.json");
    std::fs::write(&grants,serde_json::to_vec(&json!(commands.iter().enumerate().map(|(i,argv)|json!({
        "id":format!("lifecycle-{i}"),"risk":"ProcessExecution","target":{"exec_argv_prefix":argv},"constraint":{"max_runs":1},"expires_at_ms":u64::MAX
    })).collect::<Vec<_>>())).unwrap()).unwrap();
    let scope = json!({"phase":"delivery","target":"materialized-file-consumer"});
    let fresh =
        json!({"argv":commands[3],"validation_check_id":"final-consumer","validation_scope":scope});
    let mut actions = vec![
        (
            "task_manage".into(),
            json!({"base_anchor_revision":0,"validation_checks":[
                {"id":"consumer","requirement":"observe the original checker session lifetime","source_paths":["stage.txt"],"relations":{}},
                {"id":"final-consumer","requirement":"write/read back through the final materialized entry","source_paths":["stage.txt"],"relations":{}}
            ]}),
        ),
        ("fs_read".into(), json!({"path":"stage.txt"})),
        (
            "process_run".into(),
            json!({"argv":commands[0],"validation_check_id":"consumer","validation_scope":scope}),
        ),
        (
            "process_session".into(),
            json!({"action":"start","argv":commands[1],"validation_check_id":"consumer","validation_scope":scope}),
        ),
        ("process_run".into(), json!({"argv":commands[2]})),
        ("fixture_poll_after_rewording".into(), json!({})),
        ("fs_read".into(), json!({"path":"stage.txt"})),
        ("process_run".into(), fresh.clone()),
        ("fs_read".into(), json!({"path":"stage.txt"})),
        ("fs_read".into(), json!({"path":"result.txt"})),
    ];
    for i in 0..12 {
        actions.push(("fs_read".into(), json!({"path":format!("scratch-{i}.txt")})));
    }
    let (endpoint, requests, server) = check_map_fixture_server(actions, true);
    let events = temp.path().join("seed.jsonl");
    let seed = scope_native_command(&workspace, &state, &grants, &events, &endpoint)
        .arg("--task-goal=final consumer lifecycle fixture")
        .arg("--task-require-tool=task.manage")
        .arg("--task-require-tool=process.run")
        .arg("--task-require-tool=process.session")
        .arg("--task-require-tool=fs.read")
        .arg("--max-rounds=30")
        .arg("--prompt=perform only the local lifecycle fixture")
        .output()
        .unwrap();
    let server_result = server.join();
    assert!(
        seed.status.success(),
        "{}",
        String::from_utf8_lossy(&seed.stderr)
    );
    server_result.unwrap();
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 23);
    let stale = public_request_text(&requests[6]);
    let lifetime: Value = stale
        .lines()
        .find_map(|line| {
            let payload = line.strip_prefix("CHECK LIFETIME / HOST INVOCATION ")?;
            serde_json::from_str(payload.split("; external_target=").next()?).ok()
        })
        .expect("the stale consumer must expose its typed lifetime basis");
    assert_eq!(lifetime["node"], "consumer");
    assert_eq!(lifetime["basis"], "invalidated");
    // The old checker session has exited. Runtime-target invalidation
    // takes precedence over the later opaque source change.
    assert_eq!(lifetime["reason"], "runtime_target_changed");
    assert!(
        stale.contains("HOST INVOCATION")
            && stale.contains("\"op\"")
            && stale.contains("unmeasured")
    );
    let final_text = public_request_text(requests.last().unwrap());
    assert!(
        final_text.lines().any(|line| {
            serde_json::from_str::<Value>(line).is_ok_and(|row| {
                row["id"] == "final-consumer" && row["state"] == "reported_pass_only"
            })
        }) && final_text.contains("HOST INVOCATION"),
        "lifecycle fixture final metadata: {}",
        final_text
            .lines()
            .filter(|line| line.contains("LIFETIME")
                || line.contains("INVOCATION")
                || line.starts_with('{') && line.contains("\"consumer\""))
            .collect::<Vec<_>>()
            .join("\n")
    );
    drop(requests);
    assert_eq!(
        std::fs::read_to_string(workspace.join("result.txt"))
            .unwrap()
            .trim(),
        "delivery-write"
    );
    let rows = read_fixture_events(&events);
    let end = rows.iter().rfind(|r| r["kind"] == "session_end").unwrap();
    assert_eq!(end["task_completed"], false);
    let checkpoint = agent_runtime::decode_checkpoint_bytes(
        &std::fs::read(
            state
                .join("checkpoints")
                .join(end["checkpoint_artifact"].as_str().unwrap()),
        )
        .unwrap(),
    )
    .unwrap();
    let task = &checkpoint.tasks.tasks[0];
    let check = task
        .resume
        .validation_check_observations
        .iter()
        .find(|check| check.id == "final-consumer")
        .unwrap();
    assert!(check.basis.as_ref().unwrap().invalidated.is_none());
    let old = task
        .resume
        .validation_check_observations
        .iter()
        .find(|check| check.id == "consumer")
        .unwrap();
    assert!(
        old.basis.as_ref().unwrap().invalidated.is_some(),
        "the new file consumer cannot revive the terminated original session"
    );
    let launch = check.observation.invocation.as_ref().unwrap();
    assert_eq!(launch.identity.task_id, Some(task.id));
    assert_eq!(launch.identity.call_id, "check-step-7");
    assert_eq!(
        launch.identity.argument_digest,
        agent_contracts::ArgumentDigest::from_json(&fresh)
    );
    assert!(!launch.resolved_program.is_empty());
    assert_eq!(launch.cwd, ".");
    let (endpoint, requests, server) =
        check_map_fixture_server(vec![("fs_read".into(), json!({"path":"stage.txt"}))], false);
    let resumed_events = temp.path().join("resumed.jsonl");
    let resumed = scope_native_command(&workspace, &state, &grants, &resumed_events, &endpoint)
        .arg("--resume")
        .arg("--max-rounds=3")
        .arg("--prompt=inspect the restored consumer evidence")
        .output()
        .unwrap();
    let server_result = server.join();
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    server_result.unwrap();
    for request in requests.lock().unwrap().iter() {
        let text = public_request_text(request);
        assert!(text.contains("restored_runtime") && text.contains("state_changed"));
    }
    let resumed_rows = read_fixture_events(&resumed_events);
    let resumed_end = resumed_rows
        .iter()
        .rfind(|r| r["kind"] == "session_end")
        .unwrap();
    assert_eq!(resumed_end["task_id"], end["task_id"]);
    assert_eq!(resumed_end["task_completed"], false);
}

/// E4 integrates graph, raw failure, declared phase, real consumer effects,
/// checkpoint identity and sealed evidence retrieval on one local Native run.
/// The HTTP policy is scripted; it does not measure autonomous model quality.
#[test]
fn headless_native_closes_original_failure_on_final_consumer_with_graph_and_public_restore() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let state = temp.path().join("state");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("stage.txt"), "pre\n").unwrap();
    std::fs::write(workspace.join("bad.jsonl"), concat!(
        "ORIGINAL_CONSUMER_FAILURE expected=final observed=pre\n",
        "{\"schema\":\"agent.validation.v1\",\"passed\":0,\"failed\":1,\"unknown\":0,\"positive_passed\":0,\"negative_passed\":0}\n"
    )).unwrap();
    std::fs::write(workspace.join("good.jsonl"), "{\"schema\":\"agent.validation.v1\",\"passed\":2,\"failed\":0,\"unknown\":0,\"positive_passed\":1,\"negative_passed\":1}\n").unwrap();
    std::fs::write(workspace.join("delivered.jsonl"),json!({"schema":"agent.validation.v1","passed":2,"failed":0,"unknown":0,
        "positive_passed":1,"negative_passed":1,"delivery":{"after_call_id":"check-step-5","isolated":false,
        "after_cleanup":true,"coverage":["write_readback"]}}).to_string()+"\n").unwrap();
    for i in 0..12 {
        std::fs::write(
            workspace.join(format!("scratch-{i}.txt")),
            "unrelated fixture\n".repeat(200),
        )
        .unwrap();
    }
    #[cfg(windows)]
    let commands = [
        json!([
            "powershell.exe",
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Get-Content bad.jsonl; exit 7"
        ]),
        json!([
            "powershell.exe",
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Get-Content good.jsonl"
        ]),
        json!([
            "powershell.exe",
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Set-Content -Path stage.txt -Value 'final'"
        ]),
        json!([
            "powershell.exe",
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "function Invoke-Consumer([string]$Stage) { if ($Stage -ne 'final') { return $false }; Set-Content -Path result.txt -Value 'final-consumer-write'; return ((Get-Content -Raw result.txt).Trim() -eq 'final-consumer-write') }; if (Invoke-Consumer 'pre') { exit 9 }; if (-not (Invoke-Consumer ((Get-Content -Raw stage.txt).Trim()))) { exit 8 }; Get-Content delivered.jsonl"
        ]),
    ];
    #[cfg(not(windows))]
    let commands = [
        json!(["sh", "-c", "cat bad.jsonl; exit 7"]),
        json!(["sh", "-c", "cat good.jsonl"]),
        json!(["sh", "-c", "printf 'final\n' > stage.txt"]),
        json!([
            "sh",
            "-c",
            "consume() { [ \"$1\" = final ] || return 7; printf 'final-consumer-write\n' > result.txt; grep -qx final-consumer-write result.txt; }; if consume pre; then exit 9; fi; consume \"$(cat stage.txt)\" || exit 8; cat delivered.jsonl"
        ]),
    ];
    let grants = temp.path().join("grants.json");
    let entries = commands.iter().enumerate().map(|(i, argv)| json!({
        "id":format!("integration-{i}"), "risk":"ProcessExecution",
        "target":{"exec_argv_prefix":argv}, "constraint":{"max_runs":if i == 1 {2} else {1}}, "expires_at_ms":u64::MAX
    })).collect::<Vec<_>>();
    std::fs::write(&grants, serde_json::to_vec(&entries).unwrap()).unwrap();
    let target = "materialized-consumer";
    let fresh = json!({"argv":commands[3], "validation_check_id":"consumer", "validation_scope":{
        "phase":"delivery", "target":target, "recheck_of":"check-step-3"
    }});
    let mut actions = vec![
        (
            "process_run".into(),
            json!({"argv":commands[1], "validation_scope":{"phase":"reference", "target":"unassociated-baseline"}}),
        ),
        (
            "task_manage".into(),
            json!({"base_anchor_revision":0, "validation_checks":[
                {"id":"import", "requirement":"materialized state exists", "relations":{}},
                {"id":"consumer", "requirement":"write/read back and reject old state", "source_paths":["stage.txt"], "required_coverage":["write_readback"],
                 "relations":{"parent_id":"import", "depends_on":["import"]}}
            ]}),
        ),
        ("fs_read".into(), json!({"path":"stage.txt"})),
        (
            "process_run".into(),
            json!({"argv":commands[0], "validation_check_id":"consumer", "validation_scope":{"phase":"delivery", "target":target}}),
        ),
        (
            "process_run".into(),
            json!({"argv":commands[1], "validation_check_id":"consumer", "validation_scope":{"phase":"reference", "target":"baseline"}}),
        ),
        (
            "process_run".into(),
            json!({"argv":commands[2], "validation_check_id":"import", "validation_scope":{"phase":"candidate", "target":target}}),
        ),
        ("fs_read".into(), json!({"path":"stage.txt"})),
        ("process_run".into(), fresh.clone()),
        ("fs_read".into(), json!({"path":"result.txt"})),
    ];
    for i in 0..12 {
        actions.push(("fs_read".into(), json!({"path":format!("scratch-{i}.txt")})));
    }
    let (endpoint, requests, server) = check_map_fixture_server(actions, true);
    let events = temp.path().join("seed.jsonl");
    let run = scope_native_command(&workspace, &state, &grants, &events, &endpoint)
        .arg("--task-goal=local graph to final consumer integration")
        .arg("--task-require-tool=task.manage")
        .arg("--task-require-tool=process.run")
        .arg("--task-require-tool=fs.read")
        .arg("--max-rounds=28")
        .arg("--prompt=only execute the bounded local integration fixture")
        .output()
        .unwrap();
    let server_result = server.join();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    server_result.unwrap();
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 22);
    let new_nodes = public_request_text(&requests[2]);
    let lifetime = new_nodes
        .lines()
        .find(|line| line.starts_with("CHECK LIFETIME"))
        .unwrap();
    assert!(
        lifetime.contains("\"basis\":\"unknown\"") && !lifetime.contains("\"op\""),
        "the earlier unassociated baseline must not become a new node's invocation: {lifetime}"
    );
    let reference = public_request_text(&requests[5]);
    assert!(reference.contains("REQUIREMENT GRAPH") && reference.contains("prior_unresolved"));
    assert!(reference.contains("ORIGINAL_CONSUMER_FAILURE expected=final observed=pre"));
    let final_text = public_request_text(requests.last().unwrap());
    assert!(final_text.contains("REQUIREMENT GRAPH") && final_text.contains("reported_pass_only"));
    assert!(
        final_text.contains("exit0_only"),
        "the import exited without a report; its proposal is not an execution/acceptance gate"
    );
    drop(requests);
    assert_eq!(
        std::fs::read_to_string(workspace.join("result.txt"))
            .unwrap()
            .trim(),
        "final-consumer-write"
    );
    let rows = read_fixture_events(&events);
    let end = rows.iter().rfind(|r| r["kind"] == "session_end").unwrap();
    assert_eq!(end["task_completed"], false);
    let checkpoint = agent_runtime::decode_checkpoint_bytes(
        &std::fs::read(
            state
                .join("checkpoints")
                .join(end["checkpoint_artifact"].as_str().unwrap()),
        )
        .unwrap(),
    )
    .unwrap();
    let task = &checkpoint.tasks.tasks[0];
    assert!(task.anchor.acceptance_coverage.is_empty());
    let row = task
        .resume
        .validation_check_observations
        .iter()
        .find(|row| row.id == "consumer")
        .unwrap();
    assert!(row.unresolved.is_none() && row.basis.as_ref().unwrap().invalidated.is_none());
    let invocation = row.observation.invocation.as_ref().unwrap();
    assert_eq!(invocation.identity.task_id, Some(task.id));
    assert_eq!(invocation.identity.call_id, "check-step-7");
    assert_eq!(
        invocation.identity.argument_digest,
        agent_contracts::ArgumentDigest::from_json(&fresh)
    );
    assert_eq!(row.observation.process.as_ref().unwrap().exit_code, Some(0));
    assert_eq!(
        row.observation.reported.as_ref().unwrap().positive_passed,
        1
    );
    assert_eq!(
        row.observation.reported.as_ref().unwrap().negative_passed,
        1
    );
    let mut transplanted = serde_json::to_value(&checkpoint).unwrap();
    let consumer = transplanted["tasks"]["tasks"][0]["resume"]["validation_check_observations"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["id"] == "consumer")
        .unwrap();
    consumer["observation"]["invocation"]["identity"]["task_id"] =
        json!(agent_contracts::TaskId::new());
    assert!(
        agent_runtime::decode_checkpoint_bytes(&serde_json::to_vec(&transplanted).unwrap())
            .is_err()
    );

    // Public cold restore must retain the original Core binding and fetch
    // the sealed artifact, while honestly invalidating the old lifetime.
    let (endpoint, requests, server) = check_map_fixture_server(
        vec![(
            "fixture_artifact_first".into(),
            json!({"node_id":"consumer"}),
        )],
        false,
    );
    let resumed_events = temp.path().join("resumed.jsonl");
    let resumed = scope_native_command(&workspace, &state, &grants, &resumed_events, &endpoint)
        .arg("--resume")
        .arg("--max-rounds=3")
        .arg("--prompt=read the sealed consumer evidence, do not replay the write")
        .output()
        .unwrap();
    let server_result = server.join();
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    server_result.unwrap();
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(public_request_text(&requests[0]).contains("restored_runtime"));
    assert!(public_request_text(&requests[1]).contains("agent.validation.v1"));
    let resumed_rows = read_fixture_events(&resumed_events);
    assert!(
        resumed_rows
            .iter()
            .any(|row| row["event"]["type"] == "tool_finished"
                && row["event"]["output"]["tool_name"] == "artifact.read"
                && row["event"]["output"]["ok"] == true)
    );
    assert!(
        !resumed_rows
            .iter()
            .any(|row| row["event"]["type"] == "tool_started"
                && row["event"]["call"]["name"] == "process.run")
    );
    let restored_end = resumed_rows
        .iter()
        .rfind(|row| row["kind"] == "session_end")
        .unwrap();
    assert_eq!(restored_end["task_id"], end["task_id"]);
    assert_eq!(restored_end["task_completed"], false);
}

#[test]
fn headless_native_shares_original_failure_fragments_and_fetches_sealed_evidence_after_restore() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let state = temp.path().join("state");
    std::fs::create_dir(&workspace).unwrap();
    for label in ["A", "B"] {
        std::fs::write(workspace.join(format!("bad-{label}.log")),format!(
            "HEAD_REQUIRED_{label} expected=201 observed=500\n{}\n{{\"schema\":\"agent.validation.v1\",\"passed\":0,\"failed\":1,\"unknown\":0,\"positive_passed\":0,\"negative_passed\":0}}\n",
            "unrelated long log ".repeat(90))).unwrap();
    }
    for i in 0..12 {
        std::fs::write(
            workspace.join(format!("scratch-{i}.txt")),
            "unrelated source\n".repeat(200),
        )
        .unwrap();
    }
    #[cfg(windows)]
    let commands = [
        json!(["cmd", "/D", "/C", "type bad-A.log"]),
        json!(["cmd", "/D", "/C", "type bad-B.log"]),
    ];
    #[cfg(not(windows))]
    let commands = [
        json!(["sh", "-c", "cat bad-A.log"]),
        json!(["sh", "-c", "cat bad-B.log"]),
    ];
    let grants = temp.path().join("grants.json");
    std::fs::write(
        &grants,
        serde_json::to_vec(&json!(
            commands
                .iter()
                .enumerate()
                .map(|(i, argv)| json!({
        "id":format!("evidence-{i}"),"risk":"ProcessExecution","target":{"exec_argv_prefix":argv},
        "constraint":{"max_runs":1},"expires_at_ms":u64::MAX}))
                .collect::<Vec<_>>()
        ))
        .unwrap(),
    )
    .unwrap();
    let checks = json!([
        {"id":"node-A","requirement":"first consumer writes","relations":{}},
        {"id":"node-B","requirement":"second consumer writes","relations":{}}
    ]);
    let mut actions = vec![(
        "task_manage".into(),
        json!({"base_anchor_revision":0,"validation_checks":checks}),
    )];
    for (i, argv) in commands.iter().enumerate() {
        actions.push(("process_run".into(),json!({"argv":argv,
        "validation_check_id":if i==0 {"node-A"} else {"node-B"},
        "validation_scope":{"phase":"delivery","target":if i==0 {"consumer-A"} else {"consumer-B"}}})));
    }
    for i in 0..12 {
        actions.push(("fs_read".into(), json!({"path":format!("scratch-{i}.txt")})));
    }
    let (endpoint, requests, server) = check_map_fixture_server(actions, true);
    let events = temp.path().join("seed.jsonl");
    let seed = scope_native_command(&workspace, &state, &grants, &events, &endpoint)
        .arg("--task-goal=original necessary evidence fixture")
        .arg("--task-require-tool=task.manage")
        .arg("--task-require-tool=process.run")
        .arg("--task-require-tool=fs.read")
        .arg("--max-rounds=25")
        .arg("--prompt=perform only the local evidence fixture")
        .output()
        .unwrap();
    let server_result = server.join();
    assert!(
        seed.status.success(),
        "{}",
        String::from_utf8_lossy(&seed.stderr)
    );
    server_result.unwrap();
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 16);
    let text = public_request_text(requests.last().unwrap());
    for label in ["A", "B"] {
        assert!(
            text.contains(&format!("HEAD_REQUIRED_{label}")),
            "head evidence must actually reach HTTP for {label}"
        );
    }
    let capsules: Vec<_> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|v| v["text_sha256"].is_string() && v["fragments"].is_array())
        .collect();
    assert_eq!(capsules.len(), 2);
    assert!(text.contains("evidence_selected=2"));
    drop(requests);
    let rows = read_fixture_events(&events);
    let end = rows.iter().rfind(|r| r["kind"] == "session_end").unwrap();
    assert_eq!(end["task_completed"], false);
    let checkpoint = agent_runtime::decode_checkpoint_bytes(
        &std::fs::read(
            state
                .join("checkpoints")
                .join(end["checkpoint_artifact"].as_str().unwrap()),
        )
        .unwrap(),
    )
    .unwrap();
    let task = &checkpoint.tasks.tasks[0];
    for capsule in &capsules {
        let row = &task
            .resume
            .validation_check_observations
            .iter()
            .find(|row| row.id == capsule["node_id"].as_str().unwrap())
            .unwrap()
            .observation;
        let snapshot = row.output_snapshot.as_ref().unwrap();
        assert_eq!(capsule["text_sha256"], snapshot.sha256.to_string());
        assert!(capsule["fragments_partial"].as_bool().unwrap());
        for fragment in capsule["fragments"].as_array().unwrap() {
            let part = fragment["part"].as_str().unwrap();
            let raw = fragment["text"].as_str().unwrap();
            let bytes = fragment["bytes"].as_array().unwrap();
            let start = bytes[0].as_u64().unwrap() as usize;
            let stop = bytes[1].as_u64().unwrap() as usize;
            assert_eq!(stop - start, raw.len());
            if part == "head" {
                assert_eq!(start, 0);
                assert!(row.output_head.starts_with(raw));
            } else {
                let (tail_start, tail_end) = snapshot.tail_bytes;
                assert!(start >= tail_start && stop <= tail_end);
                assert_eq!(
                    row.output_tail.get(start - tail_start..stop - tail_start),
                    Some(raw)
                );
            }
        }
        assert!(
            capsule["artifact"]
                .as_str()
                .unwrap()
                .parse::<agent_contracts::ArtifactLocator>()
                .unwrap()
                .digest()
                .is_some()
        );
    }
    let (endpoint, resumed_requests, server) = check_map_fixture_server(
        vec![("fixture_artifact_first".into(), json!({"node_id":"node-A"}))],
        false,
    );
    let resumed_events = temp.path().join("resumed.jsonl");
    let resumed = scope_native_command(&workspace, &state, &grants, &resumed_events, &endpoint)
        .arg("--resume")
        .arg("--max-rounds=3")
        .arg("--prompt=read original sealed evidence from the same task")
        .output()
        .unwrap();
    let server_result = server.join();
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    server_result.unwrap();
    let rows = read_fixture_events(&resumed_events);
    let resumed_end = rows.iter().rfind(|r| r["kind"] == "session_end").unwrap();
    assert_eq!(resumed_end["task_id"], end["task_id"]);
    assert_eq!(resumed_end["task_completed"], false);
    let requests = resumed_requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let output = requests[1]["input"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["type"] == "function_call_output" && v["call_id"] == "check-step-0")
        .unwrap()["output"]
        .as_str()
        .unwrap();
    assert!(output.contains("HEAD_REQUIRED_A") && output.contains("expected=201 observed=500"));
}

#[test]
fn headless_native_preserves_requirement_graph_and_removed_session_origin_through_public_restore() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let state = temp.path().join("state");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("schema.txt"), "GRAPH_SCHEMA_v1\n").unwrap();
    for i in 0..12 {
        std::fs::write(
            workspace.join(format!("scratch-{i}.txt")),
            format!("unrelated {i}\n").repeat(200),
        )
        .unwrap();
    }
    #[cfg(windows)]
    let argv = json!([
        "cmd",
        "/D",
        "/C",
        "echo original-graph-write-failure & exit /B 7"
    ]);
    #[cfg(not(windows))]
    let argv = json!(["sh", "-c", "printf original-graph-write-failure; exit 7"]);
    let grants = temp.path().join("grants.json");
    std::fs::write(
        &grants,
        serde_json::to_vec(&json!([{"id":"graph-fixture",
        "risk":"ProcessExecution","target":{"exec_argv_prefix":argv},
        "constraint":{"max_runs":1},"expires_at_ms":u64::MAX}]))
        .unwrap(),
    )
    .unwrap();
    let original = json!([
        {"id":"delivery","requirement":"deliver the consumer","relations":{}},
        {"id":"import","requirement":"import current data","relations":{"parent_id":"delivery"}},
        {"id":"write","requirement":"write after import","source_paths":["schema.txt"],
         "relations":{"parent_id":"delivery","depends_on":["import"]}}
    ]);
    let mut rewritten = original.clone();
    rewritten[2]["requirement"] = json!("different consumer draft");
    let removed = json!([original[0], original[1]]);
    let mut cycle = removed.clone();
    cycle[0]["relations"]["depends_on"] = json!(["import"]);
    cycle[1]["relations"]["depends_on"] = json!(["delivery"]);
    let mut actions = vec![
        (
            "task_manage".into(),
            json!({"base_anchor_revision":0,"validation_checks":original}),
        ),
        ("fs_read".into(), json!({"path":"schema.txt"})),
        (
            "process_session".into(),
            json!({"action":"start","argv":argv,"inherit_env":false,
            "validation_check_id":"write","validation_scope":{"phase":"delivery","target":"fixture-consumer"}}),
        ),
        (
            "task_manage".into(),
            json!({"base_anchor_revision":1,"validation_checks":rewritten}),
        ),
        (
            "task_manage".into(),
            json!({"base_anchor_revision":2,"validation_checks":removed}),
        ),
        ("fixture_poll_after_node_removal".into(), json!({})),
        (
            "task_manage".into(),
            json!({"base_anchor_revision":3,"validation_checks":cycle}),
        ),
    ];
    for i in 0..12 {
        actions.push(("fs_read".into(), json!({"path":format!("scratch-{i}.txt")})));
    }
    let expected = actions.len() + 1;
    let (endpoint, requests, server) = check_map_fixture_server(actions, true);
    let events = temp.path().join("seed.jsonl");
    let seed = scope_native_command(&workspace, &state, &grants, &events, &endpoint)
        .arg("--task-goal=bounded native requirement graph fixture")
        .arg("--task-require-tool=task.manage")
        .arg("--task-require-tool=process.session")
        .arg("--task-require-tool=fs.read")
        .arg("--max-rounds=30")
        .arg("--prompt=perform the local graph fixture")
        .output()
        .unwrap();
    let server_result = server.join();
    if !seed.status.success() {
        let diagnostics:Vec<_>=String::from_utf8_lossy(&seed.stdout).lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|row| row["kind"]=="error" || row["event"]["type"]=="runtime_failed" || row["kind"]=="session_end")
            .map(|row| json!({"kind":row["kind"],"error":row["error"],"reason":row["reason"],"end_reason":row["end_reason"]})).collect();
        eprintln!("local graph fixture diagnostics: {diagnostics:?}");
    }
    assert!(
        seed.status.success(),
        "{}",
        String::from_utf8_lossy(&seed.stderr)
    );
    server_result.unwrap();
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), expected);
    let spec = requests[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "task_manage")
        .unwrap();
    assert_eq!(
        spec["parameters"]["properties"]["validation_checks"]["items"]["properties"]["required_coverage"]
            ["items"]["enum"],
        json!(["write_readback", "content", "freshness", "latency"])
    );
    assert!(
        spec["parameters"]["properties"]["validation_checks"]["items"]["properties"]["relations"]
            .is_object()
    );
    let last = public_request_text(requests.last().unwrap());
    assert!(last.contains("REQUIREMENT GRAPH") && last.contains("\"retained\":true"));
    assert!(last.contains("original-graph-write-failure") && last.contains("\"success\":false"));
    assert!(last.contains("check_rows_omitted=0") && last.contains("retained=history_only"));
    drop(requests);
    let rows = read_fixture_events(&events);
    assert!(
        rows.iter()
            .any(|r| r["event"]["type"] == "task_progress_updated"
                && r["event"]["anchor_revision"] == 3
                && r["event"]["accepted"] == true)
    );
    assert!(
        last.contains("cycle"),
        "native tool validation must return the original graph error"
    );
    let end = rows.iter().rfind(|r| r["kind"] == "session_end").unwrap();
    assert_eq!(end["task_completed"], false);
    let checkpoint = agent_runtime::decode_checkpoint_bytes(
        &std::fs::read(
            state
                .join("checkpoints")
                .join(end["checkpoint_artifact"].as_str().unwrap()),
        )
        .unwrap(),
    )
    .unwrap();
    let task = &checkpoint.tasks.tasks[0];
    assert_eq!(task.anchor.revision, 3);
    assert_eq!(task.anchor.validation_checks.len(), 2);
    let row = &task.resume.validation_check_observations[0];
    assert!(row.session_start_operation_id.is_some());
    assert_eq!(
        row.proposal.as_ref().unwrap().requirement,
        "write after import"
    );
    assert_eq!(
        row.definition,
        agent_contracts::validation_check_definition(row.proposal.as_ref().unwrap())
    );
    assert_eq!(row.observation.process.as_ref().unwrap().exit_code, Some(7));
    assert!(row.unresolved.is_some() && row.observation.output_ref.is_some());
    assert!(task.anchor.acceptance_coverage.is_empty());
    let (endpoint, resumed_requests, server) = check_map_fixture_server(
        vec![("fs_read".into(), json!({"path":"schema.txt"}))],
        false,
    );
    let resumed_events = temp.path().join("resumed.jsonl");
    let resumed = scope_native_command(&workspace, &state, &grants, &resumed_events, &endpoint)
        .arg("--resume")
        .arg("--max-rounds=3")
        .arg("--prompt=continue the same bounded graph")
        .output()
        .unwrap();
    let server_result = server.join();
    assert!(
        resumed.status.success(),
        "{}",
        String::from_utf8_lossy(&resumed.stderr)
    );
    server_result.unwrap();
    let rows = read_fixture_events(&resumed_events);
    let restored = rows
        .iter()
        .find(|r| r["event"]["type"] == "runtime_restored")
        .unwrap();
    assert_ne!(
        restored["event"]["current_run_id"],
        restored["event"]["restored_run_id"]
    );
    let resumed_end = rows.iter().rfind(|r| r["kind"] == "session_end").unwrap();
    assert_eq!(resumed_end["task_id"], end["task_id"]);
    let requests = resumed_requests.lock().unwrap();
    for request in requests.iter() {
        let text = public_request_text(request);
        assert!(
            text.contains("REQUIREMENT GRAPH")
                && text.contains("original-graph-write-failure")
                && text.contains("\"retained\":true")
        );
    }
}

fn public_request_text(request: &Value) -> String {
    // Only public text and public function outputs. Opaque reasoning items
    // are deliberately excluded and never decoded or printed.
    request["input"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|item| {
            let mut texts = Vec::new();
            if item["type"] == "function_call_output" {
                if let Some(text) = item["output"].as_str() {
                    texts.push(text.to_owned());
                }
            } else if let Some(parts) = item["content"].as_array() {
                texts.extend(
                    parts
                        .iter()
                        .filter_map(|part| part["text"].as_str().map(str::to_owned)),
                );
            } else if let Some(text) = item["content"].as_str() {
                texts.push(text.to_owned());
            }
            texts
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn check_map_fixture_server(
    actions: Vec<(String, Value)>,
    pressure: bool,
) -> (String, Arc<Mutex<Vec<Value>>>, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let captured = requests.clone();
    let server = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(45);
        let mut started_session = None;
        for round in 0..=actions.len() {
            let (mut stream, _) = loop {
                match listener.accept() {
                    Ok(pair) => break pair,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "check fixture request {round} missing"
                        );
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("local fixture accept: {error}"),
                }
            };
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
            let length: usize = String::from_utf8(header)
                .unwrap()
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse().unwrap())
                })
                .unwrap();
            assert!(length < 2 * 1024 * 1024);
            let mut bytes = vec![0; length];
            stream.read_exact(&mut bytes).unwrap();
            let request: Value = serde_json::from_slice(&bytes).unwrap();
            for item in request["input"].as_array().unwrap() {
                if let Some(output) = item["output"].as_str()
                    && let Some((_, suffix)) = output.split_once("session started: ")
                {
                    started_session = suffix.split_whitespace().next().map(str::to_owned);
                }
            }
            let mut events = Vec::new();
            if round < actions.len() && actions[round].0 != "fixture_final" {
                let (name, arguments) = &actions[round];
                let (name, arguments) = if name == "fixture_poll"
                    || name == "fixture_poll_after_rewording"
                    || name == "fixture_poll_after_node_removal"
                {
                    let start_offset = match name.as_str() {
                        "fixture_poll_after_rewording" => 2,
                        "fixture_poll_after_node_removal" => 3,
                        _ => 1,
                    };
                    let output = request["input"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|item| {
                            item["type"] == "function_call_output"
                                && item["call_id"] == format!("check-step-{}", round - start_offset)
                        })
                        .unwrap()["output"]
                        .as_str()
                        .unwrap();
                    let id = output
                        .split_once("session started: ")
                        .expect("native start issued a real handle")
                        .1
                        .split_whitespace()
                        .next()
                        .unwrap();
                    (
                        "process_session",
                        json!({"action":"poll","session_id":id,"wait_ms":3000}),
                    )
                } else if name == "fixture_context_session_search" {
                    (
                        "context_manage",
                        json!({"op":"search","kind":"Error","limit":4,
                        "query":started_session.as_ref().expect("a real session handle was captured")}),
                    )
                } else if name == "fixture_context_failed_fetch" {
                    let result = request["input"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|item| {
                            item["type"] == "function_call_output"
                                && item["call_id"] == format!("check-step-{}", round - 1)
                        })
                        .unwrap()["output"]
                        .as_str()
                        .unwrap();
                    assert!(result.contains("kind=Error"), "{result}");
                    let id = result
                        .split_once("context://run/")
                        .expect("session search found the original error")
                        .1;
                    ("context_manage", json!({"op":"fetch","item_id":&id[..36]}))
                } else if name == "fixture_artifact_first" {
                    let text = public_request_text(&request);
                    let reference = text
                        .lines()
                        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                        .find(|value| {
                            value["node_id"] == arguments["node_id"]
                                && value["artifact"].is_string()
                        })
                        .expect("native evidence capsule carries the original artifact")["artifact"]
                        .as_str()
                        .unwrap()
                        .to_owned();
                    (
                        "artifact_read",
                        json!({"reference":reference,"start_line":1,"end_line":2}),
                    )
                } else {
                    (name.as_str(), arguments.clone())
                };
                events.push(json!({"type":"response.output_item.done","output_index":0,"item":{
                    "type":"reasoning","id":format!("local-opaque-{round}"),"encrypted_content":"opaque-local-fixture".repeat(32)}}));
                events.push(json!({"type":"response.output_item.done","output_index":1,"item":{
                    "type":"function_call","call_id":format!("check-step-{round}"),"name":name,"arguments":arguments.to_string()}}));
            } else {
                events.push(json!({"type":"response.output_text.delta","output_index":0,
                    "delta":"Local check fixture finished with a failed child. Operator review and business acceptance remain open."}));
            }
            events.push(json!({"type":"response.completed","response":{"id":format!("local-check-{round}"),
                "usage":{"input_tokens":50,"output_tokens":if pressure && round == 8 {70000} else {20}}}}));
            captured.lock().unwrap().push(request);
            let payload = events
                .iter()
                .map(|event| format!("data: {event}\n\n"))
                .collect::<String>();
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",payload.len()).unwrap();
        }
    });
    (endpoint, requests, server)
}

#[test]
fn headless_native_accepts_nullable_session_strings_and_reports_process_failure() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    #[cfg(windows)]
    let argv = json!(["cmd", "/D", "/C", "echo nullable-session-proof & exit /B 7"]);
    #[cfg(not(windows))]
    let argv = json!(["sh", "-c", "printf nullable-session-proof; exit 7"]);
    let grants = temp.path().join("grants.json");
    std::fs::write(
        &grants,
        serde_json::to_vec(&json!([{"id":"nullable-session",
        "risk":"ProcessExecution","target":{"exec_argv_prefix":argv},
        "constraint":{"max_runs":1},"expires_at_ms":u64::MAX}]))
        .unwrap(),
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = requests.clone();
    let server = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(45);
        for round in 0..3 {
            let (mut stream, _) = loop {
                match listener.accept() {
                    Ok(pair) => break pair,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "nullable Native request missing");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(e) => panic!("nullable fixture accept: {e}"),
                }
            };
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
            let length: usize = String::from_utf8(header)
                .unwrap()
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse().unwrap())
                })
                .unwrap();
            assert!(length < 1024 * 1024);
            let mut body = vec![0; length];
            stream.read_exact(&mut body).unwrap();
            let request: Value = serde_json::from_slice(&body).unwrap();
            let event = match round {
                0 => json!({"type":"response.output_item.done","output_index":0,"item":{
                    "type":"function_call","call_id":"nullable-start","name":"process_session",
                    "arguments":json!({"action":"start","argv":argv,"cwd":null,"label":null,"session_id":null,"inherit_env":false}).to_string()}}),
                1 => {
                    let output = request["input"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|item| {
                            item["type"] == "function_call_output"
                                && item["call_id"] == "nullable-start"
                        })
                        .unwrap()["output"]
                        .as_str()
                        .unwrap();
                    let id = output
                        .split_once("session started: ")
                        .expect("start must pass Core and return its actual handle")
                        .1
                        .split_whitespace()
                        .next()
                        .unwrap();
                    json!({"type":"response.output_item.done","output_index":0,"item":{
                        "type":"function_call","call_id":"nullable-poll","name":"process_session",
                        "arguments":json!({"action":"poll","session_id":id,"wait_ms":5000}).to_string()}})
                }
                _ => json!({"type":"response.output_text.delta","output_index":0,
                    "delta":"Poll API succeeded, child exited7; fixture is not business completion."}),
            };
            captured.lock().unwrap().push(request);
            let terminal = json!({"type":"response.completed","response":{"id":format!("nullable-{round}"),"usage":{"input_tokens":50,"output_tokens":10}}});
            let payload = format!("data: {event}\n\ndata: {terminal}\n\n");
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",payload.len()).unwrap();
        }
    });
    let events = temp.path().join("events.jsonl");
    let output = scope_native_command(
        &workspace,
        &temp.path().join("state"),
        &grants,
        &events,
        &endpoint,
    )
    .arg("--task-goal=nullable argv session and precise terminal observations")
    .arg("--task-require-tool=process.session")
    .arg("--prompt=start the controlled fixture and poll")
    .output()
    .unwrap();
    let server_result = server.join();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        server_result.is_ok(),
        "Native session fixture did not complete all requests: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows = std::fs::read_to_string(events)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    let starts = rows
        .iter()
        .filter(|row| row["event"]["type"] == "tool_started")
        .collect::<Vec<_>>();
    assert_eq!(starts.len(), 2);
    assert!(
        starts[0]["event"]["call"]["arguments"]
            .as_object()
            .unwrap()
            .contains_key("cwd")
    );
    assert_eq!(starts[0]["event"]["call"]["arguments"]["cwd"], Value::Null);
    let outputs = rows
        .iter()
        .filter(|row| row["event"]["type"] == "tool_finished")
        .collect::<Vec<_>>();
    assert_eq!(outputs.len(), 2);
    assert_eq!(outputs[0]["event"]["output"]["ok"], true);
    let poll = &outputs[1]["event"]["output"];
    assert_eq!(poll["ok"], true);
    assert_eq!(poll["metadata"]["exit_code"], 7);
    assert_eq!(poll["metadata"]["success"], false);
    let requests = requests.lock().unwrap();
    let last = serde_json::to_string(&requests[2]).unwrap();
    assert!(last.contains("process_success\\\":false") || last.contains("process_success\":false"));
    assert!(last.contains("API success is not process/requirement success"));
    assert!(
        last.contains("environment_inherited\\\":false")
            || last.contains("environment_inherited\":false")
    );
    let spec = requests[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "process_session")
        .unwrap();
    assert_eq!(
        spec["parameters"]["properties"]["cwd"]["type"],
        json!(["string", "null"])
    );
    assert_eq!(
        spec["parameters"]["properties"]["argv"]["items"]["maxLength"],
        16384
    );
}

fn scope_fixture_server(
    commands: Vec<Value>,
) -> (String, Arc<Mutex<Vec<Value>>>, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let captured = requests.clone();
    let server = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        for (i, argv) in commands
            .into_iter()
            .map(Some)
            .chain(std::iter::once(None))
            .enumerate()
        {
            let (mut stream, _) = loop {
                match listener.accept() {
                    Ok(pair) => break pair,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "scope request missing");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(e) => panic!("scope fixture accept: {e}"),
                }
            };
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
            let length: usize = String::from_utf8(header)
                .unwrap()
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse().unwrap())
                })
                .unwrap();
            assert!(length < 1024 * 1024);
            let mut body = vec![0; length];
            stream.read_exact(&mut body).unwrap();
            captured
                .lock()
                .unwrap()
                .push(serde_json::from_slice(&body).unwrap());
            let event = if let Some(argv) = argv {
                let arguments = if argv.is_array() {
                    json!({"argv":argv})
                } else {
                    argv
                };
                json!({"type":"response.output_item.done","output_index":0,"item":{
                "type":"function_call","call_id":format!("scope-local-{i}"),"name":"process_run","arguments":arguments.to_string()}})
            } else {
                json!({"type":"response.output_text.delta","output_index":0,"delta":"local fixture ended with unresolved diagnostics; no Task completion claim"})
            };
            let terminal = json!({"type":"response.completed","response":{"id":format!("local-scope-{i}"),"usage":{"input_tokens":50,"output_tokens":10}}});
            let payload = format!("data: {event}\n\ndata: {terminal}\n\n");
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",payload.len()).unwrap();
        }
    });
    (endpoint, requests, server)
}

#[test]
fn headless_native_controls_clean_environment_and_projects_actual_scope() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    #[cfg(windows)]
    let argv = json!([
        "cmd",
        "/D",
        "/C",
        "if defined CONTEXT_AGENT_NATIVE_COLD_KEY (echo inherited-context) else (echo clean-context)"
    ]);
    #[cfg(not(windows))]
    let argv = json!([
        "sh",
        "-c",
        "if [ -n \"$CONTEXT_AGENT_NATIVE_COLD_KEY\" ]; then printf inherited-context; else printf clean-context; fi"
    ]);
    let grants = temp.path().join("grants.json");
    std::fs::write(
        &grants,
        serde_json::to_vec(&json!([{"id":"controlled-clean-fixture",
        "risk":"ProcessExecution","target":{"exec_argv_prefix":argv},
        "constraint":{"max_runs":2},"expires_at_ms":u64::MAX}]))
        .unwrap(),
    )
    .unwrap();
    let (endpoint, requests, server) = scope_fixture_server(vec![
        json!({"argv":argv,"inherit_env":true}),
        json!({"argv":argv,"inherit_env":false}),
    ]);
    let events = temp.path().join("events.jsonl");
    let output=scope_native_command(&workspace,&temp.path().join("state"),&grants,&events,&endpoint)
        .env("CONTEXT_AGENT_NATIVE_COLD_KEY","fixture-parent-value")
        .arg("--task-goal=independent startup fixture")
        .arg("--task-require-tool=process.run")
        .arg("--prompt=compare inherited and clean configured environments without claiming deployed acceptance")
        .output().unwrap();
    let joined = server.join();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(joined.is_ok(), "fixture did not reach all actual requests");
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    let first = serde_json::to_string(&requests[1]).unwrap();
    let last = serde_json::to_string(&requests[2]).unwrap();
    assert!(first.contains("inherited-context"));
    assert!(last.contains("clean-context"));
    assert!(
        last.contains("environment_inherited\\\":false")
            || last.contains("environment_inherited\":false")
    );
    assert!(last.contains("deployment_user") && last.contains("unknown"));
    let rows = std::fs::read_to_string(events)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str::<Value>(s).unwrap())
        .collect::<Vec<_>>();
    let calls = rows
        .iter()
        .filter(|r| r["event"]["type"] == "tool_started")
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["event"]["call"]["arguments"]["inherit_env"], true);
    assert_eq!(calls[1]["event"]["call"]["arguments"]["inherit_env"], false);
    assert_ne!(
        calls[0]["event"]["call"]["id"],
        calls[1]["event"]["call"]["id"]
    );
}

#[test]
fn headless_native_retains_reasoning_commentary_and_does_not_finalize_commentary() {
    continuation_fixture(false, false);
}

#[test]
fn headless_native_retains_many_reasoning_items_at_reported_semantic_cost() {
    continuation_fixture(true, false);
}

#[test]
fn headless_native_compacts_older_reasoning_on_window_pressure_without_losing_tool_pairs() {
    continuation_fixture(true, true);
}

fn continuation_fixture(many_reasoning: bool, window_pressure: bool) {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("fixture.txt"), "local source\n").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = requests.clone();
    let server = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        for round in 0..3 {
            let (mut stream, _) = loop {
                match listener.accept() {
                    Ok(pair) => break pair,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "commentary was finalized before continuation"
                        );
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("fixture accept failed: {error}"),
                }
            };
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
            let size: usize = String::from_utf8(header)
                .unwrap()
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse().unwrap())
                })
                .unwrap();
            assert!(size < 2 * 1024 * 1024);
            let mut body = vec![0; size];
            stream.read_exact(&mut body).unwrap();
            captured
                .lock()
                .unwrap()
                .push(serde_json::from_slice(&body).unwrap());
            let mut events = Vec::new();
            if round < 2 {
                let count = if many_reasoning && round == 1 { 51 } else { 1 };
                for index in 0..count {
                    let opaque = if count > 1 {
                        format!("opaque-local-{round}-{}", "x".repeat(8440))
                    } else {
                        format!("opaque-local-{round}")
                    };
                    events.push(json!({"type":"response.output_item.done","output_index":index,"item":{
                        "type":"reasoning","id":format!("rs-{round}-{index}"),"summary":[],"status":"completed","encrypted_content":opaque}}));
                }
                events.push(json!({"type":"response.output_text.delta","output_index":count,"delta":format!("public-plan-{round}")}));
                events.push(json!({"type":"response.output_item.done","output_index":count,"item":{
                    "type":"message","id":format!("msg-{round}"),"role":"assistant","phase":"commentary","status":"completed","content":[{"type":"output_text","text":format!("public-plan-{round}")} ]}}));
                if round == 1 {
                    events.push(json!({"type":"response.output_item.done","output_index":count+1,"item":{
                        "type":"function_call","id":"fc-1","call_id":"fixture-read","name":"fs.read","arguments":"{\"path\":\"fixture.txt\"}"}}));
                }
            } else {
                events.push(json!({"type":"response.output_text.delta","output_index":0,"delta":"Local fixture finished; no durable task completion claim."}));
            }
            let output_tokens = if many_reasoning && round == 1 {
                if window_pressure { 70000 } else { 26472 }
            } else {
                20
            };
            events.push(json!({"type":"response.completed","response":{"id":format!("local-{round}"),"usage":{"input_tokens":50,"output_tokens":output_tokens}}}));
            let payload = events
                .iter()
                .map(|event| format!("data: {event}\n\n"))
                .collect::<String>();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}", payload.len()).unwrap();
        }
    });
    let output = Command::new(env!("CARGO_BIN_EXE_agent-tui"))
        .arg(&workspace)
        .arg("--task-goal=local continuation fixture")
        .arg("--prompt=read fixture.txt and report")
        .arg("--timeout-secs=25")
        .arg(format!(
            "--jsonl-out={}",
            temp.path().join("events.jsonl").display()
        ))
        .env_remove("AGENT_DEMO")
        .env("OPENAI_API_KEY", "local-test-only")
        .env("OPENAI_BASE_URL", endpoint)
        .env("OPENAI_MODEL", "local-continuation-fixture")
        .env("OPENAI_API_PROTOCOL", "responses")
        .env("OPENAI_MAX_OUTPUT_TOKENS", "128")
        .env("OPENAI_CONTEXT_WINDOW", "65536")
        .env("OPENAI_BUFFER_STREAM_FOR_RETRY", "1")
        .env("OPENAI_RETRY_REQUIRE_USAGE", "1")
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("no_proxy", "127.0.0.1,localhost")
        .env("MAINTENANCE_MAX_CALLS_PER_MAINTAIN", "0")
        .env("MAINTENANCE_MAX_TOKENS_PER_MAINTAIN", "0")
        .env_remove("OPENAI_RESPONSES_REASONING_EFFORT")
        .env_remove("OPENAI_CHAT_THINKING")
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    for request in requests.iter() {
        assert_eq!(request["store"], false);
        assert!(
            !request
                .as_object()
                .unwrap()
                .contains_key("previous_response_id")
        );
        assert!(
            request["include"]
                .as_array()
                .unwrap()
                .contains(&json!("reasoning.encrypted_content"))
        );
    }
    let second = serde_json::to_string(&requests[1]["input"]).unwrap();
    assert!(
        second.contains("opaque-local-0")
            && second.contains("public-plan-0")
            && second.contains("commentary")
    );
    let third = serde_json::to_string(&requests[2]["input"]).unwrap();
    assert!(third.contains("opaque-local-1") && third.contains("public-plan-1"));
    assert!(third.contains("fixture-read") && third.contains("function_call_output"));
    if many_reasoning {
        let count = requests[2]["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["type"] == "reasoning")
            .count();
        if window_pressure {
            assert!(count > 0 && count < 52);
            assert!(third.contains("PROVIDER CONTINUATION WINDOW"));
        } else {
            assert_eq!(count, 52);
            assert!(third.len() > 400000);
        }
        assert!(!third.contains("provider_items_exceeded_bound"));
    }
    assert!(
        !requests[2]["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["role"] == "system" && item.to_string().contains("opaque-local"))
    );
}
