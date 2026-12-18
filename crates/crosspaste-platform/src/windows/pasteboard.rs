//! The Windows system clipboard through Win32 DataExchange APIs.
//!
//! - Real-time monitoring via a message-only window (`HWND_MESSAGE`) +
//!   `AddClipboardFormatListener` (`WM_CLIPBOARDUPDATE`), sampling the source application at event
//!   time so fast focus changes after a copy still attribute to the right app.
//! - Password manager secret detection matching Kotlin `PasswordManagerHints.isConcealedOnWindows`:
//!   `ExcludeClipboardContentFromMonitorProcessing`, `Clipboard Viewer Ignore`, and
//!   `CanIncludeInClipboardHistory` (DWORD `0`, fail-safe on open failure).
//! - Multi-format reading and atomic eager writing across `CF_UNICODETEXT` / `CF_TEXT`,
//!   `HTML Format` (`CF_HTML`), `Rich Text Format`, `UniformResourceLocatorW` /
//!   `UniformResourceLocator`, `CF_HDROP`, `"PNG"`, `CF_DIBV5`, `CF_DIB`, and `CF_TIFF`, plus
//!   the `"CrossPaste"` marker when `local_only` is true.

use std::ffi::OsString;
use std::mem::size_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tracing::{debug, warn};
use windows::Win32::Foundation::{
    GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::Globalization::{
    CP_ACP, GetUserDefaultLCID, MultiByteToWideChar, WideCharToMultiByte,
};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, CountClipboardFormats, EmptyClipboard,
    GetClipboardData, GetClipboardOwner, GetClipboardSequenceNumber, IsClipboardFormatAvailable,
    OpenClipboard, RegisterClipboardFormatW, RemoveClipboardFormatListener, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{
    CF_DIB, CF_DIBV5, CF_HDROP, CF_LOCALE, CF_TEXT, CF_TIFF, CF_UNICODETEXT,
};
use windows::Win32::UI::Shell::{DROPFILES, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
    GetMessageW, GetWindowLongPtrW, HWND_MESSAGE, MSG, PostMessageW, PostQuitMessage,
    RegisterClassW, SetWindowLongPtrW, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_CLIPBOARDUPDATE, WM_CLOSE, WM_DESTROY, WM_NCCREATE, WM_NCDESTROY, WNDCLASSW,
};
use windows::core::{PCSTR, PCWSTR, w};

use crate::image::ImageWriter;
use crate::pasteboard::markers::{
    RUSTDESK_OWNER_FORMAT, WINDOWS_CAN_INCLUDE_IN_HISTORY, WINDOWS_CLIPBOARD_VIEWER_IGNORE,
    WINDOWS_CROSSPASTE_FORMAT, WINDOWS_EXCLUDE_FROM_MONITORING,
};
use crate::pasteboard::{
    ActiveApp, Pasteboard, PasteboardChange, PasteboardContents, RemoteSource, Representation,
};

use super::app_icon::extract_app_icon_png;
use super::cf_html::{decode_cf_html, encode_cf_html};
use super::dib::{decode_dib_32bpp, dib_to_bmp_file, rgba_to_dibv5};
use super::image::{WindowsImageWriter, can_decode, encode_rgba_to_png};
use super::process::{AppNameCache, resolve_active_app};

/// Retry timing matching Kotlin `Win32ClipboardFormatProbe.openClipboardWithRetry`.
const OPEN_TIMEOUT: Duration = Duration::from_millis(1000);
const OPEN_INITIAL_RETRY: Duration = Duration::from_millis(20);
const OPEN_MAX_RETRY: Duration = Duration::from_millis(200);

/// Cached Win32 registered clipboard format IDs.
struct FormatIds {
    html: u32,
    rtf: u32,
    png: u32,
    url_w: u32,
    url_a: u32,
    crosspaste: u32,
    rustdesk_owner: u32,
    exclude_from_monitor: u32,
    clipboard_viewer_ignore: u32,
    can_include_in_history: u32,
}

impl FormatIds {
    fn get() -> &'static Self {
        static FORMATS: OnceLock<FormatIds> = OnceLock::new();
        FORMATS.get_or_init(|| {
            // SAFETY: Each argument is a static NUL-terminated UTF-16 string.
            unsafe {
                Self {
                    html: RegisterClipboardFormatW(w!("HTML Format")),
                    rtf: RegisterClipboardFormatW(w!("Rich Text Format")),
                    png: RegisterClipboardFormatW(w!("PNG")),
                    url_w: RegisterClipboardFormatW(w!("UniformResourceLocatorW")),
                    url_a: RegisterClipboardFormatW(w!("UniformResourceLocator")),
                    crosspaste: RegisterClipboardFormatW(w!("CrossPaste")),
                    rustdesk_owner: RegisterClipboardFormatW(w!("dyn.com.rustdesk.owner")),
                    exclude_from_monitor: RegisterClipboardFormatW(w!(
                        "ExcludeClipboardContentFromMonitorProcessing"
                    )),
                    clipboard_viewer_ignore: RegisterClipboardFormatW(w!(
                        "Clipboard Viewer Ignore"
                    )),
                    can_include_in_history: RegisterClipboardFormatW(w!(
                        "CanIncludeInClipboardHistory"
                    )),
                }
            }
        })
    }
}

/// The Windows system clipboard.
pub struct WindowsPasteboard {
    app_name_cache: Arc<Mutex<AppNameCache>>,
    /// Most recent `(sequence_number, ActiveApp)` sampled inside `WM_CLIPBOARDUPDATE`.
    last_event_source: Arc<Mutex<Option<(i64, ActiveApp)>>>,
}

impl WindowsPasteboard {
    pub fn system() -> Self {
        Self {
            app_name_cache: Arc::new(Mutex::new(AppNameCache::default())),
            last_event_source: Arc::new(Mutex::new(None)),
        }
    }
}

