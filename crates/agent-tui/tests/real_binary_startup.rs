//! The real product binary's startup preflight, end to end. A bad model
//! configuration must fail as a visible configuration error BEFORE any
//! workspace state exists (M16-01 preflight), and the same binary must
//! complete a real headless run when the demo transport is selected
//! (M16-07: the actual binary, not an in-process shortcut).

use std::process::Command;

#[test]
fn resume_without_a_checkpoint_does_not_silently_start_over() {
    let temp = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_agent-tui"))
        .arg(format!("--workspace={}", temp.path().display()))
        .arg("--resume")
        .env("AGENT_DEMO", "1")
        .env_remove("OPENAI_API_KEY")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!temp.path().join(".focus-agent").exists());
    assert!(String::from_utf8_lossy(&output.stderr).contains("checkpoint"));
}

#[test]
fn a_missing_model_config_fails_before_creating_workspace_state() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("ws");
    std::fs::create_dir_all(&root).unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_agent-tui"));
    command
        .arg(&root)
        .arg("--prompt=hello")
        .env_remove("AGENT_DEMO")
        .env_remove("OPENAI_API_KEY");
    let output = command.output().unwrap();

    assert!(
        !output.status.success(),
        "a missing model config must fail the run"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("no model configured"),
        "the error must name the fix: {stderr}"
    );
    assert!(
        !root.join(".focus-agent").exists(),
        "a failed model preflight must leave no workspace state behind"
    );
}

#[test]
fn the_real_binary_completes_a_headless_demo_run() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let jsonl = temp.path().join("out.jsonl");

    let mut command = Command::new(env!("CARGO_BIN_EXE_agent-tui"));
    command
        .arg(root)
        .arg("--prompt=demo: say hello")
        .arg(format!("--jsonl-out={}", jsonl.display()))
        .env("AGENT_DEMO", "1")
        .env_remove("OPENAI_API_KEY");
    let output = command.output().unwrap();

    assert!(
        output.status.success(),
        "the headless demo run must succeed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let jsonl_text = std::fs::read_to_string(&jsonl).unwrap();
    assert!(
        jsonl_text.contains("\"kind\":\"session_end\""),
        "the JSONL must carry the session_end row: {jsonl_text}"
    );
    assert!(
        jsonl_text.contains("awaiting_operator_review"),
        "the real binary must carry the closure semantics: {jsonl_text}"
    );
}

fn last_session(path: &std::path::Path) -> serde_json::Value {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .rfind(|row| row["kind"] == "session_end")
        .unwrap()
}

fn task_directory_from_stderr(stderr: &[u8]) -> std::path::PathBuf {
    let text = String::from_utf8_lossy(stderr);
    std::path::PathBuf::from(
        text.lines()
            .find_map(|line| line.strip_prefix("task workspace: "))
            .expect("reviewable actual task directory"),
    )
}

fn isolated_demo(
    source: &std::path::Path,
    pool: &std::path::Path,
    jsonl: &std::path::Path,
) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_agent-tui"))
        .arg(source)
        .arg(format!("--isolate-task={}", pool.display()))
        .arg("--task-goal=inspect this private source task")
        .arg("--prompt=report current source state")
        .arg(format!("--jsonl-out={}", jsonl.display()))
        .env("AGENT_DEMO", "1")
        .env_remove("OPENAI_API_KEY")
        .output()
        .unwrap()
}

