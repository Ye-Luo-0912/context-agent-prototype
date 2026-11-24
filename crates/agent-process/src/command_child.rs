//! One native command's containment and bounded settlement. This utility owns
//! process resources only; callers retain task, approval and effect authority.

use crate::ProcessCleanupOutcome;
use agent_contracts::{AgentError, AgentResult};
use std::path::Path;
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdout, Command, ExitStatus};
use std::time::{Duration, Instant};

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
use crate::{CgroupIdentity, VerificationCgroupParent};

pub struct CommandChild {
    #[cfg(not(windows))]
    child: Child,
    #[cfg(windows)]
    child: WindowsChild,
    #[cfg(windows)]
    job: crate::host::JobObject,
    #[cfg(windows)]
    quota: Option<crate::WindowsQuotaVolume>,
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    _read_rules: Option<std::sync::Arc<crate::landlock::ReadRules>>,
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    cgroup: Option<crate::verification_cgroup::Cgroup>,
    resource_usage: Option<OfflineResourceUsage>,
    pid: u32,
    settled: bool,
    signalled: bool,
}

#[cfg(windows)]
enum WindowsChild {
    Standard(Child),
    Verification(crate::windows_offline::OfflineProcess),
}

#[cfg(windows)]
impl WindowsChild {
    fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        match self {
            Self::Standard(child) => child.try_wait(),
            Self::Verification(child) => child.try_wait(),
        }
    }

    fn kill(&mut self) -> std::io::Result<()> {
        match self {
            Self::Standard(child) => child.kill(),
            Self::Verification(child) => child.kill(),
        }
    }
}

/// Host-selected inputs for an offline command. The workspace is readable,
/// and explicitly listed toolchain roots may also contain executables.
pub struct OfflineReadScope<'a> {
    pub workspace: &'a Path,
    pub state_dir: &'a Path,
    pub roots: &'a [PathBuf],
    /// A separate durable state home used by offline acceptance.
    pub resource_state: Option<&'a Path>,
}

/// Kernel limits for one offline command and its descendants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OfflineResourceLimits {
    /// CPU bandwidth in thousandths of one CPU.
    pub cpu_millis: u32,
    pub memory_bytes: u64,
    pub max_tasks: u32,
    /// Optional limit on one regular file, inherited by each task.
    pub max_file_bytes: Option<u64>,
    /// Optional capacity of a private temporary filesystem for this command.
    pub max_scratch_bytes: Option<u64>,
}

impl OfflineResourceLimits {
    pub fn validate(self) -> Result<(), &'static str> {
        if self.cpu_millis < 10
            || self.memory_bytes == 0
            || self.max_tasks == 0
            || self
                .max_file_bytes
                .is_some_and(|bytes| bytes == 0 || bytes > i64::MAX as u64)
        {
            return Err(
                "resource limits require at least 10 cpu_millis, positive memory_bytes and max_tasks, and a positive max_file_bytes if set",
            );
        }
        if self
            .max_scratch_bytes
            .is_some_and(|bytes| bytes == 0 || bytes > i64::MAX as u64)
        {
            return Err("max_scratch_bytes must be a positive byte count within the Linux limit");
        }
        Ok(())
    }
}

/// Observed kernel events from a fresh, per-command cgroup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OfflineResourceUsage {
    pub cpu_throttled_periods: u64,
    pub oom_kills: u64,
    pub task_limit_hits: u64,
}

impl CommandChild {
    /// Starts a least-privileged Windows AppContainer in a kill-on-close Job.
    #[cfg(windows)]
    pub fn spawn_windows_offline(
        command: &Command,
        container: &crate::WindowsVerificationContainer,
        limits: Option<OfflineResourceLimits>,
    ) -> AgentResult<Self> {
        if let Some(limits) = limits {
            limits
                .validate()
                .map_err(|reason| AgentError::InvalidRequest(reason.into()))?;
        }
        let job = crate::host::create_named_job_object(
            &crate::ProcessSandbox {
                process_limit: limits.map_or(0, |limits| u64::from(limits.max_tasks)),
                ..Default::default()
            },
            Some(&container.job_name()),
        )?;
        if let Some(limits) = limits {
            crate::windows_offline::apply_limits(job.raw_handle(), limits).map_err(|error| {
                AgentError::InvalidRequest(format!(
                    "configure Windows verification Job limits: {error}"
                ))
            })?;
        }
        let quota = limits
            .filter(|limits| limits.max_file_bytes.is_some() || limits.max_scratch_bytes.is_some())
            .map(|limits| container.mount_quota(limits))
            .transpose()
            .map_err(|error| {
                AgentError::Tool(format!("mount Windows verification hard quota: {error}"))
            })?;
        let process = crate::windows_offline::OfflineProcess::spawn(
            command,
            container,
            job.raw_handle(),
            quota.is_some(),
        )
        .map_err(|error| {
            AgentError::Tool(format!("start Windows verification AppContainer: {error}"))
        })?;
        Ok(Self {
            pid: process.pid,
            child: WindowsChild::Verification(process),
            job,
            quota,
            resource_usage: None,
            settled: false,
            signalled: false,
        })
    }

