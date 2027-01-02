//! Carbon Pasteboard Manager (`ApplicationServices/HIServices`) bridge for macOS.
//!
//! AppKit's `NSPasteboardItem.data(forType:)` and `NSPasteboard.data(forType:)` reject non-UTI
//! pasteboard flavor strings containing spaces or `::` (such as Qt/WPS Office's
//! `com.trolltech.anymime.Art::GVML ClipFormat` and
//! `com.trolltech.anymime.PowerPoint 14.0 Slides Package`). Carbon's `PasteboardRef` reads and
//! writes those exact flavors losslessly, exposes `kPasteboardFlavorSystemTranslated` so OS-
//! synthesized image formats are never forced to render, and operates on the same underlying
//! pasteboard server as `NSPasteboard` (including private named pasteboards).

use std::ffi::{c_ulong, c_void};
use std::ptr;
use std::sync::{Mutex, MutexGuard};

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFIndex, CFRelease, CFTypeRef, OSStatus, TCFType};
use core_foundation::data::{CFData, CFDataRef};
use core_foundation::string::{CFString, CFStringRef};
use tracing::warn;

use crate::native_formats::{
    MAX_NATIVE_FORMATS_TOTAL_BYTES, NativeFlavorCollector, canonical_from_macos_flavor,
    is_iwork_canonical, is_macos_wps_rtf_flavor,
};
use crate::pasteboard::NativeClipboardFlavor;

type PasteboardRef = *mut c_void;
type PasteboardItemID = *mut c_void;
type PasteboardFlavorFlags = u32;

const NO_ERR: OSStatus = 0;
const K_PASTEBOARD_FLAVOR_NO_FLAGS: PasteboardFlavorFlags = 0;
const K_PASTEBOARD_FLAVOR_SYSTEM_TRANSLATED: PasteboardFlavorFlags = 1 << 8;
const K_PASTEBOARD_CLIPBOARD_NAME: &str = "com.apple.pasteboard.clipboard";

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn PasteboardCreate(in_name: CFStringRef, out_pasteboard: *mut PasteboardRef) -> OSStatus;
    fn PasteboardSynchronize(in_pasteboard: PasteboardRef) -> u32;
    fn PasteboardClear(in_pasteboard: PasteboardRef) -> OSStatus;
    fn PasteboardGetItemCount(
        in_pasteboard: PasteboardRef,
        out_item_count: *mut c_ulong,
    ) -> OSStatus;
    fn PasteboardGetItemIdentifier(
        in_pasteboard: PasteboardRef,
        in_index: CFIndex,
        out_item: *mut PasteboardItemID,
    ) -> OSStatus;
    fn PasteboardCopyItemFlavors(
        in_pasteboard: PasteboardRef,
        in_item: PasteboardItemID,
        out_flavor_types: *mut CFArrayRef,
    ) -> OSStatus;
    fn PasteboardGetItemFlavorFlags(
        in_pasteboard: PasteboardRef,
        in_item: PasteboardItemID,
        in_flavor_type: CFStringRef,
        out_flags: *mut PasteboardFlavorFlags,
    ) -> OSStatus;
    fn PasteboardCopyItemFlavorData(
        in_pasteboard: PasteboardRef,
        in_item: PasteboardItemID,
        in_flavor_type: CFStringRef,
        out_data: *mut CFDataRef,
    ) -> OSStatus;
    fn PasteboardPutItemFlavor(
        in_pasteboard: PasteboardRef,
        in_item: PasteboardItemID,
        in_flavor_type: CFStringRef,
        in_data: CFDataRef,
        in_flags: PasteboardFlavorFlags,
    ) -> OSStatus;
}

/// Process-wide mutex serializing all Carbon HIServices `Pasteboard*` API calls.
///
/// Apple's `HIServices/Pasteboard.h` marks every `Pasteboard*` entry point as not thread-safe.
/// Holding this guard for the entire `PasteboardCreate`..`CFRelease` lifetime ensures concurrent
/// `spawn_blocking` clipboard reads and writes never race inside HIServices.
static CARBON_PASTEBOARD_LOCK: Mutex<()> = Mutex::new(());

