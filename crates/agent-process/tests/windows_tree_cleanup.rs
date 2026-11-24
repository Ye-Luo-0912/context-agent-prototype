//! Recovery helper must finish under its original deadline and establish
//! descendant exit. These fixtures own every process they signal.
#![cfg(windows)]

use agent_process::{
    ProcessCleanupOutcome, ProcessState, capture_process_identity, inspect_process,
    terminate_matching_process_tree,
};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

struct OwnedTree {
    root: Child,
    descendant: Option<(u32, String)>,
}

impl Drop for OwnedTree {
    fn drop(&mut self) {
        // The root Child holds its exact process handle. For a descendant,
        // the production identity gate prevents a reused PID being signalled.
        if let Some((pid, token)) = &self.descendant {
            let _ = terminate_matching_process_tree(*pid, token);
        }
        let _ = self.root.kill();
        let _ = self.root.wait();
    }
}

fn probe() -> std::path::PathBuf {
    agent_process::probe_siblings(&std::env::current_exe().unwrap(), "sandbox_probe.exe")
        .expect("cargo test builds the sandbox_probe fixture")
}

fn tree() -> (tempfile::TempDir, OwnedTree, String) {
    let dir = tempfile::tempdir().unwrap();
    let child = Command::new(probe())
        .arg("tree")
        .arg(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .unwrap();
    let mut tree = OwnedTree {
        root: child,
        descendant: None,
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(text) = std::fs::read_to_string(dir.path().join("tree.pids")) {
            let ids = text
                .lines()
                .filter_map(|s| s.parse::<u32>().ok())
                .collect::<Vec<_>>();
            if ids.len() == 2 {
                assert_eq!(ids[0], tree.root.id());
                let token = capture_process_identity(ids[1]).unwrap().identity_token;
                tree.descendant = Some((ids[1], token));
                let root_token = capture_process_identity(ids[0]).unwrap().identity_token;
                return (dir, tree, root_token);
            }
        }
        assert!(
            Instant::now() < deadline,
            "fixture did not publish its two owned PIDs"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn recovery_confirms_root_and_descendant_without_relaxing_identity() {
    let (_dir, mut tree, token) = tree();
    let root = tree.root.id();
    let (descendant, descendant_token) = tree.descendant.as_ref().unwrap().clone();
    assert_eq!(
        terminate_matching_process_tree(root, "foreign-token").unwrap(),
        ProcessCleanupOutcome::IdentityMismatch
    );
    assert!(matches!(
        inspect_process(root),
        Ok(ProcessState::Running(_))
    ));
    assert!(agent_process::process_identity_matches(
        descendant,
        &descendant_token
    ));
    let started = Instant::now();
    let outcome = terminate_matching_process_tree(root, &token).unwrap();
    let descendant_exited = matches!(inspect_process(descendant), Ok(ProcessState::Exited));
    assert_eq!(
        outcome,
        ProcessCleanupOutcome::ExitConfirmed,
        "elapsed={:?}, descendant_exited={descendant_exited}",
        started.elapsed()
    );
    assert!(
        descendant_exited,
        "a dead root is not proof that the tree was cleaned"
    );
    assert!(tree.root.try_wait().unwrap().is_some());
}

#[test]
fn concurrent_recovery_keeps_the_existing_helper_deadline() {
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
    let mut fixtures = (0..4).map(|_| tree()).collect::<Vec<_>>();
    let results = std::thread::scope(|scope| {
        let threads = fixtures
            .iter_mut()
            .map(|(_, tree, token)| {
                let barrier = barrier.clone();
                scope.spawn(move || {
                    barrier.wait();
                    let start = Instant::now();
                    let outcome = terminate_matching_process_tree(tree.root.id(), token);
                    (
                        outcome,
                        start.elapsed(),
                        tree.root.try_wait().unwrap().is_some(),
                    )
                })
            })
            .collect::<Vec<_>>();
        threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect::<Vec<_>>()
    });
    for (outcome, elapsed, root_exited) in results {
        eprintln!(
            "cleanup_elapsed_ms={} root_exited={root_exited}",
            elapsed.as_millis()
        );
        assert_eq!(
            outcome.unwrap(),
            ProcessCleanupOutcome::ExitConfirmed,
            "elapsed={elapsed:?}, root_exited={root_exited}"
        );
        assert!(root_exited);
        assert!(
            elapsed < Duration::from_secs(3),
            "the original 2s helper + 0.5s exit observation must stay bounded: {elapsed:?}"
        );
    }
    for (_, tree, _) in &fixtures {
        let (pid, token) = tree.descendant.as_ref().unwrap();
        assert!(!agent_process::process_identity_matches(*pid, token));
        assert!(matches!(inspect_process(*pid), Ok(ProcessState::Exited)));
    }
}

#[test]
fn native_cleanup_reaches_grandchildren_and_leaves_other_trees_alive() {
    let dir = tempfile::tempdir().unwrap();
    let child = Command::new(probe())
        .arg("tree-chain")
        .arg(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .unwrap();
    let mut owned = OwnedTree {
        root: child,
        descendant: None,
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let ids = loop {
        if let Ok(text) = std::fs::read_to_string(dir.path().join("nested/tree.pids")) {
            let ids: Vec<u32> = text.lines().filter_map(|s| s.parse().ok()).collect();
            if ids.len() == 2 {
                break ids;
            }
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    };
    owned.descendant = Some((
        ids[0],
        capture_process_identity(ids[0]).unwrap().identity_token,
    ));
    // Retain a separate cleanup owner for the grandchild even on assertion failure.
    struct Heir(u32, String);
    impl Drop for Heir {
        fn drop(&mut self) {
            let _ = terminate_matching_process_tree(self.0, &self.1);
        }
    }
    let heir = Heir(
        ids[1],
        capture_process_identity(ids[1]).unwrap().identity_token,
    );
    let (_other_dir, mut other, other_token) = tree();
    let token = capture_process_identity(owned.root.id())
        .unwrap()
        .identity_token;
    let started = Instant::now();
    let outcome = terminate_matching_process_tree(owned.root.id(), &token).unwrap();
    assert_eq!(outcome, ProcessCleanupOutcome::ExitConfirmed);
    assert!(started.elapsed() < Duration::from_secs(3));
    for id in ids {
        assert!(matches!(inspect_process(id), Ok(ProcessState::Exited)));
    }
    assert!(owned.root.try_wait().unwrap().is_some());
    assert!(agent_process::process_identity_matches(
        other.root.id(),
        &other_token
    ));
    assert!(other.root.try_wait().unwrap().is_none());
    assert!(agent_process::process_identity_matches(
        other.descendant.as_ref().unwrap().0,
        &other.descendant.as_ref().unwrap().1
    ));
    drop(heir);
}

#[test]
fn native_cleanup_preserves_existing_job_containment() {
    let dir = tempfile::tempdir().unwrap();
    let mut command = Command::new(probe());
    command
        .arg("tree")
        .arg(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = agent_process::CommandChild::spawn(&mut command).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let ids = loop {
        if let Ok(text) = std::fs::read_to_string(dir.path().join("tree.pids")) {
            let ids: Vec<u32> = text.lines().filter_map(|s| s.parse().ok()).collect();
            if ids.len() == 2 {
                break ids;
            }
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    };
    let token = capture_process_identity(child.id()).unwrap().identity_token;
    let outcome = terminate_matching_process_tree(child.id(), &token).unwrap();
    assert_eq!(outcome, ProcessCleanupOutcome::ExitConfirmed);
    assert!(child.try_wait().unwrap().is_some());
    for id in ids {
        assert!(matches!(inspect_process(id), Ok(ProcessState::Exited)));
    }
}
