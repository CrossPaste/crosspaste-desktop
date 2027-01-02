//! The macOS pasteboard through AppKit's `NSPasteboard`, read item by item with the modern
//! `NSPasteboardItem` API.
//!
//! The Kotlin desktop reads it through AWT, whose `DataFlavor` mapping and decoding add values
//! of their own (see `docs/rewrite/divergences/capture.md`). This reader takes the content as
//! the pasteboard gives it, normalized the way the capture pipeline expects:
//! the text of every item joined by a newline (as AppKit's pasteboard-level string is), the
//! HTML, RTF, and URL of the first item that has one, the file of every item with a file URL,
//! and the PNG (else TIFF) image of the first item with one that decodes.

use std::collections::HashSet;
use std::path::PathBuf;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_app_kit::{
    NSPasteboard, NSPasteboardItem, NSPasteboardWriting, NSRunningApplication, NSWorkspace,
};
use objc2_foundation::{NSArray, NSBundle, NSData, NSDictionary, NSString, NSURL};
use tracing::warn;

use crate::image::ImageWriter;
use crate::macos::carbon_pasteboard;
use crate::macos::image::MacosImageWriter;
use crate::native_formats::{
    canonical_from_macos_flavor, is_macos_wps_rtf_flavor, macos_flavors_for_canonical,
};
use crate::pasteboard::markers::{
    APPLE_UNIVERSAL_CLIPBOARD_TYPE as REMOTE_CLIPBOARD, APPLE_XCODE_SYNC_TYPE as DEVICE_SYNC,
    MACOS_CONCEALED_TYPES as CONCEALED, MACOS_CROSSPASTE_TYPE as CROSSPASTE,
    MACOS_PASTEBOARD_SOURCE_TYPE as PASTEBOARD_SOURCE,
};
use crate::pasteboard::{
    ActiveApp, ClearClipboardOutcome, NativeClipboardFlavor, Pasteboard, PasteboardChange,
    PasteboardContents, PasteboardReadOptions, PasteboardSnapshot, RemoteSource, Representation,
};

const UTF8_TEXT: &str = "public.utf8-plain-text";
const UTF16_TEXT: &str = "public.utf16-plain-text";
const HTML: &str = "public.html";
const RTF: &str = "public.rtf";
const URL: &str = "public.url";
const FILE_URL: &str = "public.file-url";
const PNG: &str = "public.png";
const TIFF: &str = "public.tiff";
const HEIF: &str = "public.heif";
const HEIC: &str = "public.heic";

/// The general pasteboard, or a named one (a private pasteboard for tests and harnesses, which
/// nothing else reads or records).
#[derive(Debug, Clone)]
pub struct MacosPasteboard {
    name: Option<String>,
}

impl MacosPasteboard {
    /// The system clipboard.
    pub fn general() -> Self {
        Self { name: None }
    }

    /// A pasteboard of this name, created on first use. Call [`MacosPasteboard::release`] when
    /// done with it.
    pub fn named(name: &str) -> Self {
        Self {
            name: Some(name.to_owned()),
        }
    }

    // NSPasteboard objects are not `Send`; looking one up per call keeps this type thread-safe.
    fn pasteboard(&self) -> Retained<NSPasteboard> {
        match &self.name {
            None => NSPasteboard::generalPasteboard(),
            Some(name) => NSPasteboard::pasteboardWithName(&NSString::from_str(name)),
        }
    }

    /// Drops a named pasteboard from the pasteboard server. No effect on the general one.
    pub fn release(&self) {
        if self.name.is_some() {
            autoreleasepool(|_| {
                let pasteboard = self.pasteboard();
                // SAFETY: `releaseGlobally` takes no arguments and returns nothing; objc2 does not
                // bind it.
                let () = unsafe { objc2::msg_send![&*pasteboard, releaseGlobally] };
            });
        }
    }
}

fn item_types(item: &NSPasteboardItem) -> Vec<String> {
    item.types().iter().map(|t| t.to_string()).collect()
}

#[derive(Debug, PartialEq, Eq)]
enum BoundedRead {
    Missing,
    Oversized,
    Data(Vec<u8>),
}

fn copy_nsdata_bounded(data: &NSData, data_type: &str, max_bytes: usize) -> BoundedRead {
    let len = data.len();
    if len > max_bytes {
        warn!(
            data_type,
            len, max_bytes, "macOS pasteboard payload exceeded read limit; skipping"
        );
        return BoundedRead::Oversized;
    }
    let mut out = Vec::new();
    if out.try_reserve_exact(len).is_err() {
        warn!(
            data_type,
            len, "macOS pasteboard payload allocation failed; skipping"
        );
        return BoundedRead::Oversized;
    }
    // SAFETY: `out` is pre-allocated for `len` bytes so no allocation runs while the `NSData`
    // slice is alive, and `NSPasteboardItem::dataForType` returns an immutable `NSData`.
    out.extend_from_slice(unsafe { data.as_bytes_unchecked() });
    BoundedRead::Data(out)
}

fn item_data_bounded(item: &NSPasteboardItem, data_type: &str, max_bytes: usize) -> BoundedRead {
    let Some(data) = item.dataForType(&NSString::from_str(data_type)) else {
        return BoundedRead::Missing;
    };
    copy_nsdata_bounded(&data, data_type, max_bytes)
}

/// UTF-16 plain text in the byte order a byte-order mark gives, native order without one.
fn decode_utf16(bytes: &[u8]) -> String {
    let (bytes, big_endian) = match bytes {
        [0xFE, 0xFF, rest @ ..] => (rest, true),
        [0xFF, 0xFE, rest @ ..] => (rest, false),
        _ => (bytes, cfg!(target_endian = "big")),
    };
    char::decode_utf16(bytes.as_chunks::<2>().0.iter().map(|&pair| {
        if big_endian {
            u16::from_be_bytes(pair)
        } else {
            u16::from_le_bytes(pair)
        }
    }))
    .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
    .collect()
}

enum BoundedText {
    Missing,
    Oversized,
    Text(String),
}

fn item_text(
    item: &NSPasteboardItem,
    types: &[String],
    remaining_utf8_bytes: usize,
    max_raw_bytes: usize,
) -> BoundedText {
    if types.iter().any(|t| t == UTF8_TEXT) {
        return match item_data_bounded(item, UTF8_TEXT, remaining_utf8_bytes.min(max_raw_bytes)) {
            BoundedRead::Data(data) => {
                BoundedText::Text(String::from_utf8_lossy(&data).into_owned())
            }
            BoundedRead::Oversized => BoundedText::Oversized,
            BoundedRead::Missing => BoundedText::Missing,
        };
    }
    if types.iter().any(|t| t == UTF16_TEXT) {
        // Each UTF-16 code unit encodes at least one UTF-8 byte (plus an optional 2-byte BOM),
        // while raw payload copies remain hard-capped by `max_raw_bytes`.
        let utf16_raw_limit = remaining_utf8_bytes
            .saturating_mul(2)
            .saturating_add(2)
            .min(max_raw_bytes);
        return match item_data_bounded(item, UTF16_TEXT, utf16_raw_limit) {
            BoundedRead::Data(data) => BoundedText::Text(decode_utf16(&data)),
            BoundedRead::Oversized => BoundedText::Oversized,
            BoundedRead::Missing => BoundedText::Missing,
        };
    }
    BoundedText::Missing
}

