use std::fs::File;
use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use crate::OfflineReadScope;
use crate::landlock::{self, ReadRules};
use crate::verification_scratch::ScratchMount;

pub(crate) fn configure(
    command: &mut Command,
    scratch: &Path,
    read_scope: Option<OfflineReadScope<'_>>,
    membership: Option<File>,
    max_file_bytes: Option<u64>,
    max_scratch_bytes: Option<u64>,
) -> io::Result<Option<Arc<ReadRules>>> {
    if !landlock::write_confinement_available() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "offline verification requires Landlock ABI 3 or newer",
        ));
    }
    let mount = max_scratch_bytes
        .map(|limit| ScratchMount::new(scratch, limit))
        .transpose()?;
    let write_root = mount
        .is_none()
        .then(|| landlock::open_policy_path(scratch))
        .transpose()?;
    // Toolchains redirect routine child output to the kernel's null sink.
    // Bind one device inode, not a writable directory under /dev.
    let dev_null = landlock::open_policy_path(Path::new("/dev/null"))?;
    let null_metadata = dev_null.metadata()?;
    if !null_metadata.file_type().is_char_device() || null_metadata.rdev() != libc::makedev(1, 3) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected the kernel null device",
        ));
    }
    let read_rules = read_scope
        .map(|scope| read_rules(command, mount.is_none().then_some(scratch), scope))
        .transpose()?
        .map(Arc::new);
    let child_read_rules = read_rules.clone();
    // This profile relies on the resource hook for the process-group filter,
    // so set the group here without installing a second copy of that filter.
    command.process_group(0);
    // SAFETY: the child hook only uses the prepared descriptors and syscalls.
    unsafe {
        command.pre_exec(move || {
            let mounted_scratch = mount
                .as_ref()
                .map(ScratchMount::mount_in_child)
                .transpose()?;
            crate::apply_unix_rlimits(0, 0, 0, max_file_bytes.unwrap_or(0), 0)?;
            let scratch_root = mounted_scratch
                .as_ref()
                .or(write_root.as_ref())
                .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
            landlock::apply_scratch_write_confinement(scratch_root, &dev_null)?;
            if let Some(rules) = &child_read_rules {
                match &mounted_scratch {
                    Some(scratch) => rules.apply_with_mounted_scratch(scratch)?,
                    None => rules.apply_in_child()?,
                }
            }
            // CLOEXEC preserves Rust's pre-exec error pipe until exec. The
            // whole descriptor range is covered, including high-numbered FDs.
            if libc::syscall(
                libc::SYS_close_range,
                3u32,
                u32::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            ) != 0
            {
                return Err(io::Error::last_os_error());
            }
            crate::linux_group::restrict_offline_syscalls()?;
            if let Some(file) = &membership {
                crate::verification_cgroup::join_in_child(file)?;
            }
            Ok(())
        });
    }
    Ok(read_rules)
}

fn read_rules(
    command: &Command,
    scratch: Option<&Path>,
    scope: OfflineReadScope<'_>,
) -> io::Result<ReadRules> {
    let mut rules = ReadRules::new()?;
    let workspace = scope.workspace.canonicalize()?;
    let state = scope.state_dir.canonicalize()?;
    let resource_state = scope.resource_state.map(Path::canonicalize).transpose()?;
    let protected = std::iter::once(state.as_path()).chain(resource_state.as_deref());
    if protected.clone().any(|state| state.starts_with(&workspace)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "read-confined verification requires runtime state outside the project",
        ));
    }
    let node_config = Path::new("/etc/ssl/openssl.cnf");
    let mut allow = |path: &Path, execute: bool, optional: bool| {
        let canonical = match path.canonicalize() {
            Ok(path) => path,
            Err(error) if optional && error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(path_error(path, error)),
        };
        if protected
            .clone()
            .any(|state| canonical.starts_with(state) || state.starts_with(&canonical))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "verification read path {} overlaps runtime state",
                    path.display()
                ),
            ));
        }
        let file =
            landlock::open_policy_path(&canonical).map_err(|error| path_error(path, error))?;
        let metadata = file.metadata().map_err(|error| path_error(path, error))?;
        let kind = metadata.file_type();
        if path == node_config {
            use std::os::unix::fs::MetadataExt;
            // Some distro builds of Node load their public OpenSSL configuration
            // even for local module loading. Bind only this regular system file,
            // read-only. A link, private file, or writable installation is
            // never admitted by the optional runtime dependency.
            if canonical != node_config
                || !kind.is_file()
                || metadata.uid() != 0
                || metadata.mode() & 0o022 != 0
                || metadata.mode() & 0o004 == 0
                || !node_config.ancestors().skip(1).all(|p| {
                    p.metadata()
                        .is_ok_and(|m| m.uid() == 0 && m.mode() & 0o022 == 0)
                })
            {
                return Ok(());
            }
        }
        if !(kind.is_dir()
            || kind.is_file()
            || (optional && path.starts_with("/dev") && kind.is_char_device()))
        {
            return Err(path_error(
                path,
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "expected an ordinary file or directory",
                ),
            ));
        }
        rules
            .allow(file, kind.is_dir(), execute)
            .map_err(|error| path_error(path, error))
    };

    // Standard Linux toolchains and their shared libraries. Missing paths
    // (for example /lib64 on some architectures) are harmless.
    for path in [
        "/usr/bin",
        "/bin",
        "/usr/lib",
        "/lib",
        "/usr/lib64",
        "/lib64",
        "/usr/local/bin",
        "/usr/local/lib",
        "/usr/libexec",
    ] {
        allow(Path::new(path), true, true)?;
    }
    for path in [
        "/usr/include",
        "/usr/share",
        "/etc/ld.so.cache",
        "/etc/localtime",
        "/dev/null",
        "/dev/zero",
        "/dev/random",
        "/dev/urandom",
    ] {
        allow(Path::new(path), false, true)?;
    }

    let program = Path::new(command.get_program());
    if program.file_name().is_some_and(|n| n == "node") {
        allow(node_config, false, true)?;
    }
    if !program.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "offline executable must already be resolved",
        ));
    }
    allow(program, true, false)?;
    for root in scope.roots {
        allow(root, true, false)?;
    }
    // Offline acceptance can rebuild the project in its own reserved
    // subtree. Grant exactly that workspace and keep configured roots
    // subject to the stricter checks above.
    let file =
        landlock::open_policy_path(&workspace).map_err(|error| path_error(&workspace, error))?;
    if !file.metadata()?.is_dir() {
        return Err(io::Error::other(
            "verification workspace is not a directory",
        ));
    }
    rules.allow(file, true, true)?;
    if let Some(scratch) = scratch {
        // A durable reservation may hold this exact directory below
        // runtime state. Project and configured paths retain the gate above.
        let canonical = scratch.canonicalize()?;
        if protected.clone().any(|state| state.starts_with(&canonical)) {
            return Err(io::Error::other(
                "verification scratch covers runtime state",
            ));
        }
        let file =
            landlock::open_policy_path(&canonical).map_err(|error| path_error(scratch, error))?;
        if !file.metadata()?.is_dir() {
            return Err(io::Error::other("verification scratch is not a directory"));
        }
        rules.allow_scratch(file)?;
    }
    Ok(rules)
}

fn path_error(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        format!("verification read root {}: {error}", path.display()),
    )
}
