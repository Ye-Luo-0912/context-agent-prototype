//! Dokan 2.2 scratch filesystem. The optional user-mode library is loaded
//! only for an explicitly quota-bound verification run.
mod store;

use std::ffi::{OsStr, c_void};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};

use store::{DENIED, INVALID, IS_DIR, Status, Store};
use windows_sys::Win32::Foundation::{FILETIME, FreeLibrary, HMODULE, LocalFree};
use windows_sys::Win32::Globalization::lstrlenW;
use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, WIN32_FIND_DATAW};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};

// ABI from the public Dokany v2.2.0.1000 headers (MIT).
const VERSION: u16 = 220;
const DRIVER_ABI: u32 = 400;
const SECURITY_BYTES: usize = 16 * 1024;
type Handle = *mut c_void;
type Wide = *const u16;

#[repr(C)]
struct Options {
    version: u16,
    single_thread: u8,
    flags: u32,
    context: u64,
    mount: Wide,
    unc: Wide,
    timeout: u32,
    allocation_unit: u32,
    sector: u32,
    descriptor_length: u32,
    descriptor: [u8; SECURITY_BYTES],
}

#[repr(C)]
struct FileInfo {
    context: u64,
    instance: u64,
    options: *const Options,
    processing_context: Handle,
    pid: u32,
    directory: u8,
    delete_on_close: u8,
    paging_io: u8,
    synchronous_io: u8,
    no_cache: u8,
    append: u8,
}

struct Api {
    create: unsafe extern "system" fn(*mut Options, *const Table, *mut Handle) -> i32,
    close: unsafe extern "system" fn(Handle),
}

impl Api {
    fn get() -> io::Result<&'static Self> {
        static API: OnceLock<Api> = OnceLock::new();
        static INITIALIZING: Mutex<()> = Mutex::new(());
        if let Some(api) = API.get() {
            return Ok(api);
        }
        let _lock = INITIALIZING
            .lock()
            .map_err(|_| io::Error::other("Dokan initialization lock poisoned"))?;
        if let Some(api) = API.get() {
            return Ok(api);
        }
        let api = Self::load()?;
        Ok(API.get_or_init(|| api))
    }

    fn load() -> io::Result<Self> {
        if size_of::<usize>() != 8 {
            return Err(io::Error::other(
                "Windows verification quotas require the 64-bit Dokan ABI",
            ));
        }
        let configured = std::env::var_os("AGENT_VERIFICATION_DOKAN_DLL");
        if configured
            .as_deref()
            .is_some_and(|path| !Path::new(path).is_absolute())
        {
            return Err(io::Error::other(
                "AGENT_VERIFICATION_DOKAN_DLL requires an absolute trusted host path",
            ));
        }
        let library = configured.as_deref().unwrap_or(OsStr::new("dokan2.dll"));
        let path = wide(library)?;
        let flags = LOAD_LIBRARY_SEARCH_SYSTEM32
            | if configured.is_some() {
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR
            } else {
                0
            };
        let module = unsafe { LoadLibraryExW(path.as_ptr(), null_mut(), flags) };
        if module.is_null() {
            return Err(io::Error::last_os_error());
        }
        struct Module(HMODULE);
        impl Drop for Module {
            fn drop(&mut self) {
                unsafe {
                    FreeLibrary(self.0);
                }
            }
        }
        let module = Module(module);
        macro_rules! symbol {
            ($name:literal, $ty:ty) => {{
                let address = unsafe { GetProcAddress(module.0, concat!($name, "\0").as_ptr()) }
                    .ok_or_else(|| io::Error::other(concat!("missing Dokan export ", $name)))?;
                unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(address) }
            }};
        }
        let version = symbol!("DokanVersion", unsafe extern "system" fn() -> u32);
        let driver = symbol!("DokanDriverVersion", unsafe extern "system" fn() -> u32);
        if unsafe { version() } != u32::from(VERSION) || unsafe { driver() } != DRIVER_ABI {
            return Err(io::Error::other(
                "Windows verification quotas require the Dokan 2.2 library and driver",
            ));
        }
        let create = symbol!(
            "DokanCreateFileSystem",
            unsafe extern "system" fn(*mut Options, *const Table, *mut Handle) -> i32
        );
        let close = symbol!("DokanCloseHandle", unsafe extern "system" fn(Handle));
        let init = symbol!("DokanInit", unsafe extern "system" fn());
        unsafe {
            init();
        }
        // Keep code and global Dokan state loaded for the host lifetime.
        // Each individual volume is still closed by its own guard.
        std::mem::forget(module);
        Ok(Self { create, close })
    }
}

