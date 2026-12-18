//! Windows verification staging and recovery. A reservation owns one Job,
//! one AppContainer profile, and the corresponding private directory.
use super::{VerificationChild, VerificationResources, VerificationScratch};
use agent_contracts::{AgentError, AgentResult};
use agent_process::{CommandChild, WindowsVerificationContainer};
use agent_workspace::Workspace;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use uuid::Uuid;

// Both the verifier's cwd and its staged interpreter count toward legacy
// path limits. Keep new reservations compact and recover old ones in place.
const DIRECTORY: &str = "wv";
const LEGACY_DIRECTORY: &str = "windows-verification";
const DELIVERY_CANDIDATE: &str = "windows-delivery-candidate";
const RESERVATION: &[u8] = b"context-agent.windows-verification.v1\n";
const QUOTA_RESERVATION: &[u8] = b"context-agent.windows-verification.quota.v1\n";
const SHORT_RESERVATION: &[u8] = b"context-agent.windows-verification.short.v2\n";
const SHORT_QUOTA_RESERVATION: &[u8] = b"context-agent.windows-verification.short.quota.v2\n";
const RESERVATION_KINDS: [(&[u8], bool, bool); 4] = [
    (RESERVATION, false, false),
    (QUOTA_RESERVATION, true, false),
    (SHORT_RESERVATION, false, true),
    (SHORT_QUOTA_RESERVATION, true, true),
];
// Leave room for staged executables under the limit for native process launch.
const STAGING_PATH_BUDGET: usize = 240;
const MAX_RESERVATIONS: usize = 1024;

pub(super) struct Reservation {
    identity: Uuid,
    base: PathBuf,
    staging_base: PathBuf,
    marker: PathBuf,
    quota: bool,
    _lock: File,
}

impl Reservation {
    fn create(state: &Path, quota: bool) -> io::Result<Self> {
        let base = state.join(DIRECTORY);
        match fs::create_dir(&base) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let base = plain_directory(&base)?;
        let identity = Uuid::new_v4();
        let leaf = identity.simple().to_string();
        let short = base.join(&leaf).as_os_str().encode_wide().count() > STAGING_PATH_BUDGET;
        let staging_base = if short {
            short_staging_base(&base, true)?
        } else {
            base.clone()
        };
        if staging_base.join(&leaf).as_os_str().encode_wide().count() > STAGING_PATH_BUDGET {
            return Err(io::Error::other(
                "Windows private verification staging path is too long for process launch",
            ));
        }
        let (kind, _, _) = RESERVATION_KINDS
            .iter()
            .find(|(_, with_quota, with_short_base)| {
                (*with_quota, *with_short_base) == (quota, short)
            })
            .expect("all verification reservation kinds are registered");
        let marker = base.join(format!("{}.lock", identity.simple()));
        let mut lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&marker)?;
        lock.try_lock().map_err(io::Error::from)?;
        lock.write_all(kind)?;
        lock.sync_all()?;
        let reservation = Self {
            identity,
            base,
            staging_base,
            marker,
            quota,
            _lock: lock,
        };
        WindowsVerificationContainer::create_private_staging(&reservation.path())?;
        Ok(reservation)
    }

    pub(super) fn path(&self) -> PathBuf {
        self.staging_base.join(self.identity.simple().to_string())
    }

    pub(super) fn finish(self) -> io::Result<()> {
        self.finish_until(Instant::now() + Duration::from_secs(3))
    }

    fn finish_until(self, deadline: Instant) -> io::Result<()> {
        WindowsVerificationContainer::settle_job(self.identity, deadline).map_err(|error| {
            io::Error::other(format!("confirm Windows verification Job exit: {error}"))
        })?;
        if self.quota {
            WindowsVerificationContainer::unlink_quota_mount(self.identity)?;
        }
        remove_owned_directory(&self.staging_base, &self.path(), deadline).map_err(|error| {
            io::Error::other(format!("remove Windows verification staging: {error}"))
        })?;
        WindowsVerificationContainer::delete(self.identity).map_err(|error| {
            io::Error::other(format!("remove Windows verification profile: {error}"))
        })?;
        remove_marker(&self.marker).map_err(|error| {
            io::Error::other(format!("retire Windows verification marker: {error}"))
        })
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let _ = self._lock.unlock();
    }
}

