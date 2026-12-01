//! Confined directory-handle-relative filesystem primitives.
//!
//! `Workspace::resolve_relative` validates a path component by component and
//! returns an absolute path string; the caller then opens that string later.
//! Between the validation and the open, an attacker can swap any component
//! for a symlink / junction / reparse point that points outside the
//! workspace — the classic check-then-use (TOCTOU) race. Path-string
//! validation can never close that window.
//!
//! This module closes it by making "validate" and "open" one operation:
//! every component is resolved *relative to the already-open parent
//! directory handle*, and each component is opened with link-following
//! disabled. A directory handle pins the directory object itself — renaming
//! or replacing the path after we hold the handle cannot redirect the
//! descent, because the next step is taken through the handle, not the
//! name. Reparse substitution is rejected at open time.
//!
//! - Unix: `openat` with `O_NOFOLLOW` (`O_DIRECTORY` for intermediate
//!   components), `mkdirat`, `renameat`, `unlinkat`.
//! - Windows: `NtCreateFile` with a `RootDirectory` handle and
//!   `FILE_OPEN_REPARSE_POINT`, plus an explicit reparse-tag check after
//!   every open (any nonzero tag — symlink, junction, mount point,
//!   cloud placeholder — is rejected); the atomic replace uses
//!   `NtSetInformationFile` on the staged file handle within its pinned
//!   parent directory.
//!
//! Not covered: bind mounts on Unix (they require privileges to create and
//! are a directory, not a link) and the workspace root itself (it is
//! canonicalized at open and owned by the trusted core).

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd};

#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use std::os::windows::io::{AsRawHandle, FromRawHandle};

#[cfg(windows)]
use windows_sys::Wdk::{
    Foundation::OBJECT_ATTRIBUTES,
    Storage::FileSystem::{
        FILE_CREATE, FILE_DIRECTORY_FILE, FILE_DISPOSITION_INFORMATION, FILE_NON_DIRECTORY_FILE,
        FILE_OPEN, FILE_OPEN_FOR_BACKUP_INTENT, FILE_OPEN_IF, FILE_OPEN_REPARSE_POINT,
        FILE_RENAME_INFORMATION, FILE_SYNCHRONOUS_IO_NONALERT, FileDispositionInformation,
        FileRenameInformation, NtCreateFile, NtSetInformationFile,
    },
};
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE, STATUS_INVALID_HANDLE, UNICODE_STRING},
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FileAttributeTagInfo, FileIdInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx, SYNCHRONIZE,
    },
    System::IO::IO_STATUS_BLOCK,
};

/// An open directory handle plus the lexical path it was opened through
/// (for error messages and journal display only — the handle is the
/// authority, not the path).
pub struct ConfinedDir {
    #[cfg(unix)]
    fd: std::os::fd::OwnedFd,
    #[cfg(windows)]
    handle: std::os::windows::io::OwnedHandle,
    display: PathBuf,
}

/// Whether a failed directory-create primitive is known not to have changed
/// topology. Once the create syscall succeeds, inability to bind/identify the
/// new object must remain uncertain; callers may not record `NotApplied`.
#[derive(Debug)]
pub(crate) struct DirectoryCreateError {
    source: io::Error,
    may_have_created: bool,
}

impl DirectoryCreateError {
    fn not_created(source: io::Error) -> Self {
        Self {
            source,
            may_have_created: false,
        }
    }

    #[cfg(any(unix, test, not(any(unix, windows))))]
    fn created_but_unbound(source: io::Error) -> Self {
        Self {
            source,
            may_have_created: true,
        }
    }

    pub(crate) fn may_have_created(&self) -> bool {
        self.may_have_created
    }
}

impl std::fmt::Display for DirectoryCreateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.may_have_created {
            write!(
                formatter,
                "directory was created but could not be bound: {}",
                self.source
            )
        } else {
            self.source.fmt(formatter)
        }
    }
}

impl std::fmt::Debug for ConfinedDir {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConfinedDir")
            .field("display", &self.display)
            .finish()
    }
}

impl ConfinedDir {
    /// Open one directory entry relative to this handle.
    pub fn child_directory(&self, name: &OsStr) -> io::Result<Self> {
        require_child_name(name)?;
        self.open_child_dir(name)
    }

    pub fn still_child_directory(&self, name: &OsStr, directory: &Self) -> io::Result<bool> {
        require_child_name(name)?;
        self.named_entry_matches_dir(name, directory)
    }

