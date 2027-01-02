//! Allowlisted Office / WPS / Apple iWork native clipboard format mappings across macOS, Windows,
//! and Linux.
//!
//! Canonical IDs (`office:*`, `wps:*`, `macos:com.apple.iWork.*`) match
//! `crosspaste_core::paste::native_formats` so formats captured on one OS can be written back as
//! editable native Office/WPS objects on the same OS or across macOS, Windows, and Linux.

use std::collections::HashSet;

use crate::pasteboard::NativeClipboardFlavor;

/// Maximum number of native clipboard flavors captured/written on a single paste.
pub const MAX_NATIVE_FORMATS_COUNT: usize = 32;

/// Maximum combined raw byte size of all native clipboard flavors on a single paste (4 MiB).
pub const MAX_NATIVE_FORMATS_TOTAL_BYTES: usize = 4 * 1024 * 1024;

pub const OFFICE_GVML: &str = "office:gvml";
pub const OFFICE_PPT_SLIDES: &str = "office:ppt-slides";
pub const OFFICE_ART_TEXT: &str = "office:art-text";
pub const OFFICE_XML_SPREADSHEET: &str = "office:xml-spreadsheet";
pub const OFFICE_BIFF12: &str = "office:biff12";
pub const OFFICE_BIFF8: &str = "office:biff8";
pub const WPS_DRAWING_SHAPE: &str = "wps:drawing-shape";
pub const WPS_WRITER_9: &str = "wps:writer-9";
pub const WPS_SPREADSHEETS_6: &str = "wps:spreadsheets-6";

pub const MACOS_IWORK_UTI_PREFIX: &str = "com.apple.iWork.";
pub const MACOS_IWORK_CANONICAL_PREFIX: &str = "macos:com.apple.iWork.";
pub const MACOS_IWORK_NATIVE_DATA_CANONICAL: &str = "macos:com.apple.iWork.TSPNativeData";

/// `(canonical_id, win32_or_linux_format_name)` mapping for cross-OS Office/WPS clipboard formats.
pub const CROSS_OS_FORMAT_NAMES: &[(&str, &str)] = &[
    (OFFICE_GVML, "Art::GVML ClipFormat"),
    (OFFICE_PPT_SLIDES, "PowerPoint 14.0 Slides Package"),
    (OFFICE_ART_TEXT, "Art::Text ClipFormat"),
    (OFFICE_XML_SPREADSHEET, "XML Spreadsheet"),
    (OFFICE_BIFF12, "Biff12"),
    (OFFICE_BIFF8, "Biff8"),
    (WPS_DRAWING_SHAPE, "WPS Drawing Shape Format"),
    (WPS_WRITER_9, "Kingsoft WPS 9.0 Format"),
    (WPS_SPREADSHEETS_6, "WPS Spreadsheets 6.0 Format"),
];

const MAX_IWORK_SUFFIX_BYTES: usize = 128;

fn is_valid_iwork_suffix(suffix: &str) -> bool {
    !suffix.is_empty()
        && suffix.len() <= MAX_IWORK_SUFFIX_BYTES
        && !suffix.starts_with('.')
        && !suffix.ends_with('.')
        && !suffix.contains("..")
        && suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

pub fn is_iwork_canonical(id: &str) -> bool {
    id.starts_with(MACOS_IWORK_CANONICAL_PREFIX)
}

/// Returns `true` for macOS WPS Office Qt RTF flavor names emitted instead of `public.rtf`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn is_macos_wps_rtf_flavor(flavor: &str) -> bool {
    matches!(
        flavor,
        "com.trolltech.anymime.Rich Text Format" | "com.trolltech.anymime.text--rtf"
    )
}

/// Maps a macOS pasteboard flavor/UTI name to its canonical cross-platform ID, or `None` if not
/// in the allowlist.
pub fn canonical_from_macos_flavor(flavor: &str) -> Option<String> {
    match flavor {
        "com.trolltech.anymime.Art::GVML ClipFormat" | "com.microsoft.Art--GVML-ClipFormat" => {
            Some(OFFICE_GVML.to_owned())
        }
        "com.trolltech.anymime.PowerPoint 14.0 Slides Package"
        | "com.microsoft.PowerPoint-14.0-Slides-Package" => Some(OFFICE_PPT_SLIDES.to_owned()),
        "com.trolltech.anymime.Art::Text ClipFormat" | "com.microsoft.Art--Text-ClipFormat" => {
            Some(OFFICE_ART_TEXT.to_owned())
        }
        "com.trolltech.anymime.XML Spreadsheet"
        | "com.microsoft.XML-Spreadsheet"
        | "XML Spreadsheet" => Some(OFFICE_XML_SPREADSHEET.to_owned()),
        "com.microsoft.Biff12" | "com.trolltech.anymime.Biff12" => Some(OFFICE_BIFF12.to_owned()),
        "com.microsoft.Biff8" | "com.trolltech.anymime.Biff8" => Some(OFFICE_BIFF8.to_owned()),
        "com.trolltech.anymime.WPS Drawing Shape Format" => Some(WPS_DRAWING_SHAPE.to_owned()),
        "com.trolltech.anymime.Kingsoft WPS 9.0 Format" => Some(WPS_WRITER_9.to_owned()),
        "com.trolltech.anymime.WPS Spreadsheets 6.0 Format" => Some(WPS_SPREADSHEETS_6.to_owned()),
        _ => {
            let suffix = flavor.strip_prefix(MACOS_IWORK_UTI_PREFIX)?;
            is_valid_iwork_suffix(suffix).then(|| format!("macos:{flavor}"))
        }
    }
}

