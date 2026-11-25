use std::path::{Component, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::Duration;

use agent_contracts::{AgentError, AgentResult};
use agent_process::{
    CommandChild, OfflineReadScope, OfflineResourceLimits, OfflineResourceUsage,
    ProcessCleanupOutcome,
};
use agent_workspace::Workspace;
use serde::{Deserialize, Serialize};

#[cfg(windows)]
pub(crate) mod windows;

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
use crate::supervision::verification::Reservation;

const VERIFICATION_CGROUP_PARENT: &str = "AGENT_VERIFICATION_CGROUP_PARENT";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationResourceUsage {
    pub cpu_throttled_periods: u64,
    pub oom_kills: u64,
    pub task_limit_hits: u64,
}

impl From<OfflineResourceUsage> for VerificationResourceUsage {
    fn from(usage: OfflineResourceUsage) -> Self {
        Self {
            cpu_throttled_periods: usage.cpu_throttled_periods,
            oom_kills: usage.oom_kills,
            task_limit_hits: usage.task_limit_hits,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationResources {
    pub cpu_millis: u32,
    pub memory_bytes: u64,
    pub max_tasks: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_file_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_scratch_bytes: Option<u64>,
}

impl VerificationResources {
    pub(crate) fn validate(self, sandbox: VerificationSandbox) -> Result<(), String> {
        if sandbox.is_default() {
            return Err("resources require an offline sandbox".into());
        }
        self.limits().validate().map_err(str::to_owned)
    }

    fn limits(self) -> OfflineResourceLimits {
        OfflineResourceLimits {
            cpu_millis: self.cpu_millis,
            memory_bytes: self.memory_bytes,
            max_tasks: self.max_tasks,
            max_file_bytes: self.max_file_bytes,
            max_scratch_bytes: self.max_scratch_bytes,
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn cgroup_parent() -> AgentResult<PathBuf> {
    let parent = std::env::var_os(VERIFICATION_CGROUP_PARENT).map(PathBuf::from).ok_or_else(|| {
        AgentError::InvalidRequest(format!("verification resources require a delegated cgroup v2 path in {VERIFICATION_CGROUP_PARENT}"))
    })?;
    if !parent.is_absolute() || parent.components().any(|part| part == Component::ParentDir) {
        return Err(AgentError::InvalidRequest(format!(
            "{VERIFICATION_CGROUP_PARENT} must be an absolute cgroup path without parent traversal"
        )));
    }
    Ok(parent)
}

/// Host recipe setting. It is part of the recipe identity and never read
/// from model arguments.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationSandbox {
    #[default]
    Host,
    LinuxOffline,
    LinuxOfflineReadConfined,
    WindowsOfflineReadConfined,
}

impl VerificationSandbox {
    pub(crate) fn is_default(&self) -> bool {
        *self == Self::Host
    }

    pub(crate) fn bind_policy_revision(self, identity: &mut serde_json::Value) {
        if self == Self::WindowsOfflineReadConfined {
            identity["sandbox_policy_revision"] = serde_json::json!(2);
        }
    }

    pub(crate) fn validate_platform(self) -> Result<(), String> {
        if self == Self::WindowsOfflineReadConfined {
            return if cfg!(windows) {
                Ok(())
            } else {
                Err("windows_offline_read_confined requires a Windows host".into())
            };
        }
        if self != Self::Host
            && !cfg!(all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            ))
        {
            return Err(format!(
                "sandbox {} requires a Linux host on x86_64 or aarch64",
                self.name()
            ));
        }
        Ok(())
    }

    fn name(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::LinuxOffline => "linux_offline",
            Self::LinuxOfflineReadConfined => "linux_offline_read_confined",
            Self::WindowsOfflineReadConfined => "windows_offline_read_confined",
        }
    }

    pub(crate) fn validate_read_roots(self, roots: &[PathBuf]) -> Result<(), String> {
        if roots.is_empty() {
            return Ok(());
        }
        if !matches!(
            self,
            Self::LinuxOfflineReadConfined | Self::WindowsOfflineReadConfined
        ) {
            return Err("sandbox_read_roots requires a read-confined profile".into());
        }
        if roots.len() > 32
            || roots.iter().any(|path| {
                !path.is_absolute()
                    || path.as_os_str().len() > 4096
                    || !path
                        .components()
                        .any(|part| matches!(part, Component::Normal(_)))
                    || path.components().any(|part| part == Component::ParentDir)
            })
        {
            return Err("sandbox_read_roots requires up to 32 absolute non-root paths without parent traversal".into());
        }
        Ok(())
    }
}

pub(crate) struct VerificationChild {
    pub(crate) child: CommandChild,
    scratch: Option<VerificationScratch>,
}

enum VerificationScratch {
    Temporary(tempfile::TempDir),
    #[cfg(windows)]
    Windows {
        reservation: windows::Reservation,
        profile_temp: PathBuf,
    },
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    Reserved(Reservation),
}

impl VerificationScratch {
    fn path(&self) -> PathBuf {
        match self {
            Self::Temporary(scratch) => scratch.path().to_path_buf(),
            #[cfg(windows)]
            Self::Windows { profile_temp, .. } => profile_temp.clone(),
            #[cfg(all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            ))]
            Self::Reserved(reservation) => reservation.scratch(),
        }
    }

    fn finish(self) -> std::io::Result<()> {
        match self {
            Self::Temporary(mut scratch) => {
                scratch.disable_cleanup(false);
                scratch.close()
            }
            #[cfg(windows)]
            Self::Windows { reservation, .. } => reservation.finish(),
            #[cfg(all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "aarch64")
            ))]
            Self::Reserved(reservation) => reservation.finish_scratch(),
        }
    }
}

pub(crate) struct VerificationExit {
    pub(crate) status: Option<ExitStatus>,
    pub(crate) resources: Option<VerificationResourceUsage>,
}

impl VerificationChild {
    pub(crate) fn spawn(
        command: Command,
        sandbox: VerificationSandbox,
        read_roots: &[PathBuf],
        resources: Option<VerificationResources>,
        workspace: &Workspace,
    ) -> AgentResult<Self> {
        Self::spawn_with_resource_state(
            command,
            sandbox,
            read_roots,
            resources,
            workspace,
            workspace.state_dir(),
            None,
        )
    }

    pub(crate) fn spawn_with_resource_state(
        mut command: Command,
        sandbox: VerificationSandbox,
        read_roots: &[PathBuf],
        resources: Option<VerificationResources>,
        workspace: &Workspace,
        resource_state: &std::path::Path,
        delivery_candidate: Option<&std::path::Path>,
    ) -> AgentResult<Self> {
        sandbox
            .validate_platform()
            .map_err(AgentError::InvalidRequest)?;
        sandbox
            .validate_read_roots(read_roots)
            .map_err(AgentError::InvalidRequest)?;
        if let Some(limits) = resources {
            limits
                .validate(sandbox)
                .map_err(AgentError::InvalidRequest)?;
        }
        if sandbox.is_default() {
            return Ok(Self {
                child: CommandChild::spawn(&mut command)?,
                scratch: None,
            });
        }
        #[cfg(windows)]
        if sandbox == VerificationSandbox::WindowsOfflineReadConfined {
            return windows::spawn(command, read_roots, resources, workspace, resource_state);
        }

        let read_scope =
            (sandbox == VerificationSandbox::LinuxOfflineReadConfined).then(|| OfflineReadScope {
                workspace: workspace.root(),
                state_dir: workspace.state_dir(),
                roots: read_roots,
                resource_state: (resources.is_some() && resource_state != workspace.state_dir())
                    .then_some(resource_state),
            });
        #[cfg(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        if let Some(limits) = resources {
            return Self::spawn_reserved(
                command,
                read_scope,
                limits,
                resource_state,
                delivery_candidate,
            );
        }
        #[cfg(not(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )))]
        let _ = (resource_state, delivery_candidate);

        let mut builder = tempfile::Builder::new();
        builder.prefix("agent-verification-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let mut scratch = builder.tempdir().map_err(|error| {
            AgentError::Io(format!("create offline verification scratch: {error}"))
        })?;
        let scratch_path = scratch.path().canonicalize().map_err(|error| {
            AgentError::Io(format!("resolve offline verification scratch: {error}"))
        })?;
        configure_scratch_environment(&mut command, &scratch_path);
        // Until whole-tree settlement is observed, keep its directory
        // available for recovery even if the caller's future is dropped.
        scratch.disable_cleanup(true);
        let result = match read_scope {
            Some(scope) => CommandChild::spawn_read_confined(command, &scratch_path, scope),
            None => CommandChild::spawn_offline(command, &scratch_path),
        };
        match result {
            Ok(child) => Ok(Self {
                child,
                scratch: Some(VerificationScratch::Temporary(scratch)),
            }),
            Err(error) => {
                if !matches!(error, AgentError::RecoveryRequired(_)) {
                    scratch.disable_cleanup(false);
                }
                Err(error)
            }
        }
    }

    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    fn spawn_reserved(
        mut command: Command,
        read_scope: Option<OfflineReadScope<'_>>,
        resources: VerificationResources,
        resource_state: &std::path::Path,
        delivery_candidate: Option<&std::path::Path>,
    ) -> AgentResult<Self> {
        let parent =
            agent_process::VerificationCgroupParent::open(&cgroup_parent()?).map_err(|error| {
                AgentError::InvalidRequest(format!("open delegated verification cgroup: {error}"))
            })?;
        let mut reservation = Reservation::create(resource_state, &parent)?;
        let path = reservation.scratch();
        configure_scratch_environment(&mut command, &path);
        let name = reservation.name().to_owned();
        reservation.create_scratch().map_err(|error| {
            AgentError::Io(format!("create reserved verification scratch: {error}"))
        })?;
        let result = CommandChild::spawn_with_resource_limits(
            command,
            &path,
            read_scope,
            &parent,
            &name,
            resources.limits(),
            |identity| reservation.bind(identity, delivery_candidate),
        );
        match result {
            Ok(child) => Ok(Self {
                child,
                scratch: Some(VerificationScratch::Reserved(reservation)),
            }),
            Err(error @ AgentError::RecoveryRequired(_)) => Err(error),
            Err(error) => {
                reservation.finish(std::time::Instant::now() + Duration::from_secs(5)).map_err(|cleanup| {
                    AgentError::RecoveryRequired(format!("verification failed to start ({error}); cleanup of {name} was not confirmed: {cleanup}"))
                })?;
                Err(error)
            }
        }
    }

    pub(crate) fn settle(&mut self, grace: Duration) -> AgentResult<VerificationExit> {
        match self.child.terminate(grace) {
            ProcessCleanupOutcome::ExitConfirmed | ProcessCleanupOutcome::AlreadyExited => {
                if let Some(scratch) = self.scratch.take() {
                    let path = scratch.path();
                    scratch.finish().map_err(|error| {
                        AgentError::RecoveryRequired(format!(
                            "remove settled verification scratch {}: {error}",
                            path.display()
                        ))
                    })?;
                }
                let status = self.child.try_wait().map_err(|error| {
                    AgentError::RecoveryRequired(format!(
                        "verification exit could not be observed: {error}"
                    ))
                })?;
                Ok(VerificationExit {
                    status,
                    resources: self.child.resource_usage().map(Into::into),
                })
            }
            outcome => {
                let retained = self.scratch.as_ref().map_or_else(String::new, |scratch| {
                    format!("; scratch retained at {}", scratch.path().display())
                });
                Err(AgentError::RecoveryRequired(format!(
                    "verification process cleanup not confirmed: {outcome:?}{retained}"
                )))
            }
        }
    }
}

fn configure_scratch_environment(command: &mut Command, scratch: &std::path::Path) {
    for variable in [
        "TMPDIR",
        "TMP",
        "TEMP",
        "CARGO_TARGET_DIR",
        "XDG_CACHE_HOME",
    ] {
        command.env(variable, scratch);
    }
    // A clean environment still needs a default for tools that spawn executables.
    if !command.get_envs().any(|(key, _)| key == "PATH") {
        command.env("PATH", "/usr/bin:/bin");
    }
    command.env_remove(VERIFICATION_CGROUP_PARENT);
}
