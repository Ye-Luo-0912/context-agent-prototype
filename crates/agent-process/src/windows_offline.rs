//! Native, network-capability-free verification process. The package SID is
//! granted access only to caller-owned staging directories. Explicit handle
//! inheritance and atomic Job assignment are installed at process creation.
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString, c_void};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, ChildStdout, Command, ExitStatus};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND,
    GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Globalization::lstrlenW;
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    ConvertStringSidToSidW, EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW,
    NO_MULTIPLE_TRUSTEE, SDDL_REVISION_1, SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW,
    TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
};
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeleteAppContainerProfile,
    DeriveAppContainerSidFromAppContainerName, GetAppContainerFolderPath,
};
use windows_sys::Win32::Security::{
    ACL, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, DeriveCapabilitySidsFromName, FreeSid,
    GetLengthSid, GetSecurityDescriptorSacl, GetTokenInformation, LABEL_SECURITY_INFORMATION,
    OBJECT_INHERIT_ACE, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES,
    SID_AND_ATTRIBUTES, SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TOKEN_USER, TokenIntegrityLevel, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, CreateFileW, DELETE, FILE_DELETE_CHILD, FILE_FLAG_FIRST_PIPE_INSTANCE,
    FILE_FLAG_OVERLAPPED, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    OPEN_EXISTING, PIPE_ACCESS_INBOUND,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::JobObjects::{
    JOB_OBJECT_CPU_RATE_CONTROL_ENABLE, JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
    JOB_OBJECT_LIMIT_JOB_MEMORY, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_CPU_RATE_CONTROL_INFORMATION, JOBOBJECT_CPU_RATE_CONTROL_INFORMATION_0,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
    JobObjectCpuRateControlInformation, JobObjectExtendedLimitInformation, OpenJobObjectW,
    QueryInformationJobObject, SetInformationJobObject,
};
use windows_sys::Win32::System::Pipes::{CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS};
use windows_sys::Win32::System::SystemServices::{
    JOB_OBJECT_QUERY, SE_GROUP_ENABLED, SE_GROUP_INTEGRITY,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetActiveProcessorCount,
    GetCurrentProcess, GetExitCodeProcess, InitializeProcThreadAttributeList,
    LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcessToken,
    PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROC_THREAD_ATTRIBUTE_JOB_LIST, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
    PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess,
    UpdateProcThreadAttribute, WaitForSingleObject,
};
use windows_sys::Win32::System::WindowsProgramming::PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT;

use crate::OfflineResourceLimits;

const PROFILE_PREFIX: &str = "context.agent.verification.";

fn windows_verification_profile(identity: uuid::Uuid) -> String {
    format!("{PROFILE_PREFIX}{}", identity.simple())
}

pub struct WindowsVerificationContainer {
    sid: PSID,
    identity: uuid::Uuid,
}

impl WindowsVerificationContainer {
    /// Use the OS account's folder, independent of a session's LOCALAPPDATA override.
    pub fn local_app_data() -> io::Result<PathBuf> {
        use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath};

        let mut folder = null_mut();
        check_hresult(unsafe {
            SHGetKnownFolderPath(&FOLDERID_LocalAppData, 0, null_mut(), &mut folder)
        })?;
        if folder.is_null() {
            return Err(io::Error::other(
                "Windows returned no local application data path",
            ));
        }
        let length = unsafe { lstrlenW(folder) } as usize;
        let path = PathBuf::from(OsString::from_wide(unsafe {
            std::slice::from_raw_parts(folder, length)
        }));
        unsafe { CoTaskMemFree(folder.cast()) };
        Ok(path)
    }

    /// Create a private root whose copies inherit the host user's security
    /// rights even when the session volume grants only inherited Modify.
    pub fn create_private_staging(path: &Path) -> io::Result<()> {
        let user = current_user_sid()?;
        let sddl = wide(OsStr::new(&format!(
            "D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)"
        )))?;
        let mut descriptor = LocalMemory::default();
        check(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor.0,
                null_mut(),
            )
        })?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: 0,
        };
        let path = wide(path.as_os_str())?;
        check(unsafe { CreateDirectoryW(path.as_ptr(), &attributes) })
    }

    pub fn create(identity: uuid::Uuid) -> io::Result<Self> {
        let name = wide(OsStr::new(&windows_verification_profile(identity)))?;
        let mut sid = null_mut();
        // No network, user data, or other capabilities are granted.
        let result = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                name.as_ptr(),
                name.as_ptr(),
                null(),
                0,
                &mut sid,
            )
        };
        check_hresult(result)?;
        if sid.is_null() {
            return Err(io::Error::other(
                "AppContainer creation returned no package SID",
            ));
        }
        Ok(Self { sid, identity })
    }

    pub(crate) fn job_name(&self) -> Vec<u16> {
        verification_job_name(self.identity)
    }

    /// CreateProcessW selects this profile directory for TEMP and TMP. Use
    /// the same root for the runtime's scratch aliases so writes share one
    /// temporary directory even after Windows rewrites the environment.
    pub fn scratch_directory(&self) -> io::Result<PathBuf> {
        profile_temp(self.sid)
    }

    /// The quota volume admits the host user and the exact package SID on
    /// both the filesystem and the device. The verifier runs at Untrusted
    /// integrity for this mode, so the ordinary Low profile paths stay closed.
    pub fn mount_quota(
        &self,
        limits: OfflineResourceLimits,
    ) -> io::Result<crate::WindowsQuotaVolume> {
        limits.validate().map_err(io::Error::other)?;
        let total = usize::try_from(limits.max_scratch_bytes.unwrap_or(limits.memory_bytes))
            .map_err(io::Error::other)?;
        let file = limits.max_file_bytes.map_or(usize::MAX, |limit| {
            usize::try_from(limit).unwrap_or(usize::MAX)
        });
        let path = self.scratch_directory()?;
        std::fs::create_dir_all(&path)?;
        require_plain_dir(
            path.parent()
                .ok_or_else(|| io::Error::other("missing profile directory"))?,
        )?;
        require_plain_dir(&path)?;
        if std::fs::read_dir(&path)?.next().transpose()?.is_some() {
            return Err(io::Error::other("quota profile Temp must be empty"));
        }
        let user = current_user_sid()?;
        let package = sid_string(self.sid)?;
        let access = FILE_GENERIC_READ
            | FILE_GENERIC_WRITE
            | FILE_GENERIC_EXECUTE
            | DELETE
            | FILE_DELETE_CHILD;
        let security = format!(
            "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{user})(A;;0x{access:x};;;{package})S:(ML;;NW;;;S-1-16-0)"
        );
        crate::WindowsQuotaVolume::mount(&path, &security, file, total)
    }

    /// Remove only the directory link of the reserved profile's Temp volume.
    /// Callers must hold its reservation lock and confirm Job exit first.
    pub fn unlink_quota_mount(identity: uuid::Uuid) -> io::Result<()> {
        let name = wide(OsStr::new(&windows_verification_profile(identity)))?;
        let mut sid = null_mut();
        check_hresult(unsafe {
            DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut sid)
        })?;
        let path = profile_temp(sid);
        unsafe {
            FreeSid(sid);
        }
        let path = match path {
            Ok(path) => path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) => {
                use std::os::windows::fs::MetadataExt;
                require_plain_dir(
                    path.parent()
                        .ok_or_else(|| io::Error::other("missing profile directory"))?,
                )?;
                if metadata.file_attributes() & 0x400 != 0 {
                    // RemoveDirectoryW (used by remove_dir) removes a mount
                    // junction without traversing the volume.
                    std::fs::remove_dir(&path)?;
                }
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

fn require_plain_dir(path: &Path) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;
    let facts = std::fs::symlink_metadata(path)?;
    if !facts.is_dir() || facts.file_attributes() & 0x400 != 0 {
        return Err(io::Error::other(
            "quota profile path is a reparse point or not a directory",
        ));
    }
    Ok(())
}