/// The URL as `NSURL` reads it: AppKit percent-encodes what a URL cannot hold (a space). Text
/// that is not an absolute URL is not one. The scheme is lowercased, its canonical form
/// (RFC 3986 section 6.2.2.1), which `NSURL` leaves as written. An empty authority is dropped
/// (`file:///tmp` is `file:/tmp`), as `java.net.URL` writes it, so a URL item hashes as one
/// another CrossPaste desktop captured.
fn normalize_url(text: &str) -> Option<String> {
    let url = NSURL::URLWithString(&NSString::from_str(text))?;
    let scheme = url.scheme()?.to_string();
    let absolute = url.absoluteString()?.to_string();
    let rest = absolute.get(scheme.len()..)?;
    let rest = match rest.strip_prefix("://") {
        Some(path) if path.starts_with('/') => format!(":{path}"),
        _ => rest.to_owned(),
    };
    Some(format!("{}{rest}", scheme.to_ascii_lowercase()))
}

/// Returns `true` only when a `file://` `NSURL` targets the local host (empty host or
/// ASCII case-insensitive `localhost`). `NSURL(string: "file://otherhost/etc/passwd")`
/// still reports `isFileURL() == true` and returns `/etc/passwd` from `.path()`, so remote
/// authorities must be rejected explicitly.
fn is_local_file_url_host(url: &NSURL) -> bool {
    match url.host() {
        None => true,
        Some(host) => {
            let host = host.to_string();
            host.is_empty() || host.eq_ignore_ascii_case("localhost")
        }
    }
}

/// The local path of a `public.file-url` item, decoded, and its path-based URL, normalized.
/// Finder writes a file reference URL (`file:///.file/id=...`), which is resolved to the path it
/// stands for, as AWT's `x-java-url` gives it.
fn file_path_and_url(data: &[u8]) -> Option<(PathBuf, Option<String>)> {
    let url = NSURL::URLWithString(&NSString::from_str(&String::from_utf8_lossy(data)))?;
    if !url.isFileURL() || !is_local_file_url_host(&url) {
        return None;
    }
    let url = url.filePathURL()?;
    if !is_local_file_url_host(&url) {
        return None;
    }
    let path = PathBuf::from(url.path()?.to_string());
    let normalized = url
        .absoluteString()
        .and_then(|s| normalize_url(&s.to_string()));
    Some((path, normalized))
}

/// The item's PNG, else TIFF, else HEIF/HEIC (used natively by Apple Keynote shapes), when
/// within `max_bytes` and ImageIO decodes it.
fn item_image(item: &NSPasteboardItem, types: &[String], max_bytes: usize) -> Option<Vec<u8>> {
    [PNG, TIFF, HEIF, HEIC]
        .into_iter()
        .filter(|t| types.iter().any(|have| have == t))
        .filter_map(|t| match item_data_bounded(item, t, max_bytes) {
            BoundedRead::Data(data) => Some(data),
            BoundedRead::Missing | BoundedRead::Oversized => None,
        })
        .find(|data| super::image::decode(data).is_some())
}

fn has_image_type(types: &[String]) -> bool {
    types
        .iter()
        .any(|t| matches!(t.as_str(), PNG | TIFF | HEIF | HEIC))
}

fn has_non_image_readable_type(types: &[String]) -> bool {
    types.iter().any(|t| {
        matches!(
            t.as_str(),
            UTF8_TEXT | UTF16_TEXT | HTML | RTF | URL | FILE_URL
        ) || is_macos_wps_rtf_flavor(t)
    })
}

fn dict_string(dict: &NSDictionary<NSString, AnyObject>, key: &str) -> Option<String> {
    let value = dict.objectForKey(&NSString::from_str(key))?;
    let s = value.downcast::<NSString>().ok()?;
    let text = s.to_string();
    (!text.is_empty()).then_some(text)
}

/// Resolves an application bundle's display name matching Kotlin `MacosApi.swift`
/// `bundleDisplayName(bundle:url:)`:
/// `CFBundleDisplayName` (localized → info) → `CFBundleName` (localized → info) → filename stem.
fn bundle_display_name(bundle: &NSBundle, url: &NSURL) -> Option<String> {
    if let Some(localized) = bundle.localizedInfoDictionary()
        && let Some(name) = dict_string(&localized, "CFBundleDisplayName")
    {
        return Some(name);
    }
    if let Some(info) = bundle.infoDictionary()
        && let Some(name) = dict_string(&info, "CFBundleDisplayName")
    {
        return Some(name);
    }
    if let Some(localized) = bundle.localizedInfoDictionary()
        && let Some(name) = dict_string(&localized, "CFBundleName")
    {
        return Some(name);
    }
    if let Some(info) = bundle.infoDictionary()
        && let Some(name) = dict_string(&info, "CFBundleName")
    {
        return Some(name);
    }
    url.URLByDeletingPathExtension()
        .and_then(|u| u.lastPathComponent())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
}

/// Resolves a macOS bundle identifier to its localized application name matching Kotlin
/// `MacosApi.swift` `resolveAppName(forBundleIdentifier:)`.
fn resolve_app_name_for_bundle_id(bundle_id: &str) -> Option<String> {
    let bundle_ns = NSString::from_str(bundle_id);
    if let Some(running) =
        NSRunningApplication::runningApplicationsWithBundleIdentifier(&bundle_ns).firstObject()
        && let Some(name) = running.localizedName()
    {
        let text = name.to_string();
        if !text.is_empty() {
            return Some(text);
        }
    }
    let url = NSWorkspace::sharedWorkspace().URLForApplicationWithBundleIdentifier(&bundle_ns)?;
    let bundle = NSBundle::bundleWithURL(&url)?;
    bundle_display_name(&bundle, &url)
}

impl Pasteboard for MacosPasteboard {
    fn change_count(&self) -> i64 {
        autoreleasepool(|_| self.pasteboard().changeCount() as i64)
    }

