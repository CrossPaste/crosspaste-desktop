//! Windows active application resolution (clipboard owner / foreground window -> exe path ->
//! PE `FileDescription` or `.exe`-stripped fallback), matching Kotlin `WinAppWindowManager` and
//! `WindowsProcessUtils`.

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::Path;
use std::ptr;
use std::sync::Mutex;

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::DataExchange::GetClipboardOwner;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetForegroundWindow, GetWindowThreadProcessId,
};
use windows::core::{BOOL, PCWSTR, PWSTR};

use crate::pasteboard::ActiveApp;

const MAX_CACHE_ENTRIES: usize = 128;

/// Bounded `exe_path -> app_name` cache so event-time source lookups do not re-parse PE version
/// resources on every clipboard update.
#[derive(Default)]
pub(crate) struct AppNameCache {
    entries: HashMap<String, String>,
}

impl AppNameCache {
    fn get_or_resolve(&mut self, exe_path: &str) -> String {
        if let Some(name) = self.entries.get(exe_path) {
            return name.clone();
        }
        let name = get_app_name(Path::new(exe_path));
        if self.entries.len() >= MAX_CACHE_ENTRIES {
            self.entries.clear();
        }
        self.entries.insert(exe_path.to_owned(), name.clone());
        name
    }
}

/// Resolves the application responsible for the current clipboard content: prefers
/// `GetClipboardOwner()` so background writers without focus are attributed accurately, falling
/// back to `GetForegroundWindow()` (matching Kotlin `WinAppWindowManager.getCurrentActiveAppName`).
pub(crate) fn resolve_active_app(cache: &Mutex<AppNameCache>) -> Option<ActiveApp> {
    // SAFETY: `GetClipboardOwner` and `GetForegroundWindow` take no parameters.
    let owner = unsafe { GetClipboardOwner() }.ok();
    if let Some(hwnd) = owner.filter(|h| !h.is_invalid())
        && let Some(app) = resolve_hwnd_app(hwnd, cache)
    {
        return Some(app);
    }

    let foreground = unsafe { GetForegroundWindow() };
    if !foreground.is_invalid() {
        return resolve_hwnd_app(foreground, cache);
    }
    None
}

fn resolve_hwnd_app(hwnd: HWND, cache: &Mutex<AppNameCache>) -> Option<ActiveApp> {
    let pid = window_pid(hwnd)?;
    let mut exe_path = exe_path_for_pid(pid)?;

    // UWP / WinUI packaged apps are hosted inside `ApplicationFrameHost.exe`; inspect child
    // windows to locate the real hosted app process when available.
    if is_application_frame_host(&exe_path)
        && let Some(child_pid) = find_hosted_uwp_child_pid(hwnd, pid)
        && let Some(child_exe) = exe_path_for_pid(child_pid)
    {
        exe_path = child_exe;
    }

    let name = cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get_or_resolve(&exe_path);
    Some(ActiveApp {
        bundle_id: exe_path,
        name,
    })
}

fn window_pid(hwnd: HWND) -> Option<u32> {
    let mut pid = 0u32;
    // SAFETY: `hwnd` is checked non-null by callers; `pid` is a valid out-pointer.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    (pid != 0).then_some(pid)
}

fn exe_path_for_pid(pid: u32) -> Option<String> {
    // SAFETY: `OpenProcess` with `PROCESS_QUERY_LIMITED_INFORMATION` succeeds even for elevated
    // or protected UWP processes without requiring `PROCESS_VM_READ`.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let result = query_process_image_name(handle);
    // SAFETY: `handle` was successfully opened above.
    let _ = unsafe { CloseHandle(handle) };
    result
}

fn query_process_image_name(handle: windows::Win32::Foundation::HANDLE) -> Option<String> {
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` is writable for `len` UTF-16 code units.
    if unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    }
    .is_err()
        || len == 0
    {
        return None;
    }
    let path = OsString::from_wide(&buf[..len as usize]);
    path.into_string().ok()
}

fn is_application_frame_host(exe_path: &str) -> bool {
    Path::new(exe_path)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("ApplicationFrameHost.exe"))
}

struct ChildPidSearch {
    parent_pid: u32,
    found_pid: Option<u32>,
}

unsafe extern "system" fn enum_child_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` points to a valid `ChildPidSearch` on the caller's stack for the duration
    // of `EnumChildWindows`.
    let search = unsafe { &mut *(lparam.0 as *mut ChildPidSearch) };
    if let Some(pid) = window_pid(hwnd)
        && pid != search.parent_pid
    {
        search.found_pid = Some(pid);
        return BOOL(0); // Stop enumerating.
    }
    BOOL(1)
}