    /// Open one regular file for reading, with the same confinement as a workspace read.
    pub fn child_file(&self, name: &OsStr) -> io::Result<std::fs::File> {
        require_child_name(name)?;
        let file = self.open_existing(name)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular file",
            ));
        }
        Ok(file)
    }

    /// Observe a previously identified workspace file without opening runtime state.
    pub fn file_revision(&self, relative: &Path) -> io::Result<agent_contracts::ContentDigest> {
        use std::path::Component;

        let parts: Vec<_> = relative.components().collect();
        let (last, parents) = parts.split_last().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "expected a workspace file")
        })?;
        let normal = |part| match part {
            Component::Normal(name) => Ok(name),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a relative file",
            )),
        };
        let mut directory = None;
        for part in parents {
            let name = normal(*part)?;
            directory = Some(directory.as_ref().unwrap_or(self).child_directory(name)?);
        }
        let mut file = directory
            .as_ref()
            .unwrap_or(self)
            .child_file(normal(*last)?)?;
        let before = file.metadata()?;
        let (len, revision) =
            super::bounded_open_file_revision(&mut file, super::MAX_MUTATION_BYTES)?;
        let after = file.metadata()?;
        if before.len() != len
            || before.len() != after.len()
            || before.modified()? != after.modified()?
        {
            return Err(io::Error::other(
                "workspace file changed while observing its revision",
            ));
        }
        Ok(revision)
    }

    /// Create or open an ordinary state subdirectory.
    pub fn state_directory(&self, name: &OsStr) -> io::Result<Self> {
        require_child_name(name)?;
        match self.create_child_dir(name) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        self.open_child_dir(name)
    }

    /// Hold a nonblocking lock on a pinned state file for a read/modify/write operation.
    pub fn lock_state_file(&self, name: &OsStr) -> io::Result<std::fs::File> {
        require_child_name(name)?;
        let file = self.open_or_create_regular_file(name)?;
        file.try_lock()?;
        Ok(file)
    }

    /// Publish a state entry via an atomic, handle-relative replacement.
    /// Rebuildable, checksummed caches can skip the durability barrier.
    pub fn write_state_file(&self, name: &OsStr, bytes: &[u8], durable: bool) -> io::Result<()> {
        use std::io::Write as _;
        require_child_name(name)?;
        let temporary = format!(".state-{}.tmp", agent_contracts::RunId::new());
        let temporary = OsStr::new(&temporary);
        let mut file = self.create_new_file(temporary)?;
        let result = file
            .write_all(bytes)
            .and_then(|()| if durable { file.sync_all() } else { Ok(()) })
            .and_then(|()| self.replace_file(&file, temporary, name));
        if result.is_err() {
            let _ = self.remove_open_file(&file, temporary);
        }
        result.and_then(|()| if durable { self.sync_all() } else { Ok(()) })
    }

    /// Open a workspace root directory handle. The root is canonicalized by
    /// the caller; `O_NOFOLLOW` / reparse rejection still guards it here so
    /// a swapped root cannot redirect the descent.
    pub fn open_root(path: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        {
            let fd = open_dir_fd(libc::AT_FDCWD, path.as_os_str())?;
            Ok(Self {
                fd,
                display: path.to_path_buf(),
            })
        }
        #[cfg(windows)]
        {
            let handle = open_root_handle(path, DIR_ACCESS)?;
            Ok(Self {
                handle,
                display: path.to_path_buf(),
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            Ok(Self {
                display: path.to_path_buf(),
            })
        }
    }

    /// Pin an input directory for inspection without requiring permission
    /// to change an installed executable or the operator's source tree.
    #[cfg(windows)]
    pub(crate) fn open_readonly_root(path: &Path) -> io::Result<Self> {
        Ok(Self {
            handle: open_root_handle(path, GENERIC_READ | SYNCHRONIZE)?,
            display: path.to_path_buf(),
        })
    }

    /// The lexical path this handle was opened through (display only).
    pub fn display(&self) -> &Path {
        &self.display
    }

    /// Establish a directory-entry durability barrier where the platform
    /// exposes one. Windows has no supported directory `FlushFileBuffers`
    /// equivalent; callers still sync the created file itself and retain the
    /// documented power-loss window for its directory entry.
    pub(crate) fn sync_all(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            // SAFETY: `dup` creates a new descriptor referring to the same
            // pinned directory; `File` takes sole ownership of the duplicate.
            let duplicated = unsafe { libc::dup(self.fd.as_raw_fd()) };
            if duplicated < 0 {
                return Err(io::Error::last_os_error());
            }
            let file = unsafe { std::fs::File::from_raw_fd(duplicated) };
            file.sync_all()
        }
        #[cfg(windows)]
        {
            Ok(())
        }
        #[cfg(not(any(unix, windows)))]
        {
            std::fs::File::open(&self.display)?.sync_all()
        }
    }

    /// Open an intermediate component as a directory, refusing to follow a
    /// link (symlink / junction / any reparse point).
    pub(crate) fn open_child_dir(&self, name: &OsStr) -> io::Result<Self> {
        let child_display = self.display.join(name);
        #[cfg(unix)]
        {
            let fd = open_dir_fd(self.fd.as_raw_fd(), name)?;
            Ok(Self {
                fd,
                display: child_display,
            })
        }
        #[cfg(windows)]
        {
            let handle = nt_open_relative(
                self.handle.as_raw_handle(),
                name,
                DIR_ACCESS,
                FILE_OPEN,
                FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT,
            )?;
            // Own the handle before the tag check (WORKSPACE-02).
            // SAFETY: `handle` is a fresh kernel handle with no other owner.
            let owned = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) };
            check_not_reparse(owned.as_raw_handle(), &child_display)?;
            Ok(Self {
                handle: owned,
                display: child_display,
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            if !child_display.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("not a directory: {}", child_display.display()),
                ));
            }
            Ok(Self {
                display: child_display,
            })
        }
    }

    /// Create a directory under this handle. Fails with `AlreadyExists`
    /// when the name is taken, so a pre-planted link cannot be shadowed.
    pub(crate) fn create_child_dir(&self, name: &OsStr) -> io::Result<()> {
        #[cfg(unix)]
        {
            let cname = to_cstring(name)?;
            // SAFETY: `cname` is a valid NUL-terminated path; mode applies
            // only on creation. The new directory is private to the runtime.
            let rc = unsafe { libc::mkdirat(self.fd.as_raw_fd(), cname.as_ptr(), 0o700) };
            if rc == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }
        #[cfg(windows)]
        {
            let handle = nt_open_relative(
                self.handle.as_raw_handle(),
                name,
                DIR_ACCESS,
                FILE_CREATE,
                FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT,
            )?;
            // SAFETY: the just-created directory handle has no other owner;
            // dropping it immediately closes the handle (the directory
            // itself stays on disk).
            drop(unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) });
            Ok(())
        }
        #[cfg(not(any(unix, windows)))]
        {
            std::fs::create_dir(self.display.join(name))
        }
    }

    /// Create one user-visible workspace directory and return a pinned
    /// handle that prevents replacement while the owning effect settles.
    /// This is deliberately a single component: recursive topology belongs
    /// to an explicit sequence of effects, not an implicit mkdir-p side
    /// effect hidden inside a file write.
    pub(crate) fn create_workspace_child_dir(
        &self,
        name: &OsStr,
        #[cfg(test)] fail_bind_after_create: bool,
    ) -> Result<Self, DirectoryCreateError> {
        #[cfg(not(unix))]
        let child_display = self.display.join(name);
        #[cfg(unix)]
        {
            let cname = to_cstring(name).map_err(DirectoryCreateError::not_created)?;
            // SAFETY: the name is NUL-terminated and resolved relative to
            // the pinned parent. 0o777 is narrowed by the process umask.
            let rc = unsafe { libc::mkdirat(self.fd.as_raw_fd(), cname.as_ptr(), 0o777) };
            if rc != 0 {
                return Err(DirectoryCreateError::not_created(io::Error::last_os_error()));
            }
            #[cfg(test)]
            if fail_bind_after_create {
                return Err(DirectoryCreateError::created_but_unbound(io::Error::other(
                    "injected identity-bind failure",
                )));
            }
            let child = self
                .open_child_dir(name)
                .map_err(DirectoryCreateError::created_but_unbound)?;
            if !self
                .named_entry_matches_dir(name, &child)
                .map_err(DirectoryCreateError::created_but_unbound)?
            {
                return Err(DirectoryCreateError::created_but_unbound(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "created directory name no longer identifies its open handle",
                )));
            }
            Ok(child)
        }
        #[cfg(windows)]
        {
            // Deny write/delete sharing until commit/rollback settles. The
            // FILE_CREATE + FILE_DIRECTORY_FILE result is a new ordinary
            // directory, and no competing writer can turn it into a reparse
            // point or populate it behind this handle before settlement.
            let handle = nt_open_relative_with_share(
                self.handle.as_raw_handle(),
                name,
                DIR_ACCESS | DELETE_ACCESS,
                FILE_CREATE,
                FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT,
                FILE_SHARE_READ,
            )
            .map_err(DirectoryCreateError::not_created)?;
            // SAFETY: `handle` is fresh and uniquely owned.
            let handle = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) };
            #[cfg(test)]
            if fail_bind_after_create {
                return Err(DirectoryCreateError::created_but_unbound(io::Error::other(
                    "injected identity-bind failure",
                )));
            }
            Ok(Self {
                handle,
                display: child_display,
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            std::fs::create_dir(&child_display).map_err(DirectoryCreateError::not_created)?;
            #[cfg(test)]
            if fail_bind_after_create {
                return Err(DirectoryCreateError::created_but_unbound(io::Error::other(
                    "injected identity-bind failure",
                )));
            }
            Self::open_root(&child_display).map_err(DirectoryCreateError::created_but_unbound)
        }
    }

    /// Stable filesystem identity used by the directory-effect journal.
    /// Unsupported platforms fail closed instead of substituting a path or
    /// timestamp for object identity.
    pub(crate) fn entry_identity(&self) -> io::Result<String> {
        #[cfg(unix)]
        {
            let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
            // SAFETY: `stat` has the exact output layout and the directory
            // descriptor remains live for the call.
            if unsafe { libc::fstat(self.fd.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: successful fstat initialized the value.
            let stat = unsafe { stat.assume_init() };
            Ok(format!("unix:{}:{}", stat.st_dev, stat.st_ino))
        }
        #[cfg(windows)]
        {
            let info = windows_handle_info(self.handle.as_raw_handle())?;
            let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
            Ok(format!("windows:{}:{index}", info.dwVolumeSerialNumber))
        }
        #[cfg(not(any(unix, windows)))]
        {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "stable directory identity is unavailable on this platform",
            ))
        }
    }

    pub(crate) fn named_entry_matches_dir(&self, name: &OsStr, child: &Self) -> io::Result<bool> {
        #[cfg(windows)]
        let named = {
            // The created handle deliberately denies competing write/delete
            // sharing until settlement. Rebinding needs identity metadata
            // only, so request read access rather than conflicting with our
            // own pinned handle's sharing contract.
            let display = self.display.join(name);
            let handle = nt_open_relative(
                self.handle.as_raw_handle(),
                name,
                GENERIC_READ | SYNCHRONIZE,
                FILE_OPEN,
                FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT,
            )?;
            // SAFETY: `handle` is fresh and uniquely owned.
            let handle = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) };
            check_not_reparse(handle.as_raw_handle(), &display)?;
            Self { handle, display }
        };
        #[cfg(not(windows))]
        let named = self.open_child_dir(name)?;
        Ok(named.entry_identity()? == child.entry_identity()?)
    }

    /// Remove exactly the pinned empty child directory. A non-empty or
    /// substituted entry is never recursively deleted.
    pub(crate) fn remove_open_dir(&self, child: &Self, name: &OsStr) -> io::Result<()> {
        #[cfg(unix)]
        {
            if !self.named_entry_matches_dir(name, child)? {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "directory name no longer identifies its open handle",
                ));
            }
            let cname = to_cstring(name)?;
            // SAFETY: the NUL-terminated name is resolved relative to the
            // pinned parent and AT_REMOVEDIR refuses files/non-empty dirs.
            let rc =
                unsafe { libc::unlinkat(self.fd.as_raw_fd(), cname.as_ptr(), libc::AT_REMOVEDIR) };
            if rc == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }
        #[cfg(windows)]
        {
            if !self.named_entry_matches_dir(name, child)? {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "directory name no longer identifies its open handle",
                ));
            }
            let disposition = FILE_DISPOSITION_INFORMATION { DeleteFile: 1 };
            let mut io_status: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
            // SAFETY: the child was opened with DELETE access and remains
            // live; the fixed-size input buffer is valid for the call.
            let status = unsafe {
                NtSetInformationFile(
                    child.handle.as_raw_handle(),
                    &mut io_status,
                    &disposition as *const FILE_DISPOSITION_INFORMATION as *const core::ffi::c_void,
                    std::mem::size_of::<FILE_DISPOSITION_INFORMATION>() as u32,
                    FileDispositionInformation,
                )
            };
            if status >= 0 {
                Ok(())
            } else {
                Err(ntstatus_to_io(status))
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = child;
            std::fs::remove_dir(self.display.join(name))
        }
    }

    /// Open an existing child (file or directory) without following a link.
    /// The returned handle pins the object, so metadata and reads taken
    /// through it cannot be redirected by a later path swap.
    pub(crate) fn open_existing(&self, name: &OsStr) -> io::Result<std::fs::File> {
        #[cfg(windows)]
        let child_display = self.display.join(name);
        #[cfg(unix)]
        {
            let cname = to_cstring(name)?;
            // SAFETY: `cname` is NUL-terminated; O_NOFOLLOW refuses links.
            // O_NONBLOCK keeps a planted FIFO from blocking the open; the
            // same-handle stat then refuses anything that is neither a
            // regular file nor a directory (PROCESS-01).
            let fd = unsafe {
                libc::openat(
                    self.fd.as_raw_fd(),
                    cname.as_ptr(),
                    libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `fd` is a fresh descriptor with no other owner.
            let file = unsafe { std::fs::File::from_raw_fd(fd) };
            let meta = file.metadata()?;
            if !(meta.is_file() || meta.is_dir()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "workspace entry is not a regular file or directory",
                ));
            }
            Ok(file)
        }
        #[cfg(windows)]
        {
            match nt_open_relative(
                self.handle.as_raw_handle(),
                name,
                GENERIC_READ | SYNCHRONIZE,
                FILE_OPEN,
                FILE_OPEN_REPARSE_POINT,
            ) {
                // Own the handle before the tag check so a rejected reparse
                // point cannot leak it (WORKSPACE-02).
                Ok(handle) => {
                    // SAFETY: `handle` is a fresh kernel handle.
                    let file = unsafe { std::fs::File::from_raw_handle(handle) };
                    check_not_reparse(file.as_raw_handle(), &child_display)?;
                    Ok(file)
                }
                // A directory needs the FILE_DIRECTORY_FILE option; retry so
                // mutation bookkeeping can measure a directory target.
                Err(e) if e.kind() == io::ErrorKind::IsADirectory => {
                    let handle = nt_open_relative(
                        self.handle.as_raw_handle(),
                        name,
                        GENERIC_READ | SYNCHRONIZE,
                        FILE_OPEN,
                        FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT,
                    )?;
                    // Own the handle before the tag check (WORKSPACE-02).
                    // SAFETY: `handle` is a fresh kernel handle.
                    let file = unsafe { std::fs::File::from_raw_handle(handle) };
                    check_not_reparse(file.as_raw_handle(), &child_display)?;
                    Ok(file)
                }
                Err(e) => Err(e),
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            std::fs::File::open(self.display.join(name))
        }
    }

    /// Metadata-only existence probe for known project markers
    /// (PROCESS-01): never opens the entry, so a planted FIFO with no
    /// writer cannot block the root scan. Unix answers from
    /// `fstatat(AT_SYMLINK_NOFOLLOW)` and requires a regular file or a
    /// directory; Windows opens the name with reparse interception, owns
    /// the handle first (WORKSPACE-02) and rejects reparse points.
    pub(crate) fn probe_exists(&self, name: &OsStr) -> bool {
        #[cfg(unix)]
        {
            let Ok(cname) = to_cstring(name) else {
                return false;
            };
            let mut stat: libc::stat = unsafe { std::mem::zeroed() };
            // SAFETY: `cname` is NUL-terminated; `stat` is the out-param;
            // AT_SYMLINK_NOFOLLOW answers the name itself, no follow.
            unsafe {
                // libc does not expose the S_ISREG/S_ISDIR macros as
                // functions: mask the mode with S_IFMT and compare.
                libc::fstatat(
                    self.fd.as_raw_fd(),
                    cname.as_ptr(),
                    &mut stat,
                    libc::AT_SYMLINK_NOFOLLOW,
                ) == 0
                    && (stat.st_mode & libc::S_IFMT == libc::S_IFREG
                        || stat.st_mode & libc::S_IFMT == libc::S_IFDIR)
            }
        }
        #[cfg(windows)]
        {
            let handle = nt_open_relative(
                self.handle.as_raw_handle(),
                name,
                GENERIC_READ | SYNCHRONIZE,
                FILE_OPEN,
                FILE_OPEN_REPARSE_POINT,
            );
            let Ok(handle) = handle else {
                return false;
            };
            // SAFETY: `handle` is a fresh kernel handle with no other owner.
            let file = unsafe { std::fs::File::from_raw_handle(handle) };
            check_not_reparse(file.as_raw_handle(), &self.display.join(name)).is_ok()
        }
        #[cfg(not(any(unix, windows)))]
        {
            self.display.join(name).exists()
        }
    }

    /// Open a regular recovery target without following links and keep its
    /// name stable enough to verify a bounded content snapshot. Unix still
    /// needs explicit name-to-fd checks before and after the read; Windows
    /// enforces the same interval by denying shared write/delete access.
    pub(crate) fn open_recovery_target(&self, name: &OsStr) -> io::Result<std::fs::File> {
        #[cfg(unix)]
        {
            let cname = to_cstring(name)?;
            // O_NONBLOCK prevents a substituted FIFO from blocking recovery;
            // it has no effect on reads from a regular file.
            // SAFETY: `cname` is NUL-terminated; O_NOFOLLOW refuses links.
            let fd = unsafe {
                libc::openat(
                    self.fd.as_raw_fd(),
                    cname.as_ptr(),
                    libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `fd` is a fresh descriptor with no other owner.
            let file = unsafe { std::fs::File::from_raw_fd(fd) };
            if !file.metadata()?.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "workspace recovery target is not a regular file",
                ));
            }
            Ok(file)
        }
        #[cfg(windows)]
        {
            let child_display = self.display.join(name);
            let handle = nt_open_relative_with_share(
                self.handle.as_raw_handle(),
                name,
                GENERIC_READ | SYNCHRONIZE,
                FILE_OPEN,
                FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT,
                FILE_SHARE_READ,
            )?;
            // Own the handle before any later fallible validation so a
            // rejected reparse point cannot leak a kernel handle.
            // SAFETY: `handle` is a fresh kernel handle.
            let file = unsafe { std::fs::File::from_raw_handle(handle) };
            check_not_reparse(file.as_raw_handle(), &child_display)?;
            if !file.metadata()?.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "workspace recovery target is not a regular file",
                ));
            }
            Ok(file)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = name;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "verified recovery target opens are unsupported on this platform",
            ))
        }
    }

    /// Open an existing staged regular file for verified recovery cleanup.
    /// Windows needs DELETE on this exact handle so cleanup never degrades to
    /// close-then-delete by path; sharing denies a concurrent writer or
    /// renamer while recovery hashes and removes the entry.
    pub(crate) fn open_staged_for_cleanup(&self, name: &OsStr) -> io::Result<std::fs::File> {
        #[cfg(unix)]
        {
            let cname = to_cstring(name)?;
            // SAFETY: `cname` is NUL-terminated; O_NOFOLLOW refuses links.
            // O_NONBLOCK keeps a planted FIFO from blocking the open; the
            // staged target must be a regular file (PROCESS-01).
            let fd = unsafe {
                libc::openat(
                    self.fd.as_raw_fd(),
                    cname.as_ptr(),
                    libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `fd` is a fresh descriptor with no other owner.
            let file = unsafe { std::fs::File::from_raw_fd(fd) };
            if !file.metadata()?.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "workspace staged target is not a regular file",
                ));
            }
            Ok(file)
        }
        #[cfg(windows)]
        {
            let child_display = self.display.join(name);
            let handle = nt_open_relative_with_share(
                self.handle.as_raw_handle(),
                name,
                GENERIC_READ | DELETE_ACCESS | SYNCHRONIZE,
                FILE_OPEN,
                FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT,
                FILE_SHARE_READ,
            )?;
            // Own the handle before the tag check (WORKSPACE-02).
            // SAFETY: `handle` is a fresh kernel handle.
            let file = unsafe { std::fs::File::from_raw_handle(handle) };
            check_not_reparse(file.as_raw_handle(), &child_display)?;
            Ok(file)
        }
        #[cfg(not(any(unix, windows)))]
        {
            std::fs::OpenOptions::new()
                .read(true)
                .open(self.display.join(name))
        }
    }

    /// Create a brand-new file under this handle. Exclusive creation means
    /// a pre-planted link at the name makes the operation fail instead of
    /// following it.
    pub(crate) fn create_new_file(&self, name: &OsStr) -> io::Result<std::fs::File> {
        #[cfg(unix)]
        {
            let cname = to_cstring(name)?;
            // SAFETY: `cname` is NUL-terminated; O_EXCL + O_NOFOLLOW refuse
            // existing entries and links. The new file is private.
            let fd = unsafe {
                libc::openat(
                    self.fd.as_raw_fd(),
                    cname.as_ptr(),
                    libc::O_RDWR
                        | libc::O_CREAT
                        | libc::O_EXCL
                        | libc::O_NOFOLLOW
                        | libc::O_CLOEXEC,
                    0o600,
                )
            };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `fd` is a fresh descriptor with no other owner.
            Ok(unsafe { std::fs::File::from_raw_fd(fd) })
        }
        #[cfg(windows)]
        {
            let handle = nt_open_relative_with_share(
                self.handle.as_raw_handle(),
                name,
                GENERIC_READ | GENERIC_WRITE | DELETE_ACCESS | SYNCHRONIZE,
                FILE_CREATE,
                FILE_OPEN_REPARSE_POINT,
                FILE_SHARE_READ,
            )?;
            // SAFETY: `handle` is a fresh kernel handle with no other owner.
            Ok(unsafe { std::fs::File::from_raw_handle(handle) })
        }
        #[cfg(not(any(unix, windows)))]
        {
            let mut options = std::fs::OpenOptions::new();
            options.create_new(true).write(true);
            options.open(self.display.join(name))
        }
    }

    /// Return whether `name` still identifies the same object as `file`.
    /// Unix rename/unlink operate on directory entries rather than open
    /// handles, so callers use this around reads and immediately before
    /// consuming a name. Windows callers must hold a handle that denies
    /// shared write/delete; that sharing contract keeps the name bound.
    pub(crate) fn named_entry_matches_file(
        &self,
        name: &OsStr,
        file: &std::fs::File,
    ) -> io::Result<bool> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;

            let cname = to_cstring(name)?;
            let mut named = std::mem::MaybeUninit::<libc::stat>::uninit();
            // SAFETY: `cname` is NUL-terminated and `named` points to enough
            // storage for fstatat. AT_SYMLINK_NOFOLLOW compares the directory
            // entry itself and does not require read permission on the file.
            let rc = unsafe {
                libc::fstatat(
                    self.fd.as_raw_fd(),
                    cname.as_ptr(),
                    named.as_mut_ptr(),
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            };
            if rc != 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: fstatat returned success and initialized `named`.
            let named = unsafe { named.assume_init() };
            let opened = file.metadata()?;
            Ok(named.st_dev == opened.dev() && named.st_ino == opened.ino())
        }
        #[cfg(windows)]
        {
            let _ = (name, file);
            Ok(true)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let named = std::fs::File::open(self.display.join(name))?.metadata()?;
            let opened = file.metadata()?;
            Ok(named.len() == opened.len() && named.modified().ok() == opened.modified().ok())
        }
    }

    /// Open or create one regular child file for a trusted runtime journal.
    /// The file is resolved relative to this pinned directory and links are
    /// never followed. Callers still own serialization, locking and sync.
    pub(crate) fn open_or_create_regular_file(&self, name: &OsStr) -> io::Result<std::fs::File> {
        self.open_regular_journal(name, true)
    }

    /// An already-published journal member must exist. Reopening it cannot
    /// manufacture an empty replacement when recovery evidence is missing.
    pub(crate) fn open_existing_journal(&self, name: &OsStr) -> io::Result<std::fs::File> {
        self.open_regular_journal(name, false)
    }

    fn open_regular_journal(&self, name: &OsStr, create: bool) -> io::Result<std::fs::File> {
        #[cfg(unix)]
        {
            let cname = to_cstring(name)?;
            let mut flags = libc::O_RDWR | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
            if create {
                flags |= libc::O_CREAT;
            }
            // SAFETY: `cname` is NUL-terminated. O_NOFOLLOW rejects links and
            // O_NONBLOCK prevents an unexpected FIFO from blocking recovery.
            let fd = unsafe { libc::openat(self.fd.as_raw_fd(), cname.as_ptr(), flags, 0o600) };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `fd` is a fresh descriptor with no other owner.
            let file = unsafe { std::fs::File::from_raw_fd(fd) };
            if !file.metadata()?.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "journal is not a regular file",
                ));
            }
            Ok(file)
        }
        #[cfg(windows)]
        {
            let handle = nt_open_relative(
                self.handle.as_raw_handle(),
                name,
                GENERIC_READ | GENERIC_WRITE | SYNCHRONIZE,
                if create { FILE_OPEN_IF } else { FILE_OPEN },
                FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT,
            )?;
            // Own the handle before the tag check (WORKSPACE-02).
            // SAFETY: `handle` is a fresh kernel handle with no other owner.
            let file = unsafe { std::fs::File::from_raw_handle(handle) };
            check_not_reparse(file.as_raw_handle(), &self.display.join(name))?;
            Ok(file)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let mut options = std::fs::OpenOptions::new();
            options.create(create).read(true).write(true);
            options.open(self.display.join(name))
        }
    }

    /// Atomically replace `to_name` with the file opened as `from_file`
    /// (`from_name` is its name under this directory). Relative to the
    /// handle, so a swap of either name cannot redirect the operation.
    pub(crate) fn replace_file(
        &self,
        from_file: &std::fs::File,
        from_name: &OsStr,
        to_name: &OsStr,
    ) -> io::Result<()> {
        #[cfg(unix)]
        {
            // Unix renames by name. Refuse a substituted staging entry: the
            // bytes validated through `from_file` must be the inode consumed
            // by renameat.
            if !self.named_entry_matches_file(from_name, from_file)? {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "staged file name no longer identifies its open handle",
                ));
            }
            let from_c = to_cstring(from_name)?;
            let to_c = to_cstring(to_name)?;
            // SAFETY: both names are NUL-terminated; renameat resolves them
            // relative to this pinned directory handle.
            let rc = unsafe {
                libc::renameat(
                    self.fd.as_raw_fd(),
                    from_c.as_ptr(),
                    self.fd.as_raw_fd(),
                    to_c.as_ptr(),
                )
            };
            if rc == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }
        #[cfg(windows)]
        {
            require_child_name(to_name)?;
            let to_wide: Vec<u16> = to_name.encode_wide().collect();
            if to_wide.contains(&0) || to_wide.contains(&u16::from(b':')) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "expected a file name",
                ));
            }
            let name_bytes = std::mem::size_of_val(to_wide.as_slice());
            let total = u32::try_from(std::mem::size_of::<FILE_RENAME_INFORMATION>() + name_bytes)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "file name too long"))?;
            let mut storage = vec![0usize; (total as usize).div_ceil(std::mem::size_of::<usize>())];
            let info = storage.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
            // SAFETY: the word buffer is aligned for the native header and
            // includes space for the full UTF-16 name at the flexible-array offset.
            unsafe {
                (*info).Anonymous.ReplaceIfExists = 1;
                (*info).FileNameLength = name_bytes as u32;
                std::ptr::copy_nonoverlapping(
                    to_wide.as_ptr(),
                    std::ptr::addr_of_mut!((*info).FileName).cast::<u16>(),
                    to_wide.len(),
                );
            }
            // SAFETY: the file handle and initialized buffer remain live for
            // each synchronous call. Only RootDirectory changes between calls.
            let rename_into = |directory| unsafe {
                (*info).RootDirectory = directory;
                let mut io_status: IO_STATUS_BLOCK = std::mem::zeroed();
                NtSetInformationFile(
                    from_file.as_raw_handle(),
                    &mut io_status,
                    info.cast(),
                    total,
                    FileRenameInformation,
                )
            };
            let mut status = rename_into(self.handle.as_raw_handle());
            if status == STATUS_INVALID_HANDLE {
                // Some Windows hosts reject a directory handle embedded in rename
                // information. A single leaf with a null root renames in the
                // source directory. Verify that location before using this form.
                self.verify_staged_sibling(from_name, from_file)?;
                status = rename_into(std::ptr::null_mut());
            }
            if status < 0 {
                return Err(ntstatus_to_io(status));
            }
            Ok(())
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = from_file;
            std::fs::rename(self.display.join(from_name), self.display.join(to_name))
        }
    }

    #[cfg(windows)]
    pub(crate) fn verify_staged_sibling(
        &self,
        name: &OsStr,
        file: &std::fs::File,
    ) -> io::Result<()> {
        let named = self.child_file(name)?;
        let handle = file.as_raw_handle();
        if windows_handle_info(handle)?.nNumberOfLinks != 1
            || windows_file_id(handle)? != windows_file_id(named.as_raw_handle())?
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "staged file must be the unique entry opened in this directory",
            ));
        }
        Ok(())
    }

    /// Remove a file under this handle. Used to clean up staged temp files;
    /// their names carry a fresh UUID, so a path-based remove cannot be
    /// aimed at an attacker-chosen target.
    pub(crate) fn remove_file(&self, name: &OsStr) -> io::Result<()> {
        #[cfg(unix)]
        {
            let cname = to_cstring(name)?;
            // SAFETY: `cname` is NUL-terminated; unlinkat is relative to
            // this pinned directory handle.
            let rc = unsafe { libc::unlinkat(self.fd.as_raw_fd(), cname.as_ptr(), 0) };
            if rc == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }
        #[cfg(not(unix))]
        {
            std::fs::remove_file(self.display.join(name))
        }
    }

    /// Remove the object pinned by `file`, refusing to unlink a substituted
    /// directory entry. Windows marks the already-open handle for deletion,
    /// avoiding a close-then-delete path race; Unix verifies inode identity
    /// immediately before its directory-handle-relative unlink.
    pub(crate) fn remove_open_file(&self, file: &std::fs::File, name: &OsStr) -> io::Result<()> {
        #[cfg(unix)]
        {
            if !self.named_entry_matches_file(name, file)? {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "staged file name no longer identifies its open handle",
                ));
            }
            self.remove_file(name)
        }
        #[cfg(windows)]
        {
            let _ = name;
            let disposition = FILE_DISPOSITION_INFORMATION { DeleteFile: 1 };
            let mut io_status: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
            // SAFETY: `file` is a live handle opened with DELETE access and
            // `disposition` is a correctly sized fixed-layout input buffer.
            let status = unsafe {
                NtSetInformationFile(
                    file.as_raw_handle(),
                    &mut io_status,
                    &disposition as *const FILE_DISPOSITION_INFORMATION as *const core::ffi::c_void,
                    std::mem::size_of::<FILE_DISPOSITION_INFORMATION>() as u32,
                    FileDispositionInformation,
                )
            };
            if status >= 0 {
                Ok(())
            } else {
                Err(ntstatus_to_io(status))
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = file;
            self.remove_file(name)
        }
    }
}