impl Default for WindowsPasteboard {
    fn default() -> Self {
        Self::system()
    }
}

impl Pasteboard for WindowsPasteboard {
    fn change_count(&self) -> i64 {
        // SAFETY: `GetClipboardSequenceNumber` takes no parameters and is thread-safe.
        i64::from(unsafe { GetClipboardSequenceNumber() })
    }

    fn change(&self, known: i64) -> PasteboardChange {
        let change_count = self.change_count();
        let mut change = PasteboardChange {
            change_count,
            remote: RemoteSource::Local,
            from_crosspaste: false,
            concealed: false,
            types: Vec::new(),
        };
        if change_count == known {
            return change;
        }

        // All checks here are lock-free `IsClipboardFormatAvailable` probes (never opening the
        // clipboard). `CanIncludeInClipboardHistory` is advertised in `types` so
        // `ClipboardCapturePolicy` can defer the `OpenClipboard` DWORD read until after
        // source-exclusion checks pass (matching Kotlin `Win32ClipboardFormatProbe`).
        let formats = FormatIds::get();
        if is_format_available(formats.crosspaste) {
            change.from_crosspaste = true;
            change.types.push(WINDOWS_CROSSPASTE_FORMAT.to_owned());
        }
        if is_format_available(formats.rustdesk_owner) {
            change.types.push(RUSTDESK_OWNER_FORMAT.to_owned());
        }
        if is_format_available(formats.exclude_from_monitor) {
            change.concealed = true;
            change
                .types
                .push(WINDOWS_EXCLUDE_FROM_MONITORING.to_owned());
        }
        if is_format_available(formats.clipboard_viewer_ignore) {
            change.concealed = true;
            change
                .types
                .push(WINDOWS_CLIPBOARD_VIEWER_IGNORE.to_owned());
        }
        if is_format_available(formats.can_include_in_history) {
            change.types.push(WINDOWS_CAN_INCLUDE_IN_HISTORY.to_owned());
        }
        change
    }

    fn read_clipboard_dword(&self, format_name: &str) -> Option<u32> {
        let formats = FormatIds::get();
        let id = match format_name {
            WINDOWS_CAN_INCLUDE_IN_HISTORY => formats.can_include_in_history,
            other => {
                let wide: Vec<u16> = other.encode_utf16().chain(std::iter::once(0)).collect();
                // SAFETY: `wide` is a valid NUL-terminated UTF-16 string.
                unsafe { RegisterClipboardFormatW(PCWSTR(wide.as_ptr())) }
            }
        };
        if id == 0 {
            return None;
        }
        read_clipboard_dword_standalone(id)
    }

    fn read(&self) -> Option<PasteboardContents> {
        let formats = FormatIds::get();

        // Read all raw buffers in one brief OpenClipboard/CloseClipboard critical section so we
        // never hold the clipboard lock while running WIC image codecs.
        let raw = {
            let _guard = ClipboardGuard::open(None)?;
            // SAFETY: Clipboard is open.
            if unsafe { CountClipboardFormats() } == 0 {
                return None;
            }

            let html_bytes = is_format_available(formats.html)
                .then(|| read_clipboard_bytes(formats.html))
                .flatten();
            let rtf_bytes = is_format_available(formats.rtf)
                .then(|| read_clipboard_bytes(formats.rtf))
                .flatten();
            let text = if is_format_available(u32::from(CF_UNICODETEXT.0)) {
                read_clipboard_utf16(u32::from(CF_UNICODETEXT.0))
            } else if is_format_available(u32::from(CF_TEXT.0)) {
                read_clipboard_ansi(u32::from(CF_TEXT.0))
            } else {
                None
            };
            let url_raw = if is_format_available(formats.url_w) {
                read_clipboard_utf16(formats.url_w)
            } else if is_format_available(formats.url_a) {
                read_clipboard_bytes(formats.url_a).map(|b| decode_nul_utf8(&b))
            } else {
                None
            };
            let files = if is_format_available(u32::from(CF_HDROP.0)) {
                read_clipboard_hdrop()
            } else {
                Vec::new()
            };
            let png_bytes = is_format_available(formats.png)
                .then(|| read_clipboard_bytes(formats.png))
                .flatten();
            let dibv5_bytes = is_format_available(u32::from(CF_DIBV5.0))
                .then(|| read_clipboard_bytes(u32::from(CF_DIBV5.0)))
                .flatten();
            let dib_bytes = is_format_available(u32::from(CF_DIB.0))
                .then(|| read_clipboard_bytes(u32::from(CF_DIB.0)))
                .flatten();
            let tiff_bytes = is_format_available(u32::from(CF_TIFF.0))
                .then(|| read_clipboard_bytes(u32::from(CF_TIFF.0)))
                .flatten();

            RawClipboardRead {
                html_bytes,
                rtf_bytes,
                text,
                url_raw,
                files,
                png_bytes,
                dibv5_bytes,
                dib_bytes,
                tiff_bytes,
            }
        };

        let mut representations = Vec::new();
        if let Some(html) = raw.html_bytes.as_deref().and_then(decode_cf_html) {
            representations.push(Representation::Html(html));
        }
        if let Some(rtf_bytes) = raw.rtf_bytes {
            let rtf = decode_nul_utf8(&rtf_bytes);
            if !rtf.is_empty() {
                representations.push(Representation::Rtf(rtf));
            }
        }
        if let Some(text) = raw.text {
            representations.push(Representation::Text(text));
        }

        let explicit_url = raw.url_raw.as_deref().and_then(normalize_url);
        let first_file_url = raw
            .files
            .first()
            .and_then(|p| file_path_to_normalized_url(p));
        if let Some(url) = explicit_url.or(first_file_url) {
            representations.push(Representation::Url(url));
        }

        if !raw.files.is_empty() {
            representations.push(Representation::Files(raw.files));
        }

        if let Some(image) = decode_best_image(
            raw.png_bytes.as_deref(),
            raw.dibv5_bytes.as_deref(),
            raw.dib_bytes.as_deref(),
            raw.tiff_bytes.as_deref(),
        ) {
            representations.push(Representation::Image(image));
        }

        Some(PasteboardContents { representations })
    }

