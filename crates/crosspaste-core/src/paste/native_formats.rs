//! Allowlisted structured native clipboard formats (Office OpenXML, WPS Office, Apple iWork)
//! stored inside a primary `PasteItem`'s `extraInfo["nativeFormats"]` so cross-device clipboard
//! sync preserves editable shapes, slides, documents, and spreadsheet formulas while remaining
//! 100% wire-compatible with older Kotlin Desktop and Mobile clients.

use std::collections::HashSet;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};

use super::{ExtraInfo, PasteData, PasteItem, properties};

/// Maximum number of native clipboard flavors preserved on a single paste.
pub const MAX_NATIVE_FORMATS_COUNT: usize = 32;

/// Maximum combined raw (decoded) byte size of all native clipboard flavors preserved on a
/// single paste (4 MiB). Larger payloads gracefully fall back to the standard preview/content
/// representations without bloating SQLite or sync traffic.
pub const MAX_NATIVE_FORMATS_TOTAL_BYTES: usize = 4 * 1024 * 1024;

/// Canonical cross-platform Office/WPS format identifiers.
pub mod format_ids {
    pub const OFFICE_GVML: &str = "office:gvml";
    pub const OFFICE_PPT_SLIDES: &str = "office:ppt-slides";
    pub const OFFICE_ART_TEXT: &str = "office:art-text";
    pub const OFFICE_XML_SPREADSHEET: &str = "office:xml-spreadsheet";
    pub const OFFICE_BIFF12: &str = "office:biff12";
    pub const OFFICE_BIFF8: &str = "office:biff8";
    pub const WPS_DRAWING_SHAPE: &str = "wps:drawing-shape";
    pub const WPS_WRITER_9: &str = "wps:writer-9";
    pub const WPS_SPREADSHEETS_6: &str = "wps:spreadsheets-6";

    pub const ALL_CANONICAL: [&str; 9] = [
        OFFICE_GVML,
        OFFICE_PPT_SLIDES,
        OFFICE_ART_TEXT,
        OFFICE_XML_SPREADSHEET,
        OFFICE_BIFF12,
        OFFICE_BIFF8,
        WPS_DRAWING_SHAPE,
        WPS_WRITER_9,
        WPS_SPREADSHEETS_6,
    ];

    /// Prefix for macOS-only Apple iWork (Keynote / Pages / Numbers) self-contained flavors.
    pub const MACOS_IWORK_PREFIX: &str = "macos:com.apple.iWork.";
    pub const MACOS_IWORK_NATIVE_DATA: &str = "macos:com.apple.iWork.TSPNativeData";
}

/// One validated native clipboard flavor carrying its canonical/allowlisted ID and raw bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeFormatEntry {
    pub id: String,
    pub data: Vec<u8>,
}

const MAX_IWORK_SUFFIX_BYTES: usize = 128;

/// Returns `true` when `id` belongs to the Apple iWork bundle namespace.
pub fn is_iwork_format_id(id: &str) -> bool {
    id.starts_with(format_ids::MACOS_IWORK_PREFIX)
}

/// Returns `true` only when `id` is an explicitly allowlisted native clipboard format ID.
///
/// Rejects arbitrary OS UTIs, concealed/password-manager markers, file URLs, process-local OLE
/// handles, and control/whitespace characters so remote peers cannot inject spoofed clipboard
/// types.
pub fn is_allowed_native_format_id(id: &str) -> bool {
    if format_ids::ALL_CANONICAL.contains(&id) {
        return true;
    }
    if let Some(suffix) = id.strip_prefix(format_ids::MACOS_IWORK_PREFIX) {
        return !suffix.is_empty()
            && suffix.len() <= MAX_IWORK_SUFFIX_BYTES
            && !suffix.starts_with('.')
            && !suffix.ends_with('.')
            && !suffix.contains("..")
            && suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    }
    false
}

/// Filters and enforces count, byte-budget, deduplication, and atomic iWork-bundle invariants.
pub fn normalize_native_formats(
    entries: &[NativeFormatEntry],
    max_total_bytes: usize,
) -> Vec<NativeFormatEntry> {
    let budget = max_total_bytes.min(MAX_NATIVE_FORMATS_TOTAL_BYTES);
    let mut kept = Vec::new();
    let mut seen = HashSet::new();
    let mut total_bytes: usize = 0;
    let mut iwork_poisoned = false;

    for entry in entries {
        if !is_allowed_native_format_id(&entry.id) {
            continue;
        }
        let is_iwork = is_iwork_format_id(&entry.id);
        if is_iwork && iwork_poisoned {
            continue;
        }
        if !is_iwork && entry.data.is_empty() {
            continue;
        }
        if !seen.insert(entry.id.as_str()) {
            continue;
        }
        let next_total = total_bytes.saturating_add(entry.data.len());
        if kept.len() >= MAX_NATIVE_FORMATS_COUNT || next_total > budget {
            if is_iwork {
                iwork_poisoned = true;
            }
            continue;
        }
        total_bytes = next_total;
        kept.push(entry.clone());
    }

    if iwork_poisoned || !has_valid_iwork_core(&kept) {
        kept.retain(|e| !is_iwork_format_id(&e.id));
    }
    kept
}