fn plain_directory(path: &Path) -> io::Result<PathBuf> {
    const REPARSE_POINT: u32 = 0x400;
    let facts = fs::symlink_metadata(path)?;
    if !facts.is_dir() || facts.file_attributes() & REPARSE_POINT != 0 {
        return Err(io::Error::other(
            "Windows verification requires a non-reparse directory",
        ));
    }
    path.canonicalize()
}

fn short_staging_base(reservation_dir: &Path, create: bool) -> io::Result<PathBuf> {
    let local = WindowsVerificationContainer::local_app_data()?.canonicalize()?;
    let root = private_staging_subdirectory(local.join(".focus-agent-wv"), create)?;
    let identity = agent_contracts::ContentDigest::sha256_bytes(
        reservation_dir.as_os_str().as_encoded_bytes(),
    );
    private_staging_subdirectory(root.join(identity.to_string()), create)
}

fn private_staging_subdirectory(path: PathBuf, create: bool) -> io::Result<PathBuf> {
    if create {
        match WindowsVerificationContainer::create_private_staging(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    match plain_directory(&path) {
        Ok(base) if base == path => Ok(base),
        Ok(_) => Err(io::Error::other(
            "Windows staging directory escaped its account folder",
        )),
        Err(error) if !create && error.kind() == io::ErrorKind::NotFound => Ok(path),
        Err(error) => Err(error),
    }
}

fn remove_owned_directory(base: &Path, path: &Path, deadline: Instant) -> io::Result<()> {
    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
    };

    loop {
        match plain_directory(path) {
            Ok(resolved) if resolved.parent() == Some(base) && resolved == path => {}
            Ok(_) => {
                return Err(io::Error::other(
                    "Windows verification directory escaped its reservation",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        }
        match fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                // Image mappings and file-system scanners can still hold a
                // short-lived handle after Job termination. Keep the locked
                // reservation until the directory really disappears.
                let retry = error.raw_os_error().is_some_and(|code| {
                    [
                        ERROR_ACCESS_DENIED,
                        ERROR_LOCK_VIOLATION,
                        ERROR_SHARING_VIOLATION,
                    ]
                    .contains(&(code as u32))
                });
                let now = Instant::now();
                if !retry || now >= deadline {
                    return Err(error);
                }
                std::thread::sleep(Duration::from_millis(25).min(deadline - now));
            }
        }
    }
}

pub(crate) fn create_delivery_candidate(state: &Path) -> io::Result<PathBuf> {
    let candidate = plain_directory(state)?.join(DELIVERY_CANDIDATE);
    fs::create_dir(&candidate)?;
    Ok(candidate)
}

pub(crate) fn reconcile(
    state: &Path,
    deadline: Instant,
    include_candidate: bool,
) -> io::Result<usize> {
    let cleaned = reconcile_jobs(&state.join(DIRECTORY), deadline)?
        + reconcile_jobs(&state.join(LEGACY_DIRECTORY), deadline)?;
    if include_candidate {
        let state = match plain_directory(state) {
            Ok(path) => path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(cleaned),
            Err(error) => return Err(error),
        };
        remove_owned_directory(&state, &state.join(DELIVERY_CANDIDATE), deadline)?;
    }
    Ok(cleaned)
}

fn reconcile_jobs(directory: &Path, deadline: Instant) -> io::Result<usize> {
    let base = match plain_directory(directory) {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    let mut cleaned = 0;
    for (index, entry) in fs::read_dir(&base)?.enumerate() {
        if index >= MAX_RESERVATIONS || Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Windows verification reservation walk exceeded its bound",
            ));
        }
        let entry = entry?;
        let name = entry.file_name();
        let Some(identity) = name
            .to_str()
            .and_then(|name| name.strip_suffix(".lock"))
            .and_then(|name| {
                Uuid::try_parse(name)
                    .ok()
                    .filter(|id| id.simple().to_string() == name)
            })
        else {
            continue;
        };
        let marker = entry.path();
        let attributes = match fs::symlink_metadata(&marker) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if !attributes.is_file() || attributes.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other(
                "invalid Windows verification reservation marker",
            ));
        }
        let mut lock = match OpenOptions::new().read(true).write(true).open(&marker) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => continue,
            Err(TryLockError::Error(error)) => return Err(error),
        }
        let mut content = Vec::new();
        (&mut lock)
            .take(SHORT_QUOTA_RESERVATION.len() as u64 + 1)
            .read_to_end(&mut content)?;
        let Some((_, quota, short)) = RESERVATION_KINDS
            .iter()
            .copied()
            .find(|(kind, _, _)| *kind == content)
        else {
            // No resources start before the ownership marker is durable.
            // A truncated marker alone may be left by an interrupted reserve.
            if RESERVATION_KINDS
                .iter()
                .any(|(kind, _, _)| kind.starts_with(&content))
                && !base.join(identity.simple().to_string()).try_exists()?
            {
                remove_marker(&marker)?;
                continue;
            }
            return Err(io::Error::other(
                "unrecognized Windows verification reservation",
            ));
        };
        Reservation {
            identity,
            base: base.clone(),
            staging_base: if short {
                short_staging_base(&base, false)?
            } else {
                base.clone()
            },
            marker,
            quota,
            _lock: lock,
        }
        .finish_until(deadline)?;
        cleaned += 1;
    }
    Ok(cleaned)
}