    fn active_app(&self) -> Option<ActiveApp> {
        let current_seq = self.change_count();
        if let Some((seq, app)) = self
            .last_event_source
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            && *seq == current_seq
        {
            return Some(app.clone());
        }
        resolve_active_app(&self.app_name_cache)
    }

    fn app_icon_png(&self, bundle_id: &str) -> Option<Vec<u8>> {
        extract_app_icon_png(bundle_id)
    }

    fn write(&self, contents: &PasteboardContents, local_only: bool) -> Option<i64> {
        self.write_internal(contents, local_only, false)
    }

    fn write_with_options(
        &self,
        contents: &PasteboardContents,
        local_only: bool,
        supplement_ansi_text: bool,
    ) -> Option<i64> {
        self.write_internal(contents, local_only, supplement_ansi_text)
    }

    fn subscribe_changes(
        &self,
        on_change: Box<dyn Fn() + Send + Sync>,
    ) -> Option<Box<dyn Send + Sync>> {
        let watcher = WindowsClipboardWatcher::start(
            on_change,
            self.app_name_cache.clone(),
            self.last_event_source.clone(),
        )?;
        Some(Box::new(watcher))
    }
}

impl WindowsPasteboard {
    fn write_internal(
        &self,
        contents: &PasteboardContents,
        local_only: bool,
        supplement_ansi_text: bool,
    ) -> Option<i64> {
        let mut text: Option<&str> = None;
        let mut html: Option<&str> = None;
        let mut rtf: Option<&str> = None;
        let mut url: Option<&str> = None;
        let mut files: Option<&[PathBuf]> = None;
        let mut image: Option<&[u8]> = None;

        for rep in &contents.representations {
            match rep {
                Representation::Text(s) => text = Some(s.as_str()),
                Representation::Html(s) => html = Some(s.as_str()),
                Representation::Rtf(s) => rtf = Some(s.as_str()),
                Representation::Url(s) => url = Some(s.as_str()),
                Representation::Files(paths) if !paths.is_empty() => files = Some(paths.as_slice()),
                Representation::Files(_) => {}
                Representation::Image(bytes) if !bytes.is_empty() => image = Some(bytes.as_slice()),
                Representation::Image(_) => {}
            }
        }

        if files.is_none()
            && text.is_none()
            && html.is_none()
            && rtf.is_none()
            && url.is_none()
            && image.is_none()
        {
            return None;
        }

        // Prepare all payloads before acquiring the clipboard lock.
        let hdrop_payload = files.and_then(build_dropfiles_payload);
        let html_payload = html.map(encode_cf_html);
        let rtf_payload = rtf.map(to_nul_bytes);
        let text_payload = text.map(to_utf16le_nul_bytes);
        let ansi_text_payload = if supplement_ansi_text {
            text.and_then(to_ansi_nul_bytes)
        } else {
            None
        };
        let url_w_payload = url.map(to_utf16le_nul_bytes);
        let url_a_payload = url.map(to_nul_bytes);
        let (png_payload, dibv5_payload) = match image {
            Some(bytes) => {
                let png = WindowsImageWriter.encode_png(bytes);
                let dibv5 = WindowsImageWriter
                    .decode_rgba(bytes)
                    .and_then(|rgba| rgba_to_dibv5(&rgba));
                (png, dibv5)
            }
            None => (None, None),
        };

        if hdrop_payload.is_none()
            && html_payload.is_none()
            && rtf_payload.is_none()
            && text_payload.is_none()
            && ansi_text_payload.is_none()
            && url_w_payload.is_none()
            && png_payload.is_none()
            && dibv5_payload.is_none()
        {
            return None;
        }

        let formats = FormatIds::get();
        let owner_window = TempMessageWindow::new()?;
        let guard = ClipboardGuard::open(Some(owner_window.hwnd))?;

        // SAFETY: Clipboard is open with `owner_window.hwnd` as owner.
        if unsafe { EmptyClipboard() }.is_err() {
            warn!("EmptyClipboard failed");
            return None;
        }

        let mut wrote_any = false;
        if let Some(ref payload) = hdrop_payload {
            wrote_any |= set_clipboard_bytes(u32::from(CF_HDROP.0), payload);
        }
        if let Some(ref payload) = html_payload
            && formats.html != 0
        {
            wrote_any |= set_clipboard_bytes(formats.html, payload);
        }
        if let Some(ref payload) = rtf_payload
            && formats.rtf != 0
        {
            wrote_any |= set_clipboard_bytes(formats.rtf, payload);
        }
        if let Some(ref payload) = text_payload {
            wrote_any |= set_clipboard_bytes(u32::from(CF_UNICODETEXT.0), payload);
        }
        if let Some(ref payload) = ansi_text_payload {
            let wrote_ansi = set_clipboard_bytes(u32::from(CF_TEXT.0), payload);
            wrote_any |= wrote_ansi;
            if wrote_ansi && !is_format_available(u32::from(CF_LOCALE.0)) {
                // SAFETY: `GetUserDefaultLCID` takes no parameters and returns the user's LCID.
                let lcid = unsafe { GetUserDefaultLCID() };
                let _ = set_clipboard_bytes(u32::from(CF_LOCALE.0), &lcid.to_le_bytes());
            }
        }
        if let Some(ref payload) = url_w_payload
            && formats.url_w != 0
        {
            wrote_any |= set_clipboard_bytes(formats.url_w, payload);
        }
        if let Some(ref payload) = url_a_payload
            && formats.url_a != 0
        {
            wrote_any |= set_clipboard_bytes(formats.url_a, payload);
        }
        if let Some(ref payload) = png_payload
            && formats.png != 0
        {
            wrote_any |= set_clipboard_bytes(formats.png, payload);
        }
        if let Some(ref payload) = dibv5_payload {
            wrote_any |= set_clipboard_bytes(u32::from(CF_DIBV5.0), payload);
        }

        if !wrote_any {
            return None;
        }

        if local_only && formats.crosspaste != 0 {
            let _ = set_clipboard_bytes(formats.crosspaste, &[0u8]);
        }

        // Record the pre-close sequence number before releasing the clipboard lock. Windows
        // synthesizes derived formats (`CF_TEXT`, `CF_OEMTEXT`, `CF_LOCALE`, `CF_DIB`,
        // `CF_BITMAP`) during `CloseClipboard()`, incrementing the sequence number. Keep
        // `owner_window` alive across `CloseClipboard()` so we can verify via
        // `GetClipboardOwner()` that no concurrent writer hijacked the clipboard before trusting
        // the post-close sequence number; if another app already took over, return `pre_close_seq`
        // so the capture loop never misattributes the external copy as our own write.
        let pre_close_seq = i64::from(unsafe { GetClipboardSequenceNumber() });
        drop(guard);

        let post_seq_before_check = i64::from(unsafe { GetClipboardSequenceNumber() });
        let still_owner = unsafe { GetClipboardOwner() }.ok() == Some(owner_window.hwnd);
        let post_seq_after_check = i64::from(unsafe { GetClipboardSequenceNumber() });
        drop(owner_window);

        let seq = if still_owner && post_seq_before_check == post_seq_after_check {
            post_seq_before_check
        } else {
            pre_close_seq
        };
        Some(seq)
    }
}