struct CarbonPasteboard {
    raw: PasteboardRef,
    _guard: MutexGuard<'static, ()>,
}

impl CarbonPasteboard {
    fn open(name: Option<&str>) -> Option<Self> {
        let guard = CARBON_PASTEBOARD_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let cf_name = match name {
            Some(custom) => CFString::new(custom),
            None => CFString::from_static_string(K_PASTEBOARD_CLIPBOARD_NAME),
        };
        let mut pb: PasteboardRef = ptr::null_mut();
        // SAFETY: `cf_name` is a valid `CFStringRef`, `pb` is a valid out-pointer, and
        // `CARBON_PASTEBOARD_LOCK` is held for the call.
        let status = unsafe { PasteboardCreate(cf_name.as_concrete_TypeRef(), &mut pb) };
        if status == NO_ERR && !pb.is_null() {
            Some(Self {
                raw: pb,
                _guard: guard,
            })
        } else {
            None
        }
    }
}

impl Drop for CarbonPasteboard {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: `self.raw` was created by `PasteboardCreate`, is uniquely owned here, and
            // `_guard` remains held until after `Drop::drop` finishes so `CFRelease` runs under
            // `CARBON_PASTEBOARD_LOCK`.
            unsafe { CFRelease(self.raw as CFTypeRef) };
        }
    }
}

pub(crate) struct CarbonReadResult {
    pub native_flavors: Vec<NativeClipboardFlavor>,
    pub rtf_fallback: Option<String>,
}

/// Reads allowlisted Office / WPS / iWork native flavors (and optionally WPS Qt RTF fallback)
/// from item 1 of the target macOS pasteboard, skipping OS-synthesized translations and payloads
/// exceeding `max_read_bytes`.
pub(crate) fn read_native_flavors(
    pasteboard_name: Option<&str>,
    read_native: bool,
    read_rtf_fallback: bool,
    max_read_bytes: usize,
) -> CarbonReadResult {
    let mut result = CarbonReadResult {
        native_flavors: Vec::new(),
        rtf_fallback: None,
    };
    if !read_native && !read_rtf_fallback {
        return result;
    }
    let Some(pb) = CarbonPasteboard::open(pasteboard_name) else {
        return result;
    };
    // SAFETY: `pb.raw` is a valid `PasteboardRef` guarded by `CARBON_PASTEBOARD_LOCK`.
    unsafe {
        PasteboardSynchronize(pb.raw);
    }
    let mut item_count: c_ulong = 0;
    // SAFETY: `pb.raw` is valid and `item_count` is a valid out-pointer.
    if unsafe { PasteboardGetItemCount(pb.raw, &mut item_count) } != NO_ERR || item_count == 0 {
        return result;
    }
    let mut item_id: PasteboardItemID = ptr::null_mut();
    // Carbon pasteboard indices are 1-based.
    if unsafe { PasteboardGetItemIdentifier(pb.raw, 1, &mut item_id) } != NO_ERR {
        return result;
    }
    let mut flavors_ref: CFArrayRef = ptr::null();
    if unsafe { PasteboardCopyItemFlavors(pb.raw, item_id, &mut flavors_ref) } != NO_ERR
        || flavors_ref.is_null()
    {
        return result;
    }
    // SAFETY: `PasteboardCopyItemFlavors` transfers ownership ("Copy" rule) of an array of
    // `CFStringRef` flavor identifiers.
    let flavors: CFArray<CFString> = unsafe { CFArray::wrap_under_create_rule(flavors_ref) };

    let mut collector = NativeFlavorCollector::default();
    for flavor_cf in flavors.iter() {
        let flavor_name = flavor_cf.to_string();
        let canonical = if read_native {
            canonical_from_macos_flavor(&flavor_name)
        } else {
            None
        };
        let is_rtf = read_rtf_fallback
            && result.rtf_fallback.is_none()
            && is_macos_wps_rtf_flavor(&flavor_name);
        let wants_canonical = canonical.as_deref().is_some_and(|cid| {
            collector.can_accept_more(cid) && (is_iwork_canonical(cid) || max_read_bytes > 0)
        });
        if !wants_canonical && !is_rtf {
            continue;
        }

        let mut flags: PasteboardFlavorFlags = 0;
        // SAFETY: `pb.raw`, `item_id`, and `flavor_cf` are valid.
        if unsafe {
            PasteboardGetItemFlavorFlags(
                pb.raw,
                item_id,
                flavor_cf.as_concrete_TypeRef(),
                &mut flags,
            )
        } != NO_ERR
        {
            if wants_canonical && let Some(ref cid) = canonical {
                collector.mark_overflow(cid);
            }
            continue;
        }
        if (flags & K_PASTEBOARD_FLAVOR_SYSTEM_TRANSLATED) != 0 {
            continue;
        }

        let mut accept_canonical = wants_canonical;
        if accept_canonical
            && let Some(ref cid) = canonical
            && is_iwork_canonical(cid)
            && collector.is_at_count_limit()
        {
            collector.mark_overflow(cid);
            accept_canonical = false;
            if !is_rtf {
                continue;
            }
        }

        let mut data_ref: CFDataRef = ptr::null();
        // SAFETY: `pb.raw`, `item_id`, and `flavor_cf` are valid; `data_ref` receives an owned CFData.
        let status = unsafe {
            PasteboardCopyItemFlavorData(
                pb.raw,
                item_id,
                flavor_cf.as_concrete_TypeRef(),
                &mut data_ref,
            )
        };
        if status != NO_ERR || data_ref.is_null() {
            if accept_canonical && let Some(ref cid) = canonical {
                collector.mark_overflow(cid);
            }
            continue;
        }
        // SAFETY: `PasteboardCopyItemFlavorData` transfers ownership ("Copy" rule).
        let data = unsafe { CFData::wrap_under_create_rule(data_ref) };
        let bytes = data.bytes();

        if is_rtf {
            if bytes.len() > max_read_bytes {
                warn!(
                    len = bytes.len(),
                    max_bytes = max_read_bytes,
                    "macOS Carbon RTF fallback payload exceeded read limit; skipping"
                );
            } else {
                let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
                let decoded = String::from_utf8_lossy(&bytes[..end]).into_owned();
                if !decoded.is_empty() {
                    result.rtf_fallback = Some(decoded);
                }
            }
        }
        if accept_canonical && let Some(cid) = canonical {
            let limit = MAX_NATIVE_FORMATS_TOTAL_BYTES
                .min(collector.remaining_bytes())
                .min(max_read_bytes);
            if bytes.len() > limit {
                collector.mark_overflow(&cid);
                continue;
            }
            collector.push(cid, bytes.to_vec());
        }
    }

    result.native_flavors = collector.finish();
    result
}