/// Expands a canonical native format ID into the macOS pasteboard flavor name(s) that should be
/// written so both WPS Office (Qt `com.trolltech.anymime.*`) and Microsoft Office (`com.microsoft.*`)
/// or Apple iWork (`com.apple.iWork.*`) can paste editable content.
pub fn macos_flavors_for_canonical(canonical_id: &str) -> Vec<&str> {
    match canonical_id {
        OFFICE_GVML => vec![
            "com.trolltech.anymime.Art::GVML ClipFormat",
            "com.microsoft.Art--GVML-ClipFormat",
        ],
        OFFICE_PPT_SLIDES => vec![
            "com.trolltech.anymime.PowerPoint 14.0 Slides Package",
            "com.microsoft.PowerPoint-14.0-Slides-Package",
        ],
        OFFICE_ART_TEXT => vec![
            "com.trolltech.anymime.Art::Text ClipFormat",
            "com.microsoft.Art--Text-ClipFormat",
        ],
        OFFICE_XML_SPREADSHEET => vec![
            "com.trolltech.anymime.XML Spreadsheet",
            "com.microsoft.XML-Spreadsheet",
        ],
        OFFICE_BIFF12 => vec!["com.microsoft.Biff12"],
        OFFICE_BIFF8 => vec!["com.microsoft.Biff8"],
        WPS_DRAWING_SHAPE => vec!["com.trolltech.anymime.WPS Drawing Shape Format"],
        WPS_WRITER_9 => vec!["com.trolltech.anymime.Kingsoft WPS 9.0 Format"],
        WPS_SPREADSHEETS_6 => vec!["com.trolltech.anymime.WPS Spreadsheets 6.0 Format"],
        _ => {
            if let Some(uti) = canonical_id.strip_prefix("macos:")
                && let Some(suffix) = uti.strip_prefix(MACOS_IWORK_UTI_PREFIX)
                && is_valid_iwork_suffix(suffix)
            {
                vec![uti]
            } else {
                Vec::new()
            }
        }
    }
}

/// Maps a canonical ID to its Windows/Linux format/MIME name, or `None` for macOS-only or unknown
/// IDs.
pub fn cross_os_format_name(canonical_id: &str) -> Option<&'static str> {
    CROSS_OS_FORMAT_NAMES
        .iter()
        .find_map(|&(id, name)| (id == canonical_id).then_some(name))
}

/// Returns `true` when the current target OS can emit at least one native clipboard flavor for
/// `canonical_id`.
pub fn has_current_os_mapping(canonical_id: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        !macos_flavors_for_canonical(canonical_id).is_empty()
    }
    #[cfg(not(target_os = "macos"))]
    {
        cross_os_format_name(canonical_id).is_some()
    }
}

/// Bounded collector that enforces flavor count, byte budget, deduplication, and atomic Apple
/// iWork bundle integrity while reading platform clipboard flavors.
#[derive(Default)]
pub(crate) struct NativeFlavorCollector {
    flavors: Vec<NativeClipboardFlavor>,
    seen: HashSet<String>,
    total_bytes: usize,
    iwork_poisoned: bool,
}

impl NativeFlavorCollector {
    pub fn remaining_bytes(&self) -> usize {
        MAX_NATIVE_FORMATS_TOTAL_BYTES.saturating_sub(self.total_bytes)
    }

    pub fn has_seen(&self, canonical_id: &str) -> bool {
        self.seen.contains(canonical_id)
    }