fn has_valid_iwork_core(entries: &[NativeFormatEntry]) -> bool {
    let has_any_iwork = entries.iter().any(|e| is_iwork_format_id(&e.id));
    if !has_any_iwork {
        return true;
    }
    entries
        .iter()
        .any(|e| e.id == format_ids::MACOS_IWORK_NATIVE_DATA && !e.data.is_empty())
}

/// Encodes validated native clipboard formats into the JSON value stored at
/// `extraInfo["nativeFormats"]`, or returns `None` when nothing valid remains.
pub fn encode_native_formats(
    entries: &[NativeFormatEntry],
    max_total_bytes: usize,
) -> Option<Value> {
    let normalized = normalize_native_formats(entries, max_total_bytes);
    if normalized.is_empty() {
        return None;
    }
    let arr: Vec<Value> = normalized
        .into_iter()
        .map(|entry| {
            json!({
                "id": entry.id,
                "data": STANDARD.encode(&entry.data),
            })
        })
        .collect();
    Some(Value::Array(arr))
}

fn max_base64_len(max_decoded_bytes: usize) -> usize {
    max_decoded_bytes.div_ceil(3).saturating_mul(4)
}

/// Decodes and strictly validates `extraInfo["nativeFormats"]` within the configured byte budget.
pub fn decode_native_formats_with_limit(
    extra_info: Option<&ExtraInfo>,
    max_total_bytes: usize,
) -> Vec<NativeFormatEntry> {
    let Some(Value::Array(items)) = extra_info.and_then(|m| m.get(properties::NATIVE_FORMATS))
    else {
        return Vec::new();
    };
    let budget = max_total_bytes.min(MAX_NATIVE_FORMATS_TOTAL_BYTES);
    let mut kept = Vec::new();
    let mut seen = HashSet::new();
    let mut total_bytes: usize = 0;
    let mut iwork_poisoned = false;

    for raw in items {
        let Some(obj) = raw.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(data_b64) = obj.get("data").and_then(Value::as_str) else {
            if is_iwork_format_id(id) {
                iwork_poisoned = true;
            }
            continue;
        };
        if !is_allowed_native_format_id(id) {
            continue;
        }
        let is_iwork = is_iwork_format_id(id);
        if is_iwork && iwork_poisoned {
            continue;
        }
        if !seen.insert(id) {
            continue;
        }
        let remaining = budget.saturating_sub(total_bytes);
        if kept.len() >= MAX_NATIVE_FORMATS_COUNT || data_b64.len() > max_base64_len(remaining) {
            if is_iwork {
                iwork_poisoned = true;
            }
            continue;
        }
        let Ok(data) = STANDARD.decode(data_b64) else {
            if is_iwork {
                iwork_poisoned = true;
            }
            continue;
        };
        if !is_iwork && data.is_empty() {
            continue;
        }
        let next_total = total_bytes.saturating_add(data.len());
        if next_total > budget {
            if is_iwork {
                iwork_poisoned = true;
            }
            continue;
        }
        total_bytes = next_total;
        kept.push(NativeFormatEntry {
            id: id.to_owned(),
            data,
        });
    }

    if iwork_poisoned || !has_valid_iwork_core(&kept) {
        kept.retain(|e| !is_iwork_format_id(&e.id));
    }
    kept
}

/// Decodes `extraInfo["nativeFormats"]` using [`MAX_NATIVE_FORMATS_TOTAL_BYTES`].
pub fn decode_native_formats(extra_info: Option<&ExtraInfo>) -> Vec<NativeFormatEntry> {
    decode_native_formats_with_limit(extra_info, MAX_NATIVE_FORMATS_TOTAL_BYTES)
}

/// Returns `true` when `extra_info` carries at least one valid, allowlisted native format.
pub fn has_valid_native_formats(extra_info: Option<&ExtraInfo>) -> bool {
    !decode_native_formats(extra_info).is_empty()
}

/// Returns a cloned `ExtraInfo` with `nativeFormats` removed (`None` if empty).
pub fn strip_native_formats(extra_info: Option<&ExtraInfo>) -> Option<ExtraInfo> {
    let mut map: Map<String, Value> = extra_info?.clone();
    map.remove(properties::NATIVE_FORMATS);
    (!map.is_empty()).then_some(map)
}

/// Sanitizes `extraInfo["nativeFormats"]` across every item of an incoming `PasteData` so
/// oversized, malformed, or non-allowlisted payloads from remote peers are never persisted.
pub fn sanitize_native_formats_in_paste(paste: &mut PasteData, max_total_bytes: usize) {
    for item in paste
        .paste_appear_item
        .iter_mut()
        .chain(&mut paste.paste_collection.paste_items)
    {
        sanitize_native_formats_in_item(item, max_total_bytes);
    }
}

