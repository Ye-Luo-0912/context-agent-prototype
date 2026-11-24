//! Bounded native cleanup of the observable descendants of a verified root.
//! This is process ownership, never task scheduling or permission authority.
use std::{
    collections::{HashMap, HashSet},
    ffi::c_void,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::OnceLock,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_NO_MORE_FILES, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
            JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
            TerminateJobObject,
        },
        LibraryLoader::{GetModuleHandleW, GetProcAddress},
        Threading::{
            GetProcessId, PROCESS_QUERY_INFORMATION, PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE,
            PROCESS_TERMINATE, WaitForSingleObject,
        },
    },
};

pub(crate) const CLEANUP_BUDGET: Duration = Duration::from_secs(2);
const MAX_TREE: usize = 4096;
const MAX_SNAPSHOT: usize = 65_536;

fn check_deadline(deadline: Instant) -> Result<(), String> {
    if Instant::now() >= deadline {
        Err("native tree cleanup timed out".into())
    } else {
        Ok(())
    }
}

fn error(stage: &str) -> String {
    format!("{stage}: {}", std::io::Error::last_os_error())
}

struct CleanupJob(OwnedHandle);
impl CleanupJob {
    fn new() -> Result<Self, String> {
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(error("create cleanup job"));
        }
        let job = Self(unsafe { OwnedHandle::from_raw_handle(handle) });
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        // No breakaway or resource/priority policy change during recovery.
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if unsafe {
            SetInformationJobObject(
                job.raw(),
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                std::mem::size_of_val(&limits) as u32,
            )
        } == 0
        {
            return Err(error("configure cleanup job"));
        }
        Ok(job)
    }
    fn raw(&self) -> HANDLE {
        self.0.as_raw_handle()
    }
    fn contains(&self, handle: &OwnedHandle) -> Result<bool, String> {
        let mut present = 0;
        if unsafe { IsProcessInJob(handle.as_raw_handle(), self.raw(), &mut present) } == 0 {
            return Err(error("query cleanup membership"));
        }
        Ok(present != 0)
    }
    fn assign(&self, handle: &OwnedHandle) -> Result<(), String> {
        if unsafe { AssignProcessToJobObject(self.raw(), handle.as_raw_handle()) } == 0 {
            return Err(error("enroll verified descendant in cleanup job"));
        }
        Ok(())
    }
    fn terminate(&self) -> Result<(), String> {
        if unsafe { TerminateJobObject(self.raw(), 1) } == 0 {
            return Err(error("terminate cleanup job"));
        }
        Ok(())
    }
    fn empty(&self) -> Result<bool, String> {
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe {
            QueryInformationJobObject(
                self.raw(),
                JobObjectBasicAccountingInformation,
                std::ptr::from_mut(&mut info).cast(),
                std::mem::size_of_val(&info) as u32,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(error("observe cleanup job accounting"));
        }
        Ok(info.ActiveProcesses == 0)
    }
}

#[repr(C)]
struct BasicProcessInformation {
    exit_status: i32,
    peb: *mut c_void,
    affinity: usize,
    priority: i32,
    pid: usize,
    parent: usize,
}
type QueryProcess = unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32, *mut u32) -> i32;

/// Resolve the documented native query at runtime and validate its layout.
/// Toolhelp's numeric PID alone cannot prove the opened object's parent.
fn parent_from_handle(handle: &OwnedHandle, pid: u32) -> Result<u32, String> {
    static QUERY: OnceLock<Option<QueryProcess>> = OnceLock::new();
    let query = QUERY
        .get_or_init(|| unsafe {
            let name: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
            let module = GetModuleHandleW(name.as_ptr());
            if module.is_null() {
                return None;
            }
            GetProcAddress(module, c"NtQueryInformationProcess".as_ptr().cast()).map(|function| {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, QueryProcess>(function)
            })
        })
        .ok_or("native parent query unavailable")?;
    let mut info: BasicProcessInformation = unsafe { std::mem::zeroed() };
    let mut returned = 0;
    let status = unsafe {
        query(
            handle.as_raw_handle(),
            0,
            std::ptr::from_mut(&mut info).cast(),
            std::mem::size_of_val(&info) as u32,
            &mut returned,
        )
    };
    if status < 0 || returned as usize != std::mem::size_of_val(&info) || info.pid != pid as usize {
        return Err(format!(
            "native parent identity query failed: status={status:#x}, bytes={returned}"
        ));
    }
    u32::try_from(info.parent).map_err(|_| "native parent PID is out of range".into())
}

fn created(handle: &OwnedHandle) -> Result<u64, String> {
    let token = crate::lifecycle::windows_token_from_handle(handle)?;
    u64::from_str_radix(&token, 16).map_err(|_| "invalid process creation identity".into())
}

