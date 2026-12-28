//! Windows user/machine `Path` registry access, environment string expansion, and
//! `WM_SETTINGCHANGE` broadcast helpers.

use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS,
};
use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, KEY_WOW64_64KEY,
    REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteKeyW,
    RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
};

const USER_ENV_KEY: &str = "Environment";
const MACHINE_ENV_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";
const PATH_VALUE: &str = "Path";
const BROADCAST_PER_WINDOW_TIMEOUT_MS: u32 = 1000;

struct HkeyGuard(HKEY);

impl Drop for HkeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an open registry key handle.
            unsafe { RegCloseKey(self.0) };
        }
    }
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Expands `%VAR%` environment placeholders using Win32 `ExpandEnvironmentStringsW`.
pub fn expand_env(value: &str) -> String {
    let input = to_wide_nul(value);
    // SAFETY: Query required output length with null destination buffer.
    let required = unsafe { ExpandEnvironmentStringsW(input.as_ptr(), ptr::null_mut(), 0) };
    if required == 0 {
        return value.to_owned();
    }
    let mut buf = vec![0u16; required as usize];
    // SAFETY: `buf` has capacity `required` UTF-16 code units.
    let written = unsafe { ExpandEnvironmentStringsW(input.as_ptr(), buf.as_mut_ptr(), required) };
    if written == 0 || written > required {
        return value.to_owned();
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// Reads a `REG_SZ` / `REG_EXPAND_SZ` string value from `root\subkey`, returning `(value, is_expandable)`.
/// Missing keys or values return `Ok((None, true))`.
fn read_raw_string(
    root: HKEY,
    subkey: &str,
    value_name: &str,
    access: u32,
) -> io::Result<(Option<String>, bool)> {
    let subkey_w = to_wide_nul(subkey);
    let value_w = to_wide_nul(value_name);
    let mut hkey: HKEY = ptr::null_mut();

    // SAFETY: `subkey_w` is NUL-terminated UTF-16.
    let open_status = unsafe { RegOpenKeyExW(root, subkey_w.as_ptr(), 0, access, &mut hkey) };
    if open_status == ERROR_FILE_NOT_FOUND {
        return Ok((None, true));
    }
    if open_status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(open_status as i32));
    }
    let _guard = HkeyGuard(hkey);

    let mut value_type: u32 = 0;
    let mut byte_len: u32 = 0;
    // SAFETY: First query gets the byte length of the value.
    let size_status = unsafe {
        RegQueryValueExW(
            hkey,
            value_w.as_ptr(),
            ptr::null(),
            &mut value_type,
            ptr::null_mut(),
            &mut byte_len,
        )
    };
    if size_status == ERROR_FILE_NOT_FOUND {
        return Ok((None, true));
    }
    if size_status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(size_status as i32));
    }
    if value_type != REG_SZ && value_type != REG_EXPAND_SZ {
        return Ok((None, true));
    }
    let expandable = value_type == REG_EXPAND_SZ;
    if byte_len == 0 {
        return Ok((Some(String::new()), expandable));
    }

    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    let mut actual_len = (buf.len() * 2) as u32;
    // SAFETY: `buf` has `actual_len` writable bytes.
    let read_status = unsafe {
        RegQueryValueExW(
            hkey,
            value_w.as_ptr(),
            ptr::null(),
            &mut value_type,
            buf.as_mut_ptr().cast::<u8>(),
            &mut actual_len,
        )
    };
    if read_status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(read_status as i32));
    }
    let utf16_len = (actual_len as usize) / 2;
    let slice = &buf[..utf16_len.min(buf.len())];
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    Ok((Some(String::from_utf16_lossy(&slice[..end])), expandable))
}

/// Writes a `REG_SZ` or `REG_EXPAND_SZ` value under `HKCU\subkey`.
fn write_hkcu_string_typed(
    subkey: &str,
    value_name: &str,
    value: &str,
    expandable: bool,
) -> io::Result<()> {
    let subkey_w = to_wide_nul(subkey);
    let value_w = to_wide_nul(value_name);
    let data_w = to_wide_nul(value);
    let mut hkey: HKEY = ptr::null_mut();

    // SAFETY: `subkey_w` is NUL-terminated UTF-16.
    let create_status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            ptr::null(),
            &mut hkey,
            ptr::null_mut(),
        )
    };
    if create_status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(create_status as i32));
    }
    let _guard = HkeyGuard(hkey);

    let reg_type = if expandable { REG_EXPAND_SZ } else { REG_SZ };
    let byte_len = u32::try_from(data_w.len() * 2)
        .map_err(|_| io::Error::other("registry value too large"))?;
    // SAFETY: `data_w` is NUL-terminated UTF-16 with length `byte_len` bytes.
    let set_status = unsafe {
        RegSetValueExW(
            hkey,
            value_w.as_ptr(),
            0,
            reg_type,
            data_w.as_ptr().cast::<u8>(),
            byte_len,
        )
    };
    if set_status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(set_status as i32));
    }
    Ok(())
}