    fn change(&self, known: i64) -> PasteboardChange {
        autoreleasepool(|_| {
            let pasteboard = self.pasteboard();
            let mut change = PasteboardChange {
                change_count: pasteboard.changeCount() as i64,
                remote: RemoteSource::Local,
                from_crosspaste: false,
                concealed: false,
                types: Vec::new(),
            };
            if change.change_count == known {
                return change;
            }
            let mut seen = HashSet::new();
            for item in pasteboard
                .pasteboardItems()
                .into_iter()
                .flat_map(|items| items.to_vec())
            {
                for data_type in item_types(&item) {
                    match data_type.as_str() {
                        REMOTE_CLIPBOARD => change.remote = RemoteSource::UniversalClipboard,
                        DEVICE_SYNC if change.remote == RemoteSource::Local => {
                            change.remote = RemoteSource::DeviceSync;
                        }
                        CROSSPASTE => change.from_crosspaste = true,
                        t if CONCEALED.contains(&t) => change.concealed = true,
                        _ => {}
                    }
                    if seen.insert(data_type.clone()) {
                        change.types.push(data_type);
                    }
                }
            }
            change
        })
    }

    fn read(&self) -> Option<PasteboardContents> {
        self.read_with_options(PasteboardReadOptions::default())
            .map(|snapshot| snapshot.contents)
    }

    fn can_skip_read(&self, change: &PasteboardChange, options: PasteboardReadOptions) -> bool {
        !options.include_image
            && has_image_type(&change.types)
            && !has_non_image_readable_type(&change.types)
    }

    fn read_with_options(&self, options: PasteboardReadOptions) -> Option<PasteboardSnapshot> {
        autoreleasepool(|_| {
            let max_bytes = options.max_read_bytes;
            let items = self.pasteboard().pasteboardItems()?;
            let mut has_type = false;
            let mut skipped_image = false;
            let mut has_carbon_native = false;
            let mut has_wps_rtf = false;
            let mut texts = Vec::new();
            let mut total_text_bytes: usize = 0;
            let mut text_overflowed = false;
            let (mut html, mut rtf, mut url, mut image) = (None, None, None, None);
            let (mut html_oversized, mut rtf_oversized, mut url_oversized) = (false, false, false);
            let (mut files, mut file_url) = (Vec::new(), None);
            for item in items.iter() {
                let types = item_types(&item);
                has_type |= !types.is_empty();
                if !has_carbon_native
                    && types
                        .iter()
                        .any(|t| canonical_from_macos_flavor(t).is_some())
                {
                    has_carbon_native = true;
                }
                if !has_wps_rtf && types.iter().any(|t| is_macos_wps_rtf_flavor(t)) {
                    has_wps_rtf = true;
                }
                if !text_overflowed && types.iter().any(|t| t == UTF8_TEXT || t == UTF16_TEXT) {
                    let sep = usize::from(!texts.is_empty());
                    match max_bytes.checked_sub(total_text_bytes.saturating_add(sep)) {
                        Some(remaining) => match item_text(&item, &types, remaining, max_bytes) {
                            BoundedText::Text(text) => {
                                let new_total = total_text_bytes
                                    .saturating_add(sep)
                                    .saturating_add(text.len());
                                if new_total > max_bytes {
                                    warn!(
                                        len = new_total,
                                        max_bytes,
                                        "macOS pasteboard combined text exceeded read limit; skipping"
                                    );
                                    texts.clear();
                                    text_overflowed = true;
                                } else {
                                    total_text_bytes = new_total;
                                    texts.push(text);
                                }
                            }
                            BoundedText::Oversized => {
                                texts.clear();
                                text_overflowed = true;
                            }
                            BoundedText::Missing => {}
                        },
                        None => {
                            warn!(
                                max_bytes,
                                "macOS pasteboard combined text exceeded read limit; skipping"
                            );
                            texts.clear();
                            text_overflowed = true;
                        }
                    }
                }
                let has = |data_type: &str| types.iter().any(|t| t == data_type);
                if html.is_none() && !html_oversized && has(HTML) {
                    match item_data_bounded(&item, HTML, max_bytes) {
                        BoundedRead::Data(d) => {
                            html = Some(String::from_utf8_lossy(&d).into_owned());
                        }
                        BoundedRead::Oversized => html_oversized = true,
                        BoundedRead::Missing => {}
                    }
                }
                if rtf.is_none() && !rtf_oversized && has(RTF) {
                    match item_data_bounded(&item, RTF, max_bytes) {
                        BoundedRead::Data(d) => {
                            rtf = Some(String::from_utf8_lossy(&d).into_owned());
                        }
                        BoundedRead::Oversized => rtf_oversized = true,
                        BoundedRead::Missing => {}
                    }
                }
                if url.is_none() && !url_oversized && has(URL) {
                    match item_data_bounded(&item, URL, max_bytes) {
                        BoundedRead::Data(d) => {
                            url = normalize_url(&String::from_utf8_lossy(&d));
                        }
                        BoundedRead::Oversized => url_oversized = true,
                        BoundedRead::Missing => {}
                    }
                }
                if has(FILE_URL)
                    && let BoundedRead::Data(data) = item_data_bounded(&item, FILE_URL, max_bytes)
                    && let Some((path, path_url)) = file_path_and_url(&data)
                {
                    if file_url.is_none() {
                        file_url = path_url;
                    }
                    files.push(path);
                }
                if options.include_image {
                    if image.is_none() {
                        image = item_image(&item, &types, max_bytes);
                    }
                } else if has_image_type(&types) {
                    skipped_image = true;
                }
            }
            if !has_type {
                return None;
            }
            let need_rtf_fallback = rtf.is_none() && !rtf_oversized && has_wps_rtf;
            let has_standard_non_file =
                html.is_some() || rtf.is_some() || !texts.is_empty() || image.is_some();
            let read_native = files.is_empty()
                && has_carbon_native
                && (has_standard_non_file || need_rtf_fallback);
            let native_flavors = if read_native || need_rtf_fallback {
                let carbon = carbon_pasteboard::read_native_flavors(
                    self.name.as_deref(),
                    read_native,
                    need_rtf_fallback,
                    max_bytes,
                );
                if rtf.is_none() {
                    rtf = carbon.rtf_fallback;
                }
                carbon.native_flavors
            } else {
                Vec::new()
            };
            let mut representations = Vec::new();
            representations.extend(html.map(Representation::Html));
            representations.extend(rtf.map(Representation::Rtf));
            if !texts.is_empty() {
                representations.push(Representation::Text(texts.join("\n")));
            }
            // As AWT's `x-java-url` flavor, a file URL stands for the first file when no item
            // has a URL of its own.
            representations.extend(url.or(file_url).map(Representation::Url));
            if !files.is_empty() {
                representations.push(Representation::Files(files));
            }
            representations.extend(image.map(Representation::Image));
            let has_attachable_content = representations.iter().any(|r| {
                matches!(
                    r,
                    Representation::Html(_)
                        | Representation::Rtf(_)
                        | Representation::Text(_)
                        | Representation::Image(_)
                )
            });
            if !native_flavors.is_empty() && has_attachable_content {
                representations.push(Representation::NativeFormats(native_flavors));
            }
            Some(PasteboardSnapshot {
                contents: PasteboardContents { representations },
                skipped_image,
            })
        })
    }