fn exited(handle: &OwnedHandle) -> Result<bool, String> {
    match unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(error("observe owned process exit")),
    }
}

fn snapshot(deadline: Instant) -> Result<Vec<(u32, u32)>, String> {
    check_deadline(deadline)?;
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw == INVALID_HANDLE_VALUE {
        return Err(error("snapshot process tree"));
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of_val(&entry) as u32;
    let mut present = unsafe { Process32FirstW(handle.as_raw_handle(), &mut entry) };
    let mut rows = Vec::new();
    while present != 0 {
        check_deadline(deadline)?;
        if rows.len() >= MAX_SNAPSHOT {
            return Err("process snapshot exceeds its bound".into());
        }
        rows.push((entry.th32ProcessID, entry.th32ParentProcessID));
        present = unsafe { Process32NextW(handle.as_raw_handle(), &mut entry) };
    }
    if std::io::Error::last_os_error().raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
        return Err(error("enumerate process tree"));
    }
    check_deadline(deadline)?;
    Ok(rows)
}

struct Tracked {
    handle: OwnedHandle,
    created: u64,
}

fn descendant_birth(root: u64, parent: u64, child: u64) -> Result<bool, String> {
    if child < root {
        return Ok(false);
    }
    if child < parent {
        return Err("descendant names a reused intermediate parent".into());
    }
    Ok(true)
}

/// Keep the original two-second budget, including enumeration, enrollment and
/// exit observation. An incomplete tree, access failure or deadline is unknown.
pub(crate) fn terminate(pid: u32, root: &OwnedHandle, budget: Duration) -> Result<(), String> {
    let deadline = Instant::now() + budget.min(CLEANUP_BUDGET);
    check_deadline(deadline)?;
    if pid == 0 || unsafe { GetProcessId(root.as_raw_handle()) } != pid {
        return Err("cleanup root handle does not match its PID".into());
    }
    let root_created = created(root)?;
    // The supplied verified handle pins the root PID throughout this open.
    let owned_root = crate::lifecycle::windows_process_handle(
        pid,
        PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE,
    )
    .map_err(|e| format!("open verified root for cleanup enrollment: {e}"))?;
    if created(&owned_root)? != root_created {
        return Err("cleanup root creation identity changed".into());
    }
    let job = CleanupJob::new()?;
    job.assign(&owned_root)?;
    let mut known = HashMap::from([(
        pid,
        Tracked {
            handle: owned_root,
            created: root_created,
        },
    )]);
    loop {
        let rows = snapshot(deadline)?;
        let mut examined = HashSet::new();
        let mut added = false;
        loop {
            let candidates: Vec<_> = rows
                .iter()
                .copied()
                .filter(|(id, parent)| {
                    !known.contains_key(id) && !examined.contains(id) && known.contains_key(parent)
                })
                .collect();
            if candidates.is_empty() {
                break;
            }
            for (id, parent) in candidates {
                check_deadline(deadline)?;
                examined.insert(id);
                let child = crate::lifecycle::windows_process_handle(
                    id,
                    PROCESS_QUERY_INFORMATION
                        | PROCESS_SET_QUOTA
                        | PROCESS_SYNCHRONIZE
                        | PROCESS_TERMINATE,
                )
                .map_err(|e| format!("open observed descendant {id}: {e}"))?;
                if parent_from_handle(&child, id)? != parent {
                    return Err(format!(
                        "descendant {id} changed parent identity after snapshot"
                    ));
                }
                let birth = created(&child)?;
                // A process older than the root cannot descend from it.
                if !descendant_birth(root_created, known[&parent].created, birth)? {
                    continue;
                }
                if known.len() >= MAX_TREE {
                    return Err("cleanup tree exceeds its bound".into());
                }
                if !job.contains(&child)? {
                    job.assign(&child)?;
                }
                known.insert(
                    id,
                    Tracked {
                        handle: child,
                        created: birth,
                    },
                );
                added = true;
            }
        }
        // Every opened identity stays pinned through a fresh scan. A parent
        // replaced between snapshot and open must not hide its older heirs
        // merely because the replacement already inherited our Job.
        if !added {
            break;
        }
    }
    check_deadline(deadline)?;
    job.terminate()?;
    loop {
        check_deadline(deadline)?;
        let all_exited = known
            .values()
            .map(|p| exited(&p.handle))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .all(|done| done);
        if job.empty()? && all_exited {
            check_deadline(deadline)?;
            return Ok(());
        }
        std::thread::sleep(
            Duration::from_millis(5).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reused_parent_identity_cannot_authorize_an_older_heir() {
        assert!(!descendant_birth(100, 150, 90).unwrap());
        assert!(descendant_birth(100, 150, 125).is_err());
        assert!(descendant_birth(100, 150, 175).unwrap());
    }
}
