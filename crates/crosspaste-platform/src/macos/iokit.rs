//! macOS IOKit queries backed by `IOKit` and `CoreFoundation` frameworks.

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
    fn IOServiceGetMatchingService(main_port: MachPort, matching: CfDictionaryRef) -> IoService;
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
    fn CFStringGetMaximumSizeForEncoding(length: CfIndex, encoding: CfStringEncoding) -> CfIndex;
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

/// Reads `IOPlatformUUID` from `IOPlatformExpertDevice`, matching Kotlin `MacosApi`.
pub fn read_io_platform_uuid() -> Option<String> {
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
    let buf = unsafe {
        if CFGetTypeID(prop) != CFStringGetTypeID() {
            return None;
        }
        let len = CFStringGetLength(prop);
        let max_size =
            CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8).checked_add(1)?;
        if max_size <= 1 {
            return None;
        }
        let buf_len = usize::try_from(max_size).ok()?;
        let mut buf = vec![0u8; buf_len];
        let ok = CFStringGetCString(
            prop,
            buf.as_mut_ptr().cast::<c_char>(),
            max_size,
            K_CF_STRING_ENCODING_UTF8,
        );
        if ok == 0 {
            return None;
        }
        buf
    };

    let cstr = CStr::from_bytes_until_nul(&buf).ok()?;
    let s = cstr.to_string_lossy().trim().to_string();
    (!s.is_empty()).then_some(s)
}