/// Replaces the target macOS pasteboard with a single item carrying `flavors` atomically via
/// Carbon `PasteboardPutItemFlavor`. Supports both standard UTIs and non-UTI Qt/WPS flavor names.
pub(crate) fn write_single_item(pasteboard_name: Option<&str>, flavors: &[(&str, &[u8])]) -> bool {
    if flavors.is_empty() {
        return false;
    }
    let Some(pb) = CarbonPasteboard::open(pasteboard_name) else {
        return false;
    };
    // SAFETY: `pb.raw` is a valid `PasteboardRef` guarded by `CARBON_PASTEBOARD_LOCK`.
    if unsafe { PasteboardClear(pb.raw) } != NO_ERR {
        return false;
    }
    unsafe {
        PasteboardSynchronize(pb.raw);
    }
    let item_id: PasteboardItemID = 1usize as PasteboardItemID;
    let mut wrote_any = false;
    for &(flavor_name, bytes) in flavors {
        let cf_flavor = CFString::new(flavor_name);
        let cf_data = CFData::from_buffer(bytes);
        // SAFETY: `pb.raw`, `cf_flavor`, and `cf_data` are valid for the duration of the call.
        let status = unsafe {
            PasteboardPutItemFlavor(
                pb.raw,
                item_id,
                cf_flavor.as_concrete_TypeRef(),
                cf_data.as_concrete_TypeRef(),
                K_PASTEBOARD_FLAVOR_NO_FLAGS,
            )
        };
        if status == NO_ERR {
            wrote_any = true;
        }
    }
    wrote_any
}