fn sid_string(sid: PSID) -> io::Result<String> {
    let mut sid_text = null_mut();
    check(unsafe { ConvertSidToStringSidW(sid, &mut sid_text) })?;
    let _sid_buffer = LocalMemory(sid_text.cast());
    let units = unsafe { std::slice::from_raw_parts(sid_text, lstrlenW(sid_text) as usize) };
    String::from_utf16(units).map_err(io::Error::other)
}

fn current_user_sid() -> io::Result<String> {
    let mut token = null_mut();
    check(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) })?;
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut needed = 0;
    unsafe {
        GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut needed);
    }
    if needed < size_of::<TOKEN_USER>() as u32 {
        return Err(io::Error::last_os_error());
    }
    let mut data = vec![0_usize; (needed as usize).div_ceil(size_of::<usize>())];
    check(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            data.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    })?;
    sid_string(unsafe { (*data.as_ptr().cast::<TOKEN_USER>()).User.Sid })
}

fn profile_temp(sid: PSID) -> io::Result<PathBuf> {
    let sid = wide(OsStr::new(&sid_string(sid)?))?;
    let mut folder = null_mut();
    let status = unsafe { GetAppContainerFolderPath(sid.as_ptr(), &mut folder) };
    let scratch = check_hresult(status).and_then(|()| {
        if folder.is_null() {
            return Err(io::Error::other(
                "AppContainer returned no profile directory",
            ));
        }
        // The successful Userenv call returns a NUL-terminated UTF-16 path.
        let units = unsafe { std::slice::from_raw_parts(folder, lstrlenW(folder) as usize) };
        let profile = std::path::PathBuf::from(OsString::from_wide(units));
        if !profile.is_absolute() {
            return Err(io::Error::other(
                "AppContainer returned a relative profile directory",
            ));
        }
        Ok(profile.join("Temp"))
    });
    unsafe {
        CoTaskMemFree(folder.cast());
    }
    scratch
}

