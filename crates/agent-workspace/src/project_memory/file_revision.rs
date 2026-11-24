//! Fast-path identity of an opened file, including changes in place.
use std::fs::File;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileRevision {
    identity: [u64; 3],
    changed: [i64; 2],
    modified: [i64; 2],
    size: u64,
}

impl FileRevision {
    pub fn same_file(self, other: Self) -> bool {
        self.identity == other.identity && {
            #[cfg(windows)]
            {
                self.changed[1] == other.changed[1]
            }
            #[cfg(not(windows))]
            {
                true
            }
        }
    }
}

#[cfg(unix)]
pub fn read(file: &File) -> Option<FileRevision> {
    use std::os::unix::fs::MetadataExt as _;

    let metadata = file.metadata().ok()?;
    // Coarse or unavailable change times cannot validate the fast path.
    (metadata.ino() != 0 && metadata.ctime_nsec() != 0).then(|| FileRevision {
        identity: [metadata.dev(), metadata.ino(), 0],
        changed: [metadata.ctime(), metadata.ctime_nsec()],
        modified: [metadata.mtime(), metadata.mtime_nsec()],
        size: metadata.len(),
    })
}

#[cfg(windows)]
pub fn read(file: &File) -> Option<FileRevision> {
    use std::mem::{MaybeUninit, size_of};
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx,
    };

    let mut basic = MaybeUninit::<FILE_BASIC_INFO>::uninit();
    let mut identity = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: both APIs write their documented structs into live, aligned
    // storage for this open file. Inspect the outputs only on success.
    let (basic, identity) = unsafe {
        let handle = file.as_raw_handle();
        if GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            basic.as_mut_ptr().cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        ) == 0
            || GetFileInformationByHandle(handle, identity.as_mut_ptr()) == 0
        {
            return None;
        }
        (basic.assume_init(), identity.assume_init())
    };
    let file_index = (u64::from(identity.nFileIndexHigh) << 32) | u64::from(identity.nFileIndexLow);
    (file_index != 0 && basic.ChangeTime > 0 && basic.ChangeTime % 10_000_000 != 0).then(|| {
        FileRevision {
            identity: [identity.dwVolumeSerialNumber.into(), file_index, 0],
            changed: [basic.ChangeTime, basic.CreationTime],
            modified: [basic.LastWriteTime, 0],
            size: (u64::from(identity.nFileSizeHigh) << 32) | u64::from(identity.nFileSizeLow),
        }
    })
}

#[cfg(not(any(unix, windows)))]
pub fn read(_: &File) -> Option<FileRevision> {
    None
}
