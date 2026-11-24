//! Read-only group observations. Vanishing rows require a kernel absence
//! observation; unreadable or incomplete live rows never establish emptiness.
use std::io::{self, Read};
use std::process::ExitStatus;
use std::time::{Duration, Instant};

const MAX_ROWS: usize = 65_536;
const MAX_STAT_BYTES: usize = 16 * 1024;
const OBSERVATION_BUDGET: Duration = Duration::from_secs(2);
const MAX_MOUNTINFO_BYTES: usize = 1024 * 1024;

fn full_proc_view(info: &[u8]) -> io::Result<()> {
    if info.len() > MAX_MOUNTINFO_BYTES {
        return Err(io::Error::other(
            "procfs mount observation exceeds its byte bound",
        ));
    }
    let mut found = false;
    for line in info.split(|byte| *byte == b'\n') {
        let fields: Vec<_> = line
            .split(u8::is_ascii_whitespace)
            .filter(|f| !f.is_empty())
            .collect();
        if fields.get(4).copied() != Some(b"/proc".as_slice()) {
            continue;
        }
        let dash = fields
            .iter()
            .position(|f| *f == b"-")
            .ok_or_else(|| io::Error::other("incomplete procfs mount observation"))?;
        if dash < 6 || fields.get(dash + 3).is_none() {
            return Err(io::Error::other("incomplete procfs mount observation"));
        }
        if fields.get(3).copied() != Some(b"/".as_slice())
            || fields.get(dash + 1).copied() != Some(b"proc".as_slice())
        {
            return Err(io::Error::other(
                "process observation is not a complete procfs root",
            ));
        }
        for options in [fields.get(5), fields.get(dash + 3)].into_iter().flatten() {
            if options
                .split(|b| *b == b',')
                .any(|o| o.starts_with(b"hidepid=") && o != b"hidepid=0")
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "procfs process visibility is restricted",
                ));
            }
        }
        found = true;
    }
    if found {
        Ok(())
    } else {
        Err(io::Error::other(
            "procfs mount completeness could not be established",
        ))
    }
}

fn check_proc_view(deadline: Instant) -> io::Result<()> {
    within(deadline)?;
    let namespace_pid = std::fs::read_link("/proc/self")?
        .to_str()
        .and_then(|s| s.parse::<u32>().ok());
    if namespace_pid != Some(std::process::id()) {
        return Err(io::Error::other(
            "procfs and observer PID namespaces differ",
        ));
    }
    let mut info = Vec::new();
    std::fs::File::open("/proc/self/mountinfo")?
        .take((MAX_MOUNTINFO_BYTES + 1) as u64)
        .read_to_end(&mut info)?;
    full_proc_view(&info)?;
    within(deadline)
}

fn within(deadline: Instant) -> io::Result<()> {
    if Instant::now() >= deadline {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "process-group observation deadline elapsed",
        ))
    } else {
        Ok(())
    }
}

fn present(pid: libc::pid_t) -> io::Result<bool> {
    if unsafe { libc::kill(pid, 0) } == 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ESRCH) => Ok(false),
        Some(libc::EPERM) => Ok(true),
        _ => Err(error),
    }
}

pub(crate) fn stat_tail(bytes: &[u8]) -> io::Result<&[u8]> {
    if bytes.len() > MAX_STAT_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "stat exceeds observation byte bound",
        ));
    }
    // comm is a kernel byte string, may contain ')' and need not be UTF-8.
    let close = bytes
        .iter()
        .rposition(|b| *b == b')')
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "stat is missing comm"))?;
    Ok(&bytes[close + 1..])
}

pub(crate) fn read_stat(pid: u32) -> io::Result<Vec<u8>> {
    let file = std::fs::File::open(format!("/proc/{pid}/stat"))?;
    let mut bytes = Vec::with_capacity(512);
    file.take((MAX_STAT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_STAT_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "stat exceeds observation byte bound",
        ));
    }
    Ok(bytes)
}