impl WindowsVerificationContainer {
    /// Recover an owned reservation only after its host lock is available.
    /// Native Job termination is confirmed before dropping the AppContainer profile.
    pub fn settle_job(identity: uuid::Uuid, deadline: std::time::Instant) -> io::Result<()> {
        let name = verification_job_name(identity);
        let handle = unsafe { OpenJobObjectW(JOB_OBJECT_QUERY, 0, name.as_ptr()) };
        if handle.is_null() {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) {
                Ok(())
            } else {
                Err(error)
            };
        }
        let job = unsafe { OwnedHandle::from_raw_handle(handle) };
        // Host death closes the last owning handle and requests kernel
        // termination. Opening a read handle lets us witness termination
        // while it completes without signalling a Job already closing.
        loop {
            let mut accounting: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION =
                unsafe { std::mem::zeroed() };
            check(unsafe {
                QueryInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectBasicAccountingInformation,
                    (&mut accounting as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                    size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    null_mut(),
                )
            })?;
            if accounting.ActiveProcesses == 0 {
                return Ok(());
            }
            if std::time::Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Windows verification Job still has active processes",
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// The reservation's UUID determines the only profile it may remove.
    pub fn delete(identity: uuid::Uuid) -> io::Result<()> {
        let name = wide(OsStr::new(&windows_verification_profile(identity)))?;
        let result = unsafe { DeleteAppContainerProfile(name.as_ptr()) };
        if matches!(check_hresult(result).as_ref().err().and_then(|error| error.raw_os_error()), Some(code) if code == ERROR_FILE_NOT_FOUND as i32 || code == ERROR_PATH_NOT_FOUND as i32)
        {
            return Ok(());
        }
        check_hresult(result)
    }

    /// Only for a newly created private staging directory. The package entry
    /// inherits into its copies, leaving the original project's ACL intact.
    pub fn grant_staging_access(&self, path: &Path, writable: bool) -> io::Result<()> {
        let path = wide(path.as_os_str())?;
        let mut old_acl = null_mut();
        let mut original = LocalMemory::default();
        let status = unsafe {
            GetNamedSecurityInfoW(
                path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                &mut old_acl,
                null_mut(),
                &mut original.0,
            )
        };
        check_status(status)
            .map_err(|error| io::Error::other(format!("read staging DACL: {error}")))?;
        let write_access = if writable {
            FILE_GENERIC_WRITE | FILE_DELETE_CHILD | DELETE
        } else {
            0
        };
        let entry = EXPLICIT_ACCESS_W {
            grfAccessPermissions: FILE_GENERIC_READ | FILE_GENERIC_EXECUTE | write_access,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE,
            Trustee: TRUSTEE_W {
                pMultipleTrustee: null_mut(),
                MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_UNKNOWN,
                ptstrName: self.sid.cast(),
            },
        };
        let mut acl: *mut ACL = null_mut();
        let result = unsafe { SetEntriesInAclW(1, &entry, old_acl, &mut acl) };
        let _acl_owner = LocalMemory(acl.cast());
        check_status(result)?;
        let result = unsafe {
            SetNamedSecurityInfoW(
                path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                acl,
                null(),
            )
        };
        check_status(result)
            .map_err(|error| io::Error::other(format!("set staging DACL: {error}")))?;
        set_staging_integrity(&path, writable)
            .map_err(|error| io::Error::other(format!("set staging integrity label: {error}")))
    }
}

fn verification_job_name(identity: uuid::Uuid) -> Vec<u16> {
    format!("Local\\{}", windows_verification_profile(identity))
        .encode_utf16()
        .chain([0])
        .collect()
}

impl Drop for WindowsVerificationContainer {
    fn drop(&mut self) {
        unsafe {
            FreeSid(self.sid);
        }
    }
}

fn set_staging_integrity(path: &[u16], writable: bool) -> io::Result<()> {
    let label = if writable {
        "S:(ML;OICI;NW;;;LW)"
    } else {
        "S:(ML;OICI;NW;;;ME)"
    };
    let label = wide(OsStr::new(label))?;
    let mut descriptor = LocalMemory::default();
    let mut sacl = null_mut();
    let mut present = 0;
    let mut defaulted = 0;
    check(unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            label.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor.0,
            null_mut(),
        )
    })?;
    check(unsafe {
        GetSecurityDescriptorSacl(descriptor.0, &mut present, &mut sacl, &mut defaulted)
    })?;
    if present == 0 || sacl.is_null() {
        return Err(io::Error::other("mandatory staging label is absent"));
    }
    check_status(unsafe {
        SetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null(),
            sacl,
        )
    })
}

