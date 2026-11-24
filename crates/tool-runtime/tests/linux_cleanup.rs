#![cfg(target_os = "linux")]
use agent_process::{ProcessState, inspect_process};
use std::{
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

struct Probe {
    child: Child,
    root: PathBuf,
}

fn failure_text(probe: &mut Probe) -> String {
    use std::io::Read;
    let mut text = String::new();
    if let Some(stderr) = probe.child.stderr.take() {
        let _ = stderr.take(8192).read_to_string(&mut text);
    }
    text
}

fn identity(root: &Path, name: &str) -> Option<(u32, String)> {
    let value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join(name)).ok()?).ok()?;
    Some((
        u32::try_from(value["pid"].as_u64()?).ok()?,
        value["identity_token"].as_str()?.to_owned(),
    ))
}

impl Drop for Probe {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        for name in ["root.json", "escape.json", "normal.json"] {
            let Some((pid, token)) = identity(&self.root, name) else {
                continue;
            };
            // A pidfd pins the exact process while the recorded birth token
            // is checked, so test cleanup cannot signal a reused numeric PID.
            let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
            if fd >= 0 {
                if agent_process::process_identity_matches(pid, &token) {
                    let _ = unsafe {
                        libc::syscall(
                            libc::SYS_pidfd_send_signal,
                            fd as libc::c_int,
                            libc::SIGKILL,
                            std::ptr::null::<libc::siginfo_t>(),
                            0,
                        )
                    };
                }
                unsafe {
                    libc::close(fd as libc::c_int);
                }
            }
        }
    }
}

fn start(mode: &str, root: &Path) -> Probe {
    Probe {
        child: Command::new(env!("CARGO_BIN_EXE_process_cleanup_probe"))
            .arg(root)
            .arg(mode)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
        root: root.into(),
    }
}

fn wait_ready(probe: &mut Probe) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !probe.root.join("ready").exists() {
        if probe.child.try_wait().unwrap().is_some() {
            panic!(
                "the native fixture exited before reaching its process assertions: {}",
                failure_text(probe)
            );
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        std::fs::read_to_string(probe.root.join("ready")).unwrap(),
        "denied",
        "a new-session descendant must be rejected before it escapes"
    );
}

fn assert_descendants_exited(root: &Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if ["root.json", "normal.json"].iter().all(|name| {
            identity(root, name)
                .is_some_and(|(pid, _)| matches!(inspect_process(pid), Ok(ProcessState::Exited)))
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "owned descendants survived confirmed cleanup"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!root.join("escape.json").exists());
}

fn cold_effect_outcome(root: &Path) -> agent_contracts::EffectReconciliation {
    use agent_contracts::EffectReconciler;
    let context: agent_contracts::OperationEffectContext =
        serde_json::from_slice(&std::fs::read(root.join("context.json")).unwrap()).unwrap();
    assert!(context.identity.task_id.is_some());
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let workspace = agent_workspace::Workspace::open(root).await.unwrap();
        workspace.reconcile(&context).unwrap()
    })
}

#[test]
fn timeout_and_cancel_confirm_the_whole_native_group() {
    for mode in ["timeout", "cancel"] {
        let dir = tempfile::tempdir().unwrap();
        let mut probe = start(mode, &dir.path().join("workspace"));
        wait_ready(&mut probe);
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(status) = probe.child.try_wait().unwrap() {
                assert!(status.success(), "native cleanup failed for {mode}");
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_descendants_exited(&probe.root);
        assert!(matches!(
            cold_effect_outcome(&probe.root),
            agent_contracts::EffectReconciliation::CompletedValue { .. }
        ));
    }
}

#[test]
fn host_death_watchdog_cleans_descendants_that_cannot_detach() {
    let dir = tempfile::tempdir().unwrap();
    let mut probe = start("host-death", &dir.path().join("workspace"));
    wait_ready(&mut probe);
    let group = identity(&probe.root, "root.json").unwrap().0;
    let deadline = Instant::now() + Duration::from_secs(5);
    while agent_process::process_group_members(group).unwrap().len() < 3 {
        assert!(
            Instant::now() < deadline,
            "the real host-death watchdog did not join the managed group"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    probe.child.kill().unwrap();
    probe.child.wait().unwrap();
    assert_descendants_exited(&probe.root);
    assert!(
        matches!(
            cold_effect_outcome(&probe.root),
            agent_contracts::EffectReconciliation::Ambiguous { .. }
        ),
        "host death cannot fabricate a durable process result"
    );
}

#[test]
fn session_host_death_watchdog_owns_the_background_group() {
    let dir = tempfile::tempdir().unwrap();
    let mut probe = start("session-host-death", &dir.path().join("workspace"));
    wait_ready(&mut probe);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !probe.root.join("session-admitted").exists() {
        assert!(
            Instant::now() < deadline,
            "the session start did not return"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let group = identity(&probe.root, "root.json").unwrap().0;
    let deadline = Instant::now() + Duration::from_secs(5);
    while agent_process::process_group_members(group).unwrap().len() < 3 {
        assert!(
            Instant::now() < deadline,
            "session watchdog did not join its group"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    probe.child.kill().unwrap();
    probe.child.wait().unwrap();
    assert_descendants_exited(&probe.root);
    assert!(matches!(
        cold_effect_outcome(&probe.root),
        agent_contracts::EffectReconciliation::Ambiguous { .. }
    ));
}

#[test]
fn session_stop_exit_and_module_drain_settle_the_original_spawn() {
    for mode in ["session-stop", "session-exit", "session-drain"] {
        let dir = tempfile::tempdir().unwrap();
        let mut probe = start(mode, &dir.path().join("workspace"));
        // Natural-exit probes may already be finished when ready is observed.
        let status = probe.child.wait().unwrap();
        assert!(status.success(), "{mode}: {}", failure_text(&mut probe));
        assert_descendants_exited(&probe.root);
        assert!(matches!(
            cold_effect_outcome(&probe.root),
            agent_contracts::EffectReconciliation::CompletedValue { .. }
        ));
    }
}
