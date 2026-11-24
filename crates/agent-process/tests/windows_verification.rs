#![cfg(windows)]

use agent_process::{
    CommandChild, OfflineResourceLimits, ProcessCleanupOutcome, WindowsVerificationContainer,
};
use std::io::Read;
use std::process::Command;
use std::time::{Duration, Instant};

struct Profile(uuid::Uuid, bool);
impl Drop for Profile {
    fn drop(&mut self) {
        if self.1 {
            let _ = WindowsVerificationContainer::unlink_quota_mount(self.0);
        }
        let _ = WindowsVerificationContainer::delete(self.0);
    }
}

#[test]
fn native_verifier_limits_files_network_and_job_membership() {
    probe(false);
}

#[test]
#[ignore = "requires an installed matching Dokan 2.2 driver and user library"]
fn native_quota_refuses_other_explicitly_writable_low_integrity_directory() {
    probe(true);
}

fn probe(quota: bool) {
    let root = tempfile::tempdir().unwrap();
    let inputs = root.path().join("read inputs");
    let low = root.path().join("ordinary-low");
    let outside = root.path().join("outside.txt");
    std::fs::create_dir(&inputs).unwrap();
    std::fs::create_dir(&low).unwrap();
    std::fs::write(&outside, "host-only").unwrap();
    let profile = Profile(uuid::Uuid::new_v4(), quota);
    let container = WindowsVerificationContainer::create(profile.0).unwrap();
    let scratch = if quota {
        container.scratch_directory().unwrap()
    } else {
        low.clone()
    };
    container.grant_staging_access(&inputs, false).unwrap();
    container.grant_staging_access(&low, true).unwrap();
    std::fs::write(inputs.join("permitted.txt"), "allowed").unwrap();
    let program = inputs.join("probe.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_sandbox_probe"), &program).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut command = Command::new(program);
    command
        .current_dir(&inputs)
        .arg("verify-windows")
        .arg(&outside)
        .arg(listener.local_addr().unwrap().to_string())
        .env("SystemRoot", std::env::var_os("SystemRoot").unwrap())
        .env("TEMP", &scratch)
        .env("AGENT_VERIFICATION_SCRATCH", &scratch);
    if quota {
        command.env("VERIFICATION_LOW_OUTSIDE", &low);
    }
    let mut child = CommandChild::spawn_windows_offline(
        &command,
        &container,
        Some(OfflineResourceLimits {
            cpu_millis: 1000,
            memory_bytes: 256 * 1024 * 1024,
            max_tasks: 1,
            max_file_bytes: quota.then_some(64 * 1024),
            max_scratch_bytes: quota.then_some(128 * 1024),
        }),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "verification probe hung");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(
        status.success(),
        "{status}: {}",
        std::fs::read_to_string(scratch.join("failure.txt")).unwrap_or_default()
    );
    let mut stdout = String::new();
    let mut stderr = String::new();
    child
        .take_stdout()
        .unwrap()
        .read_to_string(&mut stdout)
        .unwrap();
    child
        .take_stderr()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(stdout.contains("RESULT:PASS"));
    assert!(stderr.contains("Windows sandbox proof complete"));
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert_eq!(
        std::fs::read_to_string(scratch.join("proof.txt")).unwrap(),
        "isolated"
    );
    assert_eq!(
        child.terminate(Duration::from_secs(2)),
        ProcessCleanupOutcome::ExitConfirmed
    );
    assert_eq!(
        std::fs::read_to_string(inputs.join("permitted.txt")).unwrap(),
        "allowed"
    );
}