#[derive(Default)]
struct LocalMemory(PSECURITY_DESCRIPTOR);
impl Drop for LocalMemory {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                LocalFree(self.0);
            }
        }
    }
}

#[derive(Default)]
struct CapabilitySids {
    entries: *mut PSID,
    count: u32,
}

impl Drop for CapabilitySids {
    fn drop(&mut self) {
        if !self.entries.is_null() {
            unsafe {
                for index in 0..self.count as usize {
                    LocalFree(*self.entries.add(index));
                }
                LocalFree(self.entries.cast());
            }
        }
    }
}

impl CapabilitySids {
    fn registry_read() -> io::Result<Self> {
        let name = wide(OsStr::new("registryRead"))?;
        let mut groups = Self::default();
        let mut capabilities = Self::default();
        check(unsafe {
            DeriveCapabilitySidsFromName(
                name.as_ptr(),
                &mut groups.entries,
                &mut groups.count,
                &mut capabilities.entries,
                &mut capabilities.count,
            )
        })?;
        if capabilities.count != 1 || capabilities.entries.is_null() {
            return Err(io::Error::other("Windows did not resolve registryRead"));
        }
        Ok(capabilities)
    }
}

struct AttributeList {
    _storage: Vec<usize>,
    list: LPPROC_THREAD_ATTRIBUTE_LIST,
}

impl AttributeList {
    fn new(count: u32) -> io::Result<Self> {
        let mut bytes = 0;
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), count, 0, &mut bytes);
        }
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut storage = vec![0_usize; bytes.div_ceil(size_of::<usize>())];
        let list = storage.as_mut_ptr().cast();
        check(unsafe { InitializeProcThreadAttributeList(list, count, 0, &mut bytes) })?;
        Ok(Self {
            _storage: storage,
            list,
        })
    }

    fn set<T>(&mut self, key: u32, value: &T) -> io::Result<()> {
        check(unsafe {
            UpdateProcThreadAttribute(
                self.list,
                0,
                key as usize,
                (value as *const T).cast(),
                size_of::<T>(),
                null_mut(),
                null_mut(),
            )
        })
    }
}

impl Drop for AttributeList {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.list);
        }
    }
}

fn pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    // Rust ChildStdout/ChildStderr take overlapped handles on Windows.
    // CreatePipe and std::io::pipe yield synchronous handles instead.
    let name = wide(OsStr::new(&format!(
        r"\\.\pipe\context-agent-verification-{}",
        uuid::Uuid::new_v4().simple()
    )))?;
    let reader = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_REJECT_REMOTE_CLIENTS,
            1,
            0,
            16 * 1024,
            0,
            null(),
        )
    };
    if reader == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let reader = unsafe { OwnedHandle::from_raw_handle(reader) };
    let writer = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE,
            0,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    };
    if writer == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let writer = unsafe { OwnedHandle::from_raw_handle(writer) };
    let child_writer = inherit_handle(writer.as_raw_handle())?;
    Ok((reader, child_writer))
}

fn inherited_null() -> io::Result<OwnedHandle> {
    let input = std::fs::File::open("NUL")?;
    inherit_handle(input.as_raw_handle())
}

fn inherit_handle(handle: HANDLE) -> io::Result<OwnedHandle> {
    let current = unsafe { GetCurrentProcess() };
    let mut copy = null_mut();
    check(unsafe {
        DuplicateHandle(
            current,
            handle,
            current,
            &mut copy,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    })?;
    Ok(unsafe { OwnedHandle::from_raw_handle(copy) })
}

fn wide(value: &OsStr) -> io::Result<Vec<u16>> {
    let mut value: Vec<_> = value.encode_wide().collect();
    if value.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "embedded NUL"));
    }
    value.push(0);
    Ok(value)
}