/// Reads a `REG_SZ` / `REG_EXPAND_SZ` string value under `HKCU\subkey`.
pub fn read_hkcu_string(subkey: &str, value_name: &str) -> io::Result<Option<String>> {
    read_raw_string(HKEY_CURRENT_USER, subkey, value_name, KEY_READ).map(|(value, _)| value)
}

/// Writes a `REG_SZ` string value under `HKCU\subkey`.
pub fn write_hkcu_string(subkey: &str, value_name: &str, value: &str) -> io::Result<()> {
    write_hkcu_string_typed(subkey, value_name, value, false)
}

/// Deletes a named value under `HKCU\subkey` (succeeds if the key or value is already absent).
pub fn delete_hkcu_value(subkey: &str, value_name: &str) -> io::Result<()> {
    let subkey_w = to_wide_nul(subkey);
    let value_w = to_wide_nul(value_name);
    let mut hkey: HKEY = ptr::null_mut();

    // SAFETY: `subkey_w` is NUL-terminated UTF-16.
    let open_status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if open_status == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if open_status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(open_status as i32));
    }
    let _guard = HkeyGuard(hkey);

    // SAFETY: `hkey` is open with `KEY_SET_VALUE`, and `value_w` is NUL-terminated UTF-16.
    let delete_status = unsafe { RegDeleteValueW(hkey, value_w.as_ptr()) };
    if delete_status == ERROR_SUCCESS || delete_status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(delete_status as i32))
    }
}

/// Best-effort deletion of an empty `HKCU\subkey` (used by tests to clean up temporary keys).
pub fn delete_hkcu_key(subkey: &str) {
    let subkey_w = to_wide_nul(subkey);
    // SAFETY: `subkey_w` is NUL-terminated UTF-16.
    unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, subkey_w.as_ptr()) };
}

/// Reads a `REG_SZ` / `REG_EXPAND_SZ` string value from the 64-bit registry view
/// (`KEY_READ | KEY_WOW64_64KEY`) under `HKLM` (`hklm = true`) or `HKCU` (`hklm = false`).
pub fn read_string_wow64_64(
    hklm: bool,
    subkey: &str,
    value_name: &str,
) -> io::Result<Option<String>> {
    let root = if hklm {
        HKEY_LOCAL_MACHINE
    } else {
        HKEY_CURRENT_USER
    };
    read_raw_string(root, subkey, value_name, KEY_READ | KEY_WOW64_64KEY).map(|(value, _)| value)
}

/// Reads the raw HKCU `Environment\Path` value and whether it is `REG_EXPAND_SZ`.
pub fn read_raw_user_path() -> io::Result<(Option<String>, bool)> {
    read_raw_string(HKEY_CURRENT_USER, USER_ENV_KEY, PATH_VALUE, KEY_READ)
}

/// Reads and expands HKCU `Environment\Path`.
pub fn read_expanded_user_path() -> Option<String> {
    read_raw_user_path()
        .ok()
        .and_then(|(raw, _)| raw)
        .map(|s| expand_env(&s))
}

/// Reads and expands HKLM `...\Environment\Path`.
pub fn read_expanded_machine_path() -> Option<String> {
    read_raw_string(HKEY_LOCAL_MACHINE, MACHINE_ENV_KEY, PATH_VALUE, KEY_READ)
        .ok()
        .and_then(|(raw, _)| raw)
        .map(|s| expand_env(&s))
}

/// Writes HKCU `Environment\Path` as `REG_EXPAND_SZ` or `REG_SZ`.
pub fn write_user_path(value: &str, expandable: bool) -> io::Result<()> {
    write_hkcu_string_typed(USER_ENV_KEY, PATH_VALUE, value, expandable)
}

/// Returns whether the current process is running with an MSIX / Microsoft Store package identity.
pub fn has_package_identity() -> bool {
    let mut length: u32 = 0;
    // SAFETY: Querying required length with a null output buffer is the documented pattern for
    // `GetCurrentPackageFullName`.
    let status = unsafe { GetCurrentPackageFullName(&mut length, ptr::null_mut()) };
    status == ERROR_INSUFFICIENT_BUFFER || (status == ERROR_SUCCESS && length > 0)
}

/// Broadcasts `WM_SETTINGCHANGE("Environment")` so Explorer and new shells observe PATH updates.
pub fn broadcast_environment_change() {
    let param = to_wide_nul("Environment");
    let mut _result: usize = 0;
    // SAFETY: `param` is NUL-terminated UTF-16 kept alive across the synchronous call.
    let ret = unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            param.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            BROADCAST_PER_WINDOW_TIMEOUT_MS,
            &mut _result,
        )
    };
    if ret == 0 {
        tracing::warn!(
            "WM_SETTINGCHANGE broadcast timed out or failed; open terminals may need a re-login"
        );
    }
}
