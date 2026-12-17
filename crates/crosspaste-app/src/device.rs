//! Port of the desktop `DeviceUtils`: a stable per-machine id (`createAppInstanceId`,
//! `getDeviceId`) and the name the user gave this computer (`getDeviceName`).

use std::io;

/// Fails only when the machine id exists but cannot be read (Linux), as Kotlin does:
/// silently falling back would rotate the identity.
pub fn create_app_instance_id() -> io::Result<String> {
    match machine_id()? {
        Some(id) => Ok(id),
        None => {
            tracing::warn!("no machine id available; using a random appInstanceId");
            Ok(uuid::Uuid::new_v4().to_string())
        }
    }
}

/// Kotlin `getDeviceId`: the machine id, or `Unknown`. Sent to peers in `EndpointInfo`.
pub fn device_id() -> String {
    match machine_id() {
        Ok(Some(id)) => id,
        Ok(None) => "Unknown".into(),
        Err(e) => {
            tracing::warn!("{e}");
            "Unknown".into()
        }
    }
}

/// Returns whether `device_id` is a usable machine hardware identifier (non-empty and not the
/// `"Unknown"` fallback).
pub fn is_valid_device_id(device_id: &str) -> bool {
    let trimmed = device_id.trim();
    !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("Unknown")
}

/// Case-insensitive check for whether two `appInstanceId` values refer to the same instance.
pub fn is_same_app_instance_id(local_app_instance_id: &str, peer_app_instance_id: &str) -> bool {
    let local = local_app_instance_id.trim();
    let peer = peer_app_instance_id.trim();
    !local.is_empty() && local.eq_ignore_ascii_case(peer)
}

/// Case-insensitive check for whether two valid hardware `deviceId` values refer to the same
/// physical machine.
pub fn is_same_device_id(local_device_id: &str, peer_device_id: &str) -> bool {
    is_valid_device_id(local_device_id)
        && is_valid_device_id(peer_device_id)
        && local_device_id
            .trim()
            .eq_ignore_ascii_case(peer_device_id.trim())
}

/// Returns whether a peer `SyncInfo` describes this own instance or another non-extension
/// instance running on the same physical machine.
pub fn is_self_sync_info(
    local_app_instance_id: &str,
    local_device_id: &str,
    info: &crosspaste_core::dto::sync::SyncInfo,
) -> bool {
    is_same_app_instance_id(local_app_instance_id, &info.app_info.app_instance_id)
        || (!info.endpoint_info.platform.is_extension()
            && is_same_device_id(local_device_id, &info.endpoint_info.device_id))
}

/// Returns whether a persisted `SyncRuntimeInfo` row describes this own instance or another
/// non-extension instance running on the same physical machine.
pub fn is_self_runtime_info(
    local_app_instance_id: &str,
    local_device_id: &str,
    info: &crosspaste_storage::sync::SyncRuntimeInfo,
) -> bool {
    is_same_app_instance_id(local_app_instance_id, &info.app_instance_id)
        || (!info.platform.is_extension() && is_same_device_id(local_device_id, &info.device_id))
}

/// Kotlin `getDeviceName`, which peers show for this device: the macOS computer name
/// (`Host.current().localizedName`, which is what `scutil` reports).
#[cfg(target_os = "macos")]
pub fn device_name() -> String {
    let output = std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .output();
    match output {
        Ok(output) if output.status.success() => {
            let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if name.is_empty() {
                "Unknown".into()
            } else {
                name
            }
        }
        Ok(_) => "Unknown".into(),
        Err(e) => {
            tracing::warn!("failed to run scutil: {e}");
            "Unknown".into()
        }
    }
}

/// Kotlin `getDeviceName`: `GetComputerName`, the NetBIOS name, which Windows also sets as
/// `COMPUTERNAME`.
#[cfg(windows)]
pub fn device_name() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Unknown".into())
}

/// Kotlin `getDeviceName`: `/etc/hostname` unless it is `localhost`, then the `HOSTNAME` or
/// `COMPUTERNAME` variable, then the kernel host name (Kotlin asks the resolver).
#[cfg(not(any(target_os = "macos", windows)))]
pub fn device_name() -> String {
    let usable = |name: String| {
        let name = name.trim().to_string();
        (!name.is_empty() && name != "localhost").then_some(name)
    };
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .and_then(usable)
        .or_else(|| {
            std::env::var("HOSTNAME")
                .or_else(|_| std::env::var("COMPUTERNAME"))
                .ok()
                .filter(|name| !name.trim().is_empty())
        })
        .or_else(|| {
            std::fs::read_to_string("/proc/sys/kernel/hostname")
                .ok()
                .and_then(usable)
        })
        .unwrap_or_else(|| "Linux Device".into())
}

