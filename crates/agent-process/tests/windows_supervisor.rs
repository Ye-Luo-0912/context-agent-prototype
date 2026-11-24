//! Whole-tree confirmation through the public resource API, with real processes.
#![cfg(windows)]

use agent_process::{
    ProcessCleanupOutcome, ProcessJob, ProcessState, ProcessSupervisor, capture_process_identity,
    inspect_process, terminate_matching_process_tree,
};
use std::collections::VecDeque;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess,
    WaitForSingleObject,
};

struct Descendant(u32, String, OwnedHandle);

impl Drop for Descendant {
    fn drop(&mut self) {
        let _ = terminate_matching_process_tree(self.0, &self.1);
    }
}

async fn tree(
    contained: bool,
) -> (
    tempfile::TempDir,
    ProcessSupervisor,
    OwnedHandle,
    Descendant,
) {
    let dir = tempfile::tempdir().unwrap();
    let probe =
        agent_process::probe_siblings(&std::env::current_exe().unwrap(), "sandbox_probe.exe")
            .expect("cargo builds the process fixture");
    let mut command = tokio::process::Command::new(probe);
    command
        .arg("tree")
        .arg(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .creation_flags(CREATE_NO_WINDOW);
    let job = contained.then(|| ProcessJob::for_child_lifetime().unwrap());
    let child = match &job {
        Some(job) => job.spawn_tokio(&mut command).unwrap(),
        None => command.spawn().unwrap(),
    };
    let pid = child.id().unwrap();
    let root = unsafe { BorrowedHandle::borrow_raw(child.raw_handle().unwrap()) }
        .try_clone_to_owned()
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let descendant = loop {
        if let Ok(text) = std::fs::read_to_string(dir.path().join("tree.pids")) {
            let ids: Vec<u32> = text.lines().filter_map(|s| s.parse().ok()).collect();
            if ids.len() == 2 {
                assert_eq!(ids[0], pid);
                let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, ids[1]) };
                assert!(!raw.is_null());
                break Descendant(
                    ids[1],
                    capture_process_identity(ids[1]).unwrap().identity_token,
                    unsafe { OwnedHandle::from_raw_handle(raw) },
                );
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "fixture did not publish its descendants"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    if let Some(job) = &job {
        assert_eq!(
            job.active_processes().unwrap(),
            2,
            "root and earliest descendant must be inside this Job"
        );
    }
    let supervisor = ProcessSupervisor::new(child, pid, job, Arc::new(Mutex::new(VecDeque::new())));
    (dir, supervisor, root, descendant)
}

fn exit_root(root: &OwnedHandle) {
    assert_ne!(unsafe { TerminateProcess(root.as_raw_handle(), 1) }, 0);
    assert_eq!(unsafe { WaitForSingleObject(root.as_raw_handle(), 500) }, 0);
}

#[tokio::test]
async fn root_exit_without_a_job_keeps_unknown_and_cleanup_ownership() {
    let (_dir, supervisor, root, descendant) = tree(false).await;
    let pid = supervisor.pid();
    exit_root(&root);
    assert!(matches!(
        inspect_process(descendant.0),
        Ok(ProcessState::Running(_))
    ));
    let outcome = supervisor.terminate_outcome().await;
    assert!(
        matches!(outcome, ProcessCleanupOutcome::Unconfirmed { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        supervisor.pid(),
        pid,
        "unknown cleanup must keep its armed owner"
    );
    assert!(
        matches!(inspect_process(descendant.0), Ok(ProcessState::Running(_))),
        "root exit cannot justify a complete tree receipt"
    );
    assert!(matches!(
        supervisor.reap_outcome().await,
        ProcessCleanupOutcome::Unconfirmed { .. }
    ));
    assert_eq!(supervisor.pid(), pid);
    // Drop of the exact descendant identity cleans the test even on failure.
}

#[tokio::test]
async fn a_live_root_without_a_job_can_produce_a_complete_tree_receipt() {
    let (_dir, supervisor, _root, descendant) = tree(false).await;
    assert_eq!(
        supervisor.terminate_outcome().await,
        ProcessCleanupOutcome::ExitConfirmed
    );
    assert_eq!(supervisor.pid(), 0);
    let observed = inspect_process(descendant.0);
    let wait = unsafe { WaitForSingleObject(descendant.2.as_raw_handle(), 0) };
    assert_eq!(wait, 0, "descendant wait={wait}, observation={observed:?}");
    assert!(matches!(observed, Ok(ProcessState::Exited)), "{observed:?}");
    // A redundant cleanup cannot replace the successful receipt with unknown.
    assert_eq!(
        supervisor.terminate_outcome().await,
        ProcessCleanupOutcome::ExitConfirmed
    );
}

#[tokio::test]
async fn owned_job_reap_confirms_descendants_after_the_root_exits() {
    let (_dir, supervisor, root, descendant) = tree(true).await;
    exit_root(&root);
    assert!(matches!(
        inspect_process(descendant.0),
        Ok(ProcessState::Running(_))
    ));
    assert_eq!(
        supervisor.reap_outcome().await,
        ProcessCleanupOutcome::ExitConfirmed
    );
    assert_eq!(supervisor.pid(), 0);
    let observed = inspect_process(descendant.0);
    let wait = unsafe { WaitForSingleObject(descendant.2.as_raw_handle(), 0) };
    assert_eq!(wait, 0, "descendant wait={wait}, observation={observed:?}");
    assert!(matches!(observed, Ok(ProcessState::Exited)), "{observed:?}");
}

#[tokio::test]
async fn expired_job_confirmation_does_not_grant_a_new_wait_budget() {
    let job = ProcessJob::for_child_lifetime().unwrap();
    let started = tokio::time::Instant::now();
    let outcome = job.terminate_and_confirm(started).await;
    assert!(matches!(
        outcome,
        Err(agent_contracts::AgentError::RecoveryRequired(_))
    ));
    assert!(started.elapsed() < Duration::from_millis(100));
    assert_eq!(job.active_processes().unwrap(), 0);
    let mut command = tokio::process::Command::new("cmd");
    command.args(["/C", "exit 0"]);
    assert!(matches!(
        job.spawn_tokio(&mut command),
        Err(agent_contracts::AgentError::InvalidRequest(_))
    ));
}

#[test]
fn native_command_waits_for_the_same_whole_job_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let probe =
        agent_process::probe_siblings(&std::env::current_exe().unwrap(), "sandbox_probe.exe")
            .unwrap();
    let mut command = std::process::Command::new(probe);
    command
        .arg("tree")
        .arg(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = agent_process::CommandChild::spawn(&mut command).unwrap();
    let raw_root = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, child.id()) };
    assert!(!raw_root.is_null());
    let root = unsafe { OwnedHandle::from_raw_handle(raw_root) };
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let descendant = loop {
        if let Ok(text) = std::fs::read_to_string(dir.path().join("tree.pids")) {
            let ids: Vec<u32> = text.lines().filter_map(|s| s.parse().ok()).collect();
            if ids.len() == 2 {
                let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, ids[1]) };
                assert!(!raw.is_null());
                break Descendant(
                    ids[1],
                    capture_process_identity(ids[1]).unwrap().identity_token,
                    unsafe { OwnedHandle::from_raw_handle(raw) },
                );
            }
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    };
    exit_root(&root);
    assert!(matches!(
        inspect_process(descendant.0),
        Ok(ProcessState::Running(_))
    ));
    assert_eq!(
        child.terminate(Duration::from_secs(1)),
        ProcessCleanupOutcome::ExitConfirmed
    );
    assert_eq!(
        unsafe { WaitForSingleObject(descendant.2.as_raw_handle(), 0) },
        0,
        "CommandChild must consume the member exit handles, not only a zero accounting count"
    );
    assert!(matches!(
        inspect_process(descendant.0),
        Ok(ProcessState::Exited)
    ));
}