fn remove_marker(marker: &Path) -> io::Result<()> {
    match fs::remove_file(marker) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub(super) fn spawn(
    command: Command,
    read_roots: &[PathBuf],
    resources: Option<VerificationResources>,
    workspace: &Workspace,
    state: &Path,
) -> AgentResult<VerificationChild> {
    let quota = resources.is_some_and(|limits| {
        limits.max_file_bytes.is_some() || limits.max_scratch_bytes.is_some()
    });
    let reservation = Reservation::create(state, quota)
        .map_err(|error| AgentError::Io(format!("reserve Windows verification: {error}")))?;
    match start(&reservation, &command, read_roots, resources, workspace) {
        Ok((child, profile_temp)) => Ok(VerificationChild {
            child,
            scratch: Some(VerificationScratch::Windows {
                reservation,
                profile_temp,
            }),
        }),
        Err(error @ AgentError::RecoveryRequired(_)) => Err(error),
        Err(error) => {
            reservation.finish().map_err(|cleanup| AgentError::RecoveryRequired(format!("Windows verification could not start ({error}); reservation cleanup failed: {cleanup}")))?;
            Err(error)
        }
    }
}

fn start(
    reservation: &Reservation,
    command: &Command,
    read_roots: &[PathBuf],
    resources: Option<VerificationResources>,
    workspace: &Workspace,
) -> AgentResult<(CommandChild, PathBuf)> {
    let container =
        WindowsVerificationContainer::create(reservation.identity).map_err(|error| {
            AgentError::Tool(format!("create Windows verification profile: {error}"))
        })?;
    let base = reservation.path();
    let scratch = container.scratch_directory().map_err(|error| {
        AgentError::Tool(format!(
            "locate Windows verification profile scratch: {error}"
        ))
    })?;
    let workspace_root = canonical(workspace.root())?;
    let state_root = canonical(workspace.state_dir())?;
    let session_state = reservation
        .base
        .parent()
        .expect("reservation is within session state");
    let exe = canonical(Path::new(command.get_program()))?;
    let builtin_unittest = crate::verification::python_unittest::matches_windows_driver(command);
    let mut inputs = Vec::with_capacity(read_roots.len() + 2);
    inputs.push(stage(
        &container,
        workspace_root.clone(),
        // CreateProcessW counts the reservation path toward its cwd limit.
        &base.join("w"),
        &state_root,
        None,
    )?);
    for (index, source) in read_roots.iter().enumerate() {
        let source = canonical(source)?;
        if !inputs.iter().any(|(root, _)| root == &source) {
            refuse_session_state(&source, &workspace_root, session_state)?;
            let scope = if builtin_unittest && exe.parent() == Some(source.as_path()) {
                Some(crate::verification::python_unittest::runtime_paths(&source, &exe)
                    .ok_or_else(|| AgentError::InvalidRequest("the builtin unittest runner needs a stageable CPython standard library".into()))?)
            } else {
                None
            };
            let input = stage(
                &container,
                source,
                &base.join(format!("r{index}")),
                &state_root,
                scope.as_ref(),
            )?;
            if let Some(scope) = &scope {
                crate::verification::python_unittest::write_windows_search_paths(
                    &input.1,
                    exe.file_name().expect("canonical program has a leaf"),
                    scope,
                    &inputs[0].1,
                )
                .map_err(|error| {
                    AgentError::Io(format!("configure staged Python search paths: {error}"))
                })?;
            }
            inputs.push(input);
        }
    }
    let system_root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .ok_or_else(|| {
            AgentError::InvalidRequest("SystemRoot is required for Windows verification".into())
        })?;
    let program = if let Some(staged) = map_path(&inputs, &exe) {
        staged
    } else if exe.starts_with(canonical(&system_root)?) {
        exe
    } else {
        refuse_session_state(&exe, &workspace_root, session_state)?;
        stage(&container, exe, &base.join("executable"), &state_root, None)?.1
    };
    if !program
        .extension()
        .is_some_and(|part| part.eq_ignore_ascii_case("exe"))
    {
        return Err(AgentError::InvalidRequest(
            "Windows verification requires an executable; pass scripts to their interpreter".into(),
        ));
    }
    let cwd = command
        .get_current_dir()
        .and_then(|path| path.canonicalize().ok())
        .and_then(|path| map_path(&inputs, &path))
        .ok_or_else(|| {
            AgentError::InvalidRequest(
                "Windows verification cwd is outside the staged workspace".into(),
            )
        })?;
    let mut confined = Command::new(program);
    confined
        .current_dir(cwd)
        .args(command.get_args().map(|arg| remap_arg(&inputs, arg)));
    confined.envs(
        command
            .get_envs()
            .filter_map(|(key, value)| value.map(|value| (key, remap_arg(&inputs, value)))),
    );
    let system_path = system_root.join("System32");
    let path = std::env::join_paths(
        inputs
            .iter()
            .filter(|(_, dest)| dest.is_dir())
            .map(|(_, dest)| dest)
            .chain([&system_path]),
    )
    .map_err(|error| {
        AgentError::InvalidRequest(format!("build Windows verification PATH: {error}"))
    })?;
    confined.env("PATH", path).env("SystemRoot", system_root);
    for variable in [
        "TMP",
        "TEMP",
        "TMPDIR",
        "HOME",
        "CARGO_TARGET_DIR",
        "XDG_CACHE_HOME",
        "AGENT_VERIFICATION_SCRATCH",
    ] {
        confined.env(variable, &scratch);
    }
    let child = CommandChild::spawn_windows_offline(
        &confined,
        &container,
        resources.map(VerificationResources::limits),
    )?;
    Ok((child, scratch))
}

fn refuse_session_state(source: &Path, workspace: &Path, protected: &Path) -> AgentResult<()> {
    if (source.starts_with(protected) && !source.starts_with(workspace))
        || protected.starts_with(source)
    {
        return Err(AgentError::InvalidRequest(
            "Windows verification input overlaps private session state".into(),
        ));
    }
    Ok(())
}

fn stage(
    container: &WindowsVerificationContainer,
    source: PathBuf,
    target: &Path,
    private: &Path,
    scope: Option<&agent_workspace::TaskWorkspaceScope>,
) -> AgentResult<(PathBuf, PathBuf)> {
    if source.starts_with(private) {
        return Err(AgentError::InvalidRequest(
            "Windows verification cannot stage Runtime private state".into(),
        ));
    }
    fs::create_dir(target).map_err(|error| {
        AgentError::Io(format!(
            "create Windows verification staging directory: {error}"
        ))
    })?;
    container
        .grant_staging_access(target, false)
        .map_err(|error| {
            AgentError::Io(format!(
                "grant Windows verification staging access: {error}"
            ))
        })?;
    let staged = match scope {
        Some(scope) => Workspace::stage_scoped_windows_verification_input(
            &source,
            target,
            Some(private),
            scope,
        )?,
        None => Workspace::stage_windows_verification_input(&source, target, Some(private))?,
    };
    Ok((source, staged))
}

fn canonical(path: &Path) -> AgentResult<PathBuf> {
    path.canonicalize().map_err(|error| {
        AgentError::Io(format!(
            "resolve Windows verification input {}: {error}",
            path.display()
        ))
    })
}

fn map_path(inputs: &[(PathBuf, PathBuf)], path: &Path) -> Option<PathBuf> {
    inputs
        .iter()
        .filter_map(|(source, staged)| {
            let suffix = path.strip_prefix(source).ok()?;
            let mapped = if suffix.as_os_str().is_empty() {
                staged.clone()
            } else {
                staged.join(suffix)
            };
            Some((source.components().count(), mapped))
        })
        .max_by_key(|(depth, _)| *depth)
        .map(|(_, path)| path)
}

fn remap_arg(inputs: &[(PathBuf, PathBuf)], value: &OsStr) -> OsString {
    let path = Path::new(value);
    if path.is_absolute()
        && let Some(mapped) = path
            .canonicalize()
            .ok()
            .and_then(|path| map_path(inputs, &path))
    {
        return mapped.into_os_string();
    }
    value.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Stdio};

    #[test]
    #[ignore = "native child of the verification crash fixture"]
    fn verification_probe_child() {
        let scratch = PathBuf::from(std::env::var_os("AGENT_VERIFICATION_SCRATCH").unwrap());
        fs::write(scratch.join("started"), b"ready").unwrap();
        let mut checked_peer = false;
        loop {
            if !checked_peer && let Ok(peer) = fs::read_to_string(scratch.join("peer-probe")) {
                fs::write(Path::new(&peer).join("cross-session-write"), b"blocked")
                    .expect_err("verifier wrote into another session's scratch");
                fs::write(scratch.join("peer-isolated"), b"denied").unwrap();
                checked_peer = true;
            }
            if scratch.join("resume-probe").is_file() {
                fs::write(scratch.join("after-recovery"), b"still writable").unwrap();
                loop {
                    std::thread::park();
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[tokio::test]
    #[ignore = "host process killed at a controlled verification boundary"]
    async fn verification_probe_host() {
        let fixture = PathBuf::from(std::env::var_os("WINDOWS_VERIFICATION_FIXTURE").unwrap());
        let marker = PathBuf::from(std::env::var_os("WINDOWS_VERIFICATION_READY").unwrap());
        let host_state = marker.with_extension("state");
        let workspace = Workspace::open_with_state_dir(&fixture.join("project"), &host_state)
            .await
            .unwrap();
        let mut command = harness("verification_probe_child");
        command.current_dir(workspace.root());
        let resources =
            std::env::var_os("VERIFICATION_CRASH_QUOTA_TEST").map(|_| VerificationResources {
                cpu_millis: 1000,
                memory_bytes: 256 * 1024 * 1024,
                max_tasks: 1,
                max_file_bytes: Some(64 * 1024),
                max_scratch_bytes: Some(128 * 1024),
            });
        let mut verifier =
            spawn(command, &[], resources, &workspace, &fixture.join("state")).unwrap();
        let Some(VerificationScratch::Windows {
            reservation,
            profile_temp,
        }) = &verifier.scratch
        else {
            panic!("missing Windows verification reservation");
        };
        let started = profile_temp.join("started");
        let deadline = Instant::now() + Duration::from_secs(12);
        while !started.is_file() {
            assert!(Instant::now() < deadline, "sandbox child did not start");
            assert!(
                verifier.child.try_wait().unwrap().is_none(),
                "sandbox child exited early"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let result = ProbeReady {
            pid: verifier.child.id(),
            reservation: reservation.path(),
            profile_temp: profile_temp.clone(),
        };
        fs::write(marker, serde_json::to_vec(&result).unwrap()).unwrap();
        loop {
            std::thread::park();
        }
    }

    fn harness(name: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args([
            "--exact",
            &format!("verification_sandbox::windows::tests::{name}"),
            "--ignored",
            "--nocapture",
        ]);
        command
    }

    struct Host(Child);
    impl Host {
        fn kill(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    impl Drop for Host {
        fn drop(&mut self) {
            self.kill();
        }
    }

    #[derive(serde::Serialize, serde::Deserialize)]
    struct ProbeReady {
        pid: u32,
        reservation: PathBuf,
        profile_temp: PathBuf,
    }

    fn start_host(root: &Path, label: &str, quota: bool) -> (Host, ProbeReady) {
        let ready = root.join(label);
        let mut command = harness("verification_probe_host");
        if quota {
            command.env("VERIFICATION_CRASH_QUOTA_TEST", "1");
        }
        let mut host = Host(
            command
                .env("WINDOWS_VERIFICATION_FIXTURE", root)
                .env("WINDOWS_VERIFICATION_READY", &ready)
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(16);
        loop {
            if let Ok(bytes) = fs::read(&ready)
                && let Ok(value) = serde_json::from_slice::<ProbeReady>(&bytes)
            {
                return (host, value);
            }
            assert!(
                host.0.try_wait().unwrap().is_none(),
                "verification host exited early"
            );
            assert!(
                Instant::now() < deadline,
                "host did not report a live verifier"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn host_crash_reclaims_its_job_and_staging_without_touching_the_live_peer() {
        crash_recovery(false);
    }

    #[test]
    fn recovery_still_reconciles_legacy_verification_paths() {
        let fixture = tempfile::tempdir().unwrap();
        let legacy = fixture.path().join(LEGACY_DIRECTORY);
        fs::create_dir(&legacy).unwrap();
        let id = Uuid::new_v4().simple().to_string();
        let marker = legacy.join(format!("{id}.lock"));
        let staging = legacy.join(id);
        fs::write(&marker, RESERVATION).unwrap();
        fs::create_dir(&staging).unwrap();
        assert_eq!(
            crate::supervision::reconcile_verification_resources(fixture.path()).unwrap(),
            1
        );
        assert!(!marker.exists());
        assert!(!staging.exists());
    }

    #[test]
    fn deep_state_uses_a_short_private_reservation_and_recovers_its_staging() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("a".repeat(120)).join("b".repeat(95));
        let other = fixture.path().join("c".repeat(120)).join("d".repeat(95));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&other).unwrap();
        let reservation = Reservation::create(&root, false).unwrap();
        let peer = Reservation::create(&other, false).unwrap();
        let staging = reservation.path();
        assert_ne!(staging.parent(), Some(reservation.base.as_path()));
        assert_ne!(staging.parent(), peer.path().parent());
        assert!(staging.as_os_str().encode_wide().count() <= STAGING_PATH_BUDGET);
        drop(reservation);
        assert_eq!(
            reconcile(&root, Instant::now() + Duration::from_secs(5), false).unwrap(),
            1
        );
        assert!(!staging.exists());
        assert!(peer.path().exists());
        peer.finish().unwrap();
    }

    #[test]
    #[ignore = "requires an installed matching Dokan 2.2 driver and user library"]
    fn windows_quota_host_crash_reclaims_only_the_dead_mount() {
        crash_recovery(true);
    }

    fn crash_recovery(quota: bool) {
        let fixture = tempfile::tempdir().unwrap();
        fs::create_dir(fixture.path().join("project")).unwrap();
        fs::create_dir(fixture.path().join("state")).unwrap();
        let state = fixture.path().join("state");
        let (mut crashed, failed) = start_host(fixture.path(), "failed.json", quota);
        let (mut peer, running) = start_host(fixture.path(), "peer.json", quota);
        assert!(agent_process::process_is_running(failed.pid));
        assert!(agent_process::process_is_running(running.pid));
        assert_eq!(
            crate::supervision::reconcile_verification_resources(&state).unwrap(),
            0
        );
        if quota {
            fs::write(
                failed.profile_temp.join("peer-probe"),
                running.profile_temp.to_str().unwrap(),
            )
            .unwrap();
            let proof = failed.profile_temp.join("peer-isolated");
            let deadline = Instant::now() + Duration::from_secs(3);
            while fs::read(&proof).ok().as_deref() != Some(b"denied") {
                assert!(
                    Instant::now() < deadline,
                    "verifier did not report peer isolation"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(!running.profile_temp.join("cross-session-write").exists());
        }
        crashed.kill();
        assert_eq!(
            crate::supervision::reconcile_verification_resources(&state).unwrap(),
            1
        );
        assert!(!agent_process::process_is_running(failed.pid));
        assert!(!failed.reservation.exists());
        assert!(!failed.profile_temp.exists());
        assert!(running.profile_temp.join("started").is_file());
        assert!(running.reservation.is_dir());
        assert!(agent_process::process_is_running(running.pid));
        fs::write(running.profile_temp.join("resume-probe"), b"resume").unwrap();
        let proof = running.profile_temp.join("after-recovery");
        let deadline = Instant::now() + Duration::from_secs(3);
        while fs::read(&proof).ok().as_deref() != Some(b"still writable") {
            assert!(
                Instant::now() < deadline,
                "live peer could not write after recovery"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        peer.kill();
        assert_eq!(
            crate::supervision::reconcile_verification_resources(&state).unwrap(),
            1
        );
        assert!(!running.reservation.exists());
        assert!(!running.profile_temp.exists());
        assert_eq!(
            crate::supervision::reconcile_verification_resources(&state).unwrap(),
            0
        );
    }
}
