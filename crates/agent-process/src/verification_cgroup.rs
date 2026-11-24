//! One delegated cgroup v2 leaf for an offline verification command.

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::{OfflineResourceLimits, OfflineResourceUsage};

// cpu.max measures microseconds per period. A 100 ms period makes
// one milli-CPU equal to 100 µs of bandwidth.
const CPU_PERIOD_US: u64 = 100_000;

pub(crate) struct Cgroup {
    parent: File,
    name: CString,
    directory: File,
    kill: File,
}

/// One verified delegated cgroup v2 parent. Resource recovery uses the
/// same directory-relative operations as the live command owner.
pub struct VerificationCgroupParent {
    path: PathBuf,
    directory: File,
}

/// Kernel identity of a directory, including the filesystem that owns it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CgroupIdentity {
    pub device: u64,
    pub inode: u64,
}

impl VerificationCgroupParent {
    pub fn open(path: &Path) -> io::Result<Self> {
        let path = path.canonicalize()?;
        let directory = crate::landlock::open_policy_path(&path)?;
        if !directory.metadata()?.is_dir()
            || filesystem_type(&directory)? != libc::CGROUP2_SUPER_MAGIC
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "verification resource parent must be a cgroup v2 directory",
            ));
        }
        Ok(Self { path, directory })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn identity(&self) -> io::Result<CgroupIdentity> {
        identity(&self.directory)
    }

    /// Reconcile exactly one recorded leaf. A reservation without a bound
    /// identity may only remove an empty leaf, since launch never began.
    pub fn reclaim(
        &self,
        name: &str,
        expected: Option<CgroupIdentity>,
        deadline: Instant,
    ) -> io::Result<()> {
        let name = leaf_name(name)?;
        let directory = match open_at(&self.directory, &name, libc::O_PATH | libc::O_DIRECTORY) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        if let Some(expected) = expected {
            if identity(&directory)? != expected {
                return Err(io::Error::other(
                    "verification cgroup directory was replaced",
                ));
            }
            open_at(&directory, c"cgroup.kill", libc::O_WRONLY)?.write_all(b"1")?;
        } else if !is_empty(&directory)? {
            return Err(io::Error::other(
                "unbound verification cgroup has live members",
            ));
        }
        while !is_empty(&directory)? {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "verification cgroup still has live members",
                ));
            }
            std::thread::sleep(Duration::from_millis(10).min(remaining));
        }
        remove_bound(&self.directory, &name, &directory)
    }
}

fn leaf_name(name: &str) -> io::Result<CString> {
    let valid = name.strip_prefix("verification-").is_some_and(|id| {
        id.len() == 32
            && id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    });
    if !valid {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid verification cgroup leaf name",
        ));
    }
    Ok(CString::new(name).expect("validated cgroup leaf name"))
}

impl Cgroup {
    pub(crate) fn new(
        parent: &VerificationCgroupParent,
        name: &str,
        scratch: &Path,
        limits: OfflineResourceLimits,
    ) -> io::Result<Self> {
        limits
            .validate()
            .map_err(|message| io::Error::new(io::ErrorKind::InvalidInput, message))?;
        let parent = parent.directory.try_clone()?;
        if filesystem_type(&crate::landlock::open_policy_path(
            &scratch.canonicalize()?,
        )?)? == libc::CGROUP2_SUPER_MAGIC
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "verification scratch must be outside cgroup v2",
            ));
        }
        let name = leaf_name(name)?;
        // SAFETY: parent and the NUL-terminated name outlive both calls.
        if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o755) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let directory = open_at(&parent, &name, libc::O_PATH | libc::O_DIRECTORY)?;
        configure(&directory, limits)?;
        let kill = open_at(&directory, c"cgroup.kill", libc::O_WRONLY)?;
        Ok(Self {
            parent,
            name,
            directory,
            kill,
        })
    }

    pub(crate) fn identity(&self) -> io::Result<CgroupIdentity> {
        identity(&self.directory)
    }

    pub(crate) fn open_membership(&self) -> io::Result<File> {
        open_at(&self.directory, c"cgroup.procs", libc::O_WRONLY)
    }

    pub(crate) fn kill(&self) -> io::Result<()> {
        (&self.kill).write_all(b"1")
    }

    pub(crate) fn is_empty(&self) -> io::Result<bool> {
        is_empty(&self.directory)
    }

    pub(crate) fn finish(&self) -> io::Result<Option<OfflineResourceUsage>> {
        let usage = self.usage().ok();
        remove_bound(&self.parent, &self.name, &self.directory)?;
        Ok(usage)
    }

    fn usage(&self) -> io::Result<OfflineResourceUsage> {
        Ok(OfflineResourceUsage {
            cpu_throttled_periods: counter(&self.directory, c"cpu.stat", "nr_throttled")?,
            oom_kills: counter(&self.directory, c"memory.events", "oom_kill")?,
            task_limit_hits: counter(&self.directory, c"pids.events", "max")?,
        })
    }
}