struct RawClipboardRead {
    html_bytes: Option<Vec<u8>>,
    rtf_bytes: Option<Vec<u8>>,
    text: Option<String>,
    url_raw: Option<String>,
    files: Vec<PathBuf>,
    png_bytes: Option<Vec<u8>>,
    dibv5_bytes: Option<Vec<u8>>,
    dib_bytes: Option<Vec<u8>>,
    tiff_bytes: Option<Vec<u8>>,
}

fn is_format_available(format: u32) -> bool {
    format != 0 && unsafe { IsClipboardFormatAvailable(format) }.is_ok()
}

fn read_clipboard_dword_standalone(format: u32) -> Option<u32> {
    let _guard = ClipboardGuard::open(None)?;
    let bytes = read_clipboard_bytes(format)?;
    if bytes.len() < 4 {
        return None;
    }
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn decode_best_image(
    png: Option<&[u8]>,
    dibv5: Option<&[u8]>,
    dib: Option<&[u8]>,
    tiff: Option<&[u8]>,
) -> Option<Vec<u8>> {
    if let Some(bytes) = png
        && can_decode(bytes)
    {
        return Some(bytes.to_vec());
    }
    for candidate in [dibv5, dib].into_iter().flatten() {
        if let Some(rgba) = decode_dib_32bpp(candidate)
            && let Some(png) = encode_rgba_to_png(&rgba)
        {
            return Some(png);
        }
        if let Some(bmp) = dib_to_bmp_file(candidate)
            && can_decode(&bmp)
        {
            return Some(bmp);
        }
    }
    if let Some(bytes) = tiff
        && can_decode(bytes)
    {
        return Some(bytes.to_vec());
    }
    None
}

fn read_clipboard_bytes(format: u32) -> Option<Vec<u8>> {
    // SAFETY: Caller holds `ClipboardGuard`.
    let handle = unsafe { GetClipboardData(format) }.ok()?;
    if handle.is_invalid() {
        return None;
    }
    let hglobal = HGLOBAL(handle.0);
    // SAFETY: Clipboard data handles for memory formats are `HGLOBAL`.
    let size = unsafe { GlobalSize(hglobal) };
    if size == 0 {
        return Some(Vec::new());
    }
    let ptr = unsafe { GlobalLock(hglobal) };
    if ptr.is_null() {
        return None;
    }
    let mut out = Vec::new();
    let result = if out.try_reserve_exact(size).is_ok() {
        // SAFETY: `GlobalLock` succeeded and `GlobalSize` reported `size` valid bytes.
        let slice = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), size) };
        out.extend_from_slice(slice);
        Some(out)
    } else {
        None
    };
    let _ = unsafe { GlobalUnlock(hglobal) };
    result
}

fn read_clipboard_utf16(format: u32) -> Option<String> {
    let bytes = read_clipboard_bytes(format)?;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .take_while(|&u| u != 0)
        .collect();
    Some(String::from_utf16_lossy(&units))
}

fn read_clipboard_ansi(format: u32) -> Option<String> {
    let bytes = read_clipboard_bytes(format)?;
    let nul_pos = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let ansi = &bytes[..nul_pos];
    if ansi.is_empty() {
        return Some(String::new());
    }
    // SAFETY: `MultiByteToWideChar` with `None` output returns the needed UTF-16 length.
    let needed = unsafe { MultiByteToWideChar(CP_ACP, Default::default(), ansi, None) };
    if needed <= 0 {
        return Some(String::from_utf8_lossy(ansi).into_owned());
    }
    let mut wide = vec![0u16; needed as usize];
    let written = unsafe { MultiByteToWideChar(CP_ACP, Default::default(), ansi, Some(&mut wide)) };
    if written <= 0 {
        return Some(String::from_utf8_lossy(ansi).into_owned());
    }
    Some(String::from_utf16_lossy(&wide[..written as usize]))
}