fn stat_group(bytes: &[u8]) -> io::Result<(u8, u32)> {
    let mut fields = stat_tail(bytes)?
        .split(u8::is_ascii_whitespace)
        .filter(|f| !f.is_empty());
    let state = fields
        .next()
        .filter(|f| f.len() == 1)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "stat is missing state"))?[0];
    let group = fields
        .nth(1)
        .and_then(|f| std::str::from_utf8(f).ok())
        .and_then(|f| f.parse::<u32>().ok())
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "stat is missing process group")
        })?;
    Ok((state, group))
}

fn scan(
    group: u32,
    rows: impl IntoIterator<Item = io::Result<u32>>,
    mut read: impl FnMut(u32) -> io::Result<Vec<u8>>,
    mut exists: impl FnMut(u32) -> io::Result<bool>,
    deadline: Instant,
) -> io::Result<bool> {
    for (count, row) in rows.into_iter().enumerate() {
        within(deadline)?;
        if count >= MAX_ROWS {
            return Err(io::Error::other(
                "process-group observation row bound exceeded",
            ));
        }
        let pid = row?;
        if pid == 0 {
            continue;
        } // non-PID directory entries still count toward the bound
        let mut parsed = read(pid).and_then(|bytes| stat_group(&bytes));
        within(deadline)?;
        if parsed.is_err() {
            match exists(pid) {
                Ok(false) => continue,
                Ok(true) => {
                    // A row may have vanished and the number been reused,
                    // or a procfs read raced exit. Refresh once, never loop.
                    within(deadline)?;
                    parsed = read(pid).and_then(|bytes| stat_group(&bytes));
                }
                Err(error) => return Err(error),
            }
        }
        match parsed {
            Ok((state, pgid)) if pgid == group && !matches!(state, b'Z' | b'X' | b'x') => {
                return Ok(false);
            }
            Ok(_) => {}
            Err(error) => match exists(pid) {
                Ok(false) => continue,
                Ok(true) => {
                    return Err(io::Error::new(
                        error.kind(),
                        format!("observe /proc/{pid}/stat: {error}"),
                    ));
                }
                Err(probe) => {
                    return Err(io::Error::new(
                        probe.kind(),
                        format!("verify /proc/{pid}/stat after {error}: {probe}"),
                    ));
                }
            },
        }
    }
    within(deadline)?;
    Ok(true)
}

pub fn process_group_is_empty(group: u32) -> io::Result<bool> {
    process_group_is_empty_until(group, Instant::now() + OBSERVATION_BUDGET)
}

pub fn process_group_is_empty_until(group: u32, deadline: Instant) -> io::Result<bool> {
    if group <= 1 || group > i32::MAX as u32 {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    within(deadline)?;
    #[cfg(test)]
    if INJECT_FAILURE.with(|flag| flag.replace(false)) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "injected incomplete group enumeration",
        ));
    }
    // A negative signal-0 probe performs no signal delivery. ESRCH is a
    // definitive empty group and avoids scanning every unrelated process.
    if !present(-(group as libc::pid_t))? {
        within(deadline)?;
        return Ok(true);
    }
    check_proc_view(deadline)?;
    let rows = std::fs::read_dir("/proc")?.map(|entry| match entry {
        Err(error) => Err(error),
        Ok(entry) => entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
            .map_or(Ok(0), Ok),
    });
    let empty = scan(
        group,
        rows,
        read_stat,
        |pid| present(pid as libc::pid_t),
        deadline,
    )?;
    if empty {
        check_proc_view(deadline)?;
    }
    Ok(empty)
}

