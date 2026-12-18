//! OS-level filesystem identity, owner-private atomic writes, and POSIX effective UID helpers.

use std::fs::{self, File};
use std::io;
use std::path::Path;

/// Returns the current POSIX effective user ID (`geteuid`).
#[cfg(unix)]
pub fn effective_uid() -> u32 {
    // SAFETY: `geteuid` is thread-safe and has no preconditions.
    unsafe { libc::geteuid() }
}

/// Obtains a stable OS file identity from an already-opened handle so a concurrent path
/// replacement between opening and validation cannot redirect writes.
#[cfg(unix)]
pub fn file_identity(file: &File) -> io::Result<String> {
    Ok(unix_identity(&file.metadata()?))
}

#[cfg(unix)]
fn unix_identity(metadata: &fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt;

    // Birth time distinguishes a reused device/inode pair on filesystems that report it.
    let born = metadata
        .created()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or_else(|| "-".to_owned(), |age| age.as_nanos().to_string());
    format!("{}:{}:{born}", metadata.dev(), metadata.ino())
}

/// Obtains a stable OS file identity from an already-opened handle via Win32
/// `GetFileInformationByHandleEx(FileIdInfo)`.
#[cfg(windows)]
pub fn file_identity(file: &File) -> io::Result<String> {
    use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };

    let mut info = FILE_ID_INFO::default();
    // SAFETY: the borrowed handle remains open and the API writes a FILE_ID_INFO
    // into the correctly sized writable buffer for the duration of the call.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.FileId.Identifier == [0; 16] {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "file ID unavailable",
        ));
    }
    Ok(format!(
        "{}:{:032x}:{}",
        info.VolumeSerialNumber,
        u128::from_be_bytes(info.FileId.Identifier),
        file.metadata()?.creation_time(),
    ))
}

#[cfg(not(any(unix, windows)))]
pub fn file_identity(_file: &File) -> io::Result<String> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "file identity unavailable",
    ))
}

/// Identifies a recorded path without following a replaced final path component.
#[cfg(unix)]
pub fn path_identity(path: &Path) -> io::Result<String> {
    Ok(unix_identity(&fs::symlink_metadata(path)?))
}

#[cfg(windows)]
pub fn path_identity(path: &Path) -> io::Result<String> {
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    };

    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    file_identity(&file)
}

#[cfg(not(any(unix, windows)))]
pub fn path_identity(_path: &Path) -> io::Result<String> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "file identity unavailable",
    ))
}