#[test]
fn isolated_binary_tasks_keep_source_state_and_explicit_restore_identity_separate() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let pool = temp.path().join("task-pool");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("source.txt"), "original\n").unwrap();
    let first_log = temp.path().join("first.jsonl");
    let second_log = temp.path().join("second.jsonl");
    let first = isolated_demo(&source, &pool, &first_log);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first_dir = task_directory_from_stderr(&first.stderr);
    let first_session = last_session(&first_log);
    std::fs::write(
        first_dir.join("workspace/source.txt"),
        "private first edit\n",
    )
    .unwrap();
    let second = isolated_demo(&source, &pool, &second_log);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    let second_dir = task_directory_from_stderr(&second.stderr);
    let second_session = last_session(&second_log);
    assert_ne!(first_dir, second_dir);
    assert_ne!(first_session["task_id"], second_session["task_id"]);
    assert_eq!(
        std::fs::read_to_string(source.join("source.txt")).unwrap(),
        "original\n"
    );
    assert_eq!(
        std::fs::read_to_string(second_dir.join("workspace/source.txt")).unwrap(),
        "original\n"
    );
    assert_eq!(
        std::fs::read_to_string(first_dir.join("snapshot/source.txt")).unwrap(),
        "original\n"
    );
    assert!(!source.join(".focus-agent").exists());
    assert!(first_dir.join("state/authority/operations.jsonl").is_file());
    assert!(
        second_dir
            .join("state/authority/operations.jsonl")
            .is_file()
    );
    assert_eq!(first_session["task_completed"], false);
    assert_eq!(second_session["task_completed"], false);
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(first_dir.join("task-isolation.json")).unwrap())
            .unwrap();
    assert_eq!(
        manifest["binding"]["task_id"], first_session["task_id"],
        "host allocation becomes TaskId only through Actor admission"
    );

    let restored_log = temp.path().join("restored.jsonl");
    let restored = Command::new(env!("CARGO_BIN_EXE_agent-tui"))
        .arg(format!("--task-workspace={}", first_dir.display()))
        .arg("--restore=latest")
        .arg("--continue")
        .arg(format!("--jsonl-out={}", restored_log.display()))
        .env("AGENT_DEMO", "1")
        .env_remove("OPENAI_API_KEY")
        .output()
        .unwrap();
    assert!(
        restored.status.success(),
        "{}",
        String::from_utf8_lossy(&restored.stderr)
    );
    assert_eq!(
        last_session(&restored_log)["task_id"],
        first_session["task_id"]
    );
    assert_eq!(
        std::fs::read_to_string(first_dir.join("workspace/source.txt")).unwrap(),
        "private first edit\n"
    );

    let first_checkpoint = std::fs::read_dir(first_dir.join("state/checkpoints"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|v| v == "json"))
        .unwrap();
    let second_wal_before =
        std::fs::read(second_dir.join("state/authority/operations.jsonl")).unwrap();
    let wrong = Command::new(env!("CARGO_BIN_EXE_agent-tui"))
        .arg(format!("--task-workspace={}", second_dir.display()))
        .arg(format!("--restore={}", first_checkpoint.display()))
        .arg("--prompt=must not dispatch")
        .env("AGENT_DEMO", "1")
        .env_remove("OPENAI_API_KEY")
        .output()
        .unwrap();
    assert!(!wrong.status.success());
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("binding"));
    assert_eq!(
        std::fs::read(second_dir.join("state/authority/operations.jsonl")).unwrap(),
        second_wal_before
    );

    let fresh_reopen = Command::new(env!("CARGO_BIN_EXE_agent-tui"))
        .arg(format!("--task-workspace={}", first_dir.display()))
        .arg("--prompt=must not silently reset")
        .env("AGENT_DEMO", "1")
        .env_remove("OPENAI_API_KEY")
        .output()
        .unwrap();
    assert!(!fresh_reopen.status.success());
    assert!(String::from_utf8_lossy(&fresh_reopen.stderr).contains("explicit --restore"));

    let ordinary_root = temp.path().join("ordinary");
    std::fs::create_dir(&ordinary_root).unwrap();
    let wrong_ordinary = Command::new(env!("CARGO_BIN_EXE_agent-tui"))
        .arg(&ordinary_root)
        .arg(format!("--restore={}", first_checkpoint.display()))
        .arg("--prompt=must not dispatch")
        .env("AGENT_DEMO", "1")
        .env_remove("OPENAI_API_KEY")
        .output()
        .unwrap();
    assert!(!wrong_ordinary.status.success());
    assert!(!ordinary_root.join(".focus-agent").exists());
}