pub fn sanitize_native_formats_in_item(item: &mut PasteItem, max_total_bytes: usize) {
    let has_key = item
        .extra_info()
        .is_some_and(|m| m.contains_key(properties::NATIVE_FORMATS));
    if !has_key {
        return;
    }
    let decoded = decode_native_formats_with_limit(item.extra_info(), max_total_bytes);
    let reencoded = encode_native_formats(&decoded, max_total_bytes);
    if let Some(extra) = item.extra_info_mut() {
        match reencoded {
            Some(val) => {
                extra.insert(properties::NATIVE_FORMATS.to_owned(), val);
            }
            None => {
                extra.remove(properties::NATIVE_FORMATS);
            }
        }
    }
    item.clear_empty_extra_info();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paste::{PasteCollection, create};

    fn entry(id: &str, data: &[u8]) -> NativeFormatEntry {
        NativeFormatEntry {
            id: id.to_owned(),
            data: data.to_vec(),
        }
    }

    #[test]
    fn allowlist_accepts_canonical_office_wps_and_valid_iwork_only() {
        for id in format_ids::ALL_CANONICAL {
            assert!(is_allowed_native_format_id(id), "{id}");
        }
        assert!(is_allowed_native_format_id(
            "macos:com.apple.iWork.TSPNativeData"
        ));
        assert!(is_allowed_native_format_id(
            "macos:com.apple.iWork.TSPData.9"
        ));
        assert!(is_allowed_native_format_id(
            "macos:com.apple.iWork.pasteboardState.countOfObject-2"
        ));

        // Reject arbitrary UTIs, concealed markers, OLE handles, traversal, control chars.
        for bad in [
            "",
            "public.file-url",
            "com.crosspaste",
            "org.nspasteboard.ConcealedType",
            "macos:com.microsoft.ole.source.123",
            "macos:com.apple.iWork.",
            "macos:com.apple.iWork..evil",
            "macos:com.apple.iWork.bad space",
            "macos:com.apple.iWork.bad\0nul",
            "office:unknown",
        ] {
            assert!(!is_allowed_native_format_id(bad), "should reject {bad:?}");
        }
    }

    #[test]
    fn encode_decode_roundtrips_canonical_and_iwork_including_zero_byte_markers() {
        let entries = vec![
            entry(format_ids::OFFICE_GVML, b"PK\x03\x04gvml"),
            entry(format_ids::MACOS_IWORK_NATIVE_DATA, b"proto-bytes"),
            entry("macos:com.apple.iWork.pasteboardState.hasNativeTypes", b""),
        ];
        let val = encode_native_formats(&entries, MAX_NATIVE_FORMATS_TOTAL_BYTES).unwrap();
        let mut extra = ExtraInfo::new();
        extra.insert(properties::NATIVE_FORMATS.to_owned(), val);
        assert_eq!(decode_native_formats(Some(&extra)), entries);
    }

    #[test]
    fn partial_or_oversized_iwork_bundle_is_dropped_atomically() {
        // Missing TSPNativeData -> dropped completely.
        let markers_only = vec![entry(
            "macos:com.apple.iWork.pasteboardState.hasNativeTypes",
            b"",
        )];
        assert!(encode_native_formats(&markers_only, MAX_NATIVE_FORMATS_TOTAL_BYTES).is_none());

        // Second iWork entry overflows budget -> entire iWork bundle dropped, non-iWork kept.
        let mixed = vec![
            entry(format_ids::OFFICE_GVML, b"gvml"),
            entry(format_ids::MACOS_IWORK_NATIVE_DATA, b"123456"),
            entry("macos:com.apple.iWork.TSPData.8", &[0u8; 64]),
        ];
        let val = encode_native_formats(&mixed, 20).unwrap();
        let mut extra = ExtraInfo::new();
        extra.insert(properties::NATIVE_FORMATS.to_owned(), val);
        assert_eq!(
            decode_native_formats(Some(&extra)),
            vec![entry(format_ids::OFFICE_GVML, b"gvml")]
        );
    }

    #[test]
    fn sanitize_strips_disallowed_and_oversized_remote_native_formats() {
        let mut extra = ExtraInfo::new();
        extra.insert(
            properties::NATIVE_FORMATS.to_owned(),
            json!([
                {"id": "public.file-url", "data": STANDARD.encode(b"file:///etc/passwd")},
                {"id": format_ids::OFFICE_PPT_SLIDES, "data": STANDARD.encode(b"PK\x03\x04ok")},
                {"id": format_ids::WPS_WRITER_9, "data": STANDARD.encode(vec![7u8; 128])},
            ]),
        );
        let item = PasteItem::Text(create::text(vec![], "hi".into(), Some(extra)));
        let mut paste = PasteData {
            paste_appear_item: Some(item),
            paste_collection: PasteCollection::default(),
            ..PasteData::default()
        };
        sanitize_native_formats_in_paste(&mut paste, 32);
        let decoded = decode_native_formats(paste.paste_appear_item.as_ref().unwrap().extra_info());
        assert_eq!(
            decoded,
            vec![entry(format_ids::OFFICE_PPT_SLIDES, b"PK\x03\x04ok")]
        );
    }
}