/// Observe a direct child without releasing its PID/process-group anchor.
pub fn peek_child_exit(pid: u32) -> io::Result<Option<ExitStatus>> {
    use std::os::unix::process::ExitStatusExt;
    if pid <= 1 || pid > i32::MAX as u32 {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    if unsafe {
        libc::waitid(
            libc::P_PID,
            pid,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    if unsafe { info.si_pid() } == 0 {
        return Ok(None);
    }
    let code = unsafe { info.si_status() };
    let raw = if info.si_code == libc::CLD_EXITED {
        code << 8
    } else {
        code | if info.si_code == libc::CLD_DUMPED {
            0x80
        } else {
            0
        }
    };
    Ok(Some(ExitStatus::from_raw(raw)))
}

#[cfg(test)]
thread_local! { pub(crate) static INJECT_FAILURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

#[cfg(test)]
mod tests {
    use super::*;
    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(1)
    }
    #[test]
    fn unrelated_non_utf8_comm_does_not_hide_a_live_member() {
        let result = scan(
            44,
            [Ok(10), Ok(11)],
            |pid| {
                Ok(if pid == 10 {
                    b"10 (bad\xff) name) S 1 99 0".to_vec()
                } else {
                    b"11 (live) S 1 44 0".to_vec()
                })
            },
            |_| Ok(true),
            deadline(),
        );
        assert!(!result.unwrap());
    }
    #[test]
    fn vanished_row_requires_a_kernel_absence_observation() {
        for bytes in [None, Some(Vec::new())] {
            assert!(
                scan(
                    44,
                    [Ok(10)],
                    |_| bytes
                        .clone()
                        .ok_or_else(|| io::Error::from_raw_os_error(libc::ESRCH)),
                    |_| Ok(false),
                    deadline()
                )
                .unwrap()
            );
            assert!(
                scan(
                    44,
                    [Ok(10)],
                    |_| bytes
                        .clone()
                        .ok_or_else(|| io::Error::from_raw_os_error(libc::ESRCH)),
                    |_| Ok(true),
                    deadline()
                )
                .is_err()
            );
        }
    }
    #[test]
    fn permissions_and_incomplete_enumeration_remain_unknown() {
        assert_eq!(
            scan(
                44,
                [Ok(10)],
                |_| Err(io::Error::from_raw_os_error(libc::EACCES)),
                |_| Ok(true),
                deadline()
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(
            scan(
                44,
                [Err(io::Error::other("incomplete directory"))],
                |_| unreachable!(),
                |_| unreachable!(),
                deadline()
            )
            .is_err()
        );
        assert!(
            scan(
                44,
                [Ok(10)],
                |_| Ok(Vec::new()),
                |_| Err(io::Error::from_raw_os_error(libc::EPERM)),
                deadline()
            )
            .is_err()
        );
    }
    #[test]
    fn zombies_are_terminal_but_a_live_member_is_not() {
        assert!(
            scan(
                44,
                [Ok(10)],
                |_| Ok(b"10 (zombie) Z 1 44 0".to_vec()),
                |_| unreachable!(),
                deadline()
            )
            .unwrap()
        );
        assert!(
            !scan(
                44,
                [Ok(10)],
                |_| Ok(b"10 (live) R 1 44 0".to_vec()),
                |_| unreachable!(),
                deadline()
            )
            .unwrap()
        );
    }

    #[test]
    fn an_incomplete_live_row_is_refreshed_before_classification() {
        let mut calls = 0;
        let result = scan(
            44,
            [Ok(10)],
            |_| {
                calls += 1;
                Ok(if calls == 1 {
                    Vec::new()
                } else {
                    b"10 (live) S 1 44 0".to_vec()
                })
            },
            |_| Ok(true),
            deadline(),
        );
        assert!(!result.unwrap());
        assert_eq!(calls, 2);
    }

    #[test]
    fn restricted_or_partial_proc_mounts_cannot_prove_group_emptiness() {
        assert!(full_proc_view(b"1 2 0:1 / /proc rw - proc proc rw\n").is_ok());
        for info in [
            b"1 2 0:1 / /proc rw - proc proc rw,hidepid=2\n".as_slice(),
            b"1 2 0:1 / /proc rw,hidepid=1 - proc proc rw\n",
            b"1 2 0:1 /subset /proc rw - proc proc rw\n",
            b"1 2 0:1 / /proc rw - tmpfs tmpfs rw\n",
            b"1 2 0:1 / /somewhere rw - proc proc rw\n",
        ] {
            assert!(full_proc_view(info).is_err());
        }
    }
    #[test]
    fn deadline_and_row_bounds_never_report_empty() {
        assert!(
            scan(
                44,
                [Ok(10)],
                |_| unreachable!(),
                |_| unreachable!(),
                Instant::now()
            )
            .is_err()
        );
        assert!(
            scan(
                44,
                (0..=MAX_ROWS).map(|_| Ok(10)),
                |_| Ok(b"10 (other) S 1 99 0".to_vec()),
                |_| unreachable!(),
                deadline()
            )
            .is_err()
        );
        assert!(process_group_is_empty(u32::MAX).is_err());
    }
}