fn find_hosted_uwp_child_pid(parent: HWND, parent_pid: u32) -> Option<u32> {
    let mut search = ChildPidSearch {
        parent_pid,
        found_pid: None,
    };
    let lparam = LPARAM((&mut search as *mut ChildPidSearch) as isize);
    // SAFETY: `enum_child_proc` only accesses `search` synchronously while `EnumChildWindows` runs.
    let _ = unsafe { EnumChildWindows(Some(parent), Some(enum_child_proc), lparam) };
    search.found_pid
}

/// Resolves the source app display name for an executable path: PE `FileDescription` trimmed,
/// falling back to the file name without `.exe` (matching Kotlin `WindowsProcessUtils.getAppName`).
pub(crate) fn get_app_name(exe_path: &Path) -> String {
    if let Some(desc) = get_file_description(exe_path) {
        let trimmed = desc.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    fallback_app_name(exe_path)
}

/// Exe file name without its `.exe` suffix (case-insensitive), matching Kotlin
/// `WindowsAppNames.fallbackAppName`.
pub(crate) fn fallback_app_name(exe_path: &Path) -> String {
    let name = exe_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let bytes = name.as_bytes();
    if bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".exe") {
        name[..name.len() - 4].to_owned()
    } else {
        name
    }
}

/// Validates that `[ptr, ptr + len_bytes)` falls completely inside `buf` and returns the
/// corresponding sub-slice derived from `buf` (preserving `buf`'s provenance and avoiding
/// alignment assumptions on arbitrary PE version resources).
fn slice_within_buffer(
    buf: &[u8],
    ptr: *const std::ffi::c_void,
    len_bytes: usize,
) -> Option<&[u8]> {
    if ptr.is_null() {
        return None;
    }
    let start = buf.as_ptr().addr();
    let end = start.checked_add(buf.len())?;
    let addr = ptr.addr();
    if addr < start || addr > end {
        return None;
    }
    let offset = addr - start;
    let slice_end = offset.checked_add(len_bytes)?;
    buf.get(offset..slice_end)
}

fn decode_utf16_ne_until_nul(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_ne_bytes)
        .take_while(|&unit| unit != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

fn get_file_description(exe_path: &Path) -> Option<String> {
    let wide_path = to_wide_nul(&exe_path.to_string_lossy());
    let mut handle = 0u32;
    // SAFETY: `wide_path` is NUL-terminated UTF-16.
    let size = unsafe { GetFileVersionInfoSizeW(PCWSTR(wide_path.as_ptr()), Some(&mut handle)) };
    if size == 0 {
        return None;
    }

    let byte_len = usize::try_from(size).ok()?;
    // `VS_VERSIONINFO` requires 32-bit alignment; allocate as `Vec<u32>`.
    let mut buffer = vec![0u32; byte_len.div_ceil(std::mem::size_of::<u32>())];
    // SAFETY: `buffer` is 4-byte aligned and holds at least `size` writable bytes.
    unsafe {
        GetFileVersionInfoW(
            PCWSTR(wide_path.as_ptr()),
            Some(0),
            size,
            buffer.as_mut_ptr().cast(),
        )
    }
    .ok()?;

    // SAFETY: `buffer` is initialized and `byte_len <= buffer.len() * size_of::<u32>()`.
    let raw_bytes = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), byte_len) };

    let translation_query = to_wide_nul("\\VarFileInfo\\Translation");
    let mut trans_ptr: *mut std::ffi::c_void = ptr::null_mut();
    let mut trans_len = 0u32;
    // SAFETY: `buffer` contains valid version info filled by `GetFileVersionInfoW`.
    let has_trans = unsafe {
        VerQueryValueW(
            raw_bytes.as_ptr().cast(),
            PCWSTR(translation_query.as_ptr()),
            &mut trans_ptr,
            &mut trans_len,
        )
    }
    .as_bool();
    if !has_trans || trans_ptr.is_null() || trans_len < 4 {
        return None;
    }

    let trans_bytes = slice_within_buffer(raw_bytes, trans_ptr, usize::try_from(trans_len).ok()?)?;
    let pairs: Vec<[u16; 2]> = trans_bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&[b0, b1, b2, b3]| [u16::from_ne_bytes([b0, b1]), u16::from_ne_bytes([b2, b3])])
        .collect();
    let (lang, codepage) = select_lang_and_codepage(&pairs)?;

    let sub_block = to_wide_nul(&format!(
        "\\StringFileInfo\\{lang:04x}{codepage:04x}\\FileDescription"
    ));
    let mut desc_ptr: *mut std::ffi::c_void = ptr::null_mut();
    let mut desc_len = 0u32;
    // SAFETY: `raw_bytes` and `sub_block` are valid.
    let has_desc = unsafe {
        VerQueryValueW(
            raw_bytes.as_ptr().cast(),
            PCWSTR(sub_block.as_ptr()),
            &mut desc_ptr,
            &mut desc_len,
        )
    }
    .as_bool();
    if !has_desc || desc_ptr.is_null() || desc_len == 0 {
        return None;
    }

    let desc_byte_len = usize::try_from(desc_len)
        .ok()?
        .checked_mul(std::mem::size_of::<u16>())?;
    let desc_bytes = slice_within_buffer(raw_bytes, desc_ptr, desc_byte_len)?;
    Some(decode_utf16_ne_until_nul(desc_bytes))
}

