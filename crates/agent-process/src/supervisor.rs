//! Child supervision: pid, job object, tree kill, and reap.
//!
//! This is the process-control seam. It does not speak JSON-lines.
//! Protocol ping-pong stays on [`crate::ProcessHost`]; framed bytes stay on
//! [`crate::DuplexTransport`] / [`crate::FramedProtocolSession`]. Adapters
//! must not grow a second kill policy: MCP stdio owns a [`ProcessSupervisor`],
//! not a raw `Child`.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use tokio::process::Child;
use tokio::sync::Mutex;

#[cfg(not(any(windows, target_os = "linux")))]
use crate::host::kill_process_tree;
use crate::lifecycle::ProcessCleanupOutcome;

#[cfg(windows)]
use crate::host::JobObject;

/// How long `reap` waits for the child to exit before escalating to a tree
/// kill (a graceful shutdown the child ignored must not stall teardown).
/// A tree kill cannot be ignored (SIGKILL / job terminate), so the second
/// bounded wait is the last boundary a stuck child can cross.
const REAP_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether a reap observed the child's exit. `Unconfirmed` means every
/// wait failed or timed out even after a tree kill: the pid stays armed so
/// Drop keeps trying, and the caller must not treat the cleanup as done.
///
/// Callers must propagate unconfirmed cleanup and retain its owner.
#[must_use = "unconfirmed process cleanup must not be discarded"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessReapOutcome {
    Confirmed,
    Unconfirmed,
}

/// Owns one spawned child and its containment.
///
/// Kill is synchronous so timeout/cancel paths can fence the tree without
/// awaiting. Reap is async and must run before those paths return: kill
/// then await wait, so the child is not a zombie and late output cannot be
/// admitted. Drop kills the tree if [`Self::reap`] has not yet cleared the
/// pid (Drop cannot await).
pub struct ProcessSupervisor {
    child: Mutex<Child>,
    pid: AtomicU32,
    #[cfg(windows)]
    job: Mutex<Option<JobObject>>,
    #[cfg(windows)]
    root_handle: Option<std::os::windows::io::OwnedHandle>,
    #[cfg(windows)]
    tree_receipt: std::sync::Mutex<Option<Result<(), String>>>,
    #[cfg(target_os = "linux")]
    linux_root_owned: std::sync::Mutex<bool>,
    #[cfg(target_os = "linux")]
    linux_group_owned: bool,
    #[cfg(target_os = "linux")]
    linux_failure: std::sync::Mutex<Option<String>>,
    stderr_tail: Arc<Mutex<VecDeque<u8>>>,
}

impl ProcessSupervisor {
    pub fn new(
        child: Child,
        pid: u32,
        #[cfg(windows)] job: Option<JobObject>,
        stderr_tail: Arc<Mutex<VecDeque<u8>>>,
    ) -> Self {
        #[cfg(target_os = "linux")]
        let linux_root_owned = pid > 1 && child.id() == Some(pid);
        #[cfg(target_os = "linux")]
        let linux_group_owned =
            linux_root_owned && unsafe { libc::getpgid(pid as libc::pid_t) } == pid as libc::pid_t;
        #[cfg(windows)]
        let root_handle = {
            use std::os::windows::io::BorrowedHandle;
            child
                .raw_handle()
                .filter(|_| child.id() == Some(pid))
                .and_then(|raw| {
                    // Duplicate the owned child's object, never reopen a recyclable PID.
                    unsafe { BorrowedHandle::borrow_raw(raw) }
                        .try_clone_to_owned()
                        .ok()
                })
        };
        Self {
            child: Mutex::new(child),
            pid: AtomicU32::new(pid),
            #[cfg(windows)]
            job: Mutex::new(job),
            #[cfg(windows)]
            root_handle,
            #[cfg(windows)]
            tree_receipt: std::sync::Mutex::new(None),
            #[cfg(target_os = "linux")]
            linux_root_owned: std::sync::Mutex::new(linux_root_owned),
            #[cfg(target_os = "linux")]
            linux_group_owned,
            #[cfg(target_os = "linux")]
            linux_failure: std::sync::Mutex::new(None),
            stderr_tail,
        }
    }

