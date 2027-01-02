//! Shared Linux clipboard MIME selection, parsing, and serialization helpers.
//!
//! Used by both the native Wayland (`data-control`) and X11 (`XFixes` + ICCCM) backends,
//! matching Kotlin's `WaylandClipboardSnapshot`, `WaylandClipboardContents`,
//! `X11ClipboardReader.chooseHtmlTarget`, `PasswordManagerHints`, and `PasteDataFlavors`.

use std::collections::HashMap;
use std::path::PathBuf;

use url::Url;

use crate::image::ImageWriter;
use crate::native_formats::{CROSS_OS_FORMAT_NAMES, NativeFlavorCollector, cross_os_format_name};
use crate::pasteboard::markers::{
    LINUX_CROSSPASTE_ORIGIN_MIME, LINUX_PASSWORD_MANAGER_HINT as MARKER_PASSWORD_MANAGER_HINT,
};
use crate::pasteboard::{
    NativeClipboardFlavor, PasteboardContents, PasteboardReadOptions, PasteboardSnapshot,
    Representation,
};

use super::html_decoder;
use super::image::{LinuxImageWriter, can_decode};

/// MIME type attached to CrossPaste's own Linux clipboard writes (`local_only`) so capture loops
/// recognize and skip the echo of CrossPaste's own writes (including across XWayland bridges).
pub const CROSSPASTE_ORIGIN_MIME: &str = LINUX_CROSSPASTE_ORIGIN_MIME;

/// Payload served under [`CROSSPASTE_ORIGIN_MIME`].
pub const CROSSPASTE_ORIGIN_MARKER: &[u8] = b"crosspaste";

/// Password-manager concealment hint on Linux (Bitwarden, KeePassXC, 1Password, Klipper).
pub const LINUX_PASSWORD_MANAGER_HINT: &str = MARKER_PASSWORD_MANAGER_HINT;

pub const URI_LIST_MIME: &str = "text/uri-list";
pub const GNOME_COPIED_FILES_MIME: &str = "x-special/gnome-copied-files";

/// Text MIME types in order of preference, paired with whether they use ISO-8859-1 instead of UTF-8.
const TEXT_CANDIDATES: &[(&str, bool)] = &[
    ("text/plain;charset=utf-8", false),
    ("UTF8_STRING", false),
    ("text/plain", false),
    ("STRING", true),
    ("TEXT", true),
];

const RTF_CANDIDATES: &[&str] = &["text/rtf", "application/rtf", "text/richtext"];

/// Image MIME types in order of preference (lossless PNG first, then JPEG, then other raster
/// formats supported by [`LinuxImageWriter`]).
const IMAGE_CANDIDATES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/bmp",
    "image/gif",
    "image/tiff",
    "image/webp",
];

