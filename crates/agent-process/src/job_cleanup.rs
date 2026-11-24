//! Windows Job termination receipts. A zero accounting count alone can precede
//! the process handle becoming signalled, so pin members before the first kill.

use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::sync::Mutex;
use tokio::time::Instant;
use windows_sys::Win32::Foundation::{
    ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::JobObjects::{
    IsProcessInJob, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_PROCESS_ID_LIST,
    JobObjectBasicAccountingInformation, JobObjectBasicProcessIdList, QueryInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

const MAX_MEMBERS: usize = 4096;

struct Snapshot {
    members: Vec<OwnedHandle>,
    total_assigned: u32,
}

#[derive(Default)]
pub(crate) struct CleanupTracker(Mutex<Option<Result<Snapshot, String>>>);

fn within(deadline: Instant) -> Result<(), String> {
    if Instant::now() >= deadline {
        Err("owned Job cleanup deadline elapsed".into())
    } else {
        Ok(())
    }
}

fn accounting(job: HANDLE) -> Result<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, String> {
    let mut info = unsafe { std::mem::zeroed::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() };
    let ok = unsafe {
        QueryInformationJobObject(
            job,
            JobObjectBasicAccountingInformation,
            std::ptr::from_mut(&mut info).cast(),
            std::mem::size_of_val(&info) as u32,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(format!(
            "observe owned Job accounting: {}",
            std::io::Error::last_os_error()
        ))
    } else {
        Ok(info)
    }
}

fn snapshot(job: HANDLE, deadline: Instant) -> Result<Snapshot, String> {
    within(deadline)?;
    let before = accounting(job)?;
    let mut capacity = 64usize;
    let ids = loop {
        within(deadline)?;
        // usize storage provides the alignment required by ULONG_PTR. The
        // flexible-array header consists of two u32s followed by those IDs.
        let header_words = 8 / std::mem::size_of::<usize>();
        let mut buffer = vec![0usize; header_words + capacity];
        let list = buffer
            .as_mut_ptr()
            .cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
        let ok = unsafe {
            QueryInformationJobObject(
                job,
                JobObjectBasicProcessIdList,
                list.cast(),
                (buffer.len() * std::mem::size_of::<usize>()) as u32,
                std::ptr::null_mut(),
            )
        };
        let assigned = unsafe { (*list).NumberOfAssignedProcesses } as usize;
        let count = unsafe { (*list).NumberOfProcessIdsInList } as usize;
        if ok != 0 && count == assigned && count <= capacity {
            break buffer[header_words..header_words + count].to_vec();
        }
        if ok == 0 && std::io::Error::last_os_error().raw_os_error() != Some(ERROR_MORE_DATA as i32)
        {
            return Err(format!(
                "enumerate owned Job: {}",
                std::io::Error::last_os_error()
            ));
        }
        if capacity == MAX_MEMBERS || assigned > MAX_MEMBERS {
            return Err("owned Job membership exceeds the cleanup observation bound".into());
        }
        capacity = capacity.saturating_mul(2).max(assigned).min(MAX_MEMBERS);
    };
    let mut members = Vec::with_capacity(ids.len());
    for id in ids {
        within(deadline)?;
        let pid = u32::try_from(id).map_err(|_| "invalid owned Job process identity")?;
        let handle = match crate::lifecycle::windows_process_handle(
            pid,
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
        ) {
            Ok(handle) => handle,
            Err(error) if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => continue,
            Err(error) => return Err(format!("open owned Job member {pid}: {error}")),
        };
        let mut contained = 0;
        if unsafe { IsProcessInJob(handle.as_raw_handle(), job, &mut contained) } == 0
            || contained == 0
        {
            return Err(format!(
                "owned Job member {pid} changed or could not be verified"
            ));
        }
        members.push(handle);
    }
    let after = accounting(job)?;
    if before.TotalProcesses != after.TotalProcesses {
        return Err("owned Job membership changed while capturing cleanup evidence".into());
    }
    within(deadline)?;
    Ok(Snapshot {
        members,
        total_assigned: after.TotalProcesses,
    })
}

impl CleanupTracker {
    pub(crate) fn requested(&self) -> bool {
        self.0.lock().map_or(true, |state| state.is_some())
    }

    pub(crate) fn request(&self, job: HANDLE, deadline: Instant) -> Result<(), String> {
        let mut state = self
            .0
            .lock()
            .map_err(|_| "owned Job cleanup lock poisoned")?;
        if state.is_none() {
            let mut receipt = snapshot(job, deadline);
            // Always attempt the kill, even when enumeration is incomplete.
            // Incomplete evidence remains unknown and retains this owner.
            if unsafe { TerminateJobObject(job, 1) } == 0 {
                receipt = Err(format!(
                    "terminate owned Job: {}",
                    std::io::Error::last_os_error()
                ));
            }
            *state = Some(receipt);
        }
        match state
            .as_ref()
            .expect("the first request records its evidence")
        {
            Ok(_) => Ok(()),
            Err(reason) => Err(reason.clone()),
        }
    }

    pub(crate) fn exited(&self, job: HANDLE, deadline: Instant) -> Result<bool, String> {
        within(deadline)?;
        let state = self
            .0
            .lock()
            .map_err(|_| "owned Job cleanup lock poisoned")?;
        let receipt = match state.as_ref() {
            Some(Ok(receipt)) => receipt,
            Some(Err(reason)) => return Err(reason.clone()),
            None => return Err("owned Job has no cleanup request receipt".into()),
        };
        let info = accounting(job)?;
        if info.TotalProcesses != receipt.total_assigned {
            return Err("new owned Job membership invalidated the cleanup snapshot".into());
        }
        let mut all_exited = true;
        for member in &receipt.members {
            within(deadline)?;
            match unsafe { WaitForSingleObject(member.as_raw_handle(), 0) } {
                WAIT_OBJECT_0 => {}
                WAIT_TIMEOUT => all_exited = false,
                _ => {
                    return Err(format!(
                        "observe owned Job member exit: {}",
                        std::io::Error::last_os_error()
                    ));
                }
            }
        }
        within(deadline)?;
        Ok(info.ActiveProcesses == 0 && all_exited)
    }
}