fn require_child_name(name: &OsStr) -> io::Result<()> {
    let mut components = Path::new(name).components();
    if matches!(components.next(), Some(std::path::Component::Normal(part)) if part == name)
        && components.next().is_none()
    {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "expected a single file or directory name",
    ))
}

/// An open file handle pinned by `ConfinedDir::open_existing` /
/// `create_new_file`. Metadata and reads through this handle refer to the
/// opened object even if its path is swapped afterwards.
pub struct ConfinedFile {
    file: std::fs::File,
    display: PathBuf,
}

impl ConfinedFile {
    pub(crate) fn new(file: std::fs::File, display: PathBuf) -> Self {
        Self { file, display }
    }

    /// The lexical path the file was opened through (display only).
    pub fn display(&self) -> &Path {
        &self.display
    }

    /// Metadata of the opened object (through the pinned handle, not the
    /// path — a concurrent swap cannot change what this reports).
    pub fn metadata(&self) -> io::Result<std::fs::Metadata> {
        self.file.metadata()
    }

    /// Take the pinned handle as a Tokio file for async reads.
    pub fn into_tokio(self) -> tokio::fs::File {
        tokio::fs::File::from_std(self.file)
    }

    /// Take the pinned handle back as a plain file.
    pub fn into_std(self) -> std::fs::File {
        self.file
    }
}