    fn active_app(&self) -> Option<ActiveApp> {
        autoreleasepool(|_| {
            let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
            // As Kotlin's `getCurrentActiveAppInfo`: an app without a bundle identifier is no
            // source.
            let bundle_id = app.bundleIdentifier()?.to_string();
            let name = app.localizedName()?.to_string();
            Some(ActiveApp { bundle_id, name })
        })
    }

    fn explicit_source(&self, expected_change_count: i64) -> Option<ActiveApp> {
        autoreleasepool(|_| {
            let pasteboard = self.pasteboard();
            if pasteboard.changeCount() as i64 != expected_change_count {
                return None;
            }
            let items = pasteboard.pasteboardItems()?;
            let source_type = NSString::from_str(PASTEBOARD_SOURCE);
            for item in items.iter() {
                let Some(raw) = item.stringForType(&source_type) else {
                    continue;
                };
                let bundle_id = raw.to_string();
                let bundle_id = bundle_id.trim();
                if bundle_id.is_empty() {
                    continue;
                }
                if let Some(name) = resolve_app_name_for_bundle_id(bundle_id) {
                    return Some(ActiveApp {
                        bundle_id: bundle_id.to_owned(),
                        name,
                    });
                }
            }
            None
        })
    }

    fn app_icon_png(&self, bundle_id: &str) -> Option<Vec<u8>> {
        autoreleasepool(|_| {
            let bundle_ns = NSString::from_str(bundle_id);
            let icon = NSRunningApplication::runningApplicationsWithBundleIdentifier(&bundle_ns)
                .firstObject()
                .and_then(|app| app.icon())
                .or_else(|| {
                    let workspace = NSWorkspace::sharedWorkspace();
                    let url = workspace.URLForApplicationWithBundleIdentifier(&bundle_ns)?;
                    let path = url.path()?;
                    Some(workspace.iconForFile(&path))
                })?;
            let tiff = icon.TIFFRepresentation()?;
            // SAFETY: `tiff` is an immutable `NSData` kept alive for the entire `encode_png` call.
            let bytes = unsafe { tiff.as_bytes_unchecked() };
            MacosImageWriter.encode_png(bytes)
        })
    }

    fn write(&self, contents: &PasteboardContents, local_only: bool) -> Option<i64> {
        autoreleasepool(|_| {
            let mut text: Option<&str> = None;
            let mut html: Option<&str> = None;
            let mut rtf: Option<&str> = None;
            let mut url: Option<&str> = None;
            let mut files: Option<&[PathBuf]> = None;
            let mut image: Option<&[u8]> = None;
            let mut native_flavors: Option<&[NativeClipboardFlavor]> = None;

            for rep in &contents.representations {
                match rep {
                    Representation::Text(s) => text = Some(s.as_str()),
                    Representation::Html(s) => html = Some(s.as_str()),
                    Representation::Rtf(s) => rtf = Some(s.as_str()),
                    Representation::Url(s) => url = Some(s.as_str()),
                    Representation::Files(paths) if !paths.is_empty() => {
                        files = Some(paths.as_slice());
                    }
                    Representation::Files(_) => {}
                    Representation::Image(bytes) if !bytes.is_empty() => {
                        image = Some(bytes.as_slice());
                    }
                    Representation::Image(_) => {}
                    Representation::NativeFormats(flavors) if !flavors.is_empty() => {
                        native_flavors = Some(flavors.as_slice());
                    }
                    Representation::NativeFormats(_) => {}
                }
            }

            let mut expanded_native: Vec<(&str, &[u8])> = Vec::new();
            if let Some(flavors) = native_flavors {
                let mut seen_macos_flavors = HashSet::new();
                for flavor in flavors {
                    for macos_type in macos_flavors_for_canonical(&flavor.format_id) {
                        if seen_macos_flavors.insert(macos_type) {
                            expanded_native.push((macos_type, flavor.data.as_slice()));
                        }
                    }
                }
            }

            let has_non_file = text.is_some()
                || html.is_some()
                || rtf.is_some()
                || url.is_some()
                || image.is_some()
                || !expanded_native.is_empty();
            if files.is_none() && !has_non_file {
                return None;
            }

            if files.is_none() && !expanded_native.is_empty() {
                // Anchor the pasteboard handle via AppKit first so private named pasteboards stay
                // alive in `pboardd` across the Carbon `PasteboardRef` open/drop cycle.
                let pasteboard = self.pasteboard();
                let mut carbon_flavors: Vec<(&str, &[u8])> = expanded_native;
                if let Some(html) = html {
                    carbon_flavors.push((HTML, html.as_bytes()));
                }
                if let Some(rtf) = rtf {
                    carbon_flavors.push((RTF, rtf.as_bytes()));
                }
                if let Some(text) = text {
                    carbon_flavors.push((UTF8_TEXT, text.as_bytes()));
                }
                if let Some(url) = url {
                    carbon_flavors.push((URL, url.as_bytes()));
                }
                if let Some(image) = image {
                    carbon_flavors.push((PNG, image));
                }
                if local_only {
                    carbon_flavors.push((CROSSPASTE, &[]));
                }
                if !carbon_pasteboard::write_single_item(self.name.as_deref(), &carbon_flavors) {
                    return None;
                }
                return Some(pasteboard.changeCount() as i64);
            }

            let populate_primary = |item: &NSPasteboardItem| {
                if let Some(html) = html {
                    item.setData_forType(
                        &NSData::with_bytes(html.as_bytes()),
                        &NSString::from_str(HTML),
                    );
                }
                if let Some(rtf) = rtf {
                    item.setData_forType(
                        &NSData::with_bytes(rtf.as_bytes()),
                        &NSString::from_str(RTF),
                    );
                }
                if let Some(text) = text {
                    item.setData_forType(
                        &NSData::with_bytes(text.as_bytes()),
                        &NSString::from_str(UTF8_TEXT),
                    );
                }
                if let Some(url) = url {
                    item.setData_forType(
                        &NSData::with_bytes(url.as_bytes()),
                        &NSString::from_str(URL),
                    );
                }
                if let Some(image) = image {
                    item.setData_forType(&NSData::with_bytes(image), &NSString::from_str(PNG));
                }
            };

            let mark_local_only = |item: &NSPasteboardItem| {
                if local_only {
                    item.setData_forType(&NSData::new(), &NSString::from_str(CROSSPASTE));
                }
            };

            let mut objects: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = Vec::new();
            if let Some(paths) = files {
                for path in paths {
                    let Some(path_str) = path.to_str() else {
                        continue;
                    };
                    let file_url = NSURL::fileURLWithPath(&NSString::from_str(path_str));
                    let Some(abs_url) = file_url.absoluteString() else {
                        continue;
                    };
                    let item = NSPasteboardItem::new();
                    item.setString_forType(&abs_url, &NSString::from_str(FILE_URL));
                    if objects.is_empty() {
                        populate_primary(&item);
                    }
                    mark_local_only(&item);
                    objects.push(ProtocolObject::from_retained(item));
                }
                if objects.is_empty() && has_non_file {
                    let item = NSPasteboardItem::new();
                    populate_primary(&item);
                    mark_local_only(&item);
                    objects.push(ProtocolObject::from_retained(item));
                }
            } else {
                let item = NSPasteboardItem::new();
                populate_primary(&item);
                mark_local_only(&item);
                objects.push(ProtocolObject::from_retained(item));
            }

            if objects.is_empty() {
                return None;
            }

            let pasteboard = self.pasteboard();
            pasteboard.clearContents();
            if !pasteboard.writeObjects(&NSArray::from_retained_slice(&objects)) {
                return None;
            }
            Some(pasteboard.changeCount() as i64)
        })
    }