// MS CRT argv quoting, including backslashes immediately before a quote or
// before the closing delimiter. No command interpreter is added by this path.
fn command_line(command: &Command) -> io::Result<Vec<u16>> {
    let mut line = Vec::new();
    for arg in std::iter::once(command.get_program()).chain(command.get_args()) {
        if !line.is_empty() {
            line.push(b' ' as u16);
        }
        line.push(b'"' as u16);
        let mut backslashes = 0;
        for unit in arg.encode_wide() {
            match unit {
                0 => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "embedded NUL in argument",
                    ));
                }
                92 => {
                    backslashes += 1;
                    continue;
                }
                34 => line.extend(std::iter::repeat_n(92, backslashes + 1)),
                _ => {}
            }
            line.extend(std::iter::repeat_n(92, backslashes));
            backslashes = 0;
            line.push(unit);
        }
        line.extend(std::iter::repeat_n(92, backslashes * 2));
        line.push(b'"' as u16);
    }
    line.push(0);
    Ok(line)
}

fn environment(command: &Command) -> io::Result<Vec<u16>> {
    // The sandbox takes only explicit child variables, independent of what
    // was inherited by the host or retained in std::process::Command.
    let mut entries = BTreeMap::<String, OsString>::new();
    for (name, value) in command.get_envs() {
        let Some(value) = value else {
            continue;
        };
        let name = name
            .to_str()
            .filter(|name| !name.is_empty() && !name.contains('='))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "invalid environment name")
            })?;
        entries.insert(name.to_ascii_uppercase(), value.to_owned());
    }
    // CreateProcessW uses the real profile base to find the SID's private
    // AppContainer directories. Include this OS path without inheriting the
    // remaining parent environment.
    let app_data = std::env::var_os("LOCALAPPDATA").ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "LOCALAPPDATA for AppContainer profile",
        )
    })?;
    entries.insert("LOCALAPPDATA".to_owned(), app_data);
    let mut block = Vec::new();
    for (name, value) in entries {
        let mut entry = OsString::from(name);
        entry.push("=");
        entry.push(value);
        block.extend(wide(&entry)?);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

pub(crate) struct OfflineProcess {
    process: OwnedHandle,
    pub(crate) pid: u32,
    pub(crate) stdout: Option<ChildStdout>,
    pub(crate) stderr: Option<ChildStderr>,
}

impl OfflineProcess {
    pub(crate) fn spawn(
        command: &Command,
        container: &WindowsVerificationContainer,
        job: HANDLE,
        quota: bool,
    ) -> io::Result<Self> {
        let cwd = command
            .get_current_dir()
            .filter(|path| path.is_absolute())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "sandbox requires an absolute cwd",
                )
            })?;
        if !Path::new(command.get_program()).is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "sandbox requires an absolute executable",
            ));
        }
        let cwd = wide(cwd.as_os_str())?;
        let program = wide(command.get_program())?;
        let mut line = command_line(command)?;
        let env = environment(command)?;
        let input = inherited_null()?;
        let (out_read, out_write) = pipe()?;
        let (err_read, err_write) = pipe()?;
        let handles = [
            input.as_raw_handle(),
            out_write.as_raw_handle(),
            err_write.as_raw_handle(),
        ];
        let jobs = [job];
        // DLL activation reads the Windows SideBySide settings under HKLM
        // (including for CPython). Use the system's read-only registry
        // capability and keep the process in the less-privileged container.
        let registry_read = CapabilitySids::registry_read()?;
        let mut capability = SID_AND_ATTRIBUTES {
            Sid: unsafe { *registry_read.entries },
            Attributes: SE_GROUP_ENABLED as u32,
        };
        let caps = SECURITY_CAPABILITIES {
            AppContainerSid: container.sid,
            Capabilities: &mut capability,
            CapabilityCount: 1,
            Reserved: 0,
        };
        let package_policy = PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT;
        let mut attrs = AttributeList::new(4)?;
        attrs.set(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, &caps)?;
        attrs.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)?;
        attrs.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
        attrs.set(
            PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY,
            &package_policy,
        )?;
        let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        [
            startup.StartupInfo.hStdInput,
            startup.StartupInfo.hStdOutput,
            startup.StartupInfo.hStdError,
        ] = handles;
        startup.lpAttributeList = attrs.list;
        let mut created: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        check(unsafe {
            CreateProcessW(
                program.as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                1,
                CREATE_NO_WINDOW
                    | CREATE_UNICODE_ENVIRONMENT
                    | EXTENDED_STARTUPINFO_PRESENT
                    | if quota { CREATE_SUSPENDED } else { 0 },
                env.as_ptr().cast(),
                cwd.as_ptr(),
                &startup.StartupInfo,
                &mut created,
            )
        })?;
        let thread = unsafe { OwnedHandle::from_raw_handle(created.hThread) };
        let child = Self {
            process: unsafe { OwnedHandle::from_raw_handle(created.hProcess) },
            pid: created.dwProcessId,
            stdout: Some(out_read.into()),
            stderr: Some(err_read.into()),
        };
        if quota {
            if let Err(error) = lower_integrity(child.process.as_raw_handle()) {
                let _ = child.kill();
                return Err(error);
            }
            if unsafe { ResumeThread(thread.as_raw_handle()) } != 1 {
                let error = io::Error::last_os_error();
                let _ = child.kill();
                return Err(error);
            }
        }
        Ok(child)
    }

    pub(crate) fn try_wait(&self) -> io::Result<Option<ExitStatus>> {
        let handle = self.process.as_raw_handle();
        match unsafe { WaitForSingleObject(handle, 0) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                let mut status = 0;
                check(unsafe { GetExitCodeProcess(handle, &mut status) })?;
                Ok(Some(ExitStatus::from_raw(status)))
            }
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub(crate) fn kill(&self) -> io::Result<()> {
        check(unsafe { TerminateProcess(self.process.as_raw_handle(), 1) })
    }
}

