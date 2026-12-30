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

/// Removes `extraInfo["nativeFormats"]` from `item`, clearing `extraInfo` if it becomes empty.
pub fn strip_native_formats_in_item(item: &mut PasteItem) {
    if let Some(extra) = item.extra_info_mut() {
        extra.remove(properties::NATIVE_FORMATS);
    }
    item.clear_empty_extra_info();
}

fn non_file_item_content_bytes(item: &PasteItem) -> i64 {
    let declared = item.size().max(0);
    let actual = match item {
        PasteItem::Html(i) => i.html.len(),
        PasteItem::Rtf(i) => i.rtf.len(),
        PasteItem::Text(i) => i.text.len(),
        PasteItem::Url(i) => i.url.len().saturating_add(i.title().map_or(0, |t| t.len())),
        PasteItem::Color(_) => 8,
        PasteItem::Files(_) | PasteItem::Images(_) => 0,
    };
    declared.max(i64::try_from(actual).unwrap_or(i64::MAX))
}

/// Computes the maximum raw `nativeFormats` byte budget allowed for a primary `PasteItem`.
///
/// - `Images` keeps the full [`MAX_NATIVE_FORMATS_TOTAL_BYTES`] cap (not subject to
///   `max_non_file_paste_size`).
/// - `Files` never carries Office/WPS/iWork native formats (`0`).
/// - Non-file primary items (`Text`, `Html`, `Rtf`, `Url`, `Color`) clamp the budget to the
///   remaining space under `max_non_file_bytes` when configured, never exceeding
///   [`MAX_NATIVE_FORMATS_TOTAL_BYTES`].
pub fn native_formats_budget_for_item(item: &PasteItem, max_non_file_bytes: Option<i64>) -> usize {
    match item {
        PasteItem::Images(_) => MAX_NATIVE_FORMATS_TOTAL_BYTES,
        PasteItem::Files(_) => 0,
        PasteItem::Text(_)
        | PasteItem::Html(_)
        | PasteItem::Rtf(_)
        | PasteItem::Url(_)
        | PasteItem::Color(_) => match max_non_file_bytes {
            Some(limit) => {
                let remaining = limit
                    .saturating_sub(non_file_item_content_bytes(item))
                    .max(0);
                MAX_NATIVE_FORMATS_TOTAL_BYTES.min(usize::try_from(remaining).unwrap_or(usize::MAX))
            }
            None => MAX_NATIVE_FORMATS_TOTAL_BYTES,
        },
    }
}

/// Sanitizes `extraInfo["nativeFormats"]` on the primary item (`paste_appear_item`, or
/// `paste_collection.paste_items[0]` when absent) and strips `nativeFormats` from every companion
/// item so a single `PasteData` can never persist more than one bounded native-format payload.
pub fn sanitize_native_formats_in_paste(paste: &mut PasteData, max_total_bytes: usize) {
    let mut items = paste
        .paste_appear_item
        .iter_mut()
        .chain(&mut paste.paste_collection.paste_items);
    if let Some(primary) = items.next() {
        if max_total_bytes == 0 || matches!(primary, PasteItem::Files(_)) {
            strip_native_formats_in_item(primary);
        } else {
            sanitize_native_formats_in_item(primary, max_total_bytes);
        }
    }
    for companion in items {
        strip_native_formats_in_item(companion);
    }
}