    fn clear_if_unchanged(&self, expected_change_count: i64) -> ClearClipboardOutcome {
        autoreleasepool(|_| {
            let pasteboard = self.pasteboard();
            if pasteboard.changeCount() as i64 != expected_change_count {
                return ClearClipboardOutcome::Changed;
            }
            // `clearContents()` returns the exact changeCount produced by our clear, avoiding a
            // second `changeCount` read that could race with another app copying right after clear.
            ClearClipboardOutcome::Cleared(pasteboard.clearContents() as i64)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// Serializes tests calling Carbon HIServices `Pasteboard*` APIs, which share process-global
    /// state with AppKit's pasteboard cache.
    static CARBON_TEST_LOCK: Mutex<()> = Mutex::new(());

    impl MacosPasteboard {
        /// Replaces the content with these items, each a list of (type, data), and returns the new
        /// change count. Written from this process, AppKit serves some conversions itself (plain
        /// text for RTF-only content), so cross-process tests write through
        /// `tools/fixture-gen/pasteboard.js` instead.
        fn set_items(&self, items: &[Vec<(String, Vec<u8>)>]) -> Option<i64> {
            autoreleasepool(|_| {
                let pasteboard = self.pasteboard();
                pasteboard.clearContents();
                let objects: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = items
                    .iter()
                    .map(|entries| {
                        let item = NSPasteboardItem::new();
                        for (data_type, data) in entries {
                            item.setData_forType(
                                &NSData::with_bytes(data),
                                &NSString::from_str(data_type),
                            );
                        }
                        ProtocolObject::from_retained(item)
                    })
                    .collect();
                if !objects.is_empty()
                    && !pasteboard.writeObjects(&NSArray::from_retained_slice(&objects))
                {
                    return None;
                }
                Some(pasteboard.changeCount() as i64)
            })
        }
    }

    fn with_pasteboard(test: impl FnOnce(&MacosPasteboard)) {
        let name = format!("com.crosspaste.test.{}", uuid_like());
        let pasteboard = MacosPasteboard::named(&name);
        test(&pasteboard);
        pasteboard.release();
    }

    fn uuid_like() -> String {
        use std::time::{SystemTime, UNIX_EPOCH};
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        format!("{nanos}.{:?}", std::thread::current().id())
    }

    fn entry(data_type: &str, data: &[u8]) -> (String, Vec<u8>) {
        (data_type.to_owned(), data.to_vec())
    }

    #[test]
    fn reads_text_html_rtf_and_url_of_one_item() {
        with_pasteboard(|pasteboard| {
            pasteboard
                .set_items(&[vec![
                    entry(URL, b"https://example.com/a b"),
                    entry(HTML, b"<b>x</b>"),
                    entry(RTF, b"{\\rtf1 x}"),
                    entry(UTF8_TEXT, b"x"),
                ]])
                .unwrap();
            let contents = pasteboard.read().unwrap();
            assert_eq!(
                contents.representations,
                vec![
                    Representation::Html("<b>x</b>".into()),
                    Representation::Rtf("{\\rtf1 x}".into()),
                    Representation::Text("x".into()),
                    Representation::Url("https://example.com/a%20b".into()),
                ]
            );
        });
    }

    #[test]
    fn joins_the_text_of_every_item() {
        with_pasteboard(|pasteboard| {
            pasteboard
                .set_items(&[
                    vec![entry(UTF8_TEXT, b"first")],
                    vec![entry(UTF16_TEXT, &[0x73, 0, 0x65, 0, 0x63, 0])],
                ])
                .unwrap();
            assert_eq!(
                pasteboard.read().unwrap().representations,
                vec![Representation::Text("first\nsec".into())]
            );
        });
    }

    #[test]
    fn detects_the_markers_only_when_the_count_moved() {
        with_pasteboard(|pasteboard| {
            let count = pasteboard
                .set_items(&[vec![
                    entry(UTF8_TEXT, b"secret"),
                    entry("org.nspasteboard.ConcealedType", b""),
                    entry(REMOTE_CLIPBOARD, b""),
                ]])
                .unwrap();
            let change = pasteboard.change(count - 1);
            assert_eq!(change.change_count, count);
            assert!(change.concealed);
            assert_eq!(change.remote, RemoteSource::UniversalClipboard);
            assert!(!change.from_crosspaste);
            assert!(change.types.iter().any(|t| t == UTF8_TEXT));
            assert!(
                change
                    .types
                    .iter()
                    .any(|t| t == "org.nspasteboard.ConcealedType")
            );
            assert!(change.types.iter().any(|t| t == REMOTE_CLIPBOARD));
            let unchanged = pasteboard.change(count);
            assert!(!unchanged.concealed);
            assert_eq!(unchanged.remote, RemoteSource::Local);
            assert!(unchanged.types.is_empty());
        });
    }

    #[test]
    fn explicit_source_resolves_bundle_id_and_guards_change_count() {
        with_pasteboard(|pasteboard| {
            let count = pasteboard
                .set_items(&[vec![
                    entry(UTF8_TEXT, b"hello"),
                    entry(PASTEBOARD_SOURCE, b"  com.apple.finder \n"),
                ]])
                .unwrap();

            let change = pasteboard.change(count - 1);
            assert!(change.types.iter().any(|t| t == PASTEBOARD_SOURCE));

            // Stale change count returns None to avoid attributing the wrong write.
            assert_eq!(pasteboard.explicit_source(count - 1), None);

            // Matching change count resolves the bundle identifier to Finder.
            let resolved = pasteboard
                .explicit_source(count)
                .expect("Finder bundle should resolve");
            assert_eq!(resolved.bundle_id, "com.apple.finder");
            assert!(!resolved.name.is_empty());

            // Unknown or empty bundle identifiers return None so callers fall back cleanly.
            let unknown_count = pasteboard
                .set_items(&[vec![
                    entry(UTF8_TEXT, b"hello"),
                    entry(PASTEBOARD_SOURCE, b"com.crosspaste.nonexistent.bundle.id"),
                ]])
                .unwrap();
            assert_eq!(pasteboard.explicit_source(unknown_count), None);
        });
    }

    #[test]
    fn an_empty_pasteboard_has_no_contents_and_unknown_types_have_no_representation() {
        with_pasteboard(|pasteboard| {
            pasteboard.set_items(&[]).unwrap();
            assert_eq!(pasteboard.read(), None);
            pasteboard
                .set_items(&[vec![entry("com.example.private", b"x")]])
                .unwrap();
            assert_eq!(pasteboard.read(), Some(PasteboardContents::default()));
        });
    }

    #[test]
    fn a_file_reference_url_resolves_to_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(dir.path()).unwrap();
        let file = dir.join("a b.txt");
        std::fs::write(&file, "x").unwrap();
        let expected_url = format!("file:{}", file.display()).replace(' ', "%20");

        let url = NSURL::fileURLWithPath(&NSString::from_str(file.to_str().unwrap()));
        let reference = url.fileReferenceURL().unwrap().absoluteString().unwrap();
        assert!(reference.to_string().starts_with("file:///.file/id="));
        for data in [
            reference.to_string(),
            url.absoluteString().unwrap().to_string(),
        ] {
            let (path, path_url) = file_path_and_url(data.as_bytes()).unwrap();
            assert_eq!(path, file);
            assert_eq!(path_url.as_deref(), Some(expected_url.as_str()));
        }
        assert_eq!(file_path_and_url(b"https://example.com/a"), None);
    }

    #[test]
    fn a_url_that_is_not_absolute_is_dropped() {
        assert_eq!(normalize_url("not a url"), None);
        assert_eq!(
            normalize_url("file:///tmp/a%20b").as_deref(),
            Some("file:/tmp/a%20b")
        );
        assert_eq!(
            normalize_url("file://host/a").as_deref(),
            Some("file://host/a")
        );
        assert_eq!(
            normalize_url("HTTPS://EXAMPLE.COM/Path").as_deref(),
            Some("https://EXAMPLE.COM/Path")
        );
    }

    #[test]
    fn reads_files_and_images() {
        let png = super::super::image::tests_support::sample("png");
        let tiff = super::super::image::tests_support::sample("tiff");
        with_pasteboard(|pasteboard| {
            pasteboard
                .set_items(&[
                    vec![
                        entry(FILE_URL, b"file:///tmp/a%20b.txt"),
                        entry(UTF8_TEXT, b"a b.txt"),
                        entry(TIFF, &tiff),
                    ],
                    vec![entry(FILE_URL, b"file:///tmp/c.png"), entry(PNG, b"junk")],
                ])
                .unwrap();
            assert_eq!(
                pasteboard.read().unwrap().representations,
                vec![
                    Representation::Text("a b.txt".into()),
                    Representation::Url("file:/tmp/a%20b.txt".into()),
                    Representation::Files(vec!["/tmp/a b.txt".into(), "/tmp/c.png".into()]),
                    Representation::Image(tiff.clone()),
                ]
            );
            pasteboard
                .set_items(&[vec![entry(PNG, &png), entry(TIFF, &tiff)]])
                .unwrap();
            assert_eq!(
                pasteboard.read().unwrap().representations,
                vec![Representation::Image(png.clone())]
            );
            pasteboard.set_items(&[vec![entry(PNG, b"junk")]]).unwrap();
            assert_eq!(pasteboard.read(), Some(PasteboardContents::default()));
        });
    }

    #[test]
    fn utf16_follows_its_byte_order_mark() {
        assert_eq!(decode_utf16(&[0xFE, 0xFF, 0, 0x61]), "a");
        assert_eq!(decode_utf16(&[0xFF, 0xFE, 0x61, 0]), "a");
        assert_eq!(decode_utf16(&[0x61, 0]), "a");
    }

    #[test]
    fn writes_text_html_rtf_and_url_and_marks_local_only() {
        with_pasteboard(|pasteboard| {
            let contents = PasteboardContents {
                representations: vec![
                    Representation::Html("<b>hello</b>".into()),
                    Representation::Rtf("{\\rtf1 hello}".into()),
                    Representation::Text("hello".into()),
                    Representation::Url("https://example.com/a%20b".into()),
                ],
            };
            let count = pasteboard.write(&contents, true).unwrap();
            let change = pasteboard.change(count - 1);
            assert_eq!(change.change_count, count);
            assert!(change.from_crosspaste);
            assert!(!change.concealed);
            assert_eq!(change.remote, RemoteSource::Local);
            assert_eq!(pasteboard.read(), Some(contents.clone()));

            let shared_count = pasteboard.write(&contents, false).unwrap();
            assert!(shared_count > count);
            let shared_change = pasteboard.change(count);
            assert!(!shared_change.from_crosspaste);
        });
    }

    #[test]
    fn writes_multiple_files_and_images_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(dir.path()).unwrap();
        let first = dir.join("a b.txt");
        let second = dir.join("测试.png");
        std::fs::write(&first, "one").unwrap();
        std::fs::write(&second, "two").unwrap();
        let png = super::super::image::tests_support::sample("png");

        with_pasteboard(|pasteboard| {
            let contents = PasteboardContents {
                representations: vec![
                    Representation::Files(vec![first.clone(), second.clone()]),
                    Representation::Text("a b.txt\n测试.png".into()),
                    Representation::Image(png.clone()),
                ],
            };
            let count = pasteboard.write(&contents, true).unwrap();
            assert!(pasteboard.change(count - 1).from_crosspaste);

            let read = pasteboard.read().unwrap();
            assert!(
                read.representations
                    .contains(&Representation::Text("a b.txt\n测试.png".into()))
            );
            assert!(
                read.representations
                    .contains(&Representation::Files(vec![first, second]))
            );
            assert!(read.representations.contains(&Representation::Image(png)));
        });
    }

    #[test]
    fn writing_empty_contents_returns_none() {
        with_pasteboard(|pasteboard| {
            assert_eq!(pasteboard.write(&PasteboardContents::default(), true), None);
            assert_eq!(
                pasteboard.write(
                    &PasteboardContents {
                        representations: vec![Representation::Files(Vec::new())],
                    },
                    true
                ),
                None
            );
        });
    }

    #[test]
    fn app_icon_png_renders_running_app_icon_and_skips_missing_bundle() {
        let pasteboard = MacosPasteboard::general();
        assert_eq!(
            pasteboard.app_icon_png("com.crosspaste.nonexistent.bundle.id"),
            None
        );
        // Finder is always running on a desktop macOS session; if running, its icon must encode
        // to valid PNG bytes.
        let finder_running = autoreleasepool(|_| {
            NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(
                "com.apple.finder",
            ))
            .firstObject()
            .is_some()
        });
        if finder_running {
            let png = pasteboard
                .app_icon_png("com.apple.finder")
                .expect("Finder icon should encode to PNG");
            assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
            assert!(crate::macos::image::image_size(&png).is_some());
        } else {
            eprintln!("skipping live Finder icon assertion: com.apple.finder is not running");
        }
    }