fn read_clipboard_hdrop() -> Vec<PathBuf> {
    // SAFETY: Caller holds `ClipboardGuard`.
    let Ok(handle) = (unsafe { GetClipboardData(u32::from(CF_HDROP.0)) }) else {
        return Vec::new();
    };
    if handle.is_invalid() {
        return Vec::new();
    }
    let hdrop = HDROP(handle.0);
    // SAFETY: `0xFFFF_FFFF` queries the file count in `CF_HDROP`.
    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
    let mut paths = Vec::with_capacity(count as usize);
    for i in 0..count {
        let len = unsafe { DragQueryFileW(hdrop, i, None) };
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let copied = unsafe { DragQueryFileW(hdrop, i, Some(&mut buf)) };
        if copied > 0 {
            let os = OsString::from_wide(&buf[..copied as usize]);
            paths.push(PathBuf::from(os));
        }
    }
    paths
}

fn set_clipboard_bytes(format: u32, data: &[u8]) -> bool {
    if data.is_empty() {
        return false;
    }
    // SAFETY: Allocate moveable global memory and copy `data` into it.
    let Ok(hglobal) = (unsafe { GlobalAlloc(GMEM_MOVEABLE, data.len()) }) else {
        return false;
    };
    let ptr = unsafe { GlobalLock(hglobal) };
    if ptr.is_null() {
        let _ = unsafe { GlobalFree(Some(hglobal)) };
        return false;
    }
    // SAFETY: `ptr` points to `data.len()` writable bytes.
    unsafe {
        ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast::<u8>(), data.len());
        let _ = GlobalUnlock(hglobal);
    }

    // SAFETY: On success, Windows takes ownership of `hglobal`; on failure, we free it.
    if unsafe { SetClipboardData(format, Some(HANDLE(hglobal.0))) }.is_err() {
        let _ = unsafe { GlobalFree(Some(hglobal)) };
        return false;
    }
    true
}

fn build_dropfiles_payload(paths: &[PathBuf]) -> Option<Vec<u8>> {
    if paths.is_empty() {
        return None;
    }
    let header_size = size_of::<DROPFILES>();
    let mut wide_paths: Vec<u16> = Vec::new();
    for path in paths {
        let cleaned = strip_verbatim_prefix(path);
        let units: Vec<u16> = cleaned.as_os_str().encode_wide().collect();
        if units.is_empty() {
            continue;
        }
        wide_paths.extend_from_slice(&units);
        wide_paths.push(0); // NUL terminator for this path.
    }
    if wide_paths.is_empty() {
        return None;
    }
    wide_paths.push(0); // Final double-NUL terminator.

    let dropfiles = DROPFILES {
        pFiles: header_size as u32,
        pt: POINT { x: 0, y: 0 },
        fNC: false.into(),
        fWide: true.into(),
    };

    let total_bytes = header_size + wide_paths.len() * 2;
    let mut out = Vec::with_capacity(total_bytes);
    // SAFETY: `DROPFILES` is a plain-old-data Win32 header struct.
    let header_bytes = unsafe {
        std::slice::from_raw_parts((&dropfiles as *const DROPFILES).cast::<u8>(), header_size)
    };
    out.extend_from_slice(header_bytes);
    for unit in wide_paths {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    Some(out)
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

fn to_nul_bytes(s: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(s.len() + 1);
    bytes.extend_from_slice(s.as_bytes());
    bytes.push(0);
    bytes
}

fn to_utf16le_nul_bytes(s: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity((s.len() + 1) * 2);
    for unit in s.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes
}

/// Encodes `s` into a NUL-terminated byte string using the system ANSI code page (`CP_ACP`) for
/// `CF_TEXT` supplementation (Kotlin `WindowClipboard.supplementCFText`).
fn to_ansi_nul_bytes(s: &str) -> Option<Vec<u8>> {
    if s.is_empty() {
        return Some(vec![0u8]);
    }
    let wide: Vec<u16> = s.encode_utf16().collect();
    // SAFETY: `WideCharToMultiByte` with `None` output queries the required ANSI byte count.
    let needed = unsafe { WideCharToMultiByte(CP_ACP, 0, &wide, None, PCSTR::null(), None) };
    if needed <= 0 {
        return None;
    }
    let mut out = vec![0u8; needed as usize + 1];
    // SAFETY: `out` has capacity for `needed` ANSI bytes followed by a trailing NUL byte.
    let written = unsafe {
        WideCharToMultiByte(
            CP_ACP,
            0,
            &wide,
            Some(&mut out[..needed as usize]),
            PCSTR::null(),
            None,
        )
    };
    if written <= 0 {
        return None;
    }
    out.truncate(written as usize);
    out.push(0);
    Some(out)
}

fn decode_nul_utf8(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// Normalizes a clipboard URL: requires an explicit ASCII scheme, lowercases the scheme, and
/// collapses `file:///` to `file:/` to match `MacosPasteboard` and Kotlin `java.net.URL`.
fn normalize_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let colon = trimmed.find(':')?;
    let scheme = &trimmed[..colon];
    if scheme.is_empty()
        || !scheme.as_bytes()[0].is_ascii_alphabetic()
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return None;
    }
    let rest = &trimmed[colon..];
    let rest = match rest.strip_prefix("://") {
        Some(path) if path.starts_with('/') => format!(":{path}"),
        _ => rest.to_owned(),
    };
    Some(format!("{}{rest}", scheme.to_ascii_lowercase()))
}

fn file_path_to_normalized_url(path: &Path) -> Option<String> {
    let s = path.to_str()?;
    let mut normalized = s.replace('\\', "/");
    if !normalized.starts_with('/') {
        normalized.insert(0, '/');
    }
    let mut encoded = String::with_capacity(normalized.len() + 8);
    encoded.push_str("file:");
    for byte in normalized.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => {
                encoded.push(byte as char)
            }
            other => {
                use std::fmt::Write;
                let _ = write!(encoded, "%{other:02X}");
            }
        }
    }
    Some(encoded)
}

/// RAII guard for `OpenClipboard` / `CloseClipboard` with exponential backoff retry.
struct ClipboardGuard;