/// IOPlatformUUID via IOKit (`IOPlatformExpertDevice`), matching Kotlin `MacosApi`.
/// Like Kotlin, a failure falls back to a random id.
#[cfg(target_os = "macos")]
fn machine_id() -> io::Result<Option<String>> {
    Ok(macos_iokit::read_io_platform_uuid())
}

#[cfg(target_os = "macos")]
mod macos_iokit {
    use std::ffi::{CStr, c_char, c_void};

    type MachPort = u32;
    type IoObject = u32;
    type IoRegistryEntry = IoObject;
    type IoService = IoObject;
    type CfAllocatorRef = *const c_void;
    type CfDictionaryRef = *const c_void;
    type CfMutableDictionaryRef = *mut c_void;
    type CfStringRef = *const c_void;
    type CfTypeRef = *const c_void;
    type CfTypeId = usize;
    type CfIndex = isize;
    type CfStringEncoding = u32;

    const K_IO_MAIN_PORT_DEFAULT: MachPort = 0;
    const K_CF_STRING_ENCODING_UTF8: CfStringEncoding = 0x0800_0100;

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOServiceMatching(name: *const c_char) -> CfMutableDictionaryRef;
        fn IOServiceGetMatchingService(main_port: MachPort, matching: CfDictionaryRef)
        -> IoService;
        fn IORegistryEntryCreateCFProperty(
            entry: IoRegistryEntry,
            key: CfStringRef,
            allocator: CfAllocatorRef,
            options: u32,
        ) -> CfTypeRef;
        fn IOObjectRelease(object: IoObject) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFAllocatorDefault: CfAllocatorRef;
        fn CFStringCreateWithCString(
            alloc: CfAllocatorRef,
            c_str: *const c_char,
            encoding: CfStringEncoding,
        ) -> CfStringRef;
        fn CFGetTypeID(cf: CfTypeRef) -> CfTypeId;
        fn CFStringGetTypeID() -> CfTypeId;
        fn CFStringGetLength(the_string: CfStringRef) -> CfIndex;
        fn CFStringGetMaximumSizeForEncoding(
            length: CfIndex,
            encoding: CfStringEncoding,
        ) -> CfIndex;
        fn CFStringGetCString(
            the_string: CfStringRef,
            buffer: *mut c_char,
            buffer_size: CfIndex,
            encoding: CfStringEncoding,
        ) -> u8;
        fn CFRelease(cf: CfTypeRef);
    }

    struct IoObjectGuard(IoObject);
    impl Drop for IoObjectGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                // SAFETY: `self.0` is an owned IOObject handle returned by IOKit.
                unsafe {
                    IOObjectRelease(self.0);
                }
            }
        }
    }

    struct CfGuard(CfTypeRef);
    impl Drop for CfGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` is an owned CoreFoundation object.
                unsafe {
                    CFRelease(self.0);
                }
            }
        }
    }

    pub(super) fn read_io_platform_uuid() -> Option<String> {
        // SAFETY: C string literal is NUL-terminated; `IOServiceGetMatchingService` consumes
        // the `matching` dictionary reference on both success and failure.
        let service = unsafe {
            let matching = IOServiceMatching(c"IOPlatformExpertDevice".as_ptr());
            if matching.is_null() {
                tracing::warn!("IOServiceMatching(IOPlatformExpertDevice) returned null");
                return None;
            }
            IOServiceGetMatchingService(K_IO_MAIN_PORT_DEFAULT, matching as CfDictionaryRef)
        };
        if service == 0 {
            tracing::warn!("IOPlatformExpertDevice service not found");
            return None;
        }
        let _service_guard = IoObjectGuard(service);

        // SAFETY: `kCFAllocatorDefault` and NUL-terminated C string are valid.
        let key = unsafe {
            CFStringCreateWithCString(
                kCFAllocatorDefault,
                c"IOPlatformUUID".as_ptr(),
                K_CF_STRING_ENCODING_UTF8,
            )
        };
        if key.is_null() {
            return None;
        }
        let _key_guard = CfGuard(key);

        // SAFETY: `service` and `key` are valid handles; returned property is owned by us.
        let prop = unsafe { IORegistryEntryCreateCFProperty(service, key, kCFAllocatorDefault, 0) };
        if prop.is_null() {
            return None;
        }
        let _prop_guard = CfGuard(prop);

        // SAFETY: `prop` is a non-null CFTypeRef; verify it is a CFString before reading bytes.
        unsafe {
            if CFGetTypeID(prop) != CFStringGetTypeID() {
                return None;
            }
            let len = CFStringGetLength(prop);
            let max_size = CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) + 1;
            if max_size <= 1 {
                return None;
            }
            let mut buf = vec![0u8; max_size as usize];
            let ok = CFStringGetCString(
                prop,
                buf.as_mut_ptr().cast::<c_char>(),
                max_size,
                K_CF_STRING_ENCODING_UTF8,
            );
            if ok == 0 {
                return None;
            }
            let cstr = CStr::from_ptr(buf.as_ptr().cast::<c_char>());
            let s = cstr.to_string_lossy().trim().to_string();
            (!s.is_empty()).then_some(s)
        }
    }
}

/// HKLM\SOFTWARE\Microsoft\Cryptography\MachineGuid. Like Kotlin, a failure falls
/// back to a random id.
#[cfg(windows)]
fn machine_id() -> io::Result<Option<String>> {
    Ok(reg_query(
        r"HKLM\SOFTWARE\Microsoft\Cryptography",
        "MachineGuid",
    ))
}

/// Reads a string value from the Windows Registry via native Win32 Registry APIs
/// (`RegOpenKeyExW` + `RegQueryValueExW` with `KEY_WOW64_64KEY`).
#[cfg(windows)]
pub(crate) fn reg_query(key: &str, value: &str) -> Option<String> {
    use std::ptr;

    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, REG_EXPAND_SZ,
        REG_SZ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };

    struct HkeyGuard(HKEY);
    impl Drop for HkeyGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` is an open registry key handle.
                unsafe {
                    RegCloseKey(self.0);
                }
            }
        }
    }

    let (root, subkey) = split_registry_root(key)?;
    let root_hkey = match root {
        RegRoot::Hklm => HKEY_LOCAL_MACHINE,
        RegRoot::Hkcu => HKEY_CURRENT_USER,
    };
    let subkey_w: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let value_w: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    let mut hkey: HKEY = ptr::null_mut();

    // SAFETY: `subkey_w` is NUL-terminated UTF-16.
    let open_status = unsafe {
        RegOpenKeyExW(
            root_hkey,
            subkey_w.as_ptr(),
            0,
            KEY_READ | KEY_WOW64_64KEY,
            &mut hkey,
        )
    };
    if open_status != ERROR_SUCCESS {
        if open_status != ERROR_FILE_NOT_FOUND {
            tracing::warn!("failed to open registry key {key}: win32 error {open_status}");
        }
        return None;
    }
    let _guard = HkeyGuard(hkey);

    let mut value_type: u32 = 0;
    let mut byte_len: u32 = 0;
    // SAFETY: First query determines required byte buffer length.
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
    if size_status != ERROR_SUCCESS {
        if size_status != ERROR_FILE_NOT_FOUND {
            tracing::warn!(
                "failed to query registry value {key}\\{value}: win32 error {size_status}"
            );
        }
        return None;
    }
    if value_type != REG_SZ && value_type != REG_EXPAND_SZ {
        return None;
    }

    let word_len = (byte_len as usize).div_ceil(2);
    if word_len == 0 {
        return None;
    }
    let mut buf = vec![0u16; word_len];
    let mut actual_bytes = (buf.len() * 2) as u32;
    // SAFETY: `buf` is writable for `actual_bytes` bytes.
    let read_status = unsafe {
        RegQueryValueExW(
            hkey,
            value_w.as_ptr(),
            ptr::null(),
            &mut value_type,
            buf.as_mut_ptr().cast::<u8>(),
            &mut actual_bytes,
        )
    };
    if read_status != ERROR_SUCCESS {
        tracing::warn!("failed to read registry value {key}\\{value}: win32 error {read_status}");
        return None;
    }
    let valid_words = (actual_bytes as usize / 2).min(buf.len());
    let trimmed = &buf[..valid_words];
    let end = trimmed
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(trimmed.len());
    let result = String::from_utf16_lossy(&trimmed[..end]).trim().to_string();
    (!result.is_empty()).then_some(result)
}

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RegRoot {
    Hklm,
    Hkcu,
}