#[cfg(unix)]
fn open_dir_fd(parent: libc::c_int, name: &OsStr) -> io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd;
    let cname = to_cstring(name)?;
    // SAFETY: `cname` is NUL-terminated; O_NOFOLLOW refuses a link at this
    // component and O_DIRECTORY refuses anything that is not a directory.
    let fd = unsafe {
        libc::openat(
            parent,
            cname.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is a fresh descriptor with no other owner.
    Ok(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) })
}

#[cfg(unix)]
fn to_cstring(name: &OsStr) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(name.as_bytes()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "path component contains a NUL byte",
        )
    })
}

#[cfg(windows)]
const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

#[cfg(windows)]
fn windows_handle_info(handle: HANDLE) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = std::mem::MaybeUninit::uninit();
    // SAFETY: the API initializes the typed buffer on success.
    unsafe {
        if GetFileInformationByHandle(handle, info.as_mut_ptr()) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info.assume_init())
    }
}

#[cfg(windows)]
fn windows_file_id(handle: HANDLE) -> io::Result<(u64, [u8; 16])> {
    let mut info = std::mem::MaybeUninit::<FILE_ID_INFO>::uninit();
    // SAFETY: the information class, length, and buffer type match.
    let info = unsafe {
        if GetFileInformationByHandleEx(
            handle,
            FileIdInfo,
            info.as_mut_ptr().cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        info.assume_init()
    };
    if info.FileId.Identifier == [0; 16] {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "file identity unavailable",
        ));
    }
    Ok((info.VolumeSerialNumber, info.FileId.Identifier))
}