    #[test]
    fn file_path_and_url_rejects_remote_file_url_hosts() {
        autoreleasepool(|_| {
            assert_eq!(file_path_and_url(b"file://otherhost/etc/passwd"), None);
            assert_eq!(file_path_and_url(b"file://192.168.1.5/share/a.txt"), None);
            assert_eq!(file_path_and_url(b"https://example.com/a.txt"), None);

            let (local_path, _) =
                file_path_and_url(b"file:///tmp/crosspaste-local-check.txt").expect("local file");
            assert_eq!(local_path, PathBuf::from("/tmp/crosspaste-local-check.txt"));

            let (localhost_path, _) =
                file_path_and_url(b"file://LOCALHOST/tmp/crosspaste-local-check.txt")
                    .expect("localhost file");
            assert_eq!(
                localhost_path,
                PathBuf::from("/tmp/crosspaste-local-check.txt")
            );
        });
    }

    #[test]
    fn read_options_skip_image_only_and_mixed_image_payloads() {
        let png = super::super::image::tests_support::sample("png");
        let skip_image = PasteboardReadOptions {
            include_image: false,
            ..PasteboardReadOptions::default()
        };

        with_pasteboard(|pasteboard| {
            // Image-only clipboard: can_skip_read short-circuits before reading.
            let count = pasteboard
                .write(
                    &PasteboardContents {
                        representations: vec![Representation::Image(png.clone())],
                    },
                    false,
                )
                .unwrap();
            let change = pasteboard.change(count - 1);
            assert!(pasteboard.can_skip_read(&change, skip_image));
            assert!(!pasteboard.can_skip_read(&change, PasteboardReadOptions::default()));

            let skipped = pasteboard.read_with_options(skip_image).unwrap();
            assert!(skipped.skipped_image);
            assert!(skipped.contents.representations.is_empty());

            // Mixed HTML + Image clipboard: can_skip_read is false, image bytes are skipped, HTML stays.
            let mixed_count = pasteboard
                .write(
                    &PasteboardContents {
                        representations: vec![
                            Representation::Html("<p>hi</p>".into()),
                            Representation::Image(png),
                        ],
                    },
                    false,
                )
                .unwrap();
            let mixed_change = pasteboard.change(mixed_count - 1);
            assert!(!pasteboard.can_skip_read(&mixed_change, skip_image));

            let mixed = pasteboard.read_with_options(skip_image).unwrap();
            assert!(mixed.skipped_image);
            assert_eq!(
                mixed.contents.representations,
                vec![Representation::Html("<p>hi</p>".into())]
            );
        });
    }