struct Context {
    store: Mutex<Store>,
    security: Vec<u8>,
}

/// One user-mode volume and all data needed by the driver's callbacks.
pub struct WindowsQuotaVolume {
    handle: Handle,
    api: &'static Api,
    _mount: Vec<u16>,
    _options: Box<Options>,
    _context: Box<Context>,
}

// DokanCloseHandle can run on the cleanup worker, while callbacks synchronize
// their access to Context. The guard's heap allocations keep their addresses.
unsafe impl Send for WindowsQuotaVolume {}

impl WindowsQuotaVolume {
    pub(crate) fn mount(path: &Path, sddl: &str, file: usize, total: usize) -> io::Result<Self> {
        let sddl = wide(OsStr::new(sddl))?;
        let mut descriptor = null_mut();
        let mut len = 0;
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut descriptor,
                &mut len,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let security =
            unsafe { std::slice::from_raw_parts(descriptor.cast::<u8>(), len as usize) }.to_vec();
        unsafe {
            LocalFree(descriptor);
        }
        if security.len() > SECURITY_BYTES {
            return Err(io::Error::other(
                "quota volume descriptor exceeds Dokan capacity",
            ));
        }
        let api = Api::get()?;
        let mount = wide(path.as_os_str())?;
        let context = Box::new(Context {
            store: Mutex::new(Store::new(file, total)),
            security,
        });
        let mut options = Box::new(Options {
            version: VERSION,
            single_thread: 0,
            // Removable, current session. No mount manager or network mapping.
            flags: (1 << 5) | (1 << 7),
            context: (&*context as *const Context) as u64,
            mount: mount.as_ptr(),
            unc: null(),
            timeout: 5000,
            allocation_unit: 512,
            sector: 512,
            descriptor_length: context.security.len() as u32,
            descriptor: [0; SECURITY_BYTES],
        });
        options.descriptor[..context.security.len()].copy_from_slice(&context.security);
        let mut handle = null_mut();
        let status = unsafe { (api.create)(&mut *options, &raw const OPERATIONS, &mut handle) };
        if status != 0 || handle.is_null() {
            return Err(io::Error::other(format!(
                "Dokan quota volume mount failed ({status})"
            )));
        }
        let volume = Self {
            handle,
            api,
            _mount: mount,
            _options: options,
            _context: context,
        };
        use std::os::windows::fs::MetadataExt;
        if std::fs::symlink_metadata(path)?.file_attributes() & 0x400 == 0 {
            return Err(io::Error::other(
                "Dokan did not publish the quota mount point",
            ));
        }
        Ok(volume)
    }
}

impl Drop for WindowsQuotaVolume {
    fn drop(&mut self) {
        // This joins the callbacks before their pinned arguments are freed.
        unsafe {
            (self.api.close)(self.handle);
        }
    }
}

// Keep the function table in ABI order. Zero slots use Dokan's unsupported
// operation handling. Using function pointers here also preserves relocations.
#[repr(transparent)]
struct Table([Option<unsafe extern "system" fn()>; 25]);
macro_rules! slot {
    ($fn:ident) => {
        Some(unsafe {
            std::mem::transmute::<*const (), unsafe extern "system" fn()>($fn as *const ())
        })
    };
}
static OPERATIONS: Table = Table([
    slot!(create),
    slot!(cleanup),
    slot!(close),
    slot!(read),
    slot!(write),
    slot!(flush),
    slot!(information),
    slot!(find_files),
    None,
    slot!(set_attributes),
    slot!(set_times),
    slot!(can_delete),
    slot!(can_delete),
    slot!(rename),
    slot!(set_eof),
    slot!(set_allocation),
    None,
    None,
    slot!(disk_space),
    slot!(volume_info),
    None,
    None,
    slot!(file_security),
    None,
    None,
]);

fn wide(s: &OsStr) -> io::Result<Vec<u16>> {
    let mut data: Vec<_> = s.encode_wide().collect();
    if data.contains(&0) {
        return Err(io::Error::other("embedded NUL in quota mount path"));
    }
    data.push(0);
    Ok(data)
}

fn context(info: &FileInfo) -> &Context {
    // Dokan's FileInfo and the mounted options are valid during the callback.
    unsafe { &*((*info.options).context as *const Context) }
}