    pub fn can_accept_more(&self, canonical_id: &str) -> bool {
        if self.has_seen(canonical_id) {
            return false;
        }
        if is_iwork_canonical(canonical_id) {
            return !self.iwork_poisoned;
        }
        self.remaining_bytes() > 0 && self.flavors.len() < MAX_NATIVE_FORMATS_COUNT
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn is_at_count_limit(&self) -> bool {
        self.flavors.len() >= MAX_NATIVE_FORMATS_COUNT
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn mark_overflow(&mut self, canonical_id: &str) {
        if is_iwork_canonical(canonical_id) {
            self.iwork_poisoned = true;
        }
    }

    pub fn push(&mut self, canonical_id: String, data: Vec<u8>) {
        let is_iwork = is_iwork_canonical(&canonical_id);
        if is_iwork && self.iwork_poisoned {
            return;
        }
        if !is_iwork && data.is_empty() {
            return;
        }
        if !self.seen.insert(canonical_id.clone()) {
            return;
        }
        let next_total = self.total_bytes.saturating_add(data.len());
        if self.flavors.len() >= MAX_NATIVE_FORMATS_COUNT
            || next_total > MAX_NATIVE_FORMATS_TOTAL_BYTES
        {
            if is_iwork {
                self.iwork_poisoned = true;
            }
            return;
        }
        self.total_bytes = next_total;
        self.flavors.push(NativeClipboardFlavor {
            format_id: canonical_id,
            data,
        });
    }

    pub fn finish(mut self) -> Vec<NativeClipboardFlavor> {
        let has_iwork_core = self
            .flavors
            .iter()
            .any(|f| f.format_id == MACOS_IWORK_NATIVE_DATA_CANONICAL && !f.data.is_empty());
        if self.iwork_poisoned || !has_iwork_core {
            self.flavors.retain(|f| !is_iwork_canonical(&f.format_id));
        }
        self.flavors
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_mapping_roundtrips_office_wps_and_iwork() {
        assert_eq!(
            canonical_from_macos_flavor("com.trolltech.anymime.Art::GVML ClipFormat").as_deref(),
            Some(OFFICE_GVML)
        );
        assert_eq!(
            canonical_from_macos_flavor("com.microsoft.Art--GVML-ClipFormat").as_deref(),
            Some(OFFICE_GVML)
        );
        assert_eq!(
            macos_flavors_for_canonical(OFFICE_GVML),
            vec![
                "com.trolltech.anymime.Art::GVML ClipFormat",
                "com.microsoft.Art--GVML-ClipFormat"
            ]
        );
        assert_eq!(
            canonical_from_macos_flavor("com.trolltech.anymime.PowerPoint 14.0 Slides Package")
                .as_deref(),
            Some(OFFICE_PPT_SLIDES)
        );
        assert_eq!(
            canonical_from_macos_flavor("com.apple.iWork.TSPNativeData").as_deref(),
            Some(MACOS_IWORK_NATIVE_DATA_CANONICAL)
        );
        assert_eq!(
            macos_flavors_for_canonical(MACOS_IWORK_NATIVE_DATA_CANONICAL),
            vec!["com.apple.iWork.TSPNativeData"]
        );
        // Process-local OLE handles and non-allowlisted types are rejected.
        assert_eq!(
            canonical_from_macos_flavor("com.microsoft.ole.source.12345"),
            None
        );
        assert_eq!(
            canonical_from_macos_flavor("com.trolltech.anymime.org.chromium.web-custom-data"),
            None
        );
        assert_eq!(canonical_from_macos_flavor("public.file-url"), None);
    }

    #[test]
    fn cross_os_mapping_excludes_macos_only_iwork() {
        assert_eq!(
            cross_os_format_name(OFFICE_GVML),
            Some("Art::GVML ClipFormat")
        );
        assert_eq!(
            cross_os_format_name(OFFICE_PPT_SLIDES),
            Some("PowerPoint 14.0 Slides Package")
        );
        assert_eq!(
            cross_os_format_name(MACOS_IWORK_NATIVE_DATA_CANONICAL),
            None
        );
    }

    #[test]
    fn collector_short_circuits_non_iwork_when_budget_or_count_exhausted() {
        let mut collector = NativeFlavorCollector::default();
        collector.push(
            OFFICE_GVML.to_owned(),
            vec![1u8; MAX_NATIVE_FORMATS_TOTAL_BYTES],
        );
        assert_eq!(collector.remaining_bytes(), 0);
        // Non-iWork formats cannot accept empty payloads, so zero remaining budget short-circuits.
        assert!(!collector.can_accept_more(OFFICE_PPT_SLIDES));
        // iWork may still carry 0-byte markers or trigger atomic overflow poisoning.
        assert!(collector.can_accept_more(MACOS_IWORK_NATIVE_DATA_CANONICAL));

        // Fill up to MAX_NATIVE_FORMATS_COUNT with iWork flavors and verify count-limit behavior.
        let mut full = NativeFlavorCollector::default();
        full.push(OFFICE_GVML.to_owned(), b"gvml".to_vec());
        full.push(
            MACOS_IWORK_NATIVE_DATA_CANONICAL.to_owned(),
            b"core".to_vec(),
        );
        for i in 0..(MAX_NATIVE_FORMATS_COUNT - 2) {
            full.push(format!("macos:com.apple.iWork.TSPData.{i}"), vec![1u8]);
        }
        assert!(full.is_at_count_limit());
        assert!(!full.can_accept_more(OFFICE_ART_TEXT));
        assert!(full.can_accept_more("macos:com.apple.iWork.TSPData.extra"));
        full.mark_overflow("macos:com.apple.iWork.TSPData.extra");
        assert!(!full.can_accept_more("macos:com.apple.iWork.TSPData.extra2"));
        let finished = full.finish();
        assert_eq!(finished.len(), 1);
        assert_eq!(finished[0].format_id, OFFICE_GVML);
    }
}