    /// Starts a Linux verification command with Landlock and seccomp in place
    /// before the target runs. Only the caller-owned scratch root is writable.
    pub fn spawn_offline(command: Command, scratch: &Path) -> AgentResult<Self> {
        Self::spawn_with_offline_policy(command, scratch, None)
    }

    /// Adds an allowlist for file reads and execution to the offline command.
    pub fn spawn_read_confined(
        command: Command,
        scratch: &Path,
        scope: OfflineReadScope<'_>,
    ) -> AgentResult<Self> {
        Self::spawn_with_offline_policy(command, scratch, Some(scope))
    }

    /// Binds a new leaf to its durable reservation before any child runs.
    /// The reservation owner is responsible for cleanup if launch fails.
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    pub fn spawn_with_resource_limits(
        mut command: Command,
        scratch: &Path,
        read_scope: Option<OfflineReadScope<'_>>,
        parent: &VerificationCgroupParent,
        name: &str,
        limits: OfflineResourceLimits,
        bind: impl FnOnce(CgroupIdentity) -> AgentResult<()>,
    ) -> AgentResult<Self> {
        let group = crate::verification_cgroup::Cgroup::new(parent, name, scratch, limits)
            .map_err(|error| {
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    return AgentError::RecoveryRequired(format!(
                        "reserved verification cgroup {name} already exists"
                    ));
                }
                AgentError::InvalidRequest(format!(
                    "cannot configure verification resource limits: {error}"
                ))
            })?;
        let identity = group.identity().map_err(|error| {
            AgentError::Io(format!("read verification cgroup identity: {error}"))
        })?;
        bind(identity)?;
        let join = group.open_membership().map_err(|error| {
            AgentError::InvalidRequest(format!("open verification cgroup membership: {error}"))
        })?;
        let read_rules = crate::offline_command::configure(
            &mut command,
            scratch,
            read_scope,
            Some(join),
            limits.max_file_bytes,
            limits.max_scratch_bytes,
        )
        .map_err(|error| {
            AgentError::InvalidRequest(format!("cannot configure offline verification: {error}"))
        })?;
        let message = if limits.max_scratch_bytes.is_some() {
            "start offline verification with a private scratch quota"
        } else {
            "start offline verification"
        };
        let child = command
            .spawn()
            .map_err(|error| AgentError::Tool(format!("{message}: {error}")))?;
        let mut child = Self::from_child(child);
        child._read_rules = read_rules;
        child.cgroup = Some(group);
        Ok(child)
    }

    fn spawn_with_offline_policy(
        mut command: Command,
        scratch: &Path,
        read_scope: Option<OfflineReadScope<'_>>,
    ) -> AgentResult<Self> {
        #[cfg(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        {
            let read_rules = crate::offline_command::configure(
                &mut command,
                scratch,
                read_scope,
                None,
                None,
                None,
            )
            .map_err(|error| {
                AgentError::InvalidRequest(format!(
                    "cannot configure offline verification: {error}"
                ))
            })?;
            let child = command.spawn().map_err(|error| {
                AgentError::Tool(format!("start offline verification: {error}"))
            })?;
            let mut child = Self::from_child(child);
            child._read_rules = read_rules;
            Ok(child)
        }
        #[cfg(not(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )))]
        {
            let _ = (&mut command, scratch, read_scope);
            Err(AgentError::InvalidRequest(
                "offline verification requires x86_64 or aarch64 Linux with Landlock and seccomp"
                    .into(),
            ))
        }
    }

    pub fn id(&self) -> u32 {
        self.pid
    }
    pub fn spawn(command: &mut Command) -> AgentResult<Self> {
        #[cfg(windows)]
        let (child, job) = {
            let job = crate::host::create_required_job_object(&crate::ProcessSandbox::default())?;
            let child = crate::contained_spawn::spawn_contained(command, Some(job.raw_handle()))
                .map_err(|error| match &error {
                    crate::contained_spawn::ContainedSpawnError::Containment(failure)
                        if !failure.death_confirmed() =>
                    {
                        AgentError::RecoveryRequired(error.to_string())
                    }
                    _ => AgentError::Tool(error.to_string()),
                })?;
            (child, job)
        };
        #[cfg(target_os = "linux")]
        let child = {
            crate::configure_process_group(command);
            command
                .spawn()
                .map_err(|error| AgentError::Tool(format!("spawn contained command: {error}")))?
        };
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            let _ = command;
            return Err(AgentError::InvalidRequest(
                "native command containment requires Windows or Linux".into(),
            ));
        }
        #[cfg(any(windows, target_os = "linux"))]
        Ok(Self::from_child(
            child,
            #[cfg(windows)]
            job,
        ))
    }

    #[cfg(any(windows, target_os = "linux"))]
    fn from_child(child: Child, #[cfg(windows)] job: crate::host::JobObject) -> Self {
        Self {
            pid: child.id(),
            #[cfg(not(windows))]
            child,
            #[cfg(windows)]
            child: WindowsChild::Standard(child),
            #[cfg(windows)]
            job,
            #[cfg(windows)]
            quota: None,
            #[cfg(all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            ))]
            _read_rules: None,
            #[cfg(all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            ))]
            cgroup: None,
            resource_usage: None,
            settled: false,
            signalled: false,
        }
    }

    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        #[cfg(windows)]
        return match &mut self.child {
            WindowsChild::Standard(child) => child.stdout.take(),
            WindowsChild::Verification(child) => child.stdout.take(),
        };
        #[cfg(not(windows))]
        self.child.stdout.take()
    }
    pub fn take_stderr(&mut self) -> Option<ChildStderr> {
        #[cfg(windows)]
        return match &mut self.child {
            WindowsChild::Standard(child) => child.stderr.take(),
            WindowsChild::Verification(child) => child.stderr.take(),
        };
        #[cfg(not(windows))]
        self.child.stderr.take()
    }

    pub fn resource_usage(&self) -> Option<OfflineResourceUsage> {
        self.resource_usage
    }

    /// Linux observes exit without reaping the leader: its reserved pid keeps
    /// the process-group identity valid until descendant termination is issued.
    pub fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        #[cfg(target_os = "linux")]
        {
            if self.settled {
                return self.child.try_wait();
            }
            crate::linux_group::peek_child_exit(self.pid)
        }
        #[cfg(not(target_os = "linux"))]
        self.child.try_wait()
    }

    fn signal(&mut self, deadline: Instant) -> std::io::Result<()> {
        if self.signalled {
            return Ok(());
        }
        #[cfg(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        if let Some(group) = &self.cgroup {
            group.kill()?;
            self.signalled = true;
            return Ok(());
        }
        #[cfg(windows)]
        self.job
            .request_termination(deadline.into())
            .map_err(std::io::Error::other)?;
        #[cfg(not(windows))]
        let _ = deadline;
        #[cfg(target_os = "linux")]
        if unsafe { libc::kill(-(self.pid as i32), libc::SIGKILL) } != 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
        self.signalled = true;
        Ok(())
    }

    fn tree_empty(&self, deadline: Instant) -> std::io::Result<bool> {
        #[cfg(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        if let Some(group) = &self.cgroup {
            return group.is_empty();
        }
        #[cfg(windows)]
        {
            self.job.cleanup_confirmed(deadline)
        }
        #[cfg(target_os = "linux")]
        {
            let _ = deadline;
            crate::linux_group::process_group_is_empty_until(self.pid, deadline)
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            let _ = deadline;
            Err(std::io::Error::other(
                "native command containment unavailable",
            ))
        }
    }

    #[must_use = "unconfirmed native cleanup must keep the caller's result failed"]
    pub fn terminate(&mut self, grace: Duration) -> ProcessCleanupOutcome {
        if self.settled {
            return ProcessCleanupOutcome::AlreadyExited;
        }
        let deadline = Instant::now() + grace.min(Duration::from_secs(5));
        if let Err(error) = self.signal(deadline) {
            return ProcessCleanupOutcome::Unconfirmed {
                reason: error.to_string(),
            };
        }
        loop {
            match (self.try_wait(), self.tree_empty(deadline)) {
                (Ok(Some(_)), Ok(true)) => {
                    #[cfg(all(
                        target_os = "linux",
                        any(target_arch = "x86_64", target_arch = "aarch64")
                    ))]
                    if let Some(group) = &self.cgroup {
                        match group.finish() {
                            Ok(usage) => self.resource_usage = usage,
                            Err(error) => {
                                return ProcessCleanupOutcome::Unconfirmed {
                                    reason: format!("remove settled verification cgroup: {error}"),
                                };
                            }
                        }
                        self.cgroup = None;
                    }
                    #[cfg(target_os = "linux")]
                    if !matches!(self.child.try_wait(), Ok(Some(_))) {
                        return ProcessCleanupOutcome::Unconfirmed {
                            reason: "final native root reap was not confirmed".into(),
                        };
                    }
                    self.settled = true;
                    #[cfg(windows)]
                    drop(self.quota.take());
                    #[cfg(all(
                        target_os = "linux",
                        any(target_arch = "x86_64", target_arch = "aarch64")
                    ))]
                    drop(self._read_rules.take());
                    return ProcessCleanupOutcome::ExitConfirmed;
                }
                (Err(error), _) | (_, Err(error)) => {
                    return ProcessCleanupOutcome::Unconfirmed {
                        reason: error.to_string(),
                    };
                }
                _ => {}
            }
            if Instant::now() >= deadline {
                return ProcessCleanupOutcome::Unconfirmed {
                    reason:
                        "native command tree exit was not confirmed before the cleanup deadline"
                            .into(),
                };
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for CommandChild {
    fn drop(&mut self) {
        if !self.settled && !self.signalled {
            let _ = self.signal(Instant::now() + Duration::from_secs(2));
            let _ = self.child.kill();
            let _ = self.child.try_wait();
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn incomplete_group_observation_does_not_release_the_native_root() {
        let mut command = Command::new("sleep");
        command.arg("30").stdout(std::process::Stdio::null());
        let mut child = CommandChild::spawn(&mut command).unwrap();
        let pid = child.id();
        let identity = crate::capture_process_identity(pid).unwrap();
        crate::linux_group::INJECT_FAILURE.with(|flag| flag.set(true));
        assert!(matches!(
            child.terminate(Duration::from_secs(1)),
            ProcessCleanupOutcome::Unconfirmed { .. }
        ));
        let deadline = Instant::now() + Duration::from_secs(2);
        while child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            crate::capture_process_identity(pid).unwrap(),
            identity,
            "an incomplete observation must keep the exact root reserved"
        );
        assert_eq!(
            child.terminate(Duration::from_secs(1)),
            ProcessCleanupOutcome::ExitConfirmed
        );
        assert!(
            child.try_wait().unwrap().is_some(),
            "settled status remains readable"
        );
    }

    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    #[test]
    fn offline_spawn_closes_high_inherited_descriptors() {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

        const CHILD: &str = "AGENT_PROCESS_TEST_OFFLINE_FD_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let status = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "command_child::tests::offline_spawn_closes_high_inherited_descriptors",
                ])
                .env(CHILD, "1")
                .status()
                .unwrap();
            assert!(status.success());
        } else {
            let outside = tempfile::NamedTempFile::new().unwrap();
            let raw = unsafe { libc::fcntl(outside.as_raw_fd(), libc::F_DUPFD, 4096) };
            assert!(raw >= 4096, "{}", std::io::Error::last_os_error());
            let _inherited = unsafe { OwnedFd::from_raw_fd(raw) };
            let scratch = tempfile::tempdir().unwrap();
            let mut command = Command::new("/bin/sh");
            command.args(["-c", &format!("test ! -e /proc/self/fd/{raw}")]);
            let mut child = CommandChild::spawn_offline(command, scratch.path()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            let status = loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break status;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(10));
            };
            assert_eq!(
                child.terminate(Duration::from_secs(1)),
                ProcessCleanupOutcome::ExitConfirmed
            );
            assert!(status.success());
        }
    }
}