/// Directory handles must support traversal (relative opens) *and* adding
/// entries (the atomic replace renames into the directory through the
/// handle), so read and write access are combined.
#[cfg(windows)]
const DIR_ACCESS: u32 = GENERIC_READ | GENERIC_WRITE | SYNCHRONIZE;

/// `DELETE` is required on a file before `FileRenameInfo` can rename it.
#[cfg(windows)]
const DELETE_ACCESS: u32 = 0x0001_0000;

#[cfg(windows)]
fn open_root_handle(path: &Path, access: u32) -> io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::{fs::OpenOptionsExt, io::OwnedHandle};
    // Let std perform Windows long-path conversion. OPEN_REPARSE_POINT
    // still opens the leaf itself so the tag check rejects a swapped root.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .access_mode(access)
        .share_mode(SHARE_ALL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let owned = OwnedHandle::from(file);
    check_not_reparse(owned.as_raw_handle(), path)?;
    Ok(owned)
}

/// Relative open through a parent directory handle. `FILE_OPEN_REPARSE_POINT`
/// opens a link itself instead of following it, so the caller can reject it.
#[cfg(windows)]
fn nt_open_relative(
    parent: std::os::windows::io::RawHandle,
    name: &OsStr,
    access: u32,
    disposition: u32,
    options: u32,
) -> io::Result<HANDLE> {
    nt_open_relative_with_share(parent, name, access, disposition, options, SHARE_ALL)
}