#[test]
fn isolated_startup_bad_flags_model_and_checkpoint_leave_source_and_pool_untouched() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    std::fs::create_dir(&source).unwrap();
    for (case, flags, demo) in [
        (
            "flags",
            vec!["--state-dir=should-not-exist".to_string()],
            true,
        ),
        ("restore", vec!["--restore=missing.json".to_string()], true),
        ("model", Vec::new(), false),
    ] {
        let pool = temp.path().join(case);
        let mut command = Command::new(env!("CARGO_BIN_EXE_agent-tui"));
        command
            .arg(&source)
            .arg(format!("--isolate-task={}", pool.display()))
            .arg("--prompt=must not run")
            .args(flags)
            .env_remove("OPENAI_API_KEY");
        if demo {
            command.env("AGENT_DEMO", "1");
        } else {
            command.env_remove("AGENT_DEMO");
        }
        assert!(!command.output().unwrap().status.success());
        assert!(!pool.exists());
        assert!(!source.join(".focus-agent").exists());
    }
}

#[test]
fn prepared_task_with_empty_journals_can_start_but_crash_history_requires_restore() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("source.txt"), "seed\n").unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let prepare = |pool: &std::path::Path| {
        let workspace = runtime
            .block_on(agent_workspace::Workspace::prepare_task_isolation(
                &source,
                pool,
                agent_contracts::TaskId::new(),
                Default::default(),
            ))
            .unwrap();
        let binding = workspace.task_binding().unwrap().clone();
        drop(workspace);
        binding
    };
    let fresh = prepare(&temp.path().join("fresh-pool"));
    assert!(
        std::fs::read_to_string(fresh.state_root.join("task-runtime.lock"))
            .unwrap()
            .starts_with("task-runtime-v1:")
    );
    let log = temp.path().join("fresh.jsonl");
    let output = Command::new(env!("CARGO_BIN_EXE_agent-tui"))
        .arg(format!("--task-workspace={}", fresh.directory.display()))
        .arg("--prompt=inspect the prepared task")
        .arg(format!("--jsonl-out={}", log.display()))
        .env("AGENT_DEMO", "1")
        .env_remove("OPENAI_API_KEY")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(last_session(&log)["task_id"], fresh.task_id.to_string());

    let crashed = prepare(&temp.path().join("crash-pool"));
    let operations = crashed.state_root.join("authority/operations.jsonl");
    std::fs::write(&operations, "partial previous authority evidence\n").unwrap();
    let before = std::fs::read(&operations).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_agent-tui"))
        .arg(format!("--task-workspace={}", crashed.directory.display()))
        .arg("--prompt=must not reset this task")
        .env("AGENT_DEMO", "1")
        .env_remove("OPENAI_API_KEY")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("explicit --restore"));
    assert_eq!(std::fs::read(&operations).unwrap(), before);
    assert!(!crashed.state_root.join("traces").exists());

    let corrupt_owner = prepare(&temp.path().join("corrupt-owner-pool"));
    let owner_path = corrupt_owner.state_root.join("task-runtime.lock");
    std::fs::write(&owner_path, b"").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_agent-tui"))
        .arg(format!(
            "--task-workspace={}",
            corrupt_owner.directory.display()
        ))
        .arg("--prompt=must not repair owner identity")
        .env("AGENT_DEMO", "1")
        .env_remove("OPENAI_API_KEY")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("owner"));
    assert_eq!(std::fs::read(&owner_path).unwrap(), b"");
    assert!(!corrupt_owner.state_root.join("traces").exists());
}