/// Prefers en-US Unicode (`0x0409` / `0x04B0`, i.e. 1033 / 1200) and otherwise picks the last
/// translation entry, matching Kotlin `WindowsProcessUtils.findLangAndCodepage`.
fn select_lang_and_codepage(pairs: &[[u16; 2]]) -> Option<(u16, u16)> {
    let mut fallback = None;
    for &[lang, codepage] in pairs {
        if lang == 0x0409 && codepage == 0x04B0 {
            return Some((lang, codepage));
        }
        fallback = Some((lang, codepage));
    }
    fallback
}

pub(crate) fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_strips_exe_suffix_case_insensitively() {
        assert_eq!(fallback_app_name(Path::new(r"C:\Tools\Code.exe")), "Code");
        assert_eq!(
            fallback_app_name(Path::new(r"C:\Windows\NOTEPAD.EXE")),
            "NOTEPAD"
        );
        assert_eq!(fallback_app_name(Path::new(r"C:\Tools\script")), "script");
        // Non-ASCII names whose `len() - 4` falls inside a multibyte UTF-8 sequence must not panic.
        assert_eq!(
            fallback_app_name(Path::new(r"C:\Tools\测试程序")),
            "测试程序"
        );
        assert_eq!(fallback_app_name(Path::new(r"C:\Tools\工具.js")), "工具.js");
        assert_eq!(fallback_app_name(Path::new(r"C:\Tools\🚀app")), "🚀app");
        assert_eq!(fallback_app_name(Path::new(r"C:\Tools\测试.EXE")), "测试");
    }

    #[test]
    fn resolves_current_executable_name() {
        let exe = std::env::current_exe().unwrap();
        let name = get_app_name(&exe);
        assert!(!name.is_empty());
    }

    #[test]
    fn slice_within_buffer_bounds_checks_and_decodes_unaligned_utf16() {
        let mut buf = vec![0u8; 16];
        let encoded: Vec<u8> = "Hi\0X".encode_utf16().flat_map(u16::to_ne_bytes).collect();
        // Store UTF-16 at an odd offset to verify unaligned decoding works without UB.
        buf[1..1 + encoded.len()].copy_from_slice(&encoded);

        let sub = slice_within_buffer(&buf, buf[1..].as_ptr().cast(), encoded.len()).unwrap();
        assert_eq!(decode_utf16_ne_until_nul(sub), "Hi");

        // Reject out-of-bounds length, out-of-range pointer, and null pointer.
        assert!(slice_within_buffer(&buf, buf[1..].as_ptr().cast(), buf.len()).is_none());
        let outside = [0u8; 4];
        assert!(slice_within_buffer(&buf, outside.as_ptr().cast(), 2).is_none());
        assert!(slice_within_buffer(&buf, ptr::null(), 2).is_none());
    }
}