#[cfg(windows)]
fn nt_open_relative_with_share(
    parent: std::os::windows::io::RawHandle,
    name: &OsStr,
    access: u32,
    disposition: u32,
    options: u32,
    share_access: u32,
) -> io::Result<HANDLE> {
    use windows_sys::Win32::System::Kernel::OBJ_CASE_INSENSITIVE;

    let wide: Vec<u16> = name.encode_wide().chain(Some(0)).collect();
    let unicode = UNICODE_STRING {
        Length: ((wide.len() - 1) * 2) as u16,
        MaximumLength: (wide.len() * 2) as u16,
        Buffer: wide.as_ptr() as *mut u16,
    };
    let object_attributes = OBJECT_ATTRIBUTES {
        Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent,
        ObjectName: &unicode,
        Attributes: OBJ_CASE_INSENSITIVE as u32,
        SecurityDescriptor: std::ptr::null(),
        SecurityQualityOfService: std::ptr::null(),
    };
    let mut handle: HANDLE = std::ptr::null_mut();
    let mut io_status: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    // SAFETY: `object_attributes` (and the UNICODE_STRING it points to)
    // stay alive for the call; `handle` and `io_status` receive kernel
    // output. The parent handle pins the directory the name is resolved
    // against, which is the whole point of this module. BACKUP_INTENT lets
    // traversal succeed for callers without special privileges.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access,
            &object_attributes,
            &mut io_status,
            std::ptr::null(),
            0,
            share_access,
            disposition,
            options | FILE_OPEN_FOR_BACKUP_INTENT | FILE_SYNCHRONOUS_IO_NONALERT,
            std::ptr::null(),
            0,
        )
    };
    if status >= 0 {
        Ok(handle)
    } else {
        Err(ntstatus_to_io(status))
    }
}