fn lower_integrity(process: HANDLE) -> io::Result<()> {
    let mut token = null_mut();
    check(unsafe { OpenProcessToken(process, TOKEN_ADJUST_DEFAULT | TOKEN_QUERY, &mut token) })?;
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut sid = null_mut();
    let name = wide(OsStr::new("S-1-16-0"))?;
    check(unsafe { ConvertStringSidToSidW(name.as_ptr(), &mut sid) })?;
    let _sid = LocalMemory(sid);
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: sid,
            Attributes: SE_GROUP_INTEGRITY as u32,
        },
    };
    check(unsafe {
        SetTokenInformation(
            token.as_raw_handle(),
            TokenIntegrityLevel,
            (&label as *const TOKEN_MANDATORY_LABEL).cast(),
            size_of::<TOKEN_MANDATORY_LABEL>() as u32 + GetLengthSid(sid),
        )
    })
    .map_err(|error| io::Error::other(format!("lower quota verifier integrity: {error}")))
}

pub(crate) fn apply_limits(job: HANDLE, limits: OfflineResourceLimits) -> io::Result<()> {
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    check(unsafe {
        QueryInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&mut info as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            null_mut(),
        )
    })?;
    info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
    info.JobMemoryLimit = usize::try_from(limits.memory_bytes).map_err(io::Error::other)?;
    set_job(job, JobObjectExtendedLimitInformation, &info)?;
    // Job CPU rates are relative to every processor group (ALL_PROCESSOR_GROUPS).
    let processors = u64::from(unsafe { GetActiveProcessorCount(u16::MAX) });
    if processors == 0 {
        return Err(io::Error::last_os_error());
    }
    let rate = (u64::from(limits.cpu_millis) * 10 / processors).min(10_000);
    if rate == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "CPU rate below the Job scheduler resolution",
        ));
    }
    let rate = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION {
        ControlFlags: JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
        Anonymous: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION_0 {
            CpuRate: rate as u32,
        },
    };
    set_job(job, JobObjectCpuRateControlInformation, &rate)
}

fn set_job<T>(job: HANDLE, class: i32, value: &T) -> io::Result<()> {
    check(unsafe {
        SetInformationJobObject(
            job,
            class,
            (value as *const T).cast::<c_void>(),
            size_of::<T>() as u32,
        )
    })
}

fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn check_status(status: u32) -> io::Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

fn check_hresult(result: i32) -> io::Result<()> {
    if result >= 0 {
        return Ok(());
    }
    if result as u32 & 0x1fff_0000 == 0x0007_0000 {
        Err(io::Error::from_raw_os_error(result & 0xffff))
    } else {
        Err(io::Error::other(format!(
            "AppContainer HRESULT 0x{:08x}",
            result as u32
        )))
    }
}