#[test]
fn ordinary_final_without_writes_is_saved_and_restores_the_same_task() {
    let temp = tempfile::tempdir().unwrap();
    let first = temp.path().join("first.jsonl");
    let second = temp.path().join("second.jsonl");
    let output = Command::new(env!("CARGO_BIN_EXE_agent-tui"))
        .arg(temp.path())
        .arg("--task-goal=retain this read-only task for later verification")
        .arg("--prompt=inspect the task and report current progress")
        .arg(format!("--jsonl-out={}", first.display()))
        .env("AGENT_DEMO", "1")
        .env_remove("OPENAI_API_KEY")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let before = last_session(&first);
    assert_eq!(before["checkpoint_saved"], true);
    assert_eq!(before["task_completed"], false);
    assert!(before["task_id"].is_string());
    assert!(
        !std::fs::read_to_string(&first)
            .unwrap()
            .contains("\"type\":\"tool_started\"")
    );

    let output = Command::new(env!("CARGO_BIN_EXE_agent-tui"))
        .arg(format!("--workspace={}", temp.path().display()))
        .arg("--resume")
        .arg("--prompt=verification failed; continue the existing original task")
        .arg(format!("--jsonl-out={}", second.display()))
        .env("AGENT_DEMO", "1")
        .env_remove("OPENAI_API_KEY")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let after = last_session(&second);
    assert_eq!(after["task_id_at_start"], before["task_id"]);
    assert_eq!(after["task_id"], before["task_id"]);
    assert_eq!(after["checkpoint_saved"], true);
    assert_eq!(after["task_completed"], false);
}

#[test]
fn unavailable_admission_checkpoint_stops_before_any_model_dispatch() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join(".focus-agent");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("checkpoints"), "not a directory").unwrap();
    let jsonl = temp.path().join("failed.jsonl");
    let output = Command::new(env!("CARGO_BIN_EXE_agent-tui"))
        .arg(temp.path())
        .arg("--task-goal=retain this task")
        .arg("--prompt=report progress")
        .arg(format!("--jsonl-out={}", jsonl.display()))
        .env("AGENT_DEMO", "1")
        .env_remove("OPENAI_API_KEY")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("checkpoint"));
    let text = std::fs::read_to_string(jsonl).unwrap();
    assert!(!text.contains("\"type\":\"model_started\""));
    assert!(!text.contains("\"status\":\"completed\""));
}

fn first_surface_has(path: &std::path::Path, name: &str) -> bool {
    let text = std::fs::read_to_string(path).unwrap();
    let row = text
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|row| row["event"]["type"] == "tool_surface_planned")
        .unwrap();
    row["event"]["report"]["selected"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["tool_name"] == name)
}

#[test]
fn task_required_probe_schema_is_present_before_and_after_cold_restore() {
    let temp = tempfile::tempdir().unwrap();
    let first = temp.path().join("required-first.jsonl");
    let second = temp.path().join("required-second.jsonl");
    let output = Command::new(env!("CARGO_BIN_EXE_agent-tui"))
        .arg(temp.path())
        .arg("--task-goal=repair and verify the same task")
        .arg("--task-require-tool=process.run")
        .arg("--prompt=report current progress")
        .arg(format!("--jsonl-out={}", first.display()))
        .env("AGENT_DEMO", "1")
        .env_remove("OPENAI_API_KEY")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(first_surface_has(&first, "process.run"));
    assert!(!first_surface_has(&first, "shell.exec"));

    // No new requirement flag is passed: restore must retain the task-owned
    // demand, not a composition-wide always-loaded override.
    let output = Command::new(env!("CARGO_BIN_EXE_agent-tui"))
        .arg(temp.path())
        .arg("--restore=latest")
        .arg("--prompt=reverify the existing task")
        .arg(format!("--jsonl-out={}", second.display()))
        .env("AGENT_DEMO", "1")
        .env_remove("OPENAI_API_KEY")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(first_surface_has(&second, "process.run"));
    assert!(!first_surface_has(&second, "shell.exec"));
    assert_eq!(
        last_session(&first)["task_id"],
        last_session(&second)["task_id"]
    );
    assert_eq!(last_session(&second)["task_completed"], false);
}