fn locked(info: &FileInfo, operation: impl FnOnce(&mut Store) -> Result<(), Status>) -> Status {
    context(info)
        .store
        .lock()
        .map_err(|_| DENIED)
        .and_then(|mut store| operation(&mut store))
        .err()
        .unwrap_or(0)
}

fn path(wide: Wide) -> Result<(String, Vec<u16>), Status> {
    if wide.is_null() {
        return Err(INVALID);
    }
    let count = unsafe { lstrlenW(wide) as usize };
    if count > 4096 {
        return Err(INVALID);
    }
    let units = unsafe { std::slice::from_raw_parts(wide, count) };
    let path = String::from_utf16(units).map_err(|_| INVALID)?;
    let path = path.strip_prefix('\\').ok_or(INVALID)?;
    if path.is_empty() {
        return Ok((String::new(), Vec::new()));
    }
    if path.split('\\').any(|part| {
        part.is_empty()
            || part == "."
            || part == ".."
            || part.contains([':', '/'])
            || part.encode_utf16().count() > 255
    }) {
        return Err(INVALID);
    }
    let name = path
        .rsplit('\\')
        .next()
        .unwrap_or_default()
        .encode_utf16()
        .collect();
    Ok((path.replace('\\', "/").to_uppercase(), name))
}

extern "system" fn create(
    name: Wide,
    _: Handle,
    _: u32,
    attr: u32,
    _: u32,
    disposition: u32,
    options: u32,
    info: &mut FileInfo,
) -> Status {
    let result = path(name).and_then(|(key, name)| {
        let mut store = context(info).store.lock().map_err(|_| DENIED)?;
        let (id, existed) = store.open(&key, name, disposition, options, attr)?;
        Ok((id, u8::from(store.nodes[&id].directory), existed))
    });
    match result {
        Ok((id, directory, existed)) => {
            info.context = id;
            info.directory = directory;
            if existed { store::EXISTS } else { 0 }
        }
        Err(status) => status,
    }
}

extern "system" fn cleanup(_: Wide, info: &FileInfo) {
    if info.delete_on_close != 0 {
        locked(info, |store| store.unlink(info.context));
    }
}

extern "system" fn close(_: Wide, info: &FileInfo) {
    locked(info, |store| {
        store.close(info.context);
        Ok(())
    });
}

extern "system" fn read(
    _: Wide,
    buffer: *mut u8,
    len: u32,
    out: &mut u32,
    offset: i64,
    info: &FileInfo,
) -> Status {
    *out = 0;
    locked(info, |store| {
        let node = store.nodes.get(&info.context).ok_or(INVALID)?;
        if node.directory {
            return Err(IS_DIR);
        }
        let offset = usize::try_from(offset).map_err(|_| INVALID)?;
        let count = (len as usize).min(node.size.saturating_sub(offset));
        if count > 0 {
            unsafe {
                std::ptr::copy_nonoverlapping(node.data.as_ptr().add(offset), buffer, count);
            }
        }
        *out = count as u32;
        Ok(())
    })
}

extern "system" fn write(
    _: Wide,
    buffer: *const u8,
    len: u32,
    out: &mut u32,
    offset: i64,
    info: &FileInfo,
) -> Status {
    *out = 0;
    if len == 0 {
        return 0;
    }
    let bytes = unsafe { std::slice::from_raw_parts(buffer, len as usize) };
    locked(info, |store| {
        let offset = if info.append != 0 {
            store.size(info.context)?
        } else {
            usize::try_from(offset).map_err(|_| INVALID)?
        };
        *out = store.write(info.context, offset, bytes, info.paging_io != 0)? as u32;
        Ok(())
    })
}

extern "system" fn flush(_: Wide, _: &FileInfo) -> Status {
    0
}

extern "system" fn information(
    _: Wide,
    out: &mut BY_HANDLE_FILE_INFORMATION,
    info: &FileInfo,
) -> Status {
    locked(info, |store| {
        let node = store.nodes.get(&info.context).ok_or(INVALID)?;
        out.dwFileAttributes = node.attributes;
        [
            out.ftCreationTime,
            out.ftLastAccessTime,
            out.ftLastWriteTime,
        ] = node.times;
        out.nFileSizeHigh = (node.size as u64 >> 32) as u32;
        out.nFileSizeLow = node.size as u32;
        out.dwVolumeSerialNumber = 0x514f5441;
        out.nNumberOfLinks = u32::from(node.path.is_some());
        out.nFileIndexHigh = (info.context >> 32) as u32;
        out.nFileIndexLow = info.context as u32;
        Ok(())
    })
}

