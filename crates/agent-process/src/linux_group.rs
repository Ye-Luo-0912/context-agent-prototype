//! Kernel-enforced group ownership for managed Linux descendants. The
//! filter is installed before exec and inherited across fork/clone/exec.
//! Child code cannot detach into another session/group or PID namespace.
use std::io;

#[cfg(target_arch = "x86_64")]
const AUDIT_ARCH: u32 = 0xc000003e;
#[cfg(target_arch = "aarch64")]
const AUDIT_ARCH: u32 = 0xc00000b7;
#[cfg(target_arch = "riscv64")]
const AUDIT_ARCH: u32 = 0xc00000f3;
#[cfg(not(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    target_arch = "riscv64"
)))]
const AUDIT_ARCH: u32 = 0;

const DENY: u32 = libc::SECCOMP_RET_ERRNO | libc::EPERM as u32;
const NOSYS: u32 = libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32;
const ARG0_LOW_WORD: u32 = if cfg!(target_endian = "little") {
    16
} else {
    20
};

const fn statement(code: u16, k: u32) -> libc::sock_filter {
    libc::sock_filter {
        code,
        jt: 0,
        jf: 0,
        k,
    }
}
const fn equal(k: u32, jt: u8, jf: u8) -> libc::sock_filter {
    libc::sock_filter {
        code: 0x15,
        jt,
        jf,
        k,
    }
}
const fn bits(k: u32, jt: u8, jf: u8) -> libc::sock_filter {
    libc::sock_filter {
        code: 0x45,
        jt,
        jf,
        k,
    }
}

/// Only stack data and syscalls: safe for the managed child's pre_exec.
/// An unsupported ABI or unavailable kernel filter fails spawn closed.
pub fn confine_process_group() -> io::Result<()> {
    const NAMESPACES: u32 = 0x7e020000;
    let [arch, check_arch, reject_arch, number, check_x32, reject_x32] = syscall_filter_prefix();
    let filter = [
        arch,
        check_arch,
        reject_arch,
        number,
        check_x32,
        reject_x32,
        equal(libc::SYS_setsid as u32, 0, 1),
        statement(0x06, DENY),
        equal(libc::SYS_setpgid as u32, 0, 1),
        statement(0x06, DENY),
        equal(libc::SYS_unshare as u32, 0, 1),
        statement(0x06, DENY),
        equal(libc::SYS_setns as u32, 0, 1),
        statement(0x06, DENY),
        // clone3's flags live behind a userspace pointer. ENOSYS selects
        // libc's ordinary clone fallback, whose namespace flags we inspect.
        equal(libc::SYS_clone3 as u32, 0, 1),
        statement(0x06, NOSYS),
        equal(libc::SYS_clone as u32, 0, 6),
        statement(0x20, ARG0_LOW_WORD),
        bits(NAMESPACES, 0, 1),
        statement(0x06, DENY),
        statement(0x20, ARG0_LOW_WORD ^ 4),
        equal(0, 1, 0),
        statement(0x06, DENY),
        statement(0x06, libc::SECCOMP_RET_ALLOW),
    ];
    install_filter(&filter)
}

fn syscall_filter_prefix() -> [libc::sock_filter; 6] {
    [
        statement(0x20, 4),
        equal(AUDIT_ARCH, 1, 0),
        statement(0x06, libc::SECCOMP_RET_KILL_PROCESS),
        statement(0x20, 0),
        bits(0x40000000, 0, 1),
        statement(0x06, NOSYS),
    ]
}

/// Keep anonymous, connected Unix pairs for local child IPC. Block
/// datagram pairs, connection setup and other ways to obtain sockets.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub(crate) fn restrict_offline_syscalls() -> io::Result<()> {
    let [arch, check_arch, reject_arch, number, check_x32, reject_x32] = syscall_filter_prefix();
    install_filter(&[
        arch,
        check_arch,
        reject_arch,
        number,
        check_x32,
        reject_x32,
        equal(libc::SYS_socket as u32, 0, 1),
        statement(0x06, DENY),
        equal(libc::SYS_bind as u32, 0, 1),
        statement(0x06, DENY),
        equal(libc::SYS_connect as u32, 0, 1),
        statement(0x06, DENY),
        equal(libc::SYS_io_uring_setup as u32, 0, 1),
        statement(0x06, NOSYS),
        equal(libc::SYS_pidfd_getfd as u32, 0, 1),
        statement(0x06, DENY),
        equal(libc::SYS_ptrace as u32, 0, 1),
        statement(0x06, DENY),
        equal(libc::SYS_process_vm_writev as u32, 0, 1),
        statement(0x06, DENY),
        equal(libc::SYS_process_vm_readv as u32, 0, 1),
        statement(0x06, DENY),
        // Cargo's process launcher uses a connected SOCK_SEQPACKET pair.
        // Linux sends its messages to the connected peer, as with streams.
        equal(libc::SYS_socketpair as u32, 0, 8),
        statement(0x20, ARG0_LOW_WORD),
        equal(libc::AF_UNIX as u32, 1, 0),
        statement(0x06, DENY),
        statement(0x20, ARG0_LOW_WORD + 8),
        statement(0x54, !(libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC) as u32),
        equal(libc::SOCK_STREAM as u32, 2, 0),
        equal(libc::SOCK_SEQPACKET as u32, 1, 0),
        statement(0x06, DENY),
        statement(0x06, libc::SECCOMP_RET_ALLOW),
    ])
}

fn install_filter(filter: &[libc::sock_filter]) -> io::Result<()> {
    if AUDIT_ARCH == 0 {
        return Err(io::Error::from_raw_os_error(libc::ENOSYS));
    }
    let program = libc::sock_fprog {
        len: filter.len() as u16,
        filter: filter.as_ptr() as *mut _,
    };
    if unsafe { libc::syscall(libc::SYS_prctl, libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe {
        libc::syscall(
            libc::SYS_prctl,
            libc::PR_SET_SECCOMP,
            libc::SECCOMP_MODE_FILTER,
            &program as *const _,
            0,
            0,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

mod observation;
#[cfg(test)]
pub(crate) use observation::INJECT_FAILURE;
pub use observation::{peek_child_exit, process_group_is_empty, process_group_is_empty_until};
pub(crate) use observation::{read_stat, stat_tail};