/// UTF-8 text MIME types advertised when CrossPaste writes text to the Linux clipboard.
/// Deliberately excludes ICCCM `STRING`/`TEXT` (Latin-1) to match Kotlin `WaylandClipboardContents`.
const WRITE_TEXT_MIMES: &[&str] = &["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
const WRITE_RTF_MIMES: &[&str] = &["text/rtf", "application/rtf"];

/// Normalizes a MIME type for comparison (lowercase, stripping ASCII whitespace around parameters).
pub fn normalize_mime(mime: &str) -> String {
    mime.chars()
        .filter(|c| !c.is_ascii_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Returns `true` when any offered MIME type/target carries the Linux password manager hint.
pub fn is_concealed(mime_types: &[String]) -> bool {
    mime_types
        .iter()
        .any(|m| m.eq_ignore_ascii_case(LINUX_PASSWORD_MANAGER_HINT))
}

/// Returns `true` when any offered MIME type/target carries CrossPaste's own origin marker.
pub fn is_from_crosspaste(mime_types: &[String]) -> bool {
    mime_types
        .iter()
        .any(|m| normalize_mime(m) == CROSSPASTE_ORIGIN_MIME)
}

/// Picks the best `text/html` target among offered targets, returning `(exact_target, charset)`.
///
/// Mirrors Kotlin `X11ClipboardReader.chooseHtmlTarget`: prefers UTF-8, then bare `text/html`,
/// then lossless UTF-16/UTF-32 variants, then legacy single-byte charsets.
pub fn choose_html_target(targets: &[String]) -> Option<(String, Option<String>)> {
    let mut best: Option<(i32, &str, Option<String>)> = None;
    for target in targets {
        let lower = target.to_ascii_lowercase();
        if lower != "text/html" && !lower.starts_with("text/html;") {
            continue;
        }
        let charset = extract_charset_param(target);
        let score = match charset.as_deref() {
            Some("utf-8") => 100,
            None => 90,
            Some("utf-16" | "unicode") => 82,
            Some("utf-16le" | "utf-16be") => 80,
            Some(c) if c.starts_with("utf-32") => 70,
            Some(_) => 10,
        };
        if best
            .as_ref()
            .is_none_or(|(best_score, _, _)| score > *best_score)
        {
            best = Some((score, target.as_str(), charset));
        }
    }
    best.map(|(_, target, charset)| (target.to_owned(), charset))
}

fn extract_charset_param(target: &str) -> Option<String> {
    let (_, params) = target.split_once(';')?;
    for param in params.split(';') {
        let trimmed = param.trim();
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("charset") {
            let clean = value
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .trim()
                .to_ascii_lowercase();
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    None
}

/// Parses a `text/uri-list` or `x-special/gnome-copied-files` body into local file paths.
///
/// Comment lines (`#`), empty lines, `copy`/`cut` action verbs, and non-`file:` URIs are skipped.
pub fn parse_file_uris(body: &str) -> Vec<PathBuf> {
    body.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| {
            let url = Url::parse(line).ok()?;
            if !url.scheme().eq_ignore_ascii_case("file") {
                return None;
            }
            url.to_file_path().ok()
        })
        .collect()
}

/// Formats file paths as RFC 2483 `text/uri-list` (`\r\n` terminated).
pub fn format_uri_list(paths: &[PathBuf]) -> Option<Vec<u8>> {
    let uris = encode_file_uris(paths);
    if uris.is_empty() {
        return None;
    }
    let mut out = uris.join("\r\n");
    out.push_str("\r\n");
    Some(out.into_bytes())
}

/// Formats file paths as `x-special/gnome-copied-files` (`copy\nfile://...`).
pub fn format_gnome_copied_files(paths: &[PathBuf]) -> Option<Vec<u8>> {
    let uris = encode_file_uris(paths);
    if uris.is_empty() {
        return None;
    }
    let mut out = String::from("copy\n");
    out.push_str(&uris.join("\n"));
    Some(out.into_bytes())
}

fn encode_file_uris(paths: &[PathBuf]) -> Vec<String> {
    paths
        .iter()
        .filter_map(|path| Url::from_file_path(path).ok().map(String::from))
        .collect()
}

/// Returns `true` when any offered MIME type is a supported image format.
pub fn has_image_mime(mime_types: &[String]) -> bool {
    mime_types.iter().any(|mime| {
        let norm = normalize_mime(mime);
        IMAGE_CANDIDATES
            .iter()
            .any(|candidate| norm == normalize_mime(candidate))
    })
}

/// Returns `true` when any offered MIME type is a readable non-image format (files, HTML, RTF,
/// or plain text).
pub fn has_non_image_mime(mime_types: &[String]) -> bool {
    if choose_html_target(mime_types).is_some() {
        return true;
    }
    mime_types.iter().any(|mime| {
        let norm = normalize_mime(mime);
        norm == URI_LIST_MIME
            || norm == GNOME_COPIED_FILES_MIME
            || RTF_CANDIDATES
                .iter()
                .any(|candidate| norm == normalize_mime(candidate))
            || TEXT_CANDIDATES
                .iter()
                .any(|(candidate, _)| norm == normalize_mime(candidate))
    })
}

/// Returns `true` when `mime_types` advertises at least one supported image MIME and no readable
/// non-image format, allowing image-only clipboards to be skipped before reading payloads.
pub fn is_image_only_mimes(mime_types: &[String]) -> bool {
    has_image_mime(mime_types) && !has_non_image_mime(mime_types)
}

/// Outcome of reading a single clipboard MIME payload on Linux, distinguishing a deterministic
/// size-limit rejection from a transient read failure or absent target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MimeReadResult {
    /// Payload bytes successfully read within `max_read_bytes`.
    Data(Vec<u8>),
    /// Payload deterministically rejected because it exceeded `max_read_bytes`.
    Oversized,
    /// Target was absent, timed out, or could not be read transiently.
    Unavailable,
}

/// Reads the best offered MIME types into [`PasteboardSnapshot`] honoring `options`.
///
/// Follows Kotlin `WaylandClipboardSnapshot.create`:
/// 1. Files (`text/uri-list`, fallback `x-special/gnome-copied-files`).
/// 2. Image (only when no files are present and `options.include_image` is `true`).
/// 3. HTML (best target decoded via [`html_decoder::decode`]).
/// 4. RTF.
/// 5. Plain text.
pub fn build_contents_from_reader_with_options<F>(
    mime_types: &[String],
    options: PasteboardReadOptions,
    mut read: F,
) -> Option<PasteboardSnapshot>
where
    F: FnMut(&str, usize) -> MimeReadResult,
{
    // Map normalized MIME -> exact offered spelling (first occurrence wins).
    let mut offered: HashMap<String, &str> = HashMap::new();
    for mime in mime_types {
        offered
            .entry(normalize_mime(mime))
            .or_insert_with(|| mime.as_str());
    }

    let first_offered = |candidates: &[&str]| -> Option<&str> {
        candidates
            .iter()
            .find_map(|c| offered.get(&normalize_mime(c)).copied())
    };

    let mut representations = Vec::new();
    let mut skipped_image = false;
    let mut had_oversized = false;
    let mut had_unavailable = false;

    // 1. Files first (`x-special/gnome-copied-files` uses `\n` instead of `\r\n`, so keep it as
    //    a fallback even when `text/uri-list` exceeds `max_read_bytes`).
    let mut files = None;
    let mut files_saw_unavailable = false;
    for candidate in [URI_LIST_MIME, GNOME_COPIED_FILES_MIME] {
        let Some(exact_mime) = first_offered(&[candidate]) else {
            continue;
        };
        match read(exact_mime, options.max_read_bytes) {
            MimeReadResult::Data(bytes) => {
                let parsed = parse_file_uris(&String::from_utf8_lossy(&bytes));
                if !parsed.is_empty() {
                    files = Some(parsed);
                    break;
                }
            }
            MimeReadResult::Oversized => had_oversized = true,
            MimeReadResult::Unavailable => files_saw_unavailable = true,
        }
    }
    let has_files = files.is_some();
    if let Some(paths) = files {
        representations.push(Representation::Files(paths));
    } else if files_saw_unavailable {
        had_unavailable = true;
    }

    // 2. Image (only when no files are on the clipboard)
    if !has_files {
        if options.include_image {
            let mut image_found = false;
            let mut image_saw_unavailable = false;
            for candidate in IMAGE_CANDIDATES {
                let Some(&exact_mime) = offered.get(&normalize_mime(candidate)) else {
                    continue;
                };
                match read(exact_mime, options.max_read_bytes) {
                    MimeReadResult::Data(bytes) if !bytes.is_empty() && can_decode(&bytes) => {
                        representations.push(Representation::Image(bytes));
                        image_found = true;
                        break;
                    }
                    MimeReadResult::Oversized => had_oversized = true,
                    MimeReadResult::Unavailable => image_saw_unavailable = true,
                    MimeReadResult::Data(_) => {}
                }
            }
            if !image_found && image_saw_unavailable {
                had_unavailable = true;
            }
        } else if has_image_mime(mime_types) {
            skipped_image = true;
        }
    }

    // 3. HTML
    if let Some((exact_target, charset)) = choose_html_target(mime_types) {
        match read(&exact_target, options.max_read_bytes) {
            MimeReadResult::Data(bytes) => {
                let html = html_decoder::decode(&bytes, charset.as_deref());
                if !html.is_empty() {
                    representations.push(Representation::Html(html));
                }
            }
            MimeReadResult::Oversized => had_oversized = true,
            MimeReadResult::Unavailable => had_unavailable = true,
        }
    }

    // 4. RTF
    if let Some(exact_mime) = first_offered(RTF_CANDIDATES) {
        match read(exact_mime, options.max_read_bytes) {
            MimeReadResult::Data(bytes) => {
                let rtf = decode_nul_trimmed_utf8(&bytes);
                if !rtf.is_empty() {
                    representations.push(Representation::Rtf(rtf));
                }
            }
            MimeReadResult::Oversized => had_oversized = true,
            MimeReadResult::Unavailable => had_unavailable = true,
        }
    }

    // 5. Text: short-circuit equivalent aliases within the same encoding group (UTF-8 vs Latin-1)
    //    once that encoding exceeds `max_read_bytes`, while still allowing cross-encoding fallback
    //    when a smaller Latin-1 payload fits within the limit.
    let mut text_found = false;
    let mut utf8_oversized = false;
    let mut latin1_oversized = false;
    let mut utf8_saw_unavailable = false;
    let mut latin1_saw_unavailable = false;
    for &(candidate, is_latin1) in TEXT_CANDIDATES {
        if (!is_latin1 && utf8_oversized) || (is_latin1 && latin1_oversized) {
            continue;
        }
        let Some(&exact_mime) = offered.get(&normalize_mime(candidate)) else {
            continue;
        };
        match read(exact_mime, options.max_read_bytes) {
            MimeReadResult::Data(bytes) => {
                let text = if is_latin1 {
                    decode_latin1(&bytes)
                } else {
                    String::from_utf8_lossy(&bytes).into_owned()
                };
                representations.push(Representation::Text(text));
                text_found = true;
                break;
            }
            MimeReadResult::Oversized => {
                had_oversized = true;
                if is_latin1 {
                    latin1_oversized = true;
                } else {
                    utf8_oversized = true;
                }
            }
            MimeReadResult::Unavailable => {
                if is_latin1 {
                    latin1_saw_unavailable = true;
                } else {
                    utf8_saw_unavailable = true;
                }
            }
        }
    }
    if !text_found
        && ((utf8_saw_unavailable && !utf8_oversized)
            || (latin1_saw_unavailable && !latin1_oversized))
    {
        had_unavailable = true;
    }

    // 6. Allowlisted Office / WPS native structured formats (only alongside a standard non-file
    //    preview/content representation so cards and legacy peers remain usable).
    if !has_files && !representations.is_empty() {
        let mut collector = NativeFlavorCollector::default();
        for &(canonical_id, mime_name) in CROSS_OS_FORMAT_NAMES {
            if !collector.can_accept_more(canonical_id) {
                continue;
            }
            let max_bytes = collector.remaining_bytes().min(options.max_read_bytes);
            if max_bytes == 0 {
                break;
            }
            let Some(&exact_mime) = offered.get(&normalize_mime(mime_name)) else {
                continue;
            };
            if let MimeReadResult::Data(bytes) = read(exact_mime, max_bytes)
                && bytes.len() <= max_bytes
            {
                collector.push(canonical_id.to_owned(), bytes);
            }
        }
        let native_flavors = collector.finish();
        if !native_flavors.is_empty() {
            representations.push(Representation::NativeFormats(native_flavors));
        }
    }

    if representations.is_empty() && !skipped_image && (!had_oversized || had_unavailable) {
        None
    } else {
        Some(PasteboardSnapshot {
            contents: PasteboardContents { representations },
            skipped_image,
        })
    }
}

/// Converts [`PasteboardContents`] into ordered `(mime_type, bytes)` pairs for Linux clipboard
/// writes (shared by Wayland data-control and X11 selection ownership).
pub fn build_mime_payloads(
    contents: &PasteboardContents,
    local_only: bool,
) -> Vec<(String, Vec<u8>)> {
    let mut files: Option<&[PathBuf]> = None;
    let mut image: Option<&[u8]> = None;
    let mut html: Option<&str> = None;
    let mut rtf: Option<&str> = None;
    let mut text: Option<&str> = None;
    let mut url: Option<&str> = None;
    let mut native_flavors: Option<&[NativeClipboardFlavor]> = None;

    for rep in &contents.representations {
        match rep {
            Representation::Files(paths) if !paths.is_empty() => files = Some(paths.as_slice()),
            Representation::Files(_) => {}
            Representation::Image(bytes) if !bytes.is_empty() => image = Some(bytes.as_slice()),
            Representation::Image(_) => {}
            Representation::Html(s) if !s.is_empty() => html = Some(s.as_str()),
            Representation::Html(_) => {}
            Representation::Rtf(s) if !s.is_empty() => rtf = Some(s.as_str()),
            Representation::Rtf(_) => {}
            Representation::Text(s) => text = Some(s.as_str()),
            Representation::Url(s) if !s.is_empty() => url = Some(s.as_str()),
            Representation::Url(_) => {}
            Representation::NativeFormats(flavors) if !flavors.is_empty() => {
                native_flavors = Some(flavors.as_slice());
            }
            Representation::NativeFormats(_) => {}
        }
    }

    let mut out: Vec<(String, Vec<u8>)> = Vec::new();
    let mut seen: HashMap<String, ()> = HashMap::new();
    let mut push = |mime: &str, bytes: Vec<u8>| {
        if seen.insert(mime.to_owned(), ()).is_none() {
            out.push((mime.to_owned(), bytes));
        }
    };

    if let Some(flavors) = native_flavors {
        for flavor in flavors {
            if !flavor.data.is_empty()
                && let Some(mime) = cross_os_format_name(&flavor.format_id)
            {
                push(mime, flavor.data.clone());
            }
        }
    }

    if let Some(paths) = files {
        if let Some(uri_list) = format_uri_list(paths) {
            push(URI_LIST_MIME, uri_list);
        }
        if let Some(gnome) = format_gnome_copied_files(paths) {
            push(GNOME_COPIED_FILES_MIME, gnome);
        }
    }

    if let Some(img_bytes) = image
        && let Some(png) = LinuxImageWriter.encode_png(img_bytes)
    {
        push("image/png", png);
    }

    if let Some(html_str) = html {
        push("text/html", html_str.as_bytes().to_vec());
    }

    if let Some(rtf_str) = rtf {
        let bytes = rtf_str.as_bytes().to_vec();
        for mime in WRITE_RTF_MIMES {
            push(mime, bytes.clone());
        }
    }

    if let Some(text_str) = text.or(url) {
        let bytes = text_str.as_bytes().to_vec();
        for mime in WRITE_TEXT_MIMES {
            push(mime, bytes.clone());
        }
    }

    if local_only && !out.is_empty() {
        out.push((
            CROSSPASTE_ORIGIN_MIME.to_owned(),
            CROSSPASTE_ORIGIN_MARKER.to_vec(),
        ));
    }

    out
}

fn decode_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

fn decode_nul_trimmed_utf8(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_password_manager_hint_and_crosspaste_origin() {
        let secret = vec!["text/plain".into(), "x-kde-passwordManagerHint".into()];
        assert!(is_concealed(&secret));
        assert!(!is_from_crosspaste(&secret));

        let own = vec![
            "text/plain;charset=utf-8".into(),
            "application/x-crosspaste-origin".into(),
        ];
        assert!(!is_concealed(&own));
        assert!(is_from_crosspaste(&own));
    }

    #[test]
    fn chooses_best_html_target() {
        let targets = vec![
            "text/html;charset=ISO-8859-1".into(),
            "text/html;charset=UTF-16".into(),
            "text/html".into(),
            "text/html; charset=UTF-8".into(),
        ];
        assert_eq!(
            choose_html_target(&targets),
            Some(("text/html; charset=UTF-8".into(), Some("utf-8".into())))
        );

        let jbr_targets = vec![
            "text/html;charset=ISO-8859-1".into(),
            "text/html;charset=UTF-16".into(),
        ];
        assert_eq!(
            choose_html_target(&jbr_targets),
            Some(("text/html;charset=UTF-16".into(), Some("utf-16".into())))
        );
    }

    #[test]
    fn parses_uri_list_and_gnome_copied_files() {
        let uri_list = "# comment\r\nfile:///tmp/hello%20world.txt\r\nhttps://example.com\r\nfile:///var/data.bin\r\n";
        assert_eq!(
            parse_file_uris(uri_list),
            vec![
                PathBuf::from("/tmp/hello world.txt"),
                PathBuf::from("/var/data.bin")
            ]
        );

        let gnome = "copy\nfile:///home/user/doc.pdf\n";
        assert_eq!(
            parse_file_uris(gnome),
            vec![PathBuf::from("/home/user/doc.pdf")]
        );
    }

    #[test]
    fn formats_and_roundtrips_file_uris() {
        let paths = vec![
            PathBuf::from("/tmp/a b.txt"),
            PathBuf::from("/tmp/plain.rs"),
        ];
        let uri_bytes = format_uri_list(&paths).unwrap();
        let uri_str = String::from_utf8(uri_bytes).unwrap();
        assert!(uri_str.ends_with("\r\n"));
        assert_eq!(parse_file_uris(&uri_str), paths);

        let gnome_bytes = format_gnome_copied_files(&paths).unwrap();
        let gnome_str = String::from_utf8(gnome_bytes).unwrap();
        assert!(gnome_str.starts_with("copy\n"));
        assert_eq!(parse_file_uris(&gnome_str), paths);
    }

    #[test]
    fn build_contents_skips_image_when_files_present() {
        let mimes = vec![
            "text/uri-list".into(),
            "image/png".into(),
            "UTF8_STRING".into(),
        ];
        let mut image_read = false;
        let contents = build_contents_from_reader_with_options(
            &mimes,
            PasteboardReadOptions::default(),
            |mime, _| match mime {
                "text/uri-list" => MimeReadResult::Data(b"file:///tmp/photo.png\r\n".to_vec()),
                "image/png" => {
                    image_read = true;
                    MimeReadResult::Data(vec![1, 2, 3])
                }
                "UTF8_STRING" => MimeReadResult::Data(b"/tmp/photo.png".to_vec()),
                _ => MimeReadResult::Unavailable,
            },
        )
        .unwrap()
        .contents;

        assert!(!image_read);
        assert!(contents.has_files());
        assert!(
            contents
                .representations
                .iter()
                .any(|r| matches!(r, Representation::Text(t) if t == "/tmp/photo.png"))
        );
    }

    #[test]
    fn build_mime_payloads_attaches_origin_marker_only_when_local_only() {
        let contents = PasteboardContents {
            representations: vec![Representation::Text("hello".into())],
        };
        let local = build_mime_payloads(&contents, true);
        assert!(local.iter().any(|(m, _)| m == CROSSPASTE_ORIGIN_MIME));
        assert!(local.iter().any(|(m, _)| m == "text/plain;charset=utf-8"));
        assert!(local.iter().any(|(m, _)| m == "UTF8_STRING"));
        assert!(!local.iter().any(|(m, _)| m == "STRING"));

        let shared = build_mime_payloads(&contents, false);
        assert!(!shared.iter().any(|(m, _)| m == CROSSPASTE_ORIGIN_MIME));
    }

    #[test]
    fn image_skip_options_detect_image_only_and_never_read_image_mime() {
        let image_only = vec!["image/png".to_owned(), "TIMESTAMP".to_owned()];
        assert!(is_image_only_mimes(&image_only));

        let mixed = vec!["image/png".to_owned(), "text/html".to_owned()];
        assert!(!is_image_only_mimes(&mixed));

        let mut image_read = false;
        let snapshot = build_contents_from_reader_with_options(
            &mixed,
            PasteboardReadOptions {
                include_image: false,
                ..PasteboardReadOptions::default()
            },
            |mime, _| match mime {
                "image/png" => {
                    image_read = true;
                    MimeReadResult::Data(vec![1, 2, 3])
                }
                "text/html" => MimeReadResult::Data(b"<p>hello</p>".to_vec()),
                _ => MimeReadResult::Unavailable,
            },
        )
        .unwrap();

        assert!(!image_read, "image MIME must not be read when disabled");
        assert!(snapshot.skipped_image);
        assert_eq!(
            snapshot.contents.representations,
            vec![Representation::Html("<p>hello</p>".into())]
        );
    }

    #[test]
    fn roundtrips_office_wps_native_mimes_and_ignores_macos_only_iwork() {
        let gvml = b"PK\x03\x04gvml".to_vec();
        let mimes = vec![
            "Art::GVML ClipFormat".to_owned(),
            "text/html".to_owned(),
            "application/x-unknown-private".to_owned(),
        ];
        let snapshot = build_contents_from_reader_with_options(
            &mimes,
            PasteboardReadOptions::default(),
            |mime, _| match mime {
                "Art::GVML ClipFormat" => MimeReadResult::Data(gvml.clone()),
                "text/html" => MimeReadResult::Data(b"<p>shape</p>".to_vec()),
                _ => MimeReadResult::Unavailable,
            },
        )
        .unwrap();
        assert_eq!(
            snapshot.contents.native_flavors(),
            &[NativeClipboardFlavor {
                format_id: crate::native_formats::OFFICE_GVML.to_owned(),
                data: gvml.clone(),
            }]
        );

        let write_contents = PasteboardContents {
            representations: vec![
                Representation::Html("<p>shape</p>".into()),
                Representation::NativeFormats(vec![
                    NativeClipboardFlavor {
                        format_id: crate::native_formats::OFFICE_GVML.to_owned(),
                        data: gvml.clone(),
                    },
                    NativeClipboardFlavor {
                        format_id: crate::native_formats::MACOS_IWORK_NATIVE_DATA_CANONICAL
                            .to_owned(),
                        data: b"macos-only".to_vec(),
                    },
                ]),
            ],
        };
        let payloads = build_mime_payloads(&write_contents, true);
        assert!(
            payloads
                .iter()
                .any(|(m, d)| m == "Art::GVML ClipFormat" && d == &gvml)
        );
        assert!(!payloads.iter().any(|(m, _)| m.contains("iWork")));
    }

    #[test]
    fn oversized_mimes_return_empty_snapshot_without_retry_while_unavailable_returns_none() {
        let text_aliases = vec![
            "text/plain;charset=utf-8".to_owned(),
            "UTF8_STRING".to_owned(),
            "text/plain".to_owned(),
        ];

        // 1. Oversized text short-circuits remaining text aliases and returns an empty snapshot
        //    (not `None`), so `PasteboardService` does not spin in its 1s retry backoff.
        let mut probed = Vec::new();
        let oversized = build_contents_from_reader_with_options(
            &text_aliases,
            PasteboardReadOptions::default(),
            |mime, _| {
                probed.push(mime.to_owned());
                MimeReadResult::Oversized
            },
        )
        .expect("oversized clipboard must return empty snapshot instead of None");
        assert!(oversized.contents.representations.is_empty());
        assert!(!oversized.skipped_image);
        assert_eq!(probed, vec!["text/plain;charset=utf-8"]);

        // 2. Transient `Unavailable` across all offered formats still returns `None` so callers
        //    keep retrying transitional/not-ready clipboards.
        let unavailable = build_contents_from_reader_with_options(
            &text_aliases,
            PasteboardReadOptions::default(),
            |_, _| MimeReadResult::Unavailable,
        );
        assert_eq!(unavailable, None);

        // 3. Mixed oversized HTML + transiently unavailable text must still return `None` so
        //    `PasteboardService` retries until the text target becomes readable.
        let mixed = vec![
            "text/html".to_owned(),
            "text/plain;charset=utf-8".to_owned(),
        ];
        let mixed_transient = build_contents_from_reader_with_options(
            &mixed,
            PasteboardReadOptions::default(),
            |mime, _| match mime {
                "text/html" => MimeReadResult::Oversized,
                "text/plain;charset=utf-8" => MimeReadResult::Unavailable,
                _ => MimeReadResult::Unavailable,
            },
        );
        assert_eq!(mixed_transient, None);

        // 4. Mixed oversized HTML + readable text skips HTML and preserves text.
        let mixed_snapshot = build_contents_from_reader_with_options(
            &mixed,
            PasteboardReadOptions::default(),
            |mime, _| match mime {
                "text/html" => MimeReadResult::Oversized,
                "text/plain;charset=utf-8" => MimeReadResult::Data(b"ok".to_vec()),
                _ => MimeReadResult::Unavailable,
            },
        )
        .unwrap();
        assert_eq!(
            mixed_snapshot.contents.representations,
            vec![Representation::Text("ok".into())]
        );

        // 5. Cross-encoding fallback: oversized UTF-8 skips equivalent UTF-8 aliases (`UTF8_STRING`,
        //    `text/plain`) but still falls back to Latin-1 (`STRING`) when it fits within the cap.
        let utf8_and_latin1 = vec![
            "text/plain;charset=utf-8".to_owned(),
            "UTF8_STRING".to_owned(),
            "text/plain".to_owned(),
            "STRING".to_owned(),
        ];
        let mut text_probed = Vec::new();
        let latin1_fallback = build_contents_from_reader_with_options(
            &utf8_and_latin1,
            PasteboardReadOptions::default(),
            |mime, _| {
                text_probed.push(mime.to_owned());
                match mime {
                    "text/plain;charset=utf-8" => MimeReadResult::Oversized,
                    "STRING" => MimeReadResult::Data(vec![0xE9; 3]), // "ééé" in ISO-8859-1
                    _ => MimeReadResult::Unavailable,
                }
            },
        )
        .unwrap();
        assert_eq!(text_probed, vec!["text/plain;charset=utf-8", "STRING"]);
        assert_eq!(
            latin1_fallback.contents.representations,
            vec![Representation::Text("ééé".into())]
        );

        // 6. File-list fallback: oversized `text/uri-list` still falls back to fitting
        //    `x-special/gnome-copied-files`.
        let file_mimes = vec![URI_LIST_MIME.to_owned(), GNOME_COPIED_FILES_MIME.to_owned()];
        let file_fallback = build_contents_from_reader_with_options(
            &file_mimes,
            PasteboardReadOptions::default(),
            |mime, _| match mime {
                URI_LIST_MIME => MimeReadResult::Oversized,
                GNOME_COPIED_FILES_MIME => {
                    MimeReadResult::Data(b"copy\nfile:///tmp/a.txt".to_vec())
                }
                _ => MimeReadResult::Unavailable,
            },
        )
        .unwrap();
        assert_eq!(
            file_fallback.contents.representations,
            vec![Representation::Files(vec!["/tmp/a.txt".into()])]
        );
    }

    #[test]
    fn native_formats_push_down_remaining_budget_and_stop_reading_when_exhausted() {
        use crate::native_formats::{
            MAX_NATIVE_FORMATS_TOTAL_BYTES, OFFICE_ART_TEXT, OFFICE_GVML, OFFICE_PPT_SLIDES,
        };

        let mimes = vec![
            "text/html".to_owned(),
            "Art::GVML ClipFormat".to_owned(),
            "PowerPoint 14.0 Slides Package".to_owned(),
            "Art::Text ClipFormat".to_owned(),
        ];
        let mut calls: Vec<(String, usize)> = Vec::new();
        let three_mib = 3 * 1024 * 1024;
        let one_mib = MAX_NATIVE_FORMATS_TOTAL_BYTES - three_mib;

        let snapshot = build_contents_from_reader_with_options(
            &mimes,
            PasteboardReadOptions::default(),
            |mime, limit| {
                calls.push((mime.to_owned(), limit));
                match mime {
                    "text/html" => MimeReadResult::Data(b"<p>slide</p>".to_vec()),
                    "Art::GVML ClipFormat" => MimeReadResult::Data(vec![0xAA; three_mib]),
                    "PowerPoint 14.0 Slides Package" => MimeReadResult::Data(vec![0xBB; one_mib]),
                    "Art::Text ClipFormat" => {
                        panic!("must not read additional native flavors once budget is exhausted")
                    }
                    _ => MimeReadResult::Unavailable,
                }
            },
        )
        .unwrap();

        assert_eq!(
            calls,
            vec![
                (
                    "text/html".to_owned(),
                    PasteboardReadOptions::default().max_read_bytes,
                ),
                (
                    "Art::GVML ClipFormat".to_owned(),
                    MAX_NATIVE_FORMATS_TOTAL_BYTES,
                ),
                ("PowerPoint 14.0 Slides Package".to_owned(), one_mib),
            ]
        );
        let flavors = snapshot.contents.native_flavors();
        assert_eq!(flavors.len(), 2);
        assert_eq!(flavors[0].format_id, OFFICE_GVML);
        assert_eq!(flavors[1].format_id, OFFICE_PPT_SLIDES);
        assert!(!flavors.iter().any(|f| f.format_id == OFFICE_ART_TEXT));

        // When `options.max_read_bytes` is smaller than 4 MiB, native reads are capped by it too.
        let mut capped_calls: Vec<(String, usize)> = Vec::new();
        let tight = PasteboardReadOptions {
            max_read_bytes: 512,
            ..PasteboardReadOptions::default()
        };
        let _ = build_contents_from_reader_with_options(&mimes, tight, |mime, limit| {
            capped_calls.push((mime.to_owned(), limit));
            match mime {
                "text/html" => MimeReadResult::Data(b"<p>x</p>".to_vec()),
                _ => MimeReadResult::Oversized,
            }
        });
        assert_eq!(
            capped_calls,
            vec![
                ("text/html".to_owned(), 512),
                ("Art::GVML ClipFormat".to_owned(), 512),
                ("PowerPoint 14.0 Slides Package".to_owned(), 512),
                ("Art::Text ClipFormat".to_owned(), 512),
            ]
        );
    }
}
