//! A capacity-limited tmpfs, visible only in the command's mount namespace.

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr;

// Match tmpfs's approximate metadata charge per inode. Keep a small floor
// so ordinary directory operations can still reach a tiny data quota.
const INODE_BUDGET_BYTES: u64 = 1024;

pub(crate) struct ScratchMount {
    path: CString,
    options: CString,
    uid_map: String,
    gid_map: String,
}

impl ScratchMount {
    pub(crate) fn new(path: &Path, max_bytes: u64) -> io::Result<Self> {
        let page_size = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) })
            .ok()
            .filter(|size| *size > 0)
            .ok_or_else(|| io::Error::other("cannot determine the Linux page size"))?;
        // tmpfs rounds size= up to a page. Pass a block count rounded down
        // so the mounted capacity never exceeds the requested byte limit.
        let blocks = max_bytes / page_size;
        if blocks == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "max_scratch_bytes must be at least one Linux page",
            ));
        }
        let inodes = (max_bytes / INODE_BUDGET_BYTES).max(32);
        Ok(Self {
            path: CString::new(path.as_os_str().as_bytes())?,
            options: CString::new(format!("nr_blocks={blocks},nr_inodes={inodes},mode=0700"))?,
            uid_map: identity_map(unsafe { libc::geteuid() }),
            gid_map: identity_map(unsafe { libc::getegid() }),
        })
    }

    // Runs after fork and before installing seccomp and Landlock. Only
    // precomputed arguments, stack data and async-signal-safe syscalls.
    pub(crate) fn mount_in_child(&self) -> io::Result<File> {
        set_no_new_privileges()?;
        if unsafe { libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) } != 0 {
            return Err(io::Error::last_os_error());
        }
        write_mapping(c"/proc/self/setgroups", b"deny")?;
        write_mapping(c"/proc/self/uid_map", self.uid_map.as_bytes())?;
        write_mapping(c"/proc/self/gid_map", self.gid_map.as_bytes())?;
        let private = unsafe {
            libc::mount(
                ptr::null(),
                c"/".as_ptr(),
                ptr::null(),
                libc::MS_REC | libc::MS_PRIVATE,
                ptr::null(),
            )
        };
        if private != 0 {
            return Err(io::Error::last_os_error());
        }
        let mounted = unsafe {
            libc::mount(
                c"tmpfs".as_ptr(),
                self.path.as_ptr(),
                c"tmpfs".as_ptr(),
                libc::MS_NODEV | libc::MS_NOSUID,
                self.options.as_ptr().cast(),
            )
        };
        if mounted != 0 {
            return Err(io::Error::last_os_error());
        }
        drop_namespace_capabilities()?;
        crate::landlock::open_policy_directory(&self.path)
    }
}

fn identity_map(id: u32) -> String {
    format!("{id} {id} 1\n")
}

fn set_no_new_privileges() -> io::Result<()> {
    if unsafe { libc::syscall(libc::SYS_prctl, libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn write_mapping(path: &CStr, bytes: &[u8]) -> io::Result<()> {
    let fd = unsafe { libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // The kernel accepts each mapping as a single write.
    let count = unsafe { libc::write(fd, bytes.as_ptr().cast(), bytes.len()) };
    let result = if count < 0 {
        Err(io::Error::last_os_error())
    } else if count as usize != bytes.len() {
        Err(io::Error::from(io::ErrorKind::WriteZero))
    } else {
        Ok(())
    };
    unsafe { libc::close(fd) };
    result
}

fn drop_namespace_capabilities() -> io::Result<()> {
    const LINUX_CAPABILITY_VERSION_3: u32 = 0x2008_0522;
    // The v3 kernel ABI is a header (version, pid) and two rows of
    // (effective, permitted, inheritable) capability masks.
    let header = [LINUX_CAPABILITY_VERSION_3, 0];
    let empty = [[0u32; 3]; 2];
    if unsafe { libc::syscall(libc::SYS_capset, header.as_ptr(), empty.as_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
