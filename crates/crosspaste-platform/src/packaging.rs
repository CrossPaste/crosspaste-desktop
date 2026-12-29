//! OS packaging / distribution channel detection (e.g. Microsoft Store MSIX identity and
//! read-only in-package channel marker).

use std::fs::File;
use std::io::Read;
use std::path::Path;

/// Read-only in-package marker filename written exclusively by `package-msix.ps1` into
/// Microsoft Store MSIX roots (`msstore\n`) as defense-in-depth alongside Win32
/// `GetCurrentPackageFullName`.
pub const PACKAGING_CHANNEL_MARKER_FILE: &str = "packaging-channel.txt";

const MAX_CHANNEL_MARKER_BYTES: u64 = 64;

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

fn read_channel_marker_file(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut buf = String::new();
    file.take(MAX_CHANNEL_MARKER_BYTES)
        .read_to_string(&mut buf)
        .ok()?;
    let trimmed = buf.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

/// Returns `true` when a read-only `packaging-channel.txt` marker next to `current_exe`
/// (or in its parent directory when running from `bin/crosspaste-cli.exe`) declares a
/// Microsoft Store MSIX distribution (`msstore`, `msix`, or `store`).
pub fn has_msstore_channel_marker_at(current_exe: Option<&Path>) -> bool {
    let Some(exe) = current_exe else {
        return false;
    };
    let Some(exe_dir) = exe.parent() else {
        return false;
    };

    let check = |dir: &Path| {
        read_channel_marker_file(&dir.join(PACKAGING_CHANNEL_MARKER_FILE))
            .is_some_and(|v| matches!(v.as_str(), "msstore" | "msix" | "store"))
    };

    if check(exe_dir) {
        return true;
    }
    if exe_dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
        && let Some(parent) = exe_dir.parent()
    {
        return check(parent);
    }
    false
}

/// Returns `true` when running as a Windows Microsoft Store (MSIX) distribution, detected
/// via Win32 `GetCurrentPackageFullName` or the read-only in-package `packaging-channel.txt`
/// marker injected during MSIX packaging.
#[cfg(windows)]
pub fn is_windows_msstore_distribution() -> bool {
    is_windows_packaged_msix()
        || has_msstore_channel_marker_at(std::env::current_exe().ok().as_deref())
}

/// Non-Windows targets never run as Windows Microsoft Store distributions.
#[cfg(not(windows))]
pub fn is_windows_msstore_distribution() -> bool {
    false
}