    #[test]
    fn carbon_roundtrips_wps_non_uti_flavors_iwork_bundle_and_wps_rtf_fallback() {
        let _carbon_lock = CARBON_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let png = super::super::image::tests_support::sample("png");
        let gvml = b"PK\x03\x04wps-gvml-shape-payload";

        with_pasteboard(|pasteboard| {
            // Anchor the private named pasteboard in AppKit's cache before simulating an external
            // Carbon writer, matching the permanent lifetime of the system general pasteboard.
            let _ = pasteboard.change_count();
            // 1. Simulate WPS Presentation copying shapes via Carbon Pasteboard (non-UTI flavor).
            assert!(carbon_pasteboard::write_single_item(
                pasteboard.name.as_deref(),
                &[
                    ("com.trolltech.anymime.Art::GVML ClipFormat", gvml),
                    (PNG, &png),
                ],
            ));
            let captured = pasteboard.read().expect("WPS clipboard should read");
            assert!(
                captured
                    .representations
                    .contains(&Representation::Image(png.clone()))
            );
            assert_eq!(
                captured.native_flavors(),
                &[NativeClipboardFlavor {
                    format_id: crate::native_formats::OFFICE_GVML.to_owned(),
                    data: gvml.to_vec(),
                }]
            );

            // 2. Write back through MacosPasteboard::write (local_only = true): must mark
            //    `com.crosspaste`, keep PNG readable, and emit BOTH WPS and Microsoft flavors.
            let prev = pasteboard.change_count();
            let written_count = pasteboard
                .write(&captured, true)
                .expect("native format write should succeed");
            assert_ne!(written_count, prev);
            let change = pasteboard.change(prev);
            assert_eq!(change.change_count, written_count);
            assert!(change.from_crosspaste);
            assert!(
                change
                    .types
                    .iter()
                    .any(|t| t == "com.trolltech.anymime.Art::GVML ClipFormat")
            );
            assert!(
                change
                    .types
                    .iter()
                    .any(|t| t == "com.microsoft.Art--GVML-ClipFormat")
            );

            let reread = pasteboard
                .read()
                .expect("written native paste should reread");
            assert!(
                reread
                    .representations
                    .contains(&Representation::Image(png.clone()))
            );
            assert_eq!(reread.native_flavors(), captured.native_flavors());

            // 3. Apple iWork bundle (including zero-byte state marker) round-trips intact.
            let iwork_contents = PasteboardContents {
                representations: vec![
                    Representation::Image(png.clone()),
                    Representation::NativeFormats(vec![
                        NativeClipboardFlavor {
                            format_id: crate::native_formats::MACOS_IWORK_NATIVE_DATA_CANONICAL
                                .to_owned(),
                            data: b"iwork-proto".to_vec(),
                        },
                        NativeClipboardFlavor {
                            format_id: "macos:com.apple.iWork.pasteboardState.hasNativeTypes"
                                .to_owned(),
                            data: Vec::new(),
                        },
                    ]),
                ],
            };
            pasteboard
                .write(&iwork_contents, true)
                .expect("iWork write should succeed");
            let iwork_read = pasteboard.read().expect("iWork read should succeed");
            assert_eq!(iwork_read.native_flavors(), iwork_contents.native_flavors());

            // 4. WPS Qt RTF fallback (`com.trolltech.anymime.Rich Text Format` without `public.rtf`).
            assert!(carbon_pasteboard::write_single_item(
                pasteboard.name.as_deref(),
                &[
                    (
                        "com.trolltech.anymime.Rich Text Format",
                        b"{\\rtf1\\ansi hello}\0",
                    ),
                    (UTF8_TEXT, b"hello"),
                ],
            ));
            let rtf_read = pasteboard.read().expect("WPS RTF clipboard should read");
            assert!(
                rtf_read
                    .representations
                    .contains(&Representation::Rtf("{\\rtf1\\ansi hello}".into()))
            );
        });
    }

