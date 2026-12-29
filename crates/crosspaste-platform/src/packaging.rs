//! OS packaging / distribution channel detection (e.g. Microsoft Store MSIX identity).

/// Returns `true` when the current process is running inside a Windows MSIX / Microsoft Store
/// package (via Win32 `GetCurrentPackageFullName`).
///
/// Mirrors C# `WindowsPackageIdentityDetector.IsPackagedStoreApp()`.
#[cfg(windows)]
pub fn is_windows_packaged_msix() -> bool {
    const ERROR_SUCCESS: i32 = 0;
    const ERROR_INSUFFICIENT_BUFFER: i32 = 122;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentPackageFullName(
            package_full_name_length: *mut u32,
            package_full_name: *mut u16,
        ) -> i32;
    }

    let mut length: u32 = 0;
    // SAFETY: Passing a null buffer with `length = 0` is the documented Win32 query pattern to
    // probe whether the calling process has an AppX/MSIX package identity without allocating.
    let status = unsafe { GetCurrentPackageFullName(&mut length, std::ptr::null_mut()) };
    status == ERROR_INSUFFICIENT_BUFFER || (status == ERROR_SUCCESS && length > 0)
}

/// Non-Windows targets never run under Windows MSIX package identity.
#[cfg(not(windows))]
pub fn is_windows_packaged_msix() -> bool {
    false
}