impl ClipboardGuard {
    fn open(owner: Option<HWND>) -> Option<Self> {
        let deadline = Instant::now() + OPEN_TIMEOUT;
        let mut delay = OPEN_INITIAL_RETRY;
        loop {
            // SAFETY: `OpenClipboard` is safe to call with `None` or a valid window handle.
            if unsafe { OpenClipboard(owner) }.is_ok() {
                return Some(Self);
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                debug!("Timed out waiting to open Windows clipboard");
                return None;
            };
            if remaining.is_zero() {
                return None;
            }
            thread::sleep(delay.min(remaining));
            delay = (delay * 2).min(OPEN_MAX_RETRY);
        }
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: Paired with a successful `OpenClipboard`.
        let _ = unsafe { CloseClipboard() };
    }
}

/// Short-lived message-only window (`HWND_MESSAGE`) used as the clipboard owner during writes.
struct TempMessageWindow {
    hwnd: HWND,
}

impl TempMessageWindow {
    fn new() -> Option<Self> {
        // SAFETY: Built-in `"STATIC"` class with `HWND_MESSAGE` creates a lightweight invisible
        // message-only window owned by the calling thread.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("CrossPasteClipboardWriter"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .ok()?;
        Some(Self { hwnd })
    }
}

impl Drop for TempMessageWindow {
    fn drop(&mut self) {
        if !self.hwnd.is_invalid() {
            // SAFETY: `self.hwnd` was created on this thread by `TempMessageWindow::new`.
            let _ = unsafe { DestroyWindow(self.hwnd) };
        }
    }
}

/// Real-time `WM_CLIPBOARDUPDATE` listener backed by a dedicated message-only window thread.
struct WindowsClipboardWatcher {
    hwnd: isize,
    thread: Option<JoinHandle<()>>,
}

struct ListenerState {
    on_change: Box<dyn Fn() + Send + Sync>,
    app_name_cache: Arc<Mutex<AppNameCache>>,
    last_event_source: Arc<Mutex<Option<(i64, ActiveApp)>>>,
}

impl WindowsClipboardWatcher {
    fn start(
        on_change: Box<dyn Fn() + Send + Sync>,
        app_name_cache: Arc<Mutex<AppNameCache>>,
        last_event_source: Arc<Mutex<Option<(i64, ActiveApp)>>>,
    ) -> Option<Self> {
        let (tx, rx) = mpsc::sync_channel::<Result<isize, String>>(1);
        let thread = thread::Builder::new()
            .name("windows-clipboard-listener".into())
            .spawn(move || {
                run_listener_thread(on_change, app_name_cache, last_event_source, tx);
            })
            .ok()?;

        match rx.recv() {
            Ok(Ok(hwnd)) => Some(Self {
                hwnd,
                thread: Some(thread),
            }),
            Ok(Err(reason)) => {
                warn!("Failed to start Windows clipboard listener: {reason}");
                let _ = thread.join();
                None
            }
            Err(_) => {
                let _ = thread.join();
                None
            }
        }
    }
}