extern "system" fn find_files(
    _: Wide,
    fill: unsafe extern "system" fn(*mut WIN32_FIND_DATAW, &FileInfo) -> i32,
    info: &FileInfo,
) -> Status {
    locked(info, |store| {
        let node = store.nodes.get(&info.context).ok_or(INVALID)?;
        if !node.directory {
            return Err(store::NOT_DIR);
        }
        let path = node.path.as_deref().ok_or(store::MISSING)?;
        for child in store.children(path) {
            let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
            data.dwFileAttributes = child.attributes;
            [
                data.ftCreationTime,
                data.ftLastAccessTime,
                data.ftLastWriteTime,
            ] = child.times;
            data.nFileSizeHigh = (child.size as u64 >> 32) as u32;
            data.nFileSizeLow = child.size as u32;
            if let Some(name) = data.cFileName.get_mut(..child.name.len()) {
                name.copy_from_slice(&child.name);
            } else {
                return Err(INVALID);
            }
            if unsafe { fill(&mut data, info) } != 0 {
                break;
            }
        }
        Ok(())
    })
}

extern "system" fn set_attributes(_: Wide, attrs: u32, info: &FileInfo) -> Status {
    locked(info, |store| {
        store
            .nodes
            .get_mut(&info.context)
            .ok_or(INVALID)?
            .set_attributes(attrs);
        Ok(())
    })
}

extern "system" fn set_times(
    _: Wide,
    created: Option<&FILETIME>,
    accessed: Option<&FILETIME>,
    written: Option<&FILETIME>,
    info: &FileInfo,
) -> Status {
    locked(info, |store| {
        let node = store.nodes.get_mut(&info.context).ok_or(INVALID)?;
        for (time, next) in node.times.iter_mut().zip([created, accessed, written]) {
            if let Some(next) = next
                && next.dwLowDateTime != u32::MAX
                && (next.dwLowDateTime != 0 || next.dwHighDateTime != 0)
            {
                *time = *next;
            }
        }
        Ok(())
    })
}

extern "system" fn can_delete(_: Wide, info: &FileInfo) -> Status {
    locked(info, |store| store.can_delete(info.context))
}

extern "system" fn rename(_: Wide, dest: Wide, replace: i32, info: &FileInfo) -> Status {
    locked(info, |store| {
        let (path, name) = path(dest)?;
        store.rename(info.context, &path, name, replace != 0)
    })
}

extern "system" fn set_eof(_: Wide, length: i64, info: &FileInfo) -> Status {
    locked(info, |store| {
        store.resize(
            info.context,
            usize::try_from(length).map_err(|_| INVALID)?,
            true,
        )
    })
}

extern "system" fn set_allocation(_: Wide, length: i64, info: &FileInfo) -> Status {
    locked(info, |store| {
        store.resize(
            info.context,
            usize::try_from(length).map_err(|_| INVALID)?,
            false,
        )
    })
}

extern "system" fn disk_space(
    available: &mut u64,
    capacity: &mut u64,
    free: &mut u64,
    info: &FileInfo,
) -> Status {
    locked(info, |store| {
        (*capacity, *free) = store.capacity();
        *available = *free;
        Ok(())
    })
}

extern "system" fn volume_info(
    name: *mut u16,
    name_size: u32,
    serial: &mut u32,
    max_component: &mut u32,
    flags: &mut u32,
    fs: *mut u16,
    fs_size: u32,
    _: &FileInfo,
) -> Status {
    fn copy(value: &str, dst: *mut u16, max: u32) {
        let data: Vec<_> = value.encode_utf16().chain([0]).collect();
        if !dst.is_null() && data.len() <= max as usize {
            unsafe {
                std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
            }
        }
    }
    copy("Verification scratch", name, name_size);
    copy("AgentScratch", fs, fs_size);
    *serial = 0x514f5441;
    *max_component = 255;
    *flags = 2 | 4 | 8; // preserved case, Unicode, persistent ACLs for the lifetime of the volume
    0
}

extern "system" fn file_security(
    _: Wide,
    _: *const u32,
    buffer: *mut u8,
    len: u32,
    needed: &mut u32,
    info: &FileInfo,
) -> Status {
    let security = &context(info).security;
    *needed = security.len() as u32;
    if len < *needed {
        return 0xc0000023_u32 as i32;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(security.as_ptr(), buffer, security.len());
    }
    0
}