/// Atomically writes `bytes` to `path` via `tmp_path` on Windows with an explicit protected DACL
/// (`D:P`) granting access strictly to the current user SID and Local System, refusing volumes
/// that do not enforce persistent ACLs (such as FAT32/exFAT).
#[cfg(windows)]
pub fn write_owner_only_atomic(path: &Path, tmp_path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::ffi::OsStr;
    use std::io::Write;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use std::ptr;

    use windows_sys::Win32::Foundation::{
        CloseHandle, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
        TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, GetVolumeInformationByHandleW,
        MOVEFILE_REPLACE_EXISTING, MoveFileExW,
    };
    use windows_sys::Win32::System::SystemServices::FILE_PERSISTENT_ACLS;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                // SAFETY: `self.0` is an owned Win32 handle opened by this function.
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    struct LocalMemGuard(*mut core::ffi::c_void);
    impl Drop for LocalMemGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by a Win32 API requiring `LocalFree`.
                unsafe {
                    LocalFree(self.0);
                }
            }
        }
    }

    fn wide_null(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn current_user_sid_string() -> io::Result<String> {
        let mut token: HANDLE = ptr::null_mut();
        // SAFETY: Queries the current process token with read-only `TOKEN_QUERY`.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let _token_guard = HandleGuard(token);

        let mut needed: u32 = 0;
        // SAFETY: First call queries the required buffer size.
        let _ = unsafe { GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed) };
        if needed == 0 {
            return Err(io::Error::last_os_error());
        }
        let word_count = (needed as usize).div_ceil(std::mem::size_of::<usize>());
        let mut buf = vec![0usize; word_count];
        // SAFETY: `buf` is pointer-aligned and holds at least `needed` writable bytes.
        if unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buf.as_mut_ptr().cast(),
                needed,
                &mut needed,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }

        let token_user = buf.as_ptr().cast::<TOKEN_USER>();
        // SAFETY: `buf` was populated with a valid `TOKEN_USER` struct.
        let sid = unsafe { (*token_user).User.Sid };
        let mut sid_ptr: *mut u16 = ptr::null_mut();
        // SAFETY: Converts the SID into a `LocalAlloc`-allocated NUL-terminated UTF-16 string.
        if unsafe { ConvertSidToStringSidW(sid, &mut sid_ptr) } == 0 || sid_ptr.is_null() {
            return Err(io::Error::last_os_error());
        }
        let _sid_guard = LocalMemGuard(sid_ptr.cast());

        let mut len = 0usize;
        // SAFETY: `sid_ptr` is NUL-terminated UTF-16.
        while unsafe { *sid_ptr.add(len) } != 0 {
            len += 1;
        }
        // SAFETY: `sid_ptr` points to `len` valid UTF-16 code units.
        let slice = unsafe { std::slice::from_raw_parts(sid_ptr, len) };
        Ok(String::from_utf16_lossy(slice))
    }

    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "target path has no parent"))?;
    fs::create_dir_all(parent)?;

    // Build a protected DACL (`D:P`) granting access strictly to the current user SID and
    // Local System so inherited ACLs from any parent directory cannot expose secrets.
    let sid_str = current_user_sid_string()?;
    let sddl = format!("D:P(A;;FA;;;{sid_str})(A;;FA;;;SY)");
    let wide_sddl: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `wide_sddl` is NUL-terminated UTF-16; `sd` is freed by `_sd_guard`.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide_sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            ptr::null_mut(),
        )
    } == 0
        || sd.is_null()
    {
        return Err(io::Error::last_os_error());
    }
    let _sd_guard = LocalMemGuard(sd);

    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd,
        bInheritHandle: 0,
    };

    let wide_tmp = wide_null(tmp_path.as_os_str());
    // SAFETY: `wide_tmp` is NUL-terminated UTF-16 and `sa` points to a valid security descriptor.
    let handle = unsafe {
        CreateFileW(
            wide_tmp.as_ptr(),
            GENERIC_WRITE,
            0,
            &sa,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: `handle` is a newly created valid Win32 file handle whose ownership transfers to `File`.
    let mut file = unsafe { File::from_raw_handle(handle) };

    // Refuse to write bearer credentials onto filesystems that do not enforce persistent ACLs
    // (such as FAT32/exFAT removable volumes).
    let mut fs_flags: u32 = 0;
    // SAFETY: Queries volume flags on the open file handle.
    let vol_ok = unsafe {
        GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut fs_flags,
            ptr::null_mut(),
            0,
        )
    };
    if vol_ok == 0 {
        let err = io::Error::last_os_error();
        drop(file);
        let _ = fs::remove_file(tmp_path);
        return Err(err);
    }
    if (fs_flags & FILE_PERSISTENT_ACLS) == 0 {
        drop(file);
        let _ = fs::remove_file(tmp_path);
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "CLI endpoint directory filesystem does not support persistent Windows ACLs",
        ));
    }

    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(tmp_path);
        return Err(err);
    }
    drop(file);

    // Same-volume rename preserves the source file's explicit protected DACL (`D:P`).
    let wide_dest = wide_null(path.as_os_str());
    // SAFETY: Both paths are NUL-terminated UTF-16.
    if unsafe {
        MoveFileExW(
            wide_tmp.as_ptr(),
            wide_dest.as_ptr(),
            MOVEFILE_REPLACE_EXISTING,
        )
    } == 0
    {
        let err = io::Error::last_os_error();
        let _ = fs::remove_file(tmp_path);
        return Err(err);
    }
    Ok(())
}