/// Sanitizes `extraInfo["nativeFormats"]` on a `PasteData` using the item-aware budget:
/// - Only the primary item (`paste_appear_item`, or `paste_collection.paste_items[0]` when
///   absent) may keep `nativeFormats`; every companion item has `nativeFormats` stripped.
/// - Non-file primary items clamp their budget to
///   `MAX_NATIVE_FORMATS_TOTAL_BYTES.min(remaining_non_file_budget)`.
/// - `Images` primary items retain up to [`MAX_NATIVE_FORMATS_TOTAL_BYTES`].
/// - `Files` primary items have `nativeFormats` stripped.
pub fn sanitize_native_formats_in_paste_with_non_file_limit(
    paste: &mut PasteData,
    max_non_file_bytes: i64,
) {
    let mut items = paste
        .paste_appear_item
        .iter_mut()
        .chain(&mut paste.paste_collection.paste_items);
    if let Some(primary) = items.next() {
        let budget = native_formats_budget_for_item(primary, Some(max_non_file_bytes));
        if budget == 0 {
            strip_native_formats_in_item(primary);
        } else {
            sanitize_native_formats_in_item(primary, budget);
        }
    }
    for companion in items {
        strip_native_formats_in_item(companion);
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

    #[test]
    fn sanitize_strips_companion_native_formats_and_handles_missing_appear_item() {
        let make_extra = |payload: &[u8], keep_name: bool| {
            let mut extra = ExtraInfo::new();
            extra.insert(
                properties::NATIVE_FORMATS.to_owned(),
                json!([{"id": format_ids::OFFICE_GVML, "data": STANDARD.encode(payload)}]),
            );
            if keep_name {
                extra.insert(properties::NAME.to_owned(), json!("note"));
            }
            extra
        };

        // 1. Primary (`paste_appear_item`) keeps nativeFormats; every companion has it stripped.
        let primary = PasteItem::Html(create::html(
            vec![],
            "<p>ok</p>".into(),
            Some(make_extra(b"primary", false)),
        ));
        let companion_only_native = PasteItem::Text(create::text(
            vec![],
            "ok".into(),
            Some(make_extra(b"companion-1", false)),
        ));
        let companion_with_name = PasteItem::Rtf(create::rtf(
            vec![],
            "{\\rtf1 ok}".into(),
            Some(make_extra(b"companion-2", true)),
        ));
        let mut paste = PasteData {
            paste_appear_item: Some(primary),
            paste_collection: PasteCollection {
                paste_items: vec![companion_only_native, companion_with_name],
            },
            ..PasteData::default()
        };
        sanitize_native_formats_in_paste(&mut paste, MAX_NATIVE_FORMATS_TOTAL_BYTES);
        assert_eq!(
            decode_native_formats(paste.paste_appear_item.as_ref().unwrap().extra_info()),
            vec![entry(format_ids::OFFICE_GVML, b"primary")]
        );
        assert!(paste.paste_collection.paste_items[0].extra_info().is_none());
        assert_eq!(
            paste.paste_collection.paste_items[1]
                .user_edit_name()
                .as_deref(),
            Some("note")
        );
        assert!(
            decode_native_formats(paste.paste_collection.paste_items[1].extra_info()).is_empty()
        );

        // 2. When `paste_appear_item` is absent, `paste_collection.paste_items[0]` is primary.
        let mut fallback_paste = PasteData {
            paste_appear_item: None,
            paste_collection: PasteCollection {
                paste_items: vec![
                    PasteItem::Text(create::text(
                        vec![],
                        "first".into(),
                        Some(make_extra(b"first", false)),
                    )),
                    PasteItem::Text(create::text(
                        vec![],
                        "second".into(),
                        Some(make_extra(b"second", false)),
                    )),
                ],
            },
            ..PasteData::default()
        };
        sanitize_native_formats_in_paste(&mut fallback_paste, MAX_NATIVE_FORMATS_TOTAL_BYTES);
        assert_eq!(
            decode_native_formats(fallback_paste.paste_collection.paste_items[0].extra_info()),
            vec![entry(format_ids::OFFICE_GVML, b"first")]
        );
        assert!(
            fallback_paste.paste_collection.paste_items[1]
                .extra_info()
                .is_none()
        );

        // 3. `Files` primary never keeps nativeFormats.
        let mut files_paste = PasteData {
            paste_appear_item: Some(PasteItem::Files(create::files(
                vec![],
                None,
                vec!["a.txt".into()],
                indexmap::IndexMap::new(),
                Some(make_extra(b"should-strip", false)),
            ))),
            ..PasteData::default()
        };
        sanitize_native_formats_in_paste(&mut files_paste, MAX_NATIVE_FORMATS_TOTAL_BYTES);
        assert!(
            files_paste
                .paste_appear_item
                .as_ref()
                .unwrap()
                .extra_info()
                .is_none()
        );
    }

    #[test]
    fn non_file_limit_clamps_non_file_primary_but_preserves_images_cap() {
        let mut extra = ExtraInfo::new();
        extra.insert(
            properties::NATIVE_FORMATS.to_owned(),
            json!([
                {"id": format_ids::OFFICE_GVML, "data": STANDARD.encode(vec![1u8; 40])},
                {"id": format_ids::OFFICE_ART_TEXT, "data": STANDARD.encode(vec![2u8; 40])},
            ]),
        );

        // HTML (40 bytes) under 100-byte non-file cap leaves 60 bytes -> first 40B flavor fits,
        // second 40B flavor is dropped.
        let mut html_paste = PasteData {
            paste_appear_item: Some(PasteItem::Html(create::html(
                vec![],
                "x".repeat(40),
                Some(extra.clone()),
            ))),
            paste_collection: PasteCollection {
                paste_items: vec![PasteItem::Text(create::text(
                    vec![],
                    "companion".into(),
                    Some(extra.clone()),
                ))],
            },
            ..PasteData::default()
        };
        sanitize_native_formats_in_paste_with_non_file_limit(&mut html_paste, 100);
        assert_eq!(
            decode_native_formats(html_paste.paste_appear_item.as_ref().unwrap().extra_info()),
            vec![entry(format_ids::OFFICE_GVML, &[1u8; 40])]
        );
        assert!(
            html_paste.paste_collection.paste_items[0]
                .extra_info()
                .is_none()
        );

        // An underreported declared `size` cannot override the actual payload length check.
        let mut underreported_item = create::html(vec![], "y".repeat(90), Some(extra.clone()));
        underreported_item.size = 1;
        let mut underreported = PasteData {
            paste_appear_item: Some(PasteItem::Html(underreported_item)),
            ..PasteData::default()
        };
        sanitize_native_formats_in_paste_with_non_file_limit(&mut underreported, 100);
        assert!(
            underreported
                .paste_appear_item
                .as_ref()
                .unwrap()
                .extra_info()
                .is_none()
        );

        // URL actual size includes `extraInfo["title"]` (matching `create::url`), even when
        // declared `size` omits the title.
        let mut url_extra = extra.clone();
        url_extra.insert(properties::TITLE.to_owned(), json!("t".repeat(80)));
        let mut url_item = create::url(vec![], "https://a.b", Some(url_extra));
        url_item.size = url_item.url.len() as i64;
        let mut url_paste = PasteData {
            paste_appear_item: Some(PasteItem::Url(url_item)),
            ..PasteData::default()
        };
        sanitize_native_formats_in_paste_with_non_file_limit(&mut url_paste, 100);
        assert!(
            decode_native_formats(url_paste.paste_appear_item.as_ref().unwrap().extra_info())
                .is_empty()
        );
        assert_eq!(
            url_paste
                .paste_appear_item
                .as_ref()
                .unwrap()
                .extra_info()
                .and_then(|m| m.get(properties::TITLE))
                .and_then(Value::as_str),
            Some("t".repeat(80).as_str())
        );

        // `Images` primary is exempt from `max_non_file_paste_size` and retains full 4 MiB cap.
        let mut image_paste = PasteData {
            paste_appear_item: Some(PasteItem::Images(create::files(
                vec![],
                None,
                vec!["slide.png".into()],
                indexmap::IndexMap::new(),
                Some(extra),
            ))),
            ..PasteData::default()
        };
        sanitize_native_formats_in_paste_with_non_file_limit(&mut image_paste, 16);
        assert_eq!(
            decode_native_formats(image_paste.paste_appear_item.as_ref().unwrap().extra_info())
                .len(),
            2
        );
    }
}