fn is_empty(directory: &File) -> io::Result<bool> {
    match counter(directory, c"cgroup.events", "populated")? {
        0 => Ok(true),
        1 => Ok(false),
        _ => Err(io::Error::other("invalid populated value in cgroup.events")),
    }
}

fn identity(file: &File) -> io::Result<CgroupIdentity> {
    let metadata = file.metadata()?;
    Ok(CgroupIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}

fn remove_bound(parent: &File, name: &CStr, expected: &File) -> io::Result<()> {
    match open_at(parent, name, libc::O_PATH | libc::O_DIRECTORY) {
        Ok(actual) if identity(&actual)? != identity(expected)? => Err(io::Error::other(
            "verification cgroup directory was replaced",
        )),
        Ok(_) => remove(parent, name),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn configure(directory: &File, limits: OfflineResourceLimits) -> io::Result<()> {
    let quota = u64::from(limits.cpu_millis) * (CPU_PERIOD_US / 1000);
    for (name, value) in [
        (c"cpu.max", format!("{quota} {CPU_PERIOD_US}")),
        (c"memory.max", limits.memory_bytes.to_string()),
        (c"memory.swap.max", "0".into()),
        (c"memory.oom.group", "1".into()),
        (c"pids.max", limits.max_tasks.to_string()),
    ] {
        open_at(directory, name, libc::O_WRONLY)
            .and_then(|mut file| file.write_all(value.as_bytes()))
            .map_err(|error| {
                io::Error::other(format!(
                    "set {} on delegated cgroup: {error}",
                    name.to_string_lossy()
                ))
            })?;
    }
    Ok(())
}

fn counter(directory: &File, name: &CStr, key: &str) -> io::Result<u64> {
    let mut data = String::new();
    open_at(directory, name, libc::O_RDONLY)?
        .take(4096)
        .read_to_string(&mut data)?;
    data.lines()
        .find_map(|line| {
            let (field, value) = line.split_once(' ')?;
            if field == key {
                value.trim().parse().ok()
            } else {
                None
            }
        })
        .ok_or_else(|| {
            io::Error::other(format!(
                "missing or invalid {key} counter in {}",
                name.to_string_lossy()
            ))
        })
}

fn filesystem_type(file: &File) -> io::Result<libc::c_long> {
    let mut stat = MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: fstatfs initializes the supplied statfs when it succeeds.
    if unsafe { libc::fstatfs(file.as_raw_fd(), stat.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { stat.assume_init() }.f_type)
}

fn open_at(directory: &File, name: &CStr, flags: libc::c_int) -> io::Result<File> {
    // SAFETY: the directory descriptor is owned and name is NUL-terminated.
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn remove(parent: &File, name: &CStr) -> io::Result<()> {
    // SAFETY: the directory descriptor and child name are valid during unlinkat.
    if unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Writing 0 places the calling process in the already configured leaf.
/// This is the final pre_exec step and the membership FD closes at exec.
pub(crate) fn join_in_child(membership: &File) -> io::Result<()> {
    let pid = b"0";
    // SAFETY: the live file descriptor and one-byte buffer outlive write.
    let count = unsafe { libc::write(membership.as_raw_fd(), pid.as_ptr().cast(), pid.len()) };
    match count {
        1 => Ok(()),
        -1 => Err(io::Error::last_os_error()),
        _ => Err(io::Error::from(io::ErrorKind::WriteZero)),
    }
}