    /// Supervise a child that already had stdio pipes taken and has no Job.
    /// On Windows this cannot confirm a tree after the root has exited
    /// without a prior complete cleanup receipt. Native adapters that own
    /// a lifetime Job use [`Self::new`].
    /// Linux callers must establish the managed group before exec. A root
    /// not owning that group cannot produce a whole-tree exit receipt.
    pub fn from_child(child: Child, pid: u32) -> Self {
        Self::new(
            child,
            pid,
            #[cfg(windows)]
            None,
            Arc::new(Mutex::new(VecDeque::new())),
        )
    }

    pub fn pid(&self) -> u32 {
        self.pid.load(Ordering::Relaxed)
    }

    /// Kill the child and every descendant. Does not wait.
    pub fn kill_tree(&self) {
        let pid = self.pid();
        if pid <= 1 {
            return;
        }
        #[cfg(windows)]
        {
            let terminated = if let Ok(guard) = self.job.try_lock()
                && let Some(job) = guard.as_ref()
            {
                job.terminate()
            } else {
                false
            };
            if !terminated {
                let outcome = self
                    .root_handle
                    .as_ref()
                    .ok_or_else(|| "no verified root handle for tree cleanup".to_string())
                    .and_then(|root| crate::lifecycle::windows_signal_tree(pid, root));
                let mut receipt = self.tree_receipt.lock().expect("tree receipt poisoned");
                // A confirmed lifetime is terminal; a later redundant call
                // cannot erase the exact receipt or turn it into a new kill.
                if !matches!(&*receipt, Some(Ok(()))) {
                    *receipt = Some(outcome);
                }
            }
        }
        #[cfg(target_os = "linux")]
        {
            // Serialize signalling with the final reap. A numeric PID may
            // never be signalled once its reserved root has been released.
            let owned = self
                .linux_root_owned
                .lock()
                .expect("root ownership poisoned");
            if *owned && unsafe { libc::kill(-(pid as i32), libc::SIGKILL) } != 0 {
                let _ = unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
            }
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        kill_process_tree(pid);
        #[cfg(all(unix, not(target_os = "linux")))]
        if pid != 0 {
            // Production children are process-group leaders, so the
            // negative-pid kill reaches the whole tree. When it fails
            // (not a group leader), fall back to a direct kill WITHOUT
            // the child lock: `reap` escalates to `kill_tree` while it
            // holds that lock, so a `try_lock` here would silently skip
            // the direct child (PROCESS-02).
            if unsafe { libc::kill(-(pid as i32), libc::SIGKILL) } != 0 {
                let _ = unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            if let Ok(mut child) = self.child.try_lock() {
                let _ = child.start_kill();
            }
        }
    }

    /// Await the child's exit within a bounded grace. Safe after
    /// [`Self::kill_tree`] or a graceful shutdown; a second wait on an
    /// already-reaped child returns immediately. A child that ignores the
    /// graceful shutdown escalates to a tree kill and gets one more bounded
    /// wait, so teardown can never hang on a stuck child.
    ///
    /// The pid is cleared only after a CONFIRMED exit: a wait error or a
    /// second wait that still times out leaves the identity in place so
    /// Drop keeps kill responsibility for a child this process could not
    /// confirm dead (PROCESS-02). The confirmation is returned so callers
    /// can surface an unconfirmed cleanup instead of assuming success.
    pub async fn reap(&self) -> ProcessReapOutcome {
        self.reap_with_grace(REAP_GRACE).await
    }

    /// The reap core with the wait bound injected. Test seam only (no
    /// production caller — production always waits out [`REAP_GRACE`]): the
    /// `Unconfirmed` branch needs a kill that cannot be observed, which a
    /// real spawn cannot provide portably.
    #[cfg(not(target_os = "linux"))]
    async fn reap_with_grace(&self, grace: std::time::Duration) -> ProcessReapOutcome {
        let mut child = self.child.lock().await;
        #[cfg(windows)]
        let mut phase_deadline = tokio::time::Instant::now() + grace;
        let mut confirmed = matches!(tokio::time::timeout(grace, child.wait()).await, Ok(Ok(_)));
        if !confirmed {
            self.kill_tree();
            #[cfg(windows)]
            {
                phase_deadline = tokio::time::Instant::now() + grace;
            }
            confirmed = matches!(tokio::time::timeout(grace, child.wait()).await, Ok(Ok(_)));
        }
        #[cfg(windows)]
        if confirmed && self.pid() != 0 {
            // Use the remaining existing wait phase, not a new grace budget.
            confirmed = match tokio::time::timeout_at(phase_deadline, self.job.lock()).await {
                Err(_) => false,
                Ok(_) if tokio::time::Instant::now() >= phase_deadline => false,
                Ok(job) => match job.as_ref() {
                    None => matches!(
                        &*self.tree_receipt.lock().expect("tree receipt poisoned"),
                        Some(Ok(()))
                    ),
                    Some(job) => job.terminate_and_confirm(phase_deadline).await.is_ok(),
                },
            };
        }
        if confirmed {
            // Drop must never `kill_process_tree` a numeric pid the OS has
            // already reused — clearing is safe exactly because the exit
            // was observed.
            self.pid.store(0, Ordering::Relaxed);
        }
        if confirmed {
            ProcessReapOutcome::Confirmed
        } else {
            ProcessReapOutcome::Unconfirmed
        }
    }

    #[cfg(target_os = "linux")]
    fn linux_unconfirmed(&self, reason: String) -> ProcessReapOutcome {
        *self.linux_failure.lock().expect("cleanup reason poisoned") = Some(reason);
        ProcessReapOutcome::Unconfirmed
    }

    #[cfg(target_os = "linux")]
    async fn reap_with_grace(&self, grace: std::time::Duration) -> ProcessReapOutcome {
        let mut child = self.child.lock().await;
        if self.pid() == 0 {
            if !self.linux_group_owned {
                return self.linux_unconfirmed("no managed root identity was admitted".into());
            }
            return if matches!(child.try_wait(), Ok(Some(_))) {
                ProcessReapOutcome::Confirmed
            } else {
                self.linux_unconfirmed("settled root exit is no longer observable".into())
            };
        }
        let pid = self.pid();
        if !*self
            .linux_root_owned
            .lock()
            .expect("root ownership poisoned")
        {
            return self
                .linux_unconfirmed("no reserved root identity for process-group cleanup".into());
        }
        // The two existing child-wait phases remain bounded. WNOWAIT keeps
        // the root's PID/group anchor reserved through whole-group checking.
        let mut exited = false;
        for phase in 0..2 {
            if phase == 1 {
                self.kill_tree();
            }
            let deadline = tokio::time::Instant::now() + grace;
            loop {
                match crate::linux_group::peek_child_exit(pid) {
                    Ok(Some(_)) => {
                        exited = true;
                        break;
                    }
                    Ok(None) if tokio::time::Instant::now() < deadline => {
                        tokio::time::sleep_until(std::cmp::min(
                            deadline,
                            tokio::time::Instant::now() + std::time::Duration::from_millis(10),
                        ))
                        .await;
                    }
                    Ok(None) => break,
                    Err(error) => {
                        return self
                            .linux_unconfirmed(format!("observe reserved root {pid}: {error}"));
                    }
                }
            }
            if exited {
                break;
            }
        }
        if !exited {
            return self.linux_unconfirmed(format!(
                "root {pid} exit was not observed within the reap deadline"
            ));
        }
        if !self.linux_group_owned {
            return self.linux_unconfirmed(format!(
                "root {pid} did not own a managed process group; descendant cleanup remains unknown"
            ));
        }
        let deadline = tokio::time::Instant::now() + grace;
        loop {
            match crate::linux_group::process_group_is_empty_until(pid, deadline.into_std()) {
                Ok(true) => break,
                Ok(false) if tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep_until(std::cmp::min(
                        deadline,
                        tokio::time::Instant::now() + std::time::Duration::from_millis(10),
                    ))
                    .await;
                }
                Ok(false) => {
                    return self.linux_unconfirmed(format!(
                        "process group {pid} still has live members at the cleanup deadline"
                    ));
                }
                Err(error) => {
                    return self.linux_unconfirmed(format!("observe process group {pid}: {error}"));
                }
            }
        }
        // Root was observed exited and the group terminal. Final try_wait
        // cannot block; hold the signal lock until the numeric identity is
        // disarmed, so concurrent kill_tree cannot target a reused PID.
        let mut owned = self
            .linux_root_owned
            .lock()
            .expect("root ownership poisoned");
        *owned = false;
        match child.try_wait() {
            Ok(Some(_)) => {
                self.pid.store(0, Ordering::Relaxed);
                *self.linux_failure.lock().expect("cleanup reason poisoned") = None;
                ProcessReapOutcome::Confirmed
            }
            other => self.linux_unconfirmed(format!(
                "final root {pid} reap could not be confirmed: {other:?}"
            )),
        }
    }

    /// Non-blocking exit probe: true once the child has been reaped as
    /// exited. Used to distinguish a server that never started (spawn
    /// error swallowed on unix) from one that died after a handshake.
    pub async fn try_exited(&self) -> bool {
        let mut child = self.child.lock().await;
        #[cfg(target_os = "linux")]
        if self.pid() != 0 {
            return child.id() == Some(self.pid())
                && crate::linux_group::peek_child_exit(self.pid())
                    .ok()
                    .flatten()
                    .is_some();
        }
        child.try_wait().ok().flatten().is_some()
    }

    /// Kill the tree then await reap. Error/cancel/timeout paths use this
    /// before returning.
    #[must_use = "an unconfirmed cleanup must be surfaced or recorded — never dropped silently"]
    pub async fn terminate(&self) -> ProcessReapOutcome {
        self.kill_tree();
        self.reap().await
    }

    /// [`Self::reap`] as the crate-exported [`ProcessCleanupOutcome`], for
    /// adapters outside this crate that cannot name the crate-private
    /// [`ProcessReapOutcome`]. R5: the settlement fact must stay consumable
    /// as a typed value, so the boundary maps it instead of flattening to
    /// bool or dropping it.
    #[must_use = "an unconfirmed cleanup must be surfaced or recorded — never dropped silently"]
    pub async fn reap_outcome(&self) -> ProcessCleanupOutcome {
        match self.reap().await {
            ProcessReapOutcome::Confirmed => ProcessCleanupOutcome::ExitConfirmed,
            ProcessReapOutcome::Unconfirmed => ProcessCleanupOutcome::Unconfirmed {
                reason: self.unconfirmed_reason(),
            },
        }
    }

    /// [`Self::terminate`] in the [`ProcessCleanupOutcome`] shape (see
    /// [`Self::reap_outcome`]).
    #[must_use = "an unconfirmed cleanup must be surfaced or recorded — never dropped silently"]
    pub async fn terminate_outcome(&self) -> ProcessCleanupOutcome {
        match self.terminate().await {
            ProcessReapOutcome::Confirmed => ProcessCleanupOutcome::ExitConfirmed,
            ProcessReapOutcome::Unconfirmed => ProcessCleanupOutcome::Unconfirmed {
                reason: self.unconfirmed_reason(),
            },
        }
    }

    fn unconfirmed_reason(&self) -> String {
        #[cfg(target_os = "linux")]
        if let Some(reason) = &*self.linux_failure.lock().expect("cleanup reason poisoned") {
            return reason.clone();
        }
        #[cfg(windows)]
        if let Some(Err(reason)) = &*self.tree_receipt.lock().expect("tree receipt poisoned") {
            return format!("tree cleanup unconfirmed: {reason}");
        }
        "the process tree exit has no complete observed receipt".into()
    }

    pub async fn stderr_tail(&self) -> String {
        let mut ring = self.stderr_tail.lock().await;
        String::from_utf8_lossy(ring.make_contiguous()).into_owned()
    }
}

impl Drop for ProcessSupervisor {
    fn drop(&mut self) {
        // Explicit stop/cancel/timeout paths kill and reap first. This
        // backstop covers a dropped host or MCP client: `kill_on_drop` on
        // the spawn command covers the direct child; the tree kill covers
        // descendants. Reap already stored pid 0, so this is a no-op then.
        if self.pid() != 0 {
            self.kill_tree();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;
    use std::time::Duration;

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn linux_exit_probe_keeps_the_root_reserved_until_tree_settlement() {
        let mut command = tokio::process::Command::new("sh");
        command
            .args(["-c", "exit 0"])
            .process_group(0)
            .kill_on_drop(true);
        let child = command.spawn().unwrap();
        let pid = child.id().unwrap();
        let supervisor = ProcessSupervisor::from_child(child, pid);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while !supervisor.try_exited().await {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let reserved = std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|text| {
            text.rsplit_once(')')
                .is_some_and(|(_, tail)| tail.split_whitespace().next() == Some("Z"))
        });
        if !reserved {
            // The old implementation has already reaped this no-descendant
            // fixture. Do not exercise its unsafe stale-PID Drop on failure.
            std::mem::forget(supervisor);
            panic!("an exit probe released the root PID before tree settlement");
        }
        assert_eq!(
            supervisor.terminate_outcome().await,
            ProcessCleanupOutcome::ExitConfirmed
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn failed_group_observation_keeps_root_identity_and_reports_the_reason() {
        let mut command = tokio::process::Command::new("sh");
        command
            .args(["-c", "exit 0"])
            .process_group(0)
            .kill_on_drop(true);
        let child = command.spawn().unwrap();
        let pid = child.id().unwrap();
        let supervisor = ProcessSupervisor::from_child(child, pid);
        crate::linux_group::INJECT_FAILURE.with(|flag| flag.set(true));
        let outcome = supervisor.reap_outcome().await;
        assert!(
            matches!(outcome, ProcessCleanupOutcome::Unconfirmed { ref reason }
            if reason.contains("incomplete group enumeration")),
            "{outcome:?}"
        );
        assert_eq!(supervisor.pid(), pid);
        assert!(
            crate::linux_group::peek_child_exit(pid).unwrap().is_some(),
            "the failed observation must not reap the root"
        );
        assert_eq!(
            supervisor.reap_outcome().await,
            ProcessCleanupOutcome::ExitConfirmed
        );
        assert_eq!(supervisor.pid(), 0);
        assert!(supervisor.try_exited().await);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn exited_child_with_zero_metadata_cannot_fabricate_a_cleanup_receipt() {
        let mut command = tokio::process::Command::new("sh");
        command
            .args(["-c", "exit 0"])
            .process_group(0)
            .kill_on_drop(true);
        let child = command.spawn().unwrap();
        let real_pid = child.id().unwrap();
        let supervisor = ProcessSupervisor::from_child(child, 0);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while crate::linux_group::peek_child_exit(real_pid)
            .unwrap()
            .is_none()
        {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(matches!(
            supervisor.reap_outcome().await,
            ProcessCleanupOutcome::Unconfirmed { .. }
        ));
        assert!(supervisor.child.lock().await.try_wait().unwrap().is_some());
    }

    fn sleeper() -> tokio::process::Command {
        #[cfg(windows)]
        {
            let mut command = tokio::process::Command::new("ping");
            command.args(["-n", "20", "127.0.0.1"]);
            command.stdout(Stdio::null());
            command.stderr(Stdio::null());
            command.kill_on_drop(true);
            command
        }
        #[cfg(not(windows))]
        {
            let mut command = tokio::process::Command::new("sleep");
            command.arg("20");
            command.stdout(Stdio::null());
            command.stderr(Stdio::null());
            command.kill_on_drop(true);
            #[cfg(target_os = "linux")]
            crate::configure_process_group(command.as_std_mut());
            command
        }
    }

    #[tokio::test]
    async fn terminate_kills_and_reaps_the_child() {
        let child = sleeper().spawn().unwrap();
        let pid = child.id().unwrap_or(0);
        let supervisor = ProcessSupervisor::from_child(child, pid);
        // The settlement is consumed and checked (R5): a killable child
        // must confirm, not merely "probably died".
        let outcome = supervisor.terminate().await;
        assert_eq!(outcome, ProcessReapOutcome::Confirmed);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            supervisor.pid(),
            0,
            "reap must clear pid so Drop cannot kill a reused pid"
        );
        let mut child = supervisor.child.lock().await;
        assert!(
            child.try_wait().unwrap().is_some(),
            "terminate must reap so the child is not left running"
        );
    }

    /// A child that was never made a process-group leader must still die
    /// when the group kill fails and the child lock is already held —
    /// reap escalates to kill_tree while holding that lock, so the old
    /// try_lock fallback silently skipped the direct child (PROCESS-02).
    #[cfg(unix)]
    #[tokio::test]
    async fn kill_tree_falls_back_to_a_direct_kill_without_the_child_lock() {
        let mut command = tokio::process::Command::new("sleep");
        command
            .arg("20")
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // No process_group(0): the negative-pid group kill will fail with
        // ESRCH and the fallback must take over.
        let child = command.spawn().unwrap();
        let pid = child.id().unwrap_or(0);
        let supervisor = ProcessSupervisor::from_child(child, pid);
        // Hold the child lock across the kill: reap escalates to
        // kill_tree while holding that lock, so the fallback must work
        // without taking it.
        let held = supervisor.child.lock().await;
        supervisor.kill_tree();
        drop(held);
        // A SIGKILLed child is a zombie until its parent waits on it, so
        // the death assertion is only meaningful after the reap.
        #[cfg(target_os = "linux")]
        assert_eq!(
            supervisor.reap().await,
            ProcessReapOutcome::Unconfirmed,
            "direct root kill is not a complete receipt for an unowned group"
        );
        #[cfg(not(target_os = "linux"))]
        assert_eq!(supervisor.reap().await, ProcessReapOutcome::Confirmed);
        assert!(
            !crate::lifecycle::process_is_running(pid),
            "the direct-child fallback must kill a non-group-leader child"
        );
    }

    #[tokio::test]
    async fn drop_kills_the_child_tree() {
        let child = sleeper().spawn().unwrap();
        let pid = child.id().unwrap_or(0);
        assert_ne!(pid, 0, "sleeper must report a pid");
        drop(ProcessSupervisor::from_child(child, pid));
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(
            !crate::lifecycle::process_is_running(pid),
            "dropping the supervisor must kill the child, not orphan it"
        );
    }

    /// R5 seam proof: `Unconfirmed` is a reachable outcome without an
    /// unkillable process. A supervisor armed with pid 0 cannot kill
    /// (`kill_process_tree` and the unix group-kill both no-op on 0), so
    /// both bounded waits time out while the real child (kept alive by
    /// `kill_on_drop`) is still running. The injected grace keeps the test
    /// fast; production always waits out `REAP_GRACE`.
    #[tokio::test]
    async fn an_unobservable_kill_reports_unconfirmed() {
        let child = sleeper().spawn().unwrap();
        let real_pid = child.id().unwrap_or(0);
        assert_ne!(real_pid, 0, "sleeper must report a pid");
        // The armed pid is 0: kill_tree is a documented no-op for it.
        let supervisor = ProcessSupervisor::from_child(child, 0);
        let outcome = supervisor.reap_with_grace(Duration::from_millis(100)).await;
        assert_eq!(
            outcome,
            ProcessReapOutcome::Unconfirmed,
            "a kill whose exit was never observed must report Unconfirmed"
        );
        assert!(
            crate::lifecycle::process_is_running(real_pid),
            "the unconfirmed report must not claim an exit the waits never saw"
        );
        // The armed pid stayed in place: Drop keeps kill responsibility
        // (here via kill_on_drop on the real child).
        drop(supervisor);
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(
            !crate::lifecycle::process_is_running(real_pid),
            "dropping the unconfirmed supervisor must still kill the child"
        );
    }
}
