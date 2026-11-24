use super::*;

const MARKER: &str = "TB253_VERIFY_RESOURCES";
const PROBE: &str = r#"
import os, pathlib, subprocess, sys, time
scratch = pathlib.Path(os.environ['TMPDIR'])
assert os.statvfs(scratch).f_blocks * os.statvfs(scratch).f_frsize == 1048576
(scratch / 'probe-data').write_bytes(b'x' * 131072)
child = subprocess.Popen([sys.executable, '-B', '-c', 'import time; time.sleep(60)'])
time.sleep(.1)
if pathlib.Path.cwd().name == 'alpha':
    os._exit(17)
child.wait()
"#;

#[test]
#[ignore = "requires a delegated cgroup v2 and Linux user namespaces"]
fn verification_host_crash_recovers_only_the_dead_sessions_resources() {
    let parent = std::env::var_os("AGENT_VERIFICATION_CGROUP_PARENT").unwrap();
    let parent = Path::new(&parent);
    let fixture = tempfile::tempdir().unwrap();
    let provider = Provider::new();
    let python = tool_runtime::resolve_python_interpreter(&[]).unwrap();
    let settings = |name: &str| {
        let workspace = fixture.path().join(name);
        std::fs::create_dir(&workspace).unwrap();
        let file = fixture.path().join(format!("{name}.json"));
        std::fs::write(&file, serde_json::to_vec(&json!({
            "schema":"agent.session.v1", "workspace": workspace,
            "state_dir":fixture.path().join(format!("state-{name}")),
            "max_decisions":10,"final_reviews":1,"timeout_secs":120,
            "always_loaded_tools":["verify.run"],
            "recipes":[{"id":"crash.probe","description":"Verification recovery fixture",
                "revision":"v1","reuse":"task_scoped","source_read_only":true,
                "sandbox":"linux_offline_read_confined", "timeout_ms":60000,
                "argv":python.command_argv(["-B","-c",PROBE]),
                "resources":{"cpu_millis":1000,"memory_bytes":67108864,"max_tasks":8,"max_scratch_bytes":1048576}}],
            "environment":{"OPENAI_BASE_URL":provider.endpoint,"OPENAI_MODEL":"fixture-agent",
                "OPENAI_API_PROTOCOL":"chat","MAINTENANCE_MAX_CALLS_PER_MAINTAIN":"0"}
        })).unwrap()).unwrap();
        file
    };
    let alpha_settings = settings("alpha");
    let beta_settings = settings("beta");
    let start = |settings: &Path, name, isolated| {
        let mut entry = command(settings);
        entry.env("AGENT_VERIFICATION_CGROUP_PARENT", parent);
        Session::spawn_command(entry, name, isolated)
    };
    let mut alpha = start(&alpha_settings, "alpha", false);
    let alpha_ready = alpha.wait(|row| row["kind"] == "session_ready");
    let mut beta = start(&beta_settings, "beta", false);
    let beta_ready = beta.wait(|row| row["kind"] == "session_ready");
    let mut beta_task = Value::Null;
    for (session, name) in [(&mut alpha, "alpha"), (&mut beta, "beta")] {
        session.send(
            "start",
            json!({"op":"start","goal":MARKER,"instruction":MARKER}),
        );
        let reply = session.wait(|row| row["id"] == "start");
        assert_eq!(reply["ok"], true, "{reply}");
        if name == "beta" {
            beta_task = reply["value"]["task_id"].clone();
        }
        let pending = session.wait(|row| row["kind"] == "approval_requested");
        assert_eq!(pending["request"]["tool"], "verify.run", "{pending}");
        session.send(
            "allow",
            json!({"op":"approval_respond",
            "request_id":pending["request"]["request_id"],"decision":"Allow"}),
        );
        assert_eq!(
            session.wait(|row| row["id"] == "allow")["value"]["accepted"],
            true
        );
    }
    let resources = |ready: &Value, host: u32, wanted: usize| {
        let directory = Path::new(ready["state_dir"].as_str().unwrap())
            .join("authority/verification-resources");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some((leaf, cgroup)) = std::fs::read_dir(&directory).ok().and_then(|entries| {
                entries.filter_map(Result::ok).find_map(|entry| {
                    let path = entry.path();
                    let leaf = path.file_stem()?.to_str()?.to_owned();
                    if path.extension()? != "json" {
                        return None;
                    }
                    let record: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
                    (record["owner_pid"] == host && record["binding"].is_object())
                        .then(|| (directory.join(&leaf), parent.join(leaf)))
                })
            }) {
                let pids = std::fs::read_to_string(cgroup.join("cgroup.procs")).unwrap();
                if pids.lines().count() == wanted {
                    return (leaf, cgroup, pids);
                }
            }
            assert!(
                Instant::now() < deadline,
                "verification resources for host {host} were not observed under {}",
                directory.display()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let (alpha_scratch, alpha_group, alpha_pids) = resources(&alpha_ready, alpha.child.id(), 1);
    let (beta_scratch, beta_group, beta_pids) = resources(&beta_ready, beta.child.id(), 2);
    let alpha_orphan = alpha_pids.trim().parse().unwrap();
    assert!(agent_process::process_is_running(alpha_orphan));
    assert!(alpha_scratch.is_dir() && beta_scratch.is_dir());
    assert_ne!(alpha_group, beta_group);

    alpha.child.kill().unwrap();
    assert!(!alpha.child.wait().unwrap().success());
    assert!(alpha_group.is_dir() && alpha_scratch.is_dir());
    let requests = provider.main_requests.load(Ordering::SeqCst);
    let mut reopened = start(&alpha_settings, "alpha", false);
    let recovery = reopened.wait(|row| row["kind"] == "session_recovery_required");
    assert_eq!(
        recovery["snapshot"]["continue_readiness"]["reason"],
        "recovery_required"
    );
    assert_eq!(
        recovery["snapshot"]["authority_recovery"]["status"],
        "recovery_required"
    );
    assert!(recovery["checkpoint_task_id"].is_string());
    assert!(
        recovery["snapshot"]["authority_recovery_operations"][0]["identity"]["operation_id"]
            .is_string()
    );
    assert!(!reopened.child.wait().unwrap().success());
    assert!(!alpha_group.exists() && !alpha_scratch.exists());
    assert!(!alpha_scratch.with_extension("json").exists());
    assert!(!agent_process::process_is_running(alpha_orphan));
    assert!(beta_scratch.is_dir());
    assert_eq!(
        std::fs::read_to_string(beta_group.join("cgroup.procs")).unwrap(),
        beta_pids
    );
    assert_eq!(provider.main_requests.load(Ordering::SeqCst), requests);
    eprintln!(
        "SIGKILL/reopen reclaimed the orphaned verification; the other session kept both cgroup members"
    );

    beta.send("cancel", json!({"op":"cancel","task_id":beta_task}));
    assert_eq!(beta.wait(|row| row["id"] == "cancel")["ok"], true);
    beta.close();
    assert!(!beta_group.exists() && !beta_scratch.exists());

    // Offline acceptance runs from a reconstructed tree. Its recoverable
    // resources must be anchored to the same durable named session lock.
    let acceptance_settings = settings("acceptance");
    let source = fixture.path().join("acceptance");
    std::fs::write(source.join("seed"), b"baseline").unwrap();
    let entry = start(&acceptance_settings, "delivery", true);
    let ready = entry.wait(|row| row["kind"] == "session_ready");
    std::fs::write(
        Path::new(ready["workspace"].as_str().unwrap()).join("seed"),
        b"delivered",
    )
    .unwrap();
    entry.close();
    let bundle = fixture.path().join("bundle");
    let export = command(&acceptance_settings)
        .arg("--session=delivery")
        .arg(format!("--export-delivery={}", bundle.display()))
        .output()
        .unwrap();
    assert!(
        export.status.success(),
        "{}",
        String::from_utf8_lossy(&export.stderr)
    );
    let home = Path::new(ready["task_workspace"]["directory"].as_str().unwrap())
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let acceptance_ready = json!({"state_dir":home});
    let mut validation = command(&acceptance_settings)
        .env("AGENT_VERIFICATION_CGROUP_PARENT", parent)
        .arg("--session=delivery")
        .arg(format!("--validate-delivery={}", bundle.display()))
        .arg("--recipe=crash.probe")
        .stdout(Stdio::inherit())
        .spawn()
        .unwrap();
    let (scratch, group, pids) = resources(&acceptance_ready, validation.id(), 2);
    let candidate = scratch.parent().unwrap().join("delivery-candidate");
    assert_eq!(
        std::fs::read(candidate.join("source/seed")).unwrap(),
        b"delivered"
    );
    validation.kill().unwrap();
    assert!(!validation.wait().unwrap().success());
    assert!(group.is_dir() && scratch.is_dir() && candidate.is_dir());
    let reopened = start(&acceptance_settings, "delivery", false);
    reopened.wait(|row| row["kind"] == "session_ready");
    assert!(!group.exists() && !scratch.exists() && !candidate.exists());
    assert!(
        pids.lines()
            .all(|pid| !agent_process::process_is_running(pid.parse().unwrap()))
    );
    reopened.close();
    eprintln!(
        "SIGKILL/reopen reclaimed the offline acceptance cgroup, scratch, and reconstructed candidate"
    );
}