    #[test]
    fn read_options_rejects_oversized_payloads_before_copying() {
        let png = super::super::image::tests_support::sample("png");
        assert!(png.len() > 32, "sample PNG should exceed 32-byte test cap");

        with_pasteboard(|pasteboard| {
            // 1. All representations over the limit return an empty snapshot (not None, so capture
            //    does not enter the empty-clipboard retry loop).
            pasteboard
                .set_items(&[vec![
                    entry(UTF8_TEXT, &[b'a'; 128]),
                    entry(HTML, &[b'b'; 128]),
                    entry(RTF, &[b'c'; 128]),
                    entry(
                        URL,
                        format!("https://example.com/{}", "x".repeat(128)).as_bytes(),
                    ),
                    entry(PNG, &png),
                ]])
                .unwrap();
            let tight = PasteboardReadOptions {
                include_image: true,
                max_read_bytes: 32,
            };
            let snapshot = pasteboard
                .read_with_options(tight)
                .expect("oversized pasteboard should return empty snapshot, not None");
            assert!(snapshot.contents.representations.is_empty());

            // 2. Exact boundary: len == max_read_bytes is accepted; len == max_read_bytes + 1 is rejected.
            pasteboard
                .set_items(&[vec![
                    entry(UTF8_TEXT, &[b'x'; 32]),
                    entry(HTML, &[b'y'; 33]),
                    entry(RTF, b"{\\rtf1 ok}"),
                ]])
                .unwrap();
            let boundary = pasteboard.read_with_options(tight).unwrap();
            assert_eq!(
                boundary.contents.representations,
                vec![
                    Representation::Rtf("{\\rtf1 ok}".into()),
                    Representation::Text("x".repeat(32)),
                ]
            );

            // 3. UTF-16 text over raw byte limit is rejected (test both on a standalone
            //    NSPasteboardItem without AppKit's auto-synthesized UTF-8 conversion and on the
            //    pasteboard with a string whose UTF-8 representation also exceeds the cap).
            let utf16_17_chars: Vec<u8> = "abcdefghijklmnopq"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect();
            assert_eq!(utf16_17_chars.len(), 34);
            autoreleasepool(|_| {
                let item = NSPasteboardItem::new();
                item.setData_forType(
                    &NSData::with_bytes(&utf16_17_chars),
                    &NSString::from_str(UTF16_TEXT),
                );
                let types = item_types(&item);
                assert!(matches!(
                    item_text(&item, &types, 32, 32),
                    BoundedText::Oversized
                ));
                assert!(matches!(
                    item_text(&item, &types, 34, 34),
                    BoundedText::Text(ref t) if t == "abcdefghijklmnopq"
                ));
            });
            let utf16_33_chars: Vec<u8> = "a"
                .repeat(33)
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect();
            pasteboard
                .set_items(&[vec![entry(UTF16_TEXT, &utf16_33_chars)]])
                .unwrap();
            assert!(
                pasteboard
                    .read_with_options(tight)
                    .unwrap()
                    .contents
                    .representations
                    .is_empty()
            );

            // 4. Multi-item cumulative text overflow drops the whole Text representation rather
            //    than silently returning truncated partial text.
            pasteboard
                .set_items(&[
                    vec![entry(UTF8_TEXT, b"12345")],
                    vec![entry(UTF8_TEXT, b"67890")],
                ])
                .unwrap();
            let limit_10 = PasteboardReadOptions {
                include_image: true,
                max_read_bytes: 10,
            };
            assert!(
                pasteboard
                    .read_with_options(limit_10)
                    .unwrap()
                    .contents
                    .representations
                    .is_empty(),
                "5 + 1 ('\\n') + 5 = 11 bytes must reject combined text at limit 10"
            );
            let limit_11 = PasteboardReadOptions {
                include_image: true,
                max_read_bytes: 11,
            };
            assert_eq!(
                pasteboard
                    .read_with_options(limit_11)
                    .unwrap()
                    .contents
                    .representations,
                vec![Representation::Text("12345\n67890".into())]
            );

            // 5. Carbon WPS RTF fallback respects max_read_bytes, and oversized `public.rtf` does
            //    not silently fall back to Carbon WPS RTF.
            let _carbon_lock = CARBON_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _ = pasteboard.change_count();
            let big_rtf = format!("{{\\rtf1 {}}}", "z".repeat(64));
            assert!(carbon_pasteboard::write_single_item(
                pasteboard.name.as_deref(),
                &[
                    ("com.trolltech.anymime.Rich Text Format", big_rtf.as_bytes()),
                    (UTF8_TEXT, b"small"),
                ],
            ));
            let wps_over = pasteboard.read_with_options(tight).unwrap();
            assert_eq!(
                wps_over.contents.representations,
                vec![Representation::Text("small".into())]
            );

            assert!(carbon_pasteboard::write_single_item(
                pasteboard.name.as_deref(),
                &[
                    (RTF, big_rtf.as_bytes()),
                    ("com.trolltech.anymime.Rich Text Format", b"{\\rtf1 tiny}"),
                    (UTF8_TEXT, b"small"),
                ],
            ));
            let rtf_no_fallback = pasteboard.read_with_options(tight).unwrap();
            assert_eq!(
                rtf_no_fallback.contents.representations,
                vec![Representation::Text("small".into())]
            );
        });
    }

    #[test]
    fn pasteboard_rejects_image_pixel_bomb_while_keeping_companion_text() {
        let bomb_png = super::super::image::tests_support::valid_zero_png(16_385, 16_384);
        with_pasteboard(|pasteboard| {
            pasteboard
                .set_items(&[vec![entry(PNG, &bomb_png), entry(UTF8_TEXT, b"caption")]])
                .unwrap();
            let contents = pasteboard.read().expect("companion text should still read");
            assert_eq!(
                contents.representations,
                vec![Representation::Text("caption".into())]
            );
        });
    }

    #[test]
    fn clear_if_unchanged_clears_only_when_change_count_matches() {
        with_pasteboard(|pasteboard| {
            let count1 = pasteboard
                .set_items(&[vec![entry(UTF8_TEXT, b"2fa-482910")]])
                .unwrap();
            // Mismatched expected count must leave clipboard intact.
            assert_eq!(
                pasteboard.clear_if_unchanged(count1 - 1),
                ClearClipboardOutcome::Changed
            );
            assert_eq!(
                pasteboard.read().unwrap().representations,
                vec![Representation::Text("2fa-482910".into())]
            );

            // Matching expected count clears clipboard and returns the exact clearContents() count.
            let ClearClipboardOutcome::Cleared(cleared_count) =
                pasteboard.clear_if_unchanged(count1)
            else {
                panic!("matching change_count should clear pasteboard");
            };
            assert_ne!(cleared_count, count1);
            assert_eq!(pasteboard.change_count(), cleared_count);
            assert!(pasteboard.read().is_none());

            // A subsequent write advances change_count past the returned clear count so capture
            // never confuses it with our own clear.
            let count2 = pasteboard
                .set_items(&[vec![entry(UTF8_TEXT, b"after-clear")]])
                .unwrap();
            assert_eq!(count2, cleared_count + 1);
            assert_eq!(
                pasteboard.read().unwrap().representations,
                vec![Representation::Text("after-clear".into())]
            );
        });
    }
}