#[cfg(windows)]
fn check_not_reparse(handle: HANDLE, display: &Path) -> io::Result<()> {
    let mut info = FILE_ATTRIBUTE_TAG_INFO {
        FileAttributes: 0,
        ReparseTag: 0,
    };
    // SAFETY: `info` points at a FILE_ATTRIBUTE_TAG_INFO-sized buffer the
    // kernel fills in; FileAttributeTagInfo is a fixed-size query.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileAttributeTagInfo,
            &mut info as *mut FILE_ATTRIBUTE_TAG_INFO as *mut core::ffi::c_void,
            std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.ReparseTag != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{} is a reparse point (tag {:#010x}); reparse substitution is rejected at open time",
                display.display(),
                info.ReparseTag
            ),
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn ntstatus_to_io(status: i32) -> io::Error {
    const STATUS_OBJECT_NAME_NOT_FOUND: i32 = 0xC000_0034u32 as i32;
    const STATUS_OBJECT_PATH_NOT_FOUND: i32 = 0xC000_003Au32 as i32;
    const STATUS_OBJECT_NAME_COLLISION: i32 = 0xC000_0035u32 as i32;
    const STATUS_FILE_IS_A_DIRECTORY: i32 = 0xC000_00BAu32 as i32;
    match status {
        STATUS_OBJECT_NAME_NOT_FOUND | STATUS_OBJECT_PATH_NOT_FOUND => io::Error::new(
            io::ErrorKind::NotFound,
            format!("not found (NTSTATUS {status:#010x})"),
        ),
        STATUS_OBJECT_NAME_COLLISION => io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("NTSTATUS {status:#010x}"),
        ),
        STATUS_FILE_IS_A_DIRECTORY => io::Error::new(
            io::ErrorKind::IsADirectory,
            format!("NTSTATUS {status:#010x}"),
        ),
        other => io::Error::other(format!("NTSTATUS {other:#010x}")),
    }
}