impl Drop for WindowsClipboardWatcher {
    fn drop(&mut self) {
        if self.hwnd != 0 {
            let hwnd = HWND(self.hwnd as *mut std::ffi::c_void);
            // SAFETY: `PostMessageW(WM_CLOSE)` is thread-safe and instructs the listener window
            // thread to unregister its clipboard listener, destroy itself, and exit its message loop.
            let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn ensure_listener_window_class() -> PCWSTR {
    static REGISTERED: OnceLock<()> = OnceLock::new();
    const CLASS_NAME: PCWSTR = w!("CrossPasteClipboardListenerWindow");
    REGISTERED.get_or_init(|| {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(listener_wnd_proc),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        // SAFETY: `CLASS_NAME` is static and `listener_wnd_proc` is an `extern "system"` fn.
        unsafe { RegisterClassW(&wc) };
    });
    CLASS_NAME
}

fn run_listener_thread(
    on_change: Box<dyn Fn() + Send + Sync>,
    app_name_cache: Arc<Mutex<AppNameCache>>,
    last_event_source: Arc<Mutex<Option<(i64, ActiveApp)>>>,
    ready_tx: mpsc::SyncSender<Result<isize, String>>,
) {
    let class_name = ensure_listener_window_class();
    let state = Box::new(ListenerState {
        on_change,
        app_name_cache,
        last_event_source,
    });
    let state_ptr = Box::into_raw(state);

    // SAFETY: `state_ptr` is stored in `GWLP_USERDATA` on `WM_NCCREATE` and reclaimed on
    // `WM_NCDESTROY`. If `CreateWindowExW` fails before `WM_NCCREATE`, we reclaim it below.
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            w!("CrossPasteClipboardListener"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            Some(state_ptr.cast()),
        )
    };

    let hwnd = match hwnd {
        Ok(hwnd) if !hwnd.is_invalid() => hwnd,
        Ok(_) => {
            unsafe { drop(Box::from_raw(state_ptr)) };
            let _ = ready_tx.send(Err("CreateWindowExW returned invalid HWND".into()));
            return;
        }
        Err(e) => {
            unsafe { drop(Box::from_raw(state_ptr)) };
            let _ = ready_tx.send(Err(format!("CreateWindowExW failed: {e}")));
            return;
        }
    };

    // SAFETY: `hwnd` is a valid message-only window owned by this thread.
    if let Err(e) = unsafe { AddClipboardFormatListener(hwnd) } {
        let _ = unsafe { DestroyWindow(hwnd) };
        let _ = ready_tx.send(Err(format!("AddClipboardFormatListener failed: {e}")));
        return;
    }

    let _ = ready_tx.send(Ok(hwnd.0 as isize));

    let mut msg = MSG::default();
    // SAFETY: Standard Win32 message loop for this thread's message-only window.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn listener_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let create = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
            if !create.lpCreateParams.is_null() {
                unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize) };
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLIPBOARDUPDATE => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const ListenerState;
            if !ptr.is_null() {
                // SAFETY: `ListenerState` stays alive until `WM_NCDESTROY`.
                let state = unsafe { &*ptr };
                let seq = i64::from(unsafe { GetClipboardSequenceNumber() });
                if let Some(app) = resolve_active_app(&state.app_name_cache) {
                    *state
                        .last_event_source
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((seq, app));
                }
                (state.on_change)();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = unsafe { RemoveClipboardFormatListener(hwnd) };
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        WM_NCDESTROY => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut ListenerState;
            if !ptr.is_null() {
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ptr));
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// Serializes tests that touch the single Windows system clipboard.
    static CLIPBOARD_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn normalizes_urls_and_file_paths() {
        assert_eq!(normalize_url("not a url"), None);
        assert_eq!(
            normalize_url("HTTPS://EXAMPLE.COM/Path").as_deref(),
            Some("https://EXAMPLE.COM/Path")
        );
        assert_eq!(
            normalize_url("file:///C:/a%20b.txt").as_deref(),
            Some("file:/C:/a%20b.txt")
        );
        assert_eq!(
            file_path_to_normalized_url(Path::new(r"C:\Temp\a b.txt")).as_deref(),
            Some("file:/C:/Temp/a%20b.txt")
        );
    }

    #[test]
    fn writes_and_reads_text_html_rtf_url_and_marks_local_only() {
        let _lock = CLIPBOARD_TEST_LOCK.lock().unwrap();
        let pb = WindowsPasteboard::system();

        let contents = PasteboardContents {
            representations: vec![
                Representation::Html("<html><body><!--StartFragment--><b>hello 你好</b><!--EndFragment--></body></html>".into()),
                Representation::Rtf("{\\rtf1 hello}".into()),
                Representation::Text("hello 你好".into()),
                Representation::Url("https://example.com/a%20b".into()),
            ],
        };
        let count = pb
            .write(&contents, true)
            .expect("clipboard write should succeed");
        let change = pb.change(count - 1);
        assert_eq!(change.change_count, count);
        assert!(change.from_crosspaste);
        assert!(!change.concealed);
        assert_eq!(change.remote, RemoteSource::Local);

        let read = pb.read().expect("clipboard read should succeed");
        assert_eq!(read, contents);

        let shared_count = pb
            .write(&contents, false)
            .expect("shared write should succeed");
        assert_ne!(shared_count, count);
        let shared_change = pb.change(count);
        assert!(!shared_change.from_crosspaste);
    }

    #[test]
    fn writes_and_reads_files_and_images_and_notifies_listener() {
        let _lock = CLIPBOARD_TEST_LOCK.lock().unwrap();
        let pb = WindowsPasteboard::system();

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = hits.clone();
        let _watcher = pb
            .subscribe_changes(Box::new(move || {
                hits_clone.fetch_add(1, Ordering::SeqCst);
            }))
            .expect("Windows clipboard watcher should start");

        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("a b.txt");
        let second = dir.path().join("测试.png");
        std::fs::write(&first, "one").unwrap();
        std::fs::write(&second, "two").unwrap();
        let png = super::super::image::tests_support::sample("png");

        let contents = PasteboardContents {
            representations: vec![
                Representation::Files(vec![first.clone(), second.clone()]),
                Representation::Text("a b.txt\n测试.png".into()),
                Representation::Image(png.clone()),
            ],
        };
        let count = pb
            .write(&contents, true)
            .expect("multi-format write should succeed");
        assert!(pb.change(count - 1).from_crosspaste);

        // Wait briefly for WM_CLIPBOARDUPDATE to be dispatched on the listener thread.
        let deadline = Instant::now() + Duration::from_secs(2);
        while hits.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            hits.load(Ordering::SeqCst) > 0,
            "WM_CLIPBOARDUPDATE should notify subscriber"
        );

        let read = pb.read().expect("clipboard read should succeed");
        assert!(
            read.representations
                .contains(&Representation::Text("a b.txt\n测试.png".into()))
        );
        assert!(
            read.representations
                .contains(&Representation::Files(vec![first, second]))
        );
        assert!(read.representations.contains(&Representation::Image(png)));
    }