#[cfg_attr(not(windows), allow(dead_code))]
fn split_registry_root(key: &str) -> Option<(RegRoot, &str)> {
    let (prefix, rest) = key.split_once('\\')?;
    let root = match prefix.to_ascii_uppercase().as_str() {
        "HKLM" | "HKEY_LOCAL_MACHINE" => RegRoot::Hklm,
        "HKCU" | "HKEY_CURRENT_USER" => RegRoot::Hkcu,
        _ => return None,
    };
    (!rest.is_empty()).then_some((root, rest))
}

/// `/etc/machine-id`, trimmed. Like Kotlin, only a missing file falls back to a random
/// id; an existing file is used even if empty, and a read error fails.
#[cfg(not(any(target_os = "macos", windows)))]
fn machine_id() -> io::Result<Option<String>> {
    const MACHINE_ID: &str = "/etc/machine-id";
    match std::fs::read_to_string(MACHINE_ID) {
        Ok(id) => Ok(Some(id.trim().to_string())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io::Error::new(
            e.kind(),
            format!("failed to read {MACHINE_ID}: {e}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_registry_roots() {
        assert_eq!(
            split_registry_root(r"HKLM\SOFTWARE\Microsoft\Cryptography"),
            Some((RegRoot::Hklm, r"SOFTWARE\Microsoft\Cryptography"))
        );
        assert_eq!(
            split_registry_root(r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows NT\CurrentVersion"),
            Some((
                RegRoot::Hklm,
                r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"
            ))
        );
        assert_eq!(
            split_registry_root(r"HKCU\Software\CrossPaste"),
            Some((RegRoot::Hkcu, r"Software\CrossPaste"))
        );
        assert_eq!(split_registry_root("UNKNOWN\\Subkey"), None);
        assert_eq!(split_registry_root("HKLM\\"), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_iokit_reads_non_empty_platform_uuid() {
        let uuid = machine_id().expect("IOKit machine_id should not fail");
        let uuid = uuid.expect("macOS IOPlatformUUID should be present");
        assert!(
            uuid.len() >= 32,
            "unexpected IOPlatformUUID format: {uuid:?}"
        );
    }

    #[test]
    fn random_fallback_is_a_lowercase_uuid() {
        // Same shape as Java's UUID.randomUUID().toString().
        let id = uuid::Uuid::new_v4().to_string();
        assert_eq!(id.len(), 36);
        assert_eq!(id, id.to_lowercase());
    }

    #[test]
    fn self_identity_helpers_match_app_instance_id_and_device_id_safely() {
        use crosspaste_core::app_info::AppInfo;
        use crosspaste_core::dto::sync::{EndpointInfo, SyncInfo};
        use crosspaste_core::platform::Platform;

        let make_info = |app_id: &str, dev_id: &str, platform_name: &str| SyncInfo {
            app_info: AppInfo {
                app_instance_id: app_id.into(),
                app_version: "3.0.0".into(),
                app_revision: "Unknown".into(),
                user_name: "user".into(),
                pairing_version: Some(3),
                max_transport_version: None,
                tls_cert_spki_sha256: None,
            },
            endpoint_info: EndpointInfo {
                device_id: dev_id.into(),
                device_name: "MacBook Pro".into(),
                platform: Platform {
                    name: platform_name.into(),
                    arch: "aarch64".into(),
                    bit_mode: 64,
                    version: "27.2.1".into(),
                },
                host_info_list: Vec::new(),
                port: 59395,
            },
        };

        let local_id = "C781ED07-50C6-566C-B346-AA02ABE076F3";
        let local_dev = "C781ED07-50C6-566C-B346-AA02ABE076F3";

        // Exact and case-insensitive appInstanceId matches.
        assert!(is_self_sync_info(
            local_id,
            local_dev,
            &make_info(local_id, "other-dev", Platform::MACOS),
        ));
        assert!(is_self_sync_info(
            local_id,
            local_dev,
            &make_info(&local_id.to_lowercase(), "other-dev", Platform::MACOS),
        ));

        // Different appInstanceId on the same physical machine (same hardware deviceId).
        assert!(is_self_sync_info(
            local_id,
            local_dev,
            &make_info(
                "A105B202-6121-4C0E-9F01-30001057E571",
                local_dev,
                Platform::MACOS
            ),
        ));
        assert!(is_self_sync_info(
            local_id,
            local_dev,
            &make_info(
                "A105B202-6121-4C0E-9F01-30001057E571",
                &local_dev.to_lowercase(),
                Platform::MACOS,
            ),
        ));

        // "Unknown" or empty deviceId must never trigger a false positive.
        assert!(!is_self_sync_info(
            local_id,
            "Unknown",
            &make_info("peer-id", "Unknown", Platform::MACOS),
        ));
        assert!(!is_self_sync_info(
            local_id,
            "",
            &make_info("peer-id", "", Platform::MACOS),
        ));

        // Browser extensions on the same host are allowed to connect.
        assert!(!is_self_sync_info(
            local_id,
            local_dev,
            &make_info("ext-id", local_dev, Platform::CHROME_EXTENSION),
        ));

        // Distinct peer on a different machine is accepted.
        assert!(!is_self_sync_info(
            local_id,
            local_dev,
            &make_info("peer-id", "peer-dev", Platform::LINUX),
        ));
    }
}