    #[test]
    fn detects_password_manager_concealed_markers() {
        let _lock = CLIPBOARD_TEST_LOCK.lock().unwrap();
        let pb = WindowsPasteboard::system();
        let formats = FormatIds::get();

        // 1. ExcludeClipboardContentFromMonitorProcessing (lock-free)
        let seq = {
            let win = TempMessageWindow::new().unwrap();
            let _guard = ClipboardGuard::open(Some(win.hwnd)).unwrap();
            unsafe { EmptyClipboard() }.unwrap();
            assert!(set_clipboard_bytes(
                u32::from(CF_UNICODETEXT.0),
                &to_utf16le_nul_bytes("secret")
            ));
            assert!(set_clipboard_bytes(formats.exclude_from_monitor, &[0u8]));
            i64::from(unsafe { GetClipboardSequenceNumber() })
        };
        let excluded_change = pb.change(seq - 1);
        assert!(excluded_change.concealed);
        assert!(
            excluded_change
                .types
                .iter()
                .any(|t| t == "ExcludeClipboardContentFromMonitorProcessing")
        );

        // 2. CanIncludeInClipboardHistory = DWORD 0 (Bitwarden): `change()` probes lock-free
        //    format availability and defers the `OpenClipboard` DWORD read to
        //    `read_clipboard_dword` so excluded sources never open the clipboard.
        let seq = {
            let win = TempMessageWindow::new().unwrap();
            let _guard = ClipboardGuard::open(Some(win.hwnd)).unwrap();
            unsafe { EmptyClipboard() }.unwrap();
            assert!(set_clipboard_bytes(
                u32::from(CF_UNICODETEXT.0),
                &to_utf16le_nul_bytes("secret2")
            ));
            assert!(set_clipboard_bytes(
                formats.can_include_in_history,
                &0u32.to_le_bytes()
            ));
            i64::from(unsafe { GetClipboardSequenceNumber() })
        };
        let history_zero = pb.change(seq - 1);
        assert!(!history_zero.concealed);
        assert!(
            history_zero
                .types
                .iter()
                .any(|t| t == "CanIncludeInClipboardHistory")
        );
        assert_eq!(
            pb.read_clipboard_dword("CanIncludeInClipboardHistory"),
            Some(0)
        );

        // 3. CanIncludeInClipboardHistory = DWORD 1 (explicitly allowed)
        let seq = {
            let win = TempMessageWindow::new().unwrap();
            let _guard = ClipboardGuard::open(Some(win.hwnd)).unwrap();
            unsafe { EmptyClipboard() }.unwrap();
            assert!(set_clipboard_bytes(
                u32::from(CF_UNICODETEXT.0),
                &to_utf16le_nul_bytes("public")
            ));
            assert!(set_clipboard_bytes(
                formats.can_include_in_history,
                &1u32.to_le_bytes()
            ));
            i64::from(unsafe { GetClipboardSequenceNumber() })
        };
        let history_one = pb.change(seq - 1);
        assert!(!history_one.concealed);
        assert!(
            history_one
                .types
                .iter()
                .any(|t| t == "CanIncludeInClipboardHistory")
        );
        assert_eq!(
            pb.read_clipboard_dword("CanIncludeInClipboardHistory"),
            Some(1)
        );

        // 4. RustDesk conflict marker (`dyn.com.rustdesk.owner`, lock-free)
        let seq = {
            let win = TempMessageWindow::new().unwrap();
            let _guard = ClipboardGuard::open(Some(win.hwnd)).unwrap();
            unsafe { EmptyClipboard() }.unwrap();
            assert!(set_clipboard_bytes(
                u32::from(CF_UNICODETEXT.0),
                &to_utf16le_nul_bytes("remote")
            ));
            assert!(set_clipboard_bytes(formats.rustdesk_owner, &[1u8]));
            i64::from(unsafe { GetClipboardSequenceNumber() })
        };
        let rustdesk_change = pb.change(seq - 1);
        assert!(
            rustdesk_change
                .types
                .iter()
                .any(|t| t == "dyn.com.rustdesk.owner")
        );
    }

    #[test]
    fn writing_empty_contents_returns_none() {
        let _lock = CLIPBOARD_TEST_LOCK.lock().unwrap();
        let pb = WindowsPasteboard::system();
        assert_eq!(pb.write(&PasteboardContents::default(), true), None);
        assert_eq!(
            pb.write(
                &PasteboardContents {
                    representations: vec![Representation::Files(Vec::new())],
                },
                true
            ),
            None
        );
    }

    #[test]
    fn image_write_exposes_png_dibv5_and_dib_and_reads_dib_only_clipboard() {
        let _lock = CLIPBOARD_TEST_LOCK.lock().unwrap();
        let pb = WindowsPasteboard::system();
        let png = super::super::image::tests_support::sample("png");

        // Writing an image must expose `"PNG"`, `CF_DIBV5`, and OS-synthesized `CF_DIB`.
        pb.write(
            &PasteboardContents {
                representations: vec![Representation::Image(png.clone())],
            },
            true,
        )
        .expect("image write should succeed");
        let formats = FormatIds::get();
        assert!(is_format_available(formats.png));
        assert!(is_format_available(u32::from(CF_DIBV5.0)));
        assert!(is_format_available(u32::from(CF_DIB.0)));

        // Reading a clipboard that contains ONLY `CF_DIBV5` (no `"PNG"`) still decodes cleanly.
        let rgba = WindowsImageWriter.decode_rgba(&png).unwrap();
        let dibv5 = rgba_to_dibv5(&rgba).unwrap();
        {
            let win = TempMessageWindow::new().unwrap();
            let _guard = ClipboardGuard::open(Some(win.hwnd)).unwrap();
            unsafe { EmptyClipboard() }.unwrap();
            assert!(set_clipboard_bytes(u32::from(CF_DIBV5.0), &dibv5));
        }
        let read = pb.read().expect("DIB-only read should succeed");
        let img = read
            .representations
            .iter()
            .find_map(|r| match r {
                Representation::Image(bytes) => Some(bytes.as_slice()),
                _ => None,
            })
            .expect("DIB-only clipboard should yield an Image representation");
        let decoded = WindowsImageWriter.decode_rgba(img).unwrap();
        assert_eq!(decoded, rgba);
    }

    #[test]
    fn write_with_options_supplements_cf_text_and_cf_locale_when_enabled() {
        let _lock = CLIPBOARD_TEST_LOCK.lock().unwrap();
        let pb = WindowsPasteboard::system();
        let contents = PasteboardContents {
            representations: vec![Representation::Text("Hello Legacy App".into())],
        };

        assert!(pb.write_with_options(&contents, true, true).is_some());
        assert!(is_format_available(u32::from(CF_UNICODETEXT.0)));
        assert!(is_format_available(u32::from(CF_TEXT.0)));
        assert!(is_format_available(u32::from(CF_LOCALE.0)));

        let ansi_roundtrip = {
            let _guard = ClipboardGuard::open(None).expect("open clipboard");
            read_clipboard_ansi(u32::from(CF_TEXT.0))
        };
        assert_eq!(ansi_roundtrip.as_deref(), Some("Hello Legacy App"));
        assert_eq!(to_ansi_nul_bytes(""), Some(vec![0u8]));
        assert_eq!(to_ansi_nul_bytes("abc"), Some(b"abc\0".to_vec()));
    }
}
